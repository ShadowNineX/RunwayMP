use runwaymp_server::http::{Response, exchange};
use std::io::{Cursor, Read, Write};

struct Socket<'a> {
    incoming: Cursor<&'a [u8]>,
    outgoing: Vec<u8>,
}

impl Read for Socket<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        self.incoming.read(bytes)
    }
}

impl Write for Socket<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.outgoing.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn bounded_http_exchanges_a_chunked_request_and_preserves_the_body() {
    let input = b"POST /v1/test?q=abc HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\nAuthorization: Bearer session\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
    let mut socket = Socket {
        incoming: Cursor::new(input),
        outgoing: Vec::new(),
    };
    exchange(
        &mut socket,
        "127.0.0.1:10000".parse().unwrap(),
        &|request| {
            assert_eq!(request.bearer(), Some("session"));
            assert_eq!(request.head.uri().query(), Some("q=abc"));
            assert_eq!(request.body, b"hello");
            Response::json(202, "accepted")
        },
    )
    .unwrap();
    assert!(socket.outgoing.starts_with(b"HTTP/1.1 202 Accepted\r\n"));
    assert!(socket.outgoing.ends_with(b"\r\n\r\n\"accepted\""));
}

#[test]
fn conflicting_and_oversized_request_lengths_do_not_reach_the_application() {
    for (input, status) in [
        (&b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 65536\r\n\r\n"[..], &b"HTTP/1.1 413"[..]),
        (&b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n"[..], &b"HTTP/1.1 400"[..]),
    ] {
        let mut socket = Socket { incoming: Cursor::new(input), outgoing: Vec::new() };
        exchange(&mut socket, "127.0.0.1:10000".parse().unwrap(), &|_| panic!("bad input reached the application")).unwrap();
        assert!(socket.outgoing.starts_with(status), "{:?}", socket.outgoing);
    }
}
