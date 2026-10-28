use super::*;

impl CustomMapClient {
    fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
}
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::atomic::AtomicU64,
    thread,
};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn temporary_root() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "runwaymp-online-inventory-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&root).unwrap();
    root
}

fn read_request(stream: &mut std::net::TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 256];
    while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
        let count = stream.read(&mut chunk).unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
    }
    let header_end = bytes
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let headers = String::from_utf8_lossy(&bytes[..header_end]);
    let content_length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while bytes.len() - header_end < content_length {
        let count = stream.read(&mut chunk).unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
    }
    String::from_utf8(bytes).unwrap()
}

fn respond(stream: &mut std::net::TcpStream, body: &[u8]) {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
}

#[test]
fn inventory_fetches_two_pages_hashes_exact_csv_and_caches_by_hash() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let responses: [&[u8]; 4] = [
            b"levelId=YWxwaGE=&levelAuthor=QQ==\\hasMoreLevels=1",
            b"authorGhostData=ghost&authorGhostCosmetics=skin&levelData=first,exact\n",
            b"levelId=YmV0YQ==&levelAuthor=Qg==\\hasMoreLevels=0",
            b"authorGhostData=ghost2&authorGhostCosmetics=skin2&levelData=first,exact\n",
        ];
        for (index, response) in responses.into_iter().enumerate() {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            assert!(request.starts_with("POST /requestLevel"));
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("content-type: application/x-www-form-urlencoded")
            );
            match index {
                0 => assert!(request.ends_with("page=1&withThumbnails=FALSE")),
                1 => assert!(request.ends_with("levelName=YWxwaGE%3D")),
                2 => assert!(request.ends_with("page=2&withThumbnails=FALSE")),
                3 => assert!(request.ends_with("levelName=YmV0YQ%3D%3D")),
                _ => unreachable!(),
            }
            respond(&mut stream, response);
        }
    });
    let cache = temporary_root();
    let client = CustomMapClient::new(&format!("http://{address}"), true).unwrap();
    let candidates = client.inventory(Some(&cache)).unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].encoded_id, "YWxwaGE=");
    assert_eq!(candidates[0].encoded_author, "QQ==");
    assert_eq!(
        candidates[0].sha256,
        format!("{:x}", Sha256::digest(b"first,exact\n"))
    );
    assert!(
        candidates
            .iter()
            .all(|candidate| candidate.approval_required)
    );
    for candidate in &candidates {
        assert!(cache.join(&candidate.sha256).is_file());
    }
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
    server.join().unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
fn total_response_budget_stops_before_second_level_cache_publication() {
    let list_one = b"levelId=YWxwaGE=&levelAuthor=QQ==\\hasMoreLevels=1";
    let level_one = b"authorGhostData=ghost&authorGhostCosmetics=skin&levelData=first";
    let list_two = b"levelId=YmV0YQ==&levelAuthor=Qg==\\hasMoreLevels=0";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        for body in [
            list_one.as_slice(),
            level_one.as_slice(),
            list_two.as_slice(),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            respond(&mut stream, body);
        }
    });
    let cache = temporary_root();
    let budget = list_one.len() + level_one.len() + list_two.len();
    let client = CustomMapClient::new(&format!("http://{address}"), true)
        .unwrap()
        .with_max_total_response_bytes(budget)
        .unwrap();
    assert!(
        client
            .inventory(Some(&cache))
            .unwrap_err()
            .contains("total response budget")
    );
    let first_hash = format!("{:x}", Sha256::digest(b"first"));
    assert!(cache.join(first_hash).is_file());
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
    server.join().unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
fn total_response_budget_must_be_positive() {
    assert!(
        CustomMapClient::new("http://127.0.0.1:1", true)
            .unwrap()
            .with_max_total_response_bytes(0)
            .is_err()
    );
}

#[test]
fn malformed_or_repeated_list_data_stops_inventory() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        for body in [
            b"levelId=YWxwaGE=&levelAuthor=QQ==\\hasMoreLevels=1".as_slice(),
            b"authorGhostData=ghost&authorGhostCosmetics=skin&levelData=first".as_slice(),
            b"levelId=YWxwaGE=&levelAuthor=QQ==\\hasMoreLevels=0".as_slice(),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            respond(&mut stream, body);
        }
    });
    let client = CustomMapClient::new(&format!("http://{address}"), true).unwrap();
    assert!(client.inventory(None).unwrap_err().contains("repeated"));
    server.join().unwrap();
}

#[test]
fn malformed_list_response_is_rejected_before_any_level_download() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_request(&mut stream);
        respond(&mut stream, b"hasMoreLevels=2");
    });
    let client = CustomMapClient::new(&format!("http://{address}"), true).unwrap();
    assert!(
        client
            .inventory(None)
            .unwrap_err()
            .contains("InvalidTrailer")
    );
    server.join().unwrap();
}

#[test]
fn cache_refuses_to_overwrite_an_existing_different_hash() {
    let directory = temporary_root();
    let content = b"candidate bytes";
    let hash = format!("{:x}", Sha256::digest(content));
    fs::write(directory.join(&hash), b"wrong bytes").unwrap();
    assert!(
        cache_content(&directory, &hash, content)
            .unwrap_err()
            .contains("does not match")
    );
    assert_eq!(fs::read(directory.join(&hash)).unwrap(), b"wrong bytes");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn stalled_response_obeys_idle_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_request(&mut stream);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n")
            .unwrap();
        stream.flush().unwrap();
        thread::sleep(Duration::from_millis(300));
    });
    let client = CustomMapClient::new(&format!("http://{address}"), true)
        .unwrap()
        .with_limits(Limits {
            connect: Duration::from_millis(100),
            global: Duration::from_secs(1),
            idle: Duration::from_millis(30),
        });
    assert!(client.inventory(None).unwrap_err().contains("stalled"));
    server.join().unwrap();
}
