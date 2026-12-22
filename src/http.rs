//! HTTP/1.1 client and server written on std::net and rustls. The client has
//! no global timeout: a chat stream can run for minutes, so deadlines come
//! from the caller and reads poll a cancel flag. The server runs one thread
//! per connection and streams chunked bodies for SSE.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::Result;

const CANCEL_POLL: Duration = Duration::from_millis(50);

// ---------- URL ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub query: String,
}

impl Url {
    pub fn parse(raw: &str) -> std::result::Result<Url, String> {
        let (scheme, rest) = raw
            .split_once("://")
            .ok_or_else(|| format!("not a URL: {}", raw))?;
        let scheme = scheme.to_ascii_lowercase();
        let (authority, target) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let (hostport, _) = match authority.rsplit_once('@') {
            Some((_, h)) => (h, authority),
            None => (authority, authority),
        };
        let (host, port) = if let Some(stripped) = hostport.strip_prefix('[') {
            // IPv6 literal.
            let (ip, after) = stripped
                .split_once(']')
                .ok_or_else(|| format!("bad IPv6 host in {}", raw))?;
            let port = match after.strip_prefix(':') {
                Some(p) => p
                    .parse::<u16>()
                    .map_err(|_| format!("bad port in {}", raw))?,
                None => default_port(&scheme)?,
            };
            (ip.to_string(), port)
        } else if let Some((h, p)) = hostport.rsplit_once(':') {
            let port = p
                .parse::<u16>()
                .map_err(|_| format!("bad port in {}", raw))?;
            (h.to_string(), port)
        } else {
            (hostport.to_string(), default_port(&scheme)?)
        };
        if host.is_empty() {
            return Err(format!("URL has no host: {}", raw));
        }
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p, q),
            None => (target, ""),
        };
        Ok(Url {
            scheme,
            host,
            port,
            path: if path.is_empty() {
                "/".to_string()
            } else {
                path.to_string()
            },
            query: query.to_string(),
        })
    }

    pub fn host_header(&self) -> String {
        if (self.scheme == "https" && self.port == 443)
            || (self.scheme == "http" && self.port == 80)
        {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn target(&self) -> String {
        if self.query.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{}", self.path, self.query)
        }
    }

    /// Form-encode one query value, as Go's url.Values.Encode does: a space
    /// becomes + and other bytes are percent-escaped.
    pub fn query_value(v: &str) -> String {
        let mut out = String::new();
        for b in v.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(b as char)
                }
                b' ' => out.push('+'),
                _ => out.push_str(&format!("%{:02X}", b)),
            }
        }
        out
    }

    /// Decode a query value, turning + into space as form encoding does.
    pub fn query_decode(v: &str) -> String {
        let bytes = v.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < bytes.len() => {
                    let hi = (bytes[i + 1] as char).to_digit(16);
                    let lo = (bytes[i + 2] as char).to_digit(16);
                    if let (Some(h), Some(l)) = (hi, lo) {
                        out.push(((h << 4) | l) as u8);
                        i += 3;
                        continue;
                    }
                    out.push(b'%');
                }
                b => out.push(b),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).to_string()
    }

    pub fn query_param(&self, name: &str) -> Option<String> {
        for pair in self.query.split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if Url::query_decode(k) == name {
                return Some(Url::query_decode(v));
            }
        }
        None
    }
}

fn default_port(scheme: &str) -> std::result::Result<u16, String> {
    match scheme {
        "http" => Ok(80),
        "https" => Ok(443),
        other => Err(format!("unsupported URL scheme {}", other)),
    }
}

// ---------- Transport ----------

trait Transport: Read + Write + Send {
    fn set_timeout(&self, d: Option<Duration>) -> io::Result<()>;
}

struct Plain(TcpStream);

impl Read for Plain {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
impl Write for Plain {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
impl Transport for Plain {
    fn set_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(d)
    }
}

struct Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>);

impl Read for Tls {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
impl Write for Tls {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
impl Transport for Tls {
    fn set_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        self.0.sock.set_read_timeout(d)
    }
}

fn connect(url: &Url, timeout: Duration) -> Result<Box<dyn Transport>> {
    let addr = format!("{}:{}", url.host, url.port);
    let sock_addr = addr
        .to_socket_addrs()
        .map_err(|e| format!("resolve {}: {}", addr, e))?
        .next()
        .ok_or_else(|| format!("resolve {}: no address", addr))?;
    let sock = TcpStream::connect_timeout(&sock_addr, timeout)
        .map_err(|e| format!("connect {}: {}", addr, e))?;
    let _ = sock.set_nodelay(true);
    if url.scheme == "https" {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS config: {}", e))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(url.host.clone())
            .map_err(|e| format!("TLS server name {}: {}", url.host, e))?;
        let conn = rustls::ClientConnection::new(Arc::new(config), name)
            .map_err(|e| format!("TLS connect {}: {}", url.host, e))?;
        Ok(Box::new(Tls(Box::new(rustls::StreamOwned::new(
            conn, sock,
        )))))
    } else {
        Ok(Box::new(Plain(sock)))
    }
}

// ---------- Client ----------

#[derive(Debug, Clone)]
pub struct HttpError {
    pub message: String,
    pub kind: HttpErrorKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpErrorKind {
    Connect,
    Timeout,
    Canceled,
    Protocol,
    Io,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for HttpError {}

fn herr(kind: HttpErrorKind, message: impl Into<String>) -> HttpError {
    HttpError {
        message: message.into(),
        kind,
    }
}

#[derive(Debug, Clone)]
pub struct ClientRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Bound on waiting for the response headers and first event.
    pub header_timeout: Duration,
}

impl ClientRequest {
    pub fn new(method: &str, url: &str) -> ClientRequest {
        ClientRequest {
            method: method.to_string(),
            url: url.to_string(),
            headers: Vec::new(),
            body: None,
            header_timeout: Duration::from_secs(60),
        }
    }
    pub fn header(mut self, k: &str, v: &str) -> ClientRequest {
        self.headers.push((k.to_string(), v.to_string()));
        self
    }
    pub fn body(mut self, body: Vec<u8>) -> ClientRequest {
        self.body = Some(body);
        self
    }
}

pub struct ClientResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: BodyReader,
}

impl ClientResponse {
    pub fn status(&self) -> u16 {
        self.status
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// Read the whole body, failing on cancel, idle silence, or the cap.
    pub fn read_body(
        &mut self,
        idle: Duration,
        cancel: &AtomicBool,
        max_bytes: usize,
    ) -> std::result::Result<Vec<u8>, HttpError> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match self.body.read_some(&mut buf, idle, cancel) {
                Ok(0) => break,
                Ok(n) => {
                    out.extend_from_slice(&buf[..n]);
                    if out.len() > max_bytes {
                        return Err(herr(HttpErrorKind::Protocol, "response body too large"));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Read the next body bytes without waiting for the whole body. Returns 0
    /// at the end of the body.
    pub fn next_chunk(
        &mut self,
        buf: &mut [u8],
        idle: Duration,
        cancel: &AtomicBool,
    ) -> std::result::Result<usize, HttpError> {
        self.body.read_some(buf, idle, cancel)
    }
}

/// Decoded body reader: Content-Length, chunked or close-delimited. Reads
/// poll with a short socket timeout so a cancel flag is seen within a tick.
pub struct BodyReader {
    trans: Box<dyn Transport>,
    leftover: Vec<u8>,
    mode: BodyMode,
    done: bool,
}

enum BodyMode {
    Length(usize),
    Chunked(ChunkState),
    Close,
}

enum ChunkState {
    Size,
    Data(usize),
    DataEnd,
    Done,
}

impl BodyReader {
    fn read_some(
        &mut self,
        buf: &mut [u8],
        idle: Duration,
        cancel: &AtomicBool,
    ) -> std::result::Result<usize, HttpError> {
        if self.done {
            return Ok(0);
        }
        match self.mode {
            BodyMode::Length(n) => {
                if n == 0 {
                    self.done = true;
                    return Ok(0);
                }
                let want = n.min(buf.len());
                let got = self.read_under(buf, want, idle, cancel)?;
                if got == 0 {
                    self.mode = BodyMode::Length(0);
                    self.done = true;
                    return Ok(0);
                }
                self.mode = BodyMode::Length(n - got);
                Ok(got)
            }
            BodyMode::Close => {
                let got = self.read_under(buf, buf.len(), idle, cancel)?;
                if got == 0 {
                    self.done = true;
                }
                Ok(got)
            }
            BodyMode::Chunked(_) => self.read_chunked(buf, idle, cancel),
        }
    }

    fn read_under(
        &mut self,
        buf: &mut [u8],
        want: usize,
        idle: Duration,
        cancel: &AtomicBool,
    ) -> std::result::Result<usize, HttpError> {
        // Poll in short slices of the idle bound, checking cancel each time.
        let _ = self.trans.set_timeout(Some(CANCEL_POLL));
        let deadline = std::time::Instant::now() + idle;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(herr(HttpErrorKind::Canceled, "request canceled"));
            }
            match self.trans.read(&mut buf[..want]) {
                Ok(n) => return Ok(n),
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    if std::time::Instant::now() >= deadline {
                        return Err(herr(HttpErrorKind::Timeout, "the server went silent"));
                    }
                }
                Err(e)
                    if e.kind() == io::ErrorKind::Interrupted
                        || e.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(0)
                }
                Err(e) => return Err(herr(HttpErrorKind::Io, format!("read: {}", e))),
            }
        }
    }

    fn read_chunked(
        &mut self,
        buf: &mut [u8],
        idle: Duration,
        cancel: &AtomicBool,
    ) -> std::result::Result<usize, HttpError> {
        let mut state = match std::mem::replace(&mut self.mode, BodyMode::Close) {
            BodyMode::Chunked(s) => s,
            other => {
                self.mode = other;
                return Ok(0);
            }
        };
        let res = loop {
            match state {
                ChunkState::Size => {
                    let line = self.read_line(idle, cancel);
                    match line {
                        Err(e) => break Err(e),
                        Ok(line) => {
                            let hex = line.trim().split(';').next().unwrap_or("").to_string();
                            match usize::from_str_radix(&hex, 16) {
                                Ok(0) => {
                                    // Trailers end with a blank line; consume it lazily.
                                    state = ChunkState::Done;
                                    break Ok(0);
                                }
                                Ok(n) => state = ChunkState::Data(n),
                                Err(_) => {
                                    break Err(herr(HttpErrorKind::Protocol, "bad chunk size"))
                                }
                            }
                        }
                    }
                }
                ChunkState::Data(n) => {
                    if n == 0 {
                        state = ChunkState::DataEnd;
                        continue;
                    }
                    let want = n.min(buf.len());
                    match self.read_under(buf, want, idle, cancel) {
                        Ok(0) => break Err(herr(HttpErrorKind::Protocol, "truncated chunk")),
                        Ok(got) => {
                            state = ChunkState::Data(n - got);
                            break Ok(got);
                        }
                        Err(e) => break Err(e),
                    }
                }
                ChunkState::DataEnd => {
                    let line = self.read_line(idle, cancel);
                    match line {
                        Err(e) => break Err(e),
                        Ok(_) => state = ChunkState::Size,
                    }
                }
                ChunkState::Done => break Ok(0),
            }
        };
        self.mode = BodyMode::Chunked(state);
        match res {
            Ok(0) => {
                if let BodyMode::Chunked(ChunkState::Done) = self.mode {
                    self.done = true;
                }
                Ok(0)
            }
            Ok(n) => Ok(n),
            Err(e) => {
                // Leave the state readable; the caller usually stops on error.
                self.done = true;
                Err(e)
            }
        }
    }

    fn read_line(
        &mut self,
        idle: Duration,
        cancel: &AtomicBool,
    ) -> std::result::Result<String, HttpError> {
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        loop {
            let n = self.read_under(&mut b, 1, idle, cancel)?;
            if n == 0 {
                return Err(herr(HttpErrorKind::Protocol, "truncated chunk header"));
            }
            if b[0] == b'\n' {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(String::from_utf8_lossy(&line).to_string());
            }
            line.push(b[0]);
            if line.len() > 8192 {
                return Err(herr(HttpErrorKind::Protocol, "chunk header too long"));
            }
        }
    }
}

/// Send one request on a fresh connection and return the response head plus a
/// body reader.
pub fn send(req: &ClientRequest) -> std::result::Result<ClientResponse, HttpError> {
    let cancel = AtomicBool::new(false);
    send_cancel(req, &cancel)
}

/// Like send, but polls the cancel flag while waiting for the response head,
/// so Stop can abort a model that has not sent its first byte yet.
pub fn send_cancel(
    req: &ClientRequest,
    cancel: &AtomicBool,
) -> std::result::Result<ClientResponse, HttpError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(herr(HttpErrorKind::Canceled, "request canceled"));
    }
    let url = Url::parse(&req.url).map_err(|m| herr(HttpErrorKind::Protocol, m))?;
    let mut trans = connect(&url, req.header_timeout)
        .map_err(|e| herr(HttpErrorKind::Connect, format!("{}", e)))?;
    if cancel.load(Ordering::Relaxed) {
        return Err(herr(HttpErrorKind::Canceled, "request canceled"));
    }
    let _ = trans.set_timeout(Some(req.header_timeout));
    let host = url.host_header();
    let mut head = format!("{} {} HTTP/1.1\r\n", req.method, url.target());
    head.push_str(&format!("Host: {}\r\n", host));
    let mut has_conn = false;
    let mut has_len = false;
    let mut has_accept = false;
    for (k, v) in &req.headers {
        if k.eq_ignore_ascii_case("connection") {
            has_conn = true;
        }
        if k.eq_ignore_ascii_case("content-length") {
            has_len = true;
        }
        if k.eq_ignore_ascii_case("accept") {
            has_accept = true;
        }
        head.push_str(&format!("{}: {}\r\n", k, v));
    }
    if !has_conn {
        head.push_str("Connection: close\r\n");
    }
    if !has_accept {
        head.push_str("Accept: */*\r\n");
    }
    if let Some(body) = &req.body {
        if !has_len {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
    }
    head.push_str("\r\n");
    trans
        .write_all(head.as_bytes())
        .and_then(|_| trans.flush())
        .map_err(|e| herr(HttpErrorKind::Connect, format!("send request: {}", e)))?;
    if let Some(body) = &req.body {
        trans
            .write_all(body)
            .and_then(|_| trans.flush())
            .map_err(|e| herr(HttpErrorKind::Connect, format!("send body: {}", e)))?;
    }

    // Read the head byte by byte until the blank line. Poll in short slices
    // and keep the whole wait bounded by the request header timeout.
    let _ = trans.set_timeout(Some(CANCEL_POLL));
    let head_deadline = std::time::Instant::now() + req.header_timeout;
    let mut head_buf = Vec::new();
    let mut one = [0u8; 1];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(herr(HttpErrorKind::Canceled, "request canceled"));
        }
        match trans.read(&mut one) {
            Ok(0) => {
                return Err(herr(
                    HttpErrorKind::Connect,
                    "the server closed the connection before answering",
                ))
            }
            Ok(_) => {
                head_buf.push(one[0]);
                if head_buf.ends_with(b"\r\n\r\n") {
                    break;
                }
                if head_buf.len() > 64 * 1024 {
                    return Err(herr(HttpErrorKind::Protocol, "response head too large"));
                }
            }
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                if std::time::Instant::now() >= head_deadline {
                    return Err(herr(
                        HttpErrorKind::Timeout,
                        "timed out waiting for the response",
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(herr(HttpErrorKind::Io, format!("read head: {}", e))),
        }
    }
    let text = String::from_utf8_lossy(&head_buf).to_string();
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let _ver = parts.next();
    let status = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| herr(HttpErrorKind::Protocol, "bad status line"))?;
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let hdr = |name: &str| -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    let mode = if hdr("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false)
    {
        BodyMode::Chunked(ChunkState::Size)
    } else if let Some(len) = hdr("content-length").and_then(|v| v.parse::<usize>().ok()) {
        BodyMode::Length(len)
    } else {
        BodyMode::Close
    };
    Ok(ClientResponse {
        status,
        headers,
        body: BodyReader {
            trans,
            leftover: Vec::new(),
            mode,
            done: false,
        },
    })
}

/// Read the whole body bounded by the request timeout.
pub fn fetch(
    req: &ClientRequest,
) -> std::result::Result<(u16, Vec<(String, String)>, Vec<u8>), HttpError> {
    let cancel = AtomicBool::new(false);
    fetch_cancel(req, &cancel)
}

/// Like fetch, with a cancel flag that also interrupts the response head wait.
pub fn fetch_cancel(
    req: &ClientRequest,
    cancel: &AtomicBool,
) -> std::result::Result<(u16, Vec<(String, String)>, Vec<u8>), HttpError> {
    let mut resp = send_cancel(req, cancel)?;
    let status = resp.status;
    let headers = resp.headers.clone();
    let body = resp.read_body(req.header_timeout, cancel, 64 << 20)?;
    Ok((status, headers, body))
}

// ---------- Server ----------

#[derive(Debug, Clone)]
pub struct ServerRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl ServerRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn url(&self) -> Url {
        Url {
            scheme: "http".into(),
            host: self
                .header("host")
                .unwrap_or("127.0.0.1")
                .split(':')
                .next()
                .unwrap_or("127.0.0.1")
                .to_string(),
            port: 0,
            path: self.path.clone(),
            query: self.query.clone(),
        }
    }
    pub fn query_param(&self, name: &str) -> Option<String> {
        self.url().query_param(name)
    }
}

/// Handler response sink. A handler writes the head once and then the body;
/// streaming bodies use chunked transfer and flush every write.
pub struct ResponseWriter {
    stream: TcpStream,
    started: bool,
    chunked: bool,
    status: u16,
    head_headers: Vec<(String, String)>,
    pub keep_alive: bool,
}

pub type Handler = Arc<dyn Fn(&ServerRequest, &mut ResponseWriter) + Send + Sync>;

impl ResponseWriter {
    /// Send a complete buffered response.
    pub fn respond(&mut self, status: u16, headers: Vec<(String, String)>, body: &[u8]) {
        let mut out = format!("HTTP/1.1 {} {}\r\n", status, reason(status));
        for (k, v) in headers {
            out.push_str(&format!("{}: {}\r\n", k, v));
        }
        out.push_str(&format!("Content-Length: {}\r\n", body.len()));
        out.push_str(if self.keep_alive {
            "Connection: keep-alive\r\n"
        } else {
            "Connection: close\r\n"
        });
        out.push_str("\r\n");
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(body);
        let _ = self.stream.write_all(&bytes);
        let _ = self.stream.flush();
        self.started = true;
    }

    pub fn json(&mut self, status: u16, body: &str) {
        self.respond(
            status,
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Cache-Control".to_string(), "no-store".to_string()),
            ],
            body.as_bytes(),
        );
    }

    /// Start a chunked response so bytes go out as they are written.
    pub fn start_stream(&mut self, status: u16, headers: Vec<(String, String)>) {
        let mut out = format!("HTTP/1.1 {} {}\r\n", status, reason(status));
        for (k, v) in headers {
            out.push_str(&format!("{}: {}\r\n", k, v));
        }
        out.push_str("Transfer-Encoding: chunked\r\n");
        out.push_str("Connection: keep-alive\r\n");
        out.push_str("\r\n");
        let _ = self.stream.write_all(out.as_bytes());
        let _ = self.stream.flush();
        self.started = true;
        self.chunked = true;
    }

    /// Write one chunk of a streaming body and flush it.
    pub fn write_chunk(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if self.chunked {
            let head = format!("{:x}\r\n", data.len());
            let _ = self.stream.write_all(head.as_bytes());
            let _ = self.stream.write_all(data);
            let _ = self.stream.write_all(b"\r\n");
            let _ = self.stream.flush();
        } else {
            let _ = self.stream.write_all(data);
            let _ = self.stream.flush();
        }
    }

    pub fn finish(&mut self) {
        if self.chunked {
            let _ = self.stream.write_all(b"0\r\n\r\n");
            let _ = self.stream.flush();
        }
    }
}

pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        303 => "See Other",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

#[cfg(unix)]
fn wait_accept(listener: &TcpListener, timeout: Duration) {
    use std::os::unix::io::AsRawFd;
    let mut pfd = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    let _ = unsafe { libc::poll(&mut pfd, 1, ms) };
}

#[cfg(not(unix))]
fn wait_accept(_listener: &TcpListener, _timeout: Duration) {
    std::thread::sleep(Duration::from_millis(1));
}

/// Accept connections on a bound listener until the shutdown flag is set.
pub fn serve(listener: TcpListener, handler: Handler, shutdown: Arc<AtomicBool>) {
    let _ = listener.set_nonblocking(true);
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let h = handler.clone();
                let sd = shutdown.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                    handle_connection(stream, h, sd);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                // Poll the listening socket instead of sleeping so loopback
                // connections are accepted immediately while shutdown is still
                // checked on a short interval.
                wait_accept(&listener, Duration::from_millis(50));
            }
            Err(_) => break,
        }
    }
}

fn handle_connection(stream: TcpStream, handler: Handler, shutdown: Arc<AtomicBool>) {
    let mut reader = stream
        .try_clone()
        .unwrap_or_else(|_| stream.try_clone().unwrap());
    let mut pending: Vec<u8> = Vec::new();
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        // Read the head with any bytes left over from the previous body read.
        if pending.is_empty() {
            let mut tmp = [0u8; 4096];
            match reader.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => pending.extend_from_slice(&tmp[..n]),
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    continue
                }
                Err(_) => break,
            }
        }
        while !pending.windows(4).any(|w| w == b"\r\n\r\n") {
            let mut tmp = [0u8; 4096];
            match reader.read(&mut tmp) {
                Ok(0) => return,
                Ok(n) => pending.extend_from_slice(&tmp[..n]),
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    continue
                }
                Err(_) => return,
            }
        }
        let end = pending.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let head_text = String::from_utf8_lossy(&pending[..end]).to_string();
        pending.drain(..end);
        let mut lines = head_text.split("\r\n");
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("GET").to_string();
        let target = parts.next().unwrap_or("/").to_string();
        let mut headers = Vec::new();
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        let hdr = |name: &str| -> Option<String> {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim().to_string())
        };
        if let Some(expect) = hdr("expect") {
            if expect.eq_ignore_ascii_case("100-continue") {
                let mut s = stream
                    .try_clone()
                    .unwrap_or_else(|_| stream.try_clone().unwrap());
                let _ = s.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
                let _ = s.flush();
            }
        }
        // Body: content-length only (clients send one), chunked tolerated.
        let mut body = Vec::new();
        if let Some(len) = hdr("content-length").and_then(|v| v.parse::<usize>().ok()) {
            while pending.len() < len {
                let mut tmp = [0u8; 8192];
                match reader.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => pending.extend_from_slice(&tmp[..n]),
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::TimedOut =>
                    {
                        continue
                    }
                    Err(_) => break,
                }
            }
            let take = len.min(pending.len());
            body.extend_from_slice(&pending[..take]);
            pending.drain(..take);
        } else if hdr("transfer-encoding")
            .map(|v| v.to_ascii_lowercase().contains("chunked"))
            .unwrap_or(false)
        {
            // Read the whole chunked request body.
            loop {
                while !pending.windows(2).any(|w| w == b"\r\n") {
                    let mut tmp = [0u8; 4096];
                    match reader.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => pending.extend_from_slice(&tmp[..n]),
                        Err(_) => break,
                    }
                }
                let Some(pos) = pending.windows(2).position(|w| w == b"\r\n") else {
                    break;
                };
                let size_text = String::from_utf8_lossy(&pending[..pos]).to_string();
                let hex = size_text.trim().split(';').next().unwrap_or("").to_string();
                let size = usize::from_str_radix(&hex, 16).unwrap_or(0);
                pending.drain(..pos + 2);
                if size == 0 {
                    while pending.len() < 2 {
                        let mut tmp = [0u8; 4096];
                        match reader.read(&mut tmp) {
                            Ok(0) => break,
                            Ok(n) => pending.extend_from_slice(&tmp[..n]),
                            Err(_) => break,
                        }
                    }
                    if pending.len() >= 2 {
                        pending.drain(..2);
                    }
                    break;
                }
                while pending.len() < size + 2 {
                    let mut tmp = [0u8; 4096];
                    match reader.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => pending.extend_from_slice(&tmp[..n]),
                        Err(_) => break,
                    }
                }
                let take = size.min(pending.len());
                body.extend_from_slice(&pending[..take]);
                pending.drain(..take);
                if pending.len() >= 2 {
                    pending.drain(..2);
                }
            }
        }
        let keep = hdr("connection")
            .map(|v| !v.eq_ignore_ascii_case("close"))
            .unwrap_or(true);
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (target.clone(), String::new()),
        };
        let req = ServerRequest {
            method,
            path,
            query,
            headers,
            body,
        };
        let stream_for_write = match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut writer = ResponseWriter {
            stream: stream_for_write,
            started: false,
            chunked: false,
            status: 200,
            head_headers: Vec::new(),
            keep_alive: keep,
        };
        handler(&req, &mut writer);
        if !writer.started {
            writer.respond(204, Vec::new(), b"");
        }
        writer.finish();
        if !keep {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn parses_urls() {
        let u = Url::parse("http://127.0.0.1:7333/api/state?x=1").unwrap();
        assert_eq!(u.host, "127.0.0.1");
        assert_eq!(u.port, 7333);
        assert_eq!(u.path, "/api/state");
        assert_eq!(u.query_param("x").unwrap(), "1");
        let u = Url::parse("https://api.github.com/repos/a/b").unwrap();
        assert_eq!(u.port, 443);
        assert_eq!(u.host_header(), "api.github.com");
    }

    #[test]
    fn loopback_get_and_post() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let sd = Arc::new(AtomicBool::new(false));
        let sd2 = sd.clone();
        let handler: Handler = Arc::new(|req: &ServerRequest, out: &mut ResponseWriter| {
            if req.method == "POST" {
                out.json(
                    200,
                    &format!("{{\"echo\":\"{}\"}}", String::from_utf8_lossy(&req.body)),
                );
            } else {
                out.respond(
                    200,
                    vec![("Content-Type".into(), "text/plain".into())],
                    b"hello",
                );
            }
        });
        let t = std::thread::spawn(move || serve(listener, handler, sd2));
        let base = format!("http://127.0.0.1:{}", port);
        let (status, _, body) = fetch(&ClientRequest::new("GET", &(base.clone() + "/x"))).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"hello");
        let req = ClientRequest::new("POST", &(base.clone() + "/echo")).body(b"abc".to_vec());
        let (status, _, body) = fetch(&req).unwrap();
        assert_eq!(status, 200);
        assert_eq!(String::from_utf8_lossy(&body), "{\"echo\":\"abc\"}");
        sd.store(true, Ordering::Relaxed);
        let _ = t.join();
    }

    #[test]
    fn streams_chunked_sse() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let sd = Arc::new(AtomicBool::new(false));
        let sd2 = sd.clone();
        let handler: Handler = Arc::new(|_req: &ServerRequest, out: &mut ResponseWriter| {
            out.start_stream(
                200,
                vec![("Content-Type".into(), "text/event-stream".into())],
            );
            out.write_chunk(b"data: one\n\n");
            out.write_chunk(b"data: two\n\n");
        });
        let t = std::thread::spawn(move || serve(listener, handler, sd2));
        let url = format!("http://127.0.0.1:{}/api/events", port);
        let mut resp = send(&ClientRequest::new("GET", &url)).unwrap();
        let cancel = AtomicBool::new(false);
        let mut got = Vec::new();
        let mut buf = [0u8; 64];
        loop {
            let n = resp
                .next_chunk(&mut buf, Duration::from_secs(5), &cancel)
                .unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, b"data: one\n\ndata: two\n\n");
        sd.store(true, Ordering::Relaxed);
        let _ = t.join();
    }

    #[test]
    fn cancel_stops_a_silent_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let sd = Arc::new(AtomicBool::new(false));
        let sd2 = sd.clone();
        let handler: Handler = Arc::new(|_req: &ServerRequest, out: &mut ResponseWriter| {
            out.start_stream(
                200,
                vec![("Content-Type".into(), "text/event-stream".into())],
            );
            out.write_chunk(b"data: one\n\n");
            std::thread::sleep(Duration::from_millis(800));
        });
        let t = std::thread::spawn(move || serve(listener, handler, sd2));
        let url = format!("http://127.0.0.1:{}/api/events", port);
        let mut resp = send(&ClientRequest::new("GET", &url)).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c2.store(true, Ordering::Relaxed);
        });
        let mut buf = [0u8; 64];
        assert!(
            resp.next_chunk(&mut buf, Duration::from_secs(5), &cancel)
                .unwrap()
                > 0
        );
        let err = resp
            .next_chunk(&mut buf, Duration::from_secs(5), &cancel)
            .unwrap_err();
        assert_eq!(err.kind, HttpErrorKind::Canceled);
        sd.store(true, Ordering::Relaxed);
        let _ = t.join();
    }

    #[test]
    fn cancel_stops_waiting_for_response_head() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let done = Arc::new(AtomicBool::new(false));
        let done2 = done.clone();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            while !done2.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let url = format!("http://127.0.0.1:{}/slow", port);
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            c2.store(true, Ordering::Relaxed);
        });
        let mut req = ClientRequest::new("GET", &url);
        req.header_timeout = Duration::from_secs(5);
        let started = std::time::Instant::now();
        let err = match send_cancel(&req, &cancel) {
            Ok(_) => panic!("response arrived after cancel"),
            Err(e) => e,
        };
        assert_eq!(err.kind, HttpErrorKind::Canceled);
        assert!(started.elapsed() < Duration::from_secs(1));
        done.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }
}
