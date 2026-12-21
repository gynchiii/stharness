//! A server reached over Streamable HTTP at one address.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::jsonrpc::{self, Message};
use super::transport::Transport;
use super::{McpError, ERR_CLOSED, ERR_SESSION_EXPIRED, MAX_FRAME};
use crate::http::{self, ClientRequest, ClientResponse};

#[derive(Debug, Clone, Default)]
pub struct HttpSpec {
    pub url: String,
    /// Headers go on every request, which is where a static credential lives.
    pub headers: BTreeMap<String, String>,
}

pub struct HttpTransport {
    spec: HttpSpec,
    tx: Mutex<Option<Sender<Message>>>,
    rx: Mutex<Receiver<Message>>,
    cancel: Arc<AtomicBool>,
    session: Mutex<String>,
    version: Mutex<String>,
    closed: AtomicBool,
}

pub fn new_http(spec: &HttpSpec) -> Result<Arc<HttpTransport>, McpError> {
    if spec.url.is_empty() {
        return Err(McpError::other("no address is set"));
    }
    if !spec.url.starts_with("http://") && !spec.url.starts_with("https://") {
        return Err(McpError::other(format!(
            "{} is not an http or https address",
            spec.url
        )));
    }
    let (tx, rx) = channel::<Message>();
    Ok(Arc::new(HttpTransport {
        spec: spec.clone(),
        tx: Mutex::new(Some(tx)),
        rx: Mutex::new(rx),
        cancel: Arc::new(AtomicBool::new(false)),
        session: Mutex::new(String::new()),
        version: Mutex::new(String::new()),
        closed: AtomicBool::new(false),
    }))
}

fn parse_media_type(v: &str) -> String {
    v.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn status_error(
    resp: &mut ClientResponse,
    had_session: bool,
    cancel: &AtomicBool,
) -> Result<(), McpError> {
    let code = resp.status();
    if (200..300).contains(&code) {
        return Ok(());
    }
    if code == 404 && had_session {
        return Err(McpError::session_expired());
    }
    if code == 401 || code == 403 {
        return Err(McpError::other(format!(
            "the server refused the request (HTTP {}): check the headers that carry the credential",
            code
        )));
    }
    let body = resp
        .read_body(Duration::from_secs(5), cancel, 1024)
        .unwrap_or_default();
    let msg = String::from_utf8_lossy(&body).trim().to_string();
    let msg: String = msg.chars().take(512).collect();
    if msg.is_empty() {
        Err(McpError::other(format!(
            "the server answered HTTP {}",
            code
        )))
    } else {
        Err(McpError::other(format!(
            "the server answered HTTP {}: {}",
            code, msg
        )))
    }
}

fn push(cancel: &AtomicBool, tx: &Sender<Message>, ms: Vec<Message>) {
    for m in ms {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if tx.send(m).is_err() {
            return;
        }
    }
}

fn read_sse(resp: &mut ClientResponse, tx: &Sender<Message>, cancel: &AtomicBool) {
    let mut data: Vec<u8> = Vec::new();
    let mut event = String::new();
    let mut has = false;
    let mut pending: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match resp.next_chunk(&mut buf, Duration::from_secs(60), cancel) {
            Ok(0) => break,
            Ok(n) => pending.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
        loop {
            let Some(pos) = pending.iter().position(|b| *b == b'\n') else {
                break;
            };
            let mut line: Vec<u8> = pending.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                if has && (event.is_empty() || event == "message") {
                    push(cancel, tx, jsonrpc::decode_frames(&data));
                }
                data.clear();
                event.clear();
                has = false;
                continue;
            }
            let text = String::from_utf8_lossy(&line).to_string();
            let (field, value) = match text.split_once(':') {
                Some((a, b)) => (a.to_string(), b.strip_prefix(' ').unwrap_or(b).to_string()),
                None => (text.clone(), String::new()),
            };
            match field.as_str() {
                "data" => {
                    if has {
                        data.push(b'\n');
                    }
                    data.extend_from_slice(value.as_bytes());
                    has = true;
                }
                "event" => {
                    event = value;
                }
                _ => {}
            }
        }
    }
    if has && (event.is_empty() || event == "message") {
        push(cancel, tx, jsonrpc::decode_frames(&data));
    }
}

fn read_json(resp: &mut ClientResponse, tx: &Sender<Message>, cancel: &AtomicBool) {
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match resp.next_chunk(&mut buf, Duration::from_secs(60), cancel) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > MAX_FRAME {
                    return;
                }
            }
            Err(_) => return,
        }
    }
    push(cancel, tx, jsonrpc::decode_frames(&raw));
}

impl Transport for HttpTransport {
    fn send(&self, frame: &[u8]) -> Result<(), McpError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(McpError {
                kind: super::ErrorKind::Closed,
                message: ERR_CLOSED.to_string(),
            });
        }
        let session = self.session.lock().unwrap().clone();
        let version = self.version.lock().unwrap().clone();
        let mut req = ClientRequest::new("POST", &self.spec.url);
        for (k, v) in &self.spec.headers {
            req = req.header(k, v);
        }
        if !session.is_empty() {
            req = req.header("Mcp-Session-Id", &session);
        }
        if !version.is_empty() {
            req = req.header("MCP-Protocol-Version", &version);
        }
        req = req
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(frame.to_vec());
        let mut resp = http::send(&req)
            .map_err(|e| McpError::other(format!("reach {}: {}", self.spec.url, e.message)))?;
        if let Some(sid) = resp.header("Mcp-Session-Id") {
            let sid = sid.trim().to_string();
            if !sid.is_empty() {
                let mut g = self.session.lock().unwrap();
                if g.is_empty() {
                    *g = sid;
                }
            }
        }
        let had_session = !session.is_empty();
        status_error(&mut resp, had_session, &self.cancel)?;
        let code = resp.status();
        if code == 202 || code == 204 {
            let _ = resp.read_body(Duration::from_secs(5), &self.cancel, 4096);
            return Ok(());
        }
        let ct = parse_media_type(resp.header("Content-Type").unwrap_or(""));
        let tx = match self.tx.lock().unwrap().clone() {
            Some(t) => t,
            None => return Ok(()),
        };
        let cancel = self.cancel.clone();
        std::thread::spawn(move || {
            if ct == "text/event-stream" {
                read_sse(&mut resp, &tx, &cancel);
            } else {
                read_json(&mut resp, &tx, &cancel);
            }
        });
        Ok(())
    }

    fn recv(&self) -> Option<Message> {
        let g = self.rx.lock().unwrap();
        g.recv().ok()
    }

    fn err(&self) -> Option<McpError> {
        if self.closed.load(Ordering::SeqCst) {
            Some(McpError {
                kind: super::ErrorKind::Closed,
                message: ERR_CLOSED.to_string(),
            })
        } else {
            None
        }
    }

    fn close(&self) -> Result<(), McpError> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let session = self.session.lock().unwrap().clone();
        let version = self.version.lock().unwrap().clone();
        if !session.is_empty() {
            let mut req = ClientRequest::new("DELETE", &self.spec.url);
            req.header_timeout = Duration::from_secs(2);
            for (k, v) in &self.spec.headers {
                req = req.header(k, v);
            }
            req = req.header("Mcp-Session-Id", &session);
            if !version.is_empty() {
                req = req.header("MCP-Protocol-Version", &version);
            }
            if let Ok(mut resp) = http::send(&req) {
                let _ = resp.read_body(Duration::from_secs(2), &self.cancel, 4096);
            }
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.tx.lock().unwrap().take();
        Ok(())
    }

    fn set_version(&self, v: &str) {
        *self.version.lock().unwrap() = v.to_string();
    }
}

#[allow(dead_code)]
fn _w(mut w: impl Write) {
    let _ = w.flush();
}

#[allow(dead_code)]
fn _expired() -> &'static str {
    ERR_SESSION_EXPIRED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;
    use crate::mcp::client::{self, Options};
    use crate::mcp::server::Spec;

    #[test]
    fn lists_and_calls_over_streamable_http() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handler: crate::http::Handler = Arc::new(
            |req: &crate::http::ServerRequest, out: &mut crate::http::ResponseWriter| {
                if req.method == "DELETE" {
                    out.respond(204, vec![], b"");
                    return;
                }
                let v =
                    json::parse(&String::from_utf8_lossy(&req.body)).unwrap_or(json::Value::Null);
                let id = v.get("id").cloned().unwrap_or(json::Value::Null);
                let method = v.str_or("method", "");
                let result = match method.as_str() {
                    "initialize" => json::obj(vec![
                        ("protocolVersion", json::s("2025-06-18")),
                        (
                            "serverInfo",
                            json::obj(vec![
                                ("name", json::s("fake-http")),
                                ("version", json::s("1")),
                            ]),
                        ),
                    ]),
                    "tools/list" => json::obj(vec![(
                        "tools",
                        json::Value::Arr(vec![json::obj(vec![
                            ("name", json::s("echo")),
                            ("description", json::s("Echo")),
                            ("inputSchema", json::obj(vec![("type", json::s("object"))])),
                        ])]),
                    )]),
                    "tools/call" => {
                        let args = v
                            .get("params")
                            .and_then(|p| p.get("arguments"))
                            .cloned()
                            .unwrap_or(json::Value::Null);
                        let text = format!("echo:{}", args.str_or("text", ""));
                        json::obj(vec![(
                            "content",
                            json::Value::Arr(vec![json::obj(vec![
                                ("type", json::s("text")),
                                ("text", json::s(text)),
                            ])]),
                        )])
                    }
                    _ => json::obj(vec![]),
                };
                let body = json::write_compact(&json::obj(vec![
                    ("jsonrpc", json::s("2.0")),
                    ("id", id),
                    ("result", result),
                ]));
                let mut headers =
                    vec![("Content-Type".to_string(), "application/json".to_string())];
                if method == "initialize" {
                    headers.push(("Mcp-Session-Id".to_string(), "sid-1".to_string()));
                }
                out.respond(200, headers, body.as_bytes());
            },
        );
        let shutdown = Arc::new(AtomicBool::new(false));
        let sd = shutdown.clone();
        std::thread::spawn(move || crate::http::serve(listener, handler, sd));
        let spec = Spec::HTTP(HttpSpec {
            url: format!("http://127.0.0.1:{}/mcp", addr.port()),
            headers: BTreeMap::new(),
        });
        let opts = Options {
            version: "test".into(),
            on_notify: None,
        };
        let c = client::start(&spec, &opts, Duration::from_secs(5)).unwrap();
        assert_eq!(c.info().name, "fake-http");
        let (tools, notes) = c.list_tools(Duration::from_secs(5)).unwrap();
        assert_eq!(tools.len(), 1);
        assert!(notes.is_empty());
        let res = c
            .call_tool(
                "echo",
                &json::obj(vec![("text", json::s("hi"))]),
                Duration::from_secs(5),
            )
            .unwrap();
        assert!(!res.is_error);
        assert_eq!(res.content[0].text, "echo:hi");
        let _ = c.close();
        shutdown.store(true, Ordering::Relaxed);
    }
}
