//! One live connection to one MCP server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::http::new_http;
use super::jsonrpc::{Message, RpcError, CODE_METHOD_NOT_FOUND};
use super::server::Spec;
use super::stdio::start_stdio;
use super::transport::{Flag, Transport};
use super::{McpError, ERR_CLOSED, LATEST_VERSION, MAX_PAGES, MAX_TOOLS, SUPPORTED_VERSIONS};
use crate::json::{self, obj, s, Value};

pub type NotifyFn = Arc<dyn Fn(&str, Option<&Value>) + Send + Sync>;

#[derive(Clone)]
pub struct Options {
    pub version: String,
    pub on_notify: Option<NotifyFn>,
}

#[derive(Debug, Clone, Default)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub protocol: String,
    pub instructions: String,
}

#[derive(Debug, Clone)]
pub struct Tool {
    pub name: String,
    pub title: String,
    pub description: String,
    pub input_schema: Value,
}

impl Tool {
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![("name", s(&self.name))];
        if !self.title.is_empty() {
            f.push(("title", s(&self.title)));
        }
        if !self.description.is_empty() {
            f.push(("description", s(&self.description)));
        }
        f.push(("inputSchema", self.input_schema.clone()));
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ResourceContents {
    pub uri: String,
    pub mime_type: String,
    pub text: String,
    pub blob: String,
}

impl ResourceContents {
    pub fn from_json(v: &Value) -> ResourceContents {
        ResourceContents {
            uri: v.str_or("uri", ""),
            mime_type: v.str_or("mimeType", ""),
            text: v.str_or("text", ""),
            blob: v.str_or("blob", ""),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Content {
    pub kind: String,
    pub text: String,
    pub data: String,
    pub mime_type: String,
    pub uri: String,
    pub name: String,
    pub resource: Option<ResourceContents>,
}

impl Content {
    pub fn from_json(v: &Value) -> Option<Content> {
        let kind = v.opt_str("type")?;
        if kind.is_empty() {
            return None;
        }
        Some(Content {
            kind,
            text: v.str_or("text", ""),
            data: v.str_or("data", ""),
            mime_type: v.str_or("mimeType", ""),
            uri: v.str_or("uri", ""),
            name: v.str_or("name", ""),
            resource: v
                .get("resource")
                .filter(|r| r.as_obj().is_some())
                .map(ResourceContents::from_json),
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct CallResult {
    pub content: Vec<Content>,
    pub structured: Option<Value>,
    pub is_error: bool,
}

pub struct Client {
    transport: Arc<dyn Transport>,
    notify: Option<NotifyFn>,
    next: AtomicI64,
    done: Arc<Flag>,
    pending: Mutex<HashMap<i64, Sender<Message>>>,
    info: Mutex<ServerInfo>,
}

pub fn start(spec: &Spec, o: &Options, timeout: Duration) -> Result<Arc<Client>, McpError> {
    let transport: Arc<dyn Transport> = match spec {
        Spec::Stdio(sp) => start_stdio(sp)?,
        Spec::HTTP(hp) => new_http(hp)?,
        Spec::None => return Err(McpError::other("no transport is set")),
    };
    let client = Arc::new(Client {
        transport,
        notify: o.on_notify.clone(),
        next: AtomicI64::new(0),
        done: Arc::new(Flag::new()),
        pending: Mutex::new(HashMap::new()),
        info: Mutex::new(ServerInfo::default()),
    });
    let c2 = client.clone();
    std::thread::spawn(move || run_loop(c2));
    if let Err(e) = initialize(&client, &o.version, timeout) {
        let _ = client.close();
        return Err(e);
    }
    Ok(client)
}

fn run_loop(c: Arc<Client>) {
    while let Some(m) = c.transport.recv() {
        if m.is_response() {
            let Some(id) = m.int_id() else {
                continue;
            };
            let tx = c.pending.lock().unwrap().remove(&id);
            if let Some(t) = tx {
                let _ = t.send(m);
            }
        } else if m.is_request() {
            let c2 = c.clone();
            let req = m.clone();
            std::thread::spawn(move || answer(&c2, req));
        } else if let Some(notify) = &c.notify {
            notify(&m.method, m.params.as_ref());
        }
    }
    c.pending.lock().unwrap().clear();
    c.done.set();
}

fn answer(c: &Client, m: Message) {
    let reply = if m.method == "ping" {
        Message {
            jsonrpc: "2.0".into(),
            id: m.id.clone(),
            method: String::new(),
            params: None,
            result: Some(obj(vec![])),
            error: None,
        }
    } else {
        Message {
            jsonrpc: "2.0".into(),
            id: m.id.clone(),
            method: String::new(),
            params: None,
            result: None,
            error: Some(RpcError {
                code: CODE_METHOD_NOT_FOUND,
                message: format!("method not found: {}", m.method),
                data: None,
            }),
        }
    };
    let _ = c.send_frame(&reply);
}

fn initialize(c: &Client, version: &str, timeout: Duration) -> Result<(), McpError> {
    let version = if version.is_empty() { "dev" } else { version };
    let params = obj(vec![
        ("protocolVersion", s(LATEST_VERSION)),
        ("capabilities", obj(vec![])),
        (
            "clientInfo",
            obj(vec![
                ("name", s("stharness")),
                ("title", s("Stharness")),
                ("version", s(version)),
            ]),
        ),
    ]);
    let res = c
        .call("initialize", params, timeout)
        .map_err(|e| prepend("initialize", e))?;
    let Some(res) = res else {
        return Err(McpError::other(
            "initialize: the server's answer is not valid",
        ));
    };
    let Some(pv) = res.opt_str("protocolVersion") else {
        return Err(McpError::other(
            "initialize: the server named no protocol version",
        ));
    };
    if !SUPPORTED_VERSIONS.iter().any(|v| *v == pv) {
        return Err(McpError::other(format!(
            "initialize: the server speaks protocol {} and the harness speaks {}",
            pv, LATEST_VERSION
        )));
    }
    {
        let mut info = c.info.lock().unwrap();
        info.protocol = pv.clone();
        if let Some(si) = res.get("serverInfo") {
            info.name = si.str_or("name", "");
            info.version = si.str_or("version", "");
        }
        info.instructions = res.str_or("instructions", "");
    }
    c.transport.set_version(&pv);
    let note = Message {
        jsonrpc: "2.0".into(),
        id: None,
        method: "notifications/initialized".into(),
        params: None,
        result: None,
        error: None,
    };
    c.send_frame(&note).map_err(|e| prepend("initialize", e))
}

fn prepend(prefix: &str, e: McpError) -> McpError {
    // A closed error keeps its kind so callers still see a stopped server.
    let message = format!("{}: {}", prefix, e.message);
    if e.kind == super::ErrorKind::Other {
        McpError::other(message)
    } else {
        McpError {
            kind: e.kind,
            message,
        }
    }
}

impl Client {
    fn send_frame(&self, m: &Message) -> Result<(), McpError> {
        let frame = json::write_compact(&m.to_json());
        self.transport.send(frame.as_bytes())
    }

    fn send_frame_timeout(&self, m: &Message, _timeout: Duration) -> Result<(), McpError> {
        self.send_frame(m)
    }

    fn closed_err(&self) -> McpError {
        if let Some(e) = self.transport.err() {
            return e;
        }
        McpError {
            kind: super::ErrorKind::Closed,
            message: ERR_CLOSED.to_string(),
        }
    }

    /// Sends a request and waits for its answer. When the timeout passes first
    /// the server is told the request is cancelled, and the call returns at once.
    pub fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Option<Value>, McpError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = channel::<Message>();
        self.pending.lock().unwrap().insert(id, tx);
        let msg = Message {
            jsonrpc: "2.0".into(),
            id: Some(Value::Int(id)),
            method: method.to_string(),
            params: Some(params),
            result: None,
            error: None,
        };
        if let Err(e) = self.send_frame(&msg) {
            self.pending.lock().unwrap().remove(&id);
            if e.kind == super::ErrorKind::SessionExpired {
                return Err(McpError {
                    kind: super::ErrorKind::Closed,
                    message: format!("{}: {}", ERR_CLOSED, e.message),
                });
            }
            return Err(e);
        }
        let deadline = Instant::now() + timeout;
        loop {
            if self.done.is_set() {
                self.pending.lock().unwrap().remove(&id);
                return Err(self.closed_err());
            }
            let now = Instant::now();
            if now >= deadline {
                self.pending.lock().unwrap().remove(&id);
                let c2_msg = msg.clone();
                std::thread::spawn(move || {
                    let _ = c2_msg;
                });
                self.cancel_request(id, true);
                return Err(McpError::timeout("context deadline exceeded"));
            }
            let wait = (deadline - now).min(Duration::from_millis(25));
            match rx.recv_timeout(wait) {
                Ok(m) => {
                    self.pending.lock().unwrap().remove(&id);
                    if let Some(e) = m.error {
                        return Err(McpError::other(e.message()));
                    }
                    return Ok(m.result);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.pending.lock().unwrap().remove(&id);
                    return Err(self.closed_err());
                }
            }
        }
    }

    fn cancel_request(&self, id: i64, timed_out: bool) {
        let reason = if timed_out { "timed out" } else { "cancelled" };
        let params = obj(vec![("requestId", Value::Int(id)), ("reason", s(reason))]);
        let note = Message {
            jsonrpc: "2.0".into(),
            id: None,
            method: "notifications/cancelled".into(),
            params: Some(params),
            result: None,
            error: None,
        };
        let _ = self.send_frame_timeout(&note, Duration::from_secs(2));
    }

    pub fn is_done(&self) -> bool {
        self.done.is_set()
    }

    pub fn wait_done(&self, timeout: Option<Duration>) -> bool {
        self.done.wait(timeout)
    }

    /// Why the connection ended, None while it is open.
    pub fn err(&self) -> Option<McpError> {
        if self.done.is_set() {
            Some(self.closed_err())
        } else {
            None
        }
    }

    pub fn info(&self) -> ServerInfo {
        self.info.lock().unwrap().clone()
    }

    /// Ends the connection and waits for the read loop to finish.
    pub fn close(&self) -> Result<(), McpError> {
        let r = self.transport.close();
        self.done.wait(Some(Duration::from_secs(5)));
        r
    }

    /// Checks that the server still answers.
    pub fn ping(&self, timeout: Duration) -> Result<(), McpError> {
        self.call("ping", obj(vec![]), timeout).map(|_| ())
    }

    /// Reads every page of the server's tools. A malformed entry is dropped
    /// and named in the notes rather than failing the list.
    pub fn list_tools(&self, timeout: Duration) -> Result<(Vec<Tool>, Vec<String>), McpError> {
        let mut tools: Vec<Tool> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut cursor = String::new();
        for _page in 0..MAX_PAGES {
            let mut params: Vec<(&str, Value)> = Vec::new();
            if !cursor.is_empty() {
                params.push(("cursor", s(&cursor)));
            }
            let res = self
                .call("tools/list", obj(params), timeout)
                .map_err(|e| McpError::other(format!("list tools: {}", e.message)))?;
            let res = res.unwrap_or(Value::Null);
            let raw_tools = res.get("tools").and_then(|t| t.as_arr()).unwrap_or(&[]);
            for raw in raw_tools {
                match decode_tool(raw) {
                    Ok(t) => {
                        if seen.iter().any(|n| *n == t.name) {
                            notes.push(format!(
                                "tool {:?} was listed twice; the second was dropped",
                                t.name
                            ));
                            continue;
                        }
                        if tools.len() == MAX_TOOLS {
                            notes.push(format!(
                                "the server lists more than {} tools; the rest were dropped",
                                MAX_TOOLS
                            ));
                            return Ok((tools, notes));
                        }
                        seen.push(t.name.clone());
                        tools.push(t);
                    }
                    Err(note) => notes.push(note),
                }
            }
            let next = res.opt_str("nextCursor").unwrap_or_default();
            if next.is_empty() || next == cursor {
                return Ok((tools, notes));
            }
            cursor = next;
        }
        notes.push(format!(
            "the tool list ran past {} pages; the rest were dropped",
            MAX_PAGES
        ));
        Ok((tools, notes))
    }

    /// Runs one tool. args must be a JSON object; null or absent is none.
    pub fn call_tool(
        &self,
        name: &str,
        args: &Value,
        timeout: Duration,
    ) -> Result<CallResult, McpError> {
        let args = match args {
            Value::Null => obj(vec![]),
            Value::Obj(_) => args.clone(),
            _ => return Err(McpError::other("the arguments are not a JSON object")),
        };
        let params = obj(vec![("name", s(name)), ("arguments", args)]);
        let res = self
            .call("tools/call", params, timeout)?
            .unwrap_or(Value::Null);
        let mut out = CallResult {
            content: Vec::new(),
            structured: None,
            is_error: res.opt_bool("isError").unwrap_or(false),
        };
        if let Some(st) = res
            .get("structuredContent")
            .filter(|v| !matches!(v, Value::Null))
        {
            out.structured = Some(st.clone());
        }
        if let Some(items) = res.get("content").and_then(|v| v.as_arr()) {
            for raw in items {
                if let Some(b) = Content::from_json(raw) {
                    out.content.push(b);
                }
            }
        }
        Ok(out)
    }
}

pub fn empty_schema() -> Value {
    obj(vec![("type", s("object")), ("properties", obj(vec![]))])
}

pub fn decode_tool(raw: &Value) -> Result<Tool, String> {
    if raw.as_obj().is_none() {
        return Err("a tool entry is not valid JSON and was dropped".into());
    }
    let Some(name) = raw.opt_str("name") else {
        return Err("a tool with no name was dropped".into());
    };
    if name.is_empty() {
        return Err("a tool with no name was dropped".into());
    }
    let schema = match raw.get("inputSchema") {
        None | Some(Value::Null) => empty_schema(),
        Some(v @ Value::Obj(_)) => v.clone(),
        Some(_) => {
            return Err(format!(
                "tool {:?} has an input schema that is not an object and was dropped",
                name
            ))
        }
    };
    Ok(Tool {
        name,
        title: raw.str_or("title", ""),
        description: raw.str_or("description", ""),
        input_schema: schema,
    })
}
