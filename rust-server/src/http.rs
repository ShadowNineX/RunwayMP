//! Bounded HTTP/1.1 ingress over the same `ureq-proto` already used by the
//! client. The library owns HTTP framing; one response closes the connection.

use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde::Serialize;
use ureq_proto::{
    http::{self, Request as Head},
    server::{
        RecvRequestResult, Reply, SendResponseResult,
        state::{ProvideResponse, RecvBody},
    },
};

const MAX_HEADER: usize = 16 * 1024;
const MAX_BODY: usize = 32 * 1024;
const HTTP_THREADS: usize = 16;
const SOCKET_QUEUE: usize = 32;
const READ_LIMIT: Duration = Duration::from_secs(10);
const READ_SLICE: Duration = Duration::from_secs(3);

pub struct Request {
    pub peer: SocketAddr,
    pub head: Head<()>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn bearer(&self) -> Option<&str> {
        self.head
            .headers()
            .get(http::header::AUTHORIZATION)?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")
            .filter(|value| !value.is_empty() && value.len() <= 128)
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Arc<[u8]>,
}

impl Response {
    pub fn json(status: u16, value: impl Serialize) -> Self {
        match serde_json::to_vec(&value) {
            Ok(body) => Self {
                status,
                headers: vec![
                    ("content-type", "application/json".into()),
                    ("cache-control", "no-store".into()),
                ],
                body: body.into(),
            },
            Err(_) => Self::error(500, "response serialization failed"),
        }
    }

    pub fn error(status: u16, message: &str) -> Self {
        Self::json(status, serde_json::json!({"error": message}))
    }
}

pub type Handler = Arc<dyn Fn(Request) -> Response + Send + Sync>;

pub fn load_tls(cert: &Path, key: &Path) -> io::Result<Arc<ServerConfig>> {
    let certs = CertificateDer::pem_file_iter(cert)
        .map_err(io::Error::other)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io::Error::other)?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(io::Error::other)?;
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(io::Error::other)?;
    Ok(Arc::new(config))
}

pub fn serve(
    listener: TcpListener,
    tls: Option<Arc<ServerConfig>>,
    write_timeout: Duration,
    handler: Handler,
) -> io::Result<()> {
    let (tx, rx) = mpsc::sync_channel::<(TcpStream, SocketAddr)>(SOCKET_QUEUE);
    let rx = Arc::new(Mutex::new(rx));
    for _ in 0..HTTP_THREADS {
        let (rx, handler, tls) = (Arc::clone(&rx), Arc::clone(&handler), tls.clone());
        thread::spawn(move || {
            loop {
                let next = { rx.lock().expect("HTTP queue").recv() };
                let Ok((socket, peer)) = next else {
                    break;
                };
                let _ = socket.set_read_timeout(Some(READ_SLICE));
                let _ = socket.set_write_timeout(Some(write_timeout));
                if let Some(config) = &tls {
                    if let Ok(conn) = ServerConnection::new(Arc::clone(config)) {
                        let mut stream = StreamOwned::new(conn, socket);
                        let _ = exchange(&mut stream, peer, &*handler);
                        stream.conn.send_close_notify();
                        let _ = stream.flush();
                    }
                } else {
                    let _ = exchange(&mut &socket, peer, &*handler);
                }
            }
        });
    }
    loop {
        let (socket, peer) = listener.accept()?;
        match tx.try_send((socket, peer)) {
            Ok(()) | Err(mpsc::TrySendError::Full(_)) => {}
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(io::Error::other("HTTP ingress stopped"));
            }
        }
    }
}

pub fn exchange(
    stream: &mut (impl Read + Write),
    peer: SocketAddr,
    handler: &dyn Fn(Request) -> Response,
) -> io::Result<()> {
    let deadline = Instant::now() + READ_LIMIT;
    let mut input = Vec::with_capacity(4096);
    let mut reply = Reply::new().map_err(io::Error::other)?;
    let (head, used) = loop {
        match reply.try_request(&input) {
            Ok((used, Some(head))) if used <= MAX_HEADER => break (head, used),
            Ok((_, None)) if input.len() < MAX_HEADER => read_more(stream, &mut input, deadline)?,
            Ok(_) => return reject(stream, b"431 Request Header Fields Too Large"),
            Err(_) => return reject(stream, b"400 Bad Request"),
        }
    };
    if head
        .headers()
        .get_all(http::header::CONTENT_LENGTH)
        .iter()
        .count()
        > 1
        || (head.headers().contains_key(http::header::CONTENT_LENGTH)
            && head.headers().contains_key(http::header::TRANSFER_ENCODING))
        || head.uri().authority().is_some()
        || !head.uri().path().starts_with('/')
    {
        return reject(stream, b"400 Bad Request");
    }
    if head
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .is_some_and(|value| {
            value
                .to_str()
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .is_none_or(|size| size > MAX_BODY as u64)
        })
    {
        return reject(stream, b"413 Content Too Large");
    }
    input.drain(..used);
    let next = reply
        .proceed()
        .ok_or_else(|| io::Error::other("incomplete HTTP request"))?;
    let (provide, body) = match next {
        RecvRequestResult::ProvideResponse(provide) => (provide, Vec::new()),
        RecvRequestResult::RecvBody(reply) => match receive_body(stream, reply, input, deadline) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => {
                return reject(stream, b"413 Content Too Large");
            }
            Err(error) => return Err(error),
        },
        RecvRequestResult::Send100(reply) => {
            let mut out = [0; 128];
            let (used, reply) = reply.accept(&mut out).map_err(io::Error::other)?;
            stream.write_all(&out[..used])?;
            match receive_body(stream, reply, input, deadline) {
                Ok(value) => value,
                Err(error) if error.kind() == io::ErrorKind::FileTooLarge => {
                    return reject(stream, b"413 Content Too Large");
                }
                Err(error) => return Err(error),
            }
        }
    };
    respond(stream, provide, handler(Request { peer, head, body }))
}

fn read_more(stream: &mut impl Read, input: &mut Vec<u8>, deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let mut chunk = [0; 4096];
    let received = stream.read(&mut chunk)?;
    if received == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    input.extend_from_slice(&chunk[..received]);
    Ok(())
}

fn receive_body(
    stream: &mut impl Read,
    mut reply: Reply<RecvBody>,
    mut input: Vec<u8>,
    deadline: Instant,
) -> io::Result<(Reply<ProvideResponse>, Vec<u8>)> {
    let mut decoded = Vec::new();
    let mut output = [0; 4096];
    while !reply.is_ended() {
        let (used, written) = reply.read(&input, &mut output).map_err(io::Error::other)?;
        if decoded.len() + written > MAX_BODY || input.len() > MAX_BODY + MAX_HEADER {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        input.drain(..used);
        decoded.extend_from_slice(&output[..written]);
        if used == 0 && written == 0 && !reply.is_ended() {
            read_more(stream, &mut input, deadline)?;
        }
    }
    Ok((reply.proceed().map_err(io::Error::other)?, decoded))
}

fn respond(
    stream: &mut impl Write,
    reply: Reply<ProvideResponse>,
    response: Response,
) -> io::Result<()> {
    let mut head = http::Response::builder()
        .status(response.status)
        .header("connection", "close");
    if !response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-length"))
    {
        head = head.header("content-length", response.body.len().to_string());
    }
    for (name, value) in response.headers {
        head = head.header(name, value);
    }
    let mut reply = reply
        .provide(head.body(()).map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    let mut out = [0; 8192];
    while !reply.is_finished() {
        let n = reply.write(&mut out).map_err(io::Error::other)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        stream.write_all(&out[..n])?;
    }
    if let SendResponseResult::SendBody(mut body) = reply.proceed() {
        body.consume_direct_write(response.body.len())
            .map_err(io::Error::other)?;
        stream.write_all(&response.body)?;
        if !body.is_finished() {
            return Err(io::Error::other("incomplete response body"));
        }
    }
    stream.flush()
}

fn reject(stream: &mut impl Write, status: &[u8]) -> io::Result<()> {
    stream.write_all(b"HTTP/1.1 ")?;
    stream.write_all(status)?;
    stream.write_all(b"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    stream.flush()
}
