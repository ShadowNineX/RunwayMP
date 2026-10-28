use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Instant;
#[test]
fn url_and_queue_guards_match_native_contract() {
    assert!(PlatformClient::valid_base_url(
        "https://service.example/platform",
        false
    ));
    for bad in [
        "",
        "http://service.example",
        "https://user:password@service.example",
        "https://service.example?token=x",
        "https://service.example/#x",
        "https://service.example\r\nX-Test: value",
        "file:///local",
    ] {
        assert!(!PlatformClient::valid_base_url(bad, false));
    }
    assert!(!PlatformClient::valid_base_url(
        "http://127.0.0.1:3000",
        false
    ));
    assert!(PlatformClient::valid_base_url(
        "http://127.0.0.1:3000",
        true
    ));
    assert!(PlatformClient::valid_base_url(
        "http://localhost:3000",
        true
    ));
    assert!(PlatformClient::valid_base_url("http://[::1]:3000", true));
    assert!(!PlatformClient::valid_base_url(
        "http://127.0.0.1.evil.example",
        true
    ));
    let client = PlatformClient::new();
    assert!(!client.request(
        "offline".into(),
        "GET".into(),
        "/v1/me".into(),
        String::new()
    ));
    assert!(client.open("https://service.example".into(), false).is_ok());
    assert!(!client.request(
        "bad".into(),
        "GET".into(),
        "//evil.example\r\n".into(),
        String::new()
    ));
    assert!(!client.request(
        "huge".into(),
        "POST".into(),
        "/v1/auth".into(),
        "x".repeat(MAX_BODY + 1)
    ));
    let generation = client.generation();
    client.cancel_pending();
    assert!(client.active() && client.generation() != generation);
    client.close();
    assert!(!client.active() && client.take_responses().is_empty());
}
#[test]
fn http_error_statuses_are_delivered_with_their_bodies() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for (status, body) in [
            ("401 Unauthorized", "expired"),
            ("409 Conflict", "room-conflict"),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            // Consume a complete request before closing the socket. This
            // avoids treating a server-side early close during a client
            // POST write as a response-body regression.
            let mut request = Vec::new();
            let mut chunk = [0u8; 256];
            while !request.windows(4).any(|value| value == b"\r\n\r\n") {
                let count = stream.read(&mut chunk).unwrap();
                assert_ne!(count, 0);
                request.extend_from_slice(&chunk[..count]);
            }
            let header_end = request
                .windows(4)
                .position(|value| value == b"\r\n\r\n")
                .unwrap()
                + 4;
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            while request.len() - header_end < content_length {
                let count = stream.read(&mut chunk).unwrap();
                assert_ne!(count, 0);
                request.extend_from_slice(&chunk[..count]);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });
    let client = PlatformClient::new();
    assert!(client.open(format!("http://{address}"), true).is_ok());
    assert!(client.request(
        "auth".into(),
        "GET".into(),
        "/expired".into(),
        String::new()
    ));
    assert!(client.request(
        "join".into(),
        "POST".into(),
        "/conflict".into(),
        "{}".into()
    ));
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut responses = Vec::new();
    while responses.len() < 2 && Instant::now() < deadline {
        responses.extend(client.take_responses());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(responses.len(), 2);
    assert_eq!(
        (
            responses[0].status,
            responses[0].body.as_str(),
            responses[0].error.as_str()
        ),
        (401, "expired", "")
    );
    assert_eq!(
        (
            responses[1].status,
            responses[1].body.as_str(),
            responses[1].error.as_str()
        ),
        (409, "room-conflict", "")
    );
    server.join().unwrap();
}

#[test]
fn pending_tags_include_the_request_being_processed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 1024];
        assert!(stream.read(&mut request).unwrap() > 0);
        started_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .unwrap();
    });
    let client = PlatformClient::new();
    client.open(format!("http://{address}"), true).unwrap();
    assert!(client.request(
        "directory".into(),
        "GET".into(),
        "/v1/directory".into(),
        String::new()
    ));
    started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(client.is_pending("directory"));
    assert!(
        !client.request(
            "directory".into(),
            "GET".into(),
            "/v1/directory".into(),
            String::new()
        ),
        "an active request must remain deduplicated"
    );
    release_tx.send(()).unwrap();
    server.join().unwrap();
}
