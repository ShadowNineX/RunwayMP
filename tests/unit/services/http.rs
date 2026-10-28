use super::*;
use ureq::unversioned::transport::{DefaultConnector, time::Duration as UreqDuration};
#[test]
fn cap_preserves_shorter_deadlines_and_limits_unbounded_work() {
    let limit = Duration::from_millis(50);
    assert_eq!(
        cap_duration(UreqDuration::NotHappening, limit),
        UreqDuration::Exact(limit)
    );
    assert_eq!(
        cap_duration(UreqDuration::Exact(Duration::from_millis(2)), limit),
        UreqDuration::Exact(Duration::from_millis(2))
    );
}

#[test]
fn stalled_body_hits_io_cap_before_the_global_download_deadline() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
        thread,
        time::Instant,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (release, hold) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut headers = Vec::new();
        let mut byte = [0u8; 1];
        while !headers.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            headers.push(byte[0]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n")
            .unwrap();
        stream.flush().unwrap();
        let _ = hold.recv_timeout(Duration::from_secs(2));
    });
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(1)))
        .build();
    let agent = ureq::Agent::with_parts(
        config,
        DefaultConnector::default().chain(IdleCap {
            cap: Duration::from_millis(50),
        }),
        ureq::unversioned::resolver::DefaultResolver::default(),
    );
    let mut response = agent.get(format!("http://{address}/map")).call().unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let started = Instant::now();
    let error = response
        .body_mut()
        .as_reader()
        .read_to_end(&mut Vec::new())
        .unwrap_err();
    let elapsed = started.elapsed();
    let _ = release.send(());
    server.join().unwrap();
    assert!(
        elapsed < Duration::from_millis(600),
        "read lasted {elapsed:?}"
    );
    let message = error.to_string().to_ascii_lowercase();
    assert!(
        message.contains("timeout") || message.contains("timed out"),
        "{error}"
    );
}
