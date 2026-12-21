//! The types a turn is made of, the error taxonomy and the client pool.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::http;
use crate::json::{self, obj, s, Value};

pub const EFFORT_AUTO: &str = "auto";
pub const EFFORT_OFF: &str = "off";
pub const EFFORT_LOW: &str = "low";
pub const EFFORT_MEDIUM: &str = "medium";
pub const EFFORT_HIGH: &str = "high";
pub const EFFORT_XHIGH: &str = "xhigh";
pub const EFFORT_NAMES: &str = "auto, off, low, medium, high or xhigh";

pub fn valid_effort(s: &str) -> bool {
    matches!(
        s,
        EFFORT_AUTO | EFFORT_OFF | EFFORT_LOW | EFFORT_MEDIUM | EFFORT_HIGH | EFFORT_XHIGH
    )
}

pub const MODE_UNKNOWN: &str = "unknown";
pub const MODE_ROUTER: &str = "router";
pub const MODE_SINGLE: &str = "single";
pub const MODE_LIST: &str = "list";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: String,
}

impl ToolCall {
    pub fn to_json(&self) -> Value {
        obj(vec![
            ("id", s(&self.id)),
            ("type", s("function")),
            (
                "function",
                obj(vec![("name", s(&self.name)), ("arguments", s(&self.args))]),
            ),
        ])
    }

    pub fn from_json(v: &Value) -> ToolCall {
        let id = v.str_or("id", "");
        let (name, args) = match v.get("function") {
            Some(f) => (
                f.str_or("name", ""),
                match f.get("arguments") {
                    Some(Value::Str(a)) => a.clone(),
                    Some(other) => json::write_compact(other),
                    None => String::new(),
                },
            ),
            None => (String::new(), String::new()),
        };
        ToolCall { id, name, args }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageUrl {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileData {
    pub filename: String,
    pub file_data: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub kind: String,
    pub text: String,
    pub image_url: Option<ImageUrl>,
    pub file: Option<FileData>,
    pub video_url: Option<ImageUrl>,
}

impl Part {
    pub fn text(text: &str) -> Part {
        Part {
            kind: "text".into(),
            text: text.to_string(),
            image_url: None,
            file: None,
            video_url: None,
        }
    }
    pub fn image(mime: &str, data: &[u8]) -> Part {
        Part {
            kind: "image_url".into(),
            text: String::new(),
            image_url: Some(ImageUrl {
                url: data_uri(mime, data),
            }),
            file: None,
            video_url: None,
        }
    }
    pub fn document(name: &str, mime: &str, data: &[u8]) -> Part {
        Part {
            kind: "file".into(),
            text: String::new(),
            image_url: None,
            file: Some(FileData {
                filename: name.to_string(),
                file_data: data_uri(mime, data),
            }),
            video_url: None,
        }
    }
    pub fn video(mime: &str, data: &[u8]) -> Part {
        Part {
            kind: "video_url".into(),
            text: String::new(),
            image_url: None,
            file: None,
            video_url: Some(ImageUrl {
                url: data_uri(mime, data),
            }),
        }
    }
    pub fn to_json(&self) -> Value {
        let mut fields = vec![("type", s(&self.kind))];
        if !self.text.is_empty() {
            fields.push(("text", s(&self.text)));
        }
        if let Some(u) = &self.image_url {
            fields.push(("image_url", obj(vec![("url", s(&u.url))])));
        }
        if let Some(f) = &self.file {
            fields.push((
                "file",
                obj(vec![
                    ("filename", s(&f.filename)),
                    ("file_data", s(&f.file_data)),
                ]),
            ));
        }
        if let Some(u) = &self.video_url {
            fields.push(("video_url", obj(vec![("url", s(&u.url))])));
        }
        obj(fields)
    }
}

fn data_uri(mime: &str, data: &[u8]) -> String {
    format!("data:{};base64,{}", mime, crate::base64::encode(data))
}

#[derive(Debug, Clone, Default)]
pub struct Message {
    pub role: String,
    pub content: String,
    pub parts: Vec<Part>,
    pub reasoning_content: String,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: String,
    pub name: String,
}

impl Message {
    pub fn text(role: &str, content: &str) -> Message {
        Message {
            role: role.to_string(),
            content: content.to_string(),
            ..Default::default()
        }
    }
    pub fn assistant(content: &str, reasoning: &str, calls: Vec<ToolCall>) -> Message {
        Message {
            role: "assistant".into(),
            content: content.to_string(),
            reasoning_content: reasoning.to_string(),
            tool_calls: calls,
            ..Default::default()
        }
    }
    pub fn tool(call_id: &str, content: &str) -> Message {
        Message {
            role: "tool".into(),
            content: content.to_string(),
            tool_call_id: call_id.to_string(),
            ..Default::default()
        }
    }

    /// Write the wire object; content is a string, or the array of parts.
    pub fn to_json(&self) -> Value {
        let mut fields = vec![("role", s(&self.role))];
        if !self.parts.is_empty() {
            fields.push((
                "content",
                Value::Arr(self.parts.iter().map(|p| p.to_json()).collect()),
            ));
        } else if !self.content.is_empty() {
            fields.push(("content", s(&self.content)));
        }
        if !self.reasoning_content.is_empty() {
            fields.push(("reasoning_content", s(&self.reasoning_content)));
        }
        if !self.tool_calls.is_empty() {
            fields.push((
                "tool_calls",
                Value::Arr(self.tool_calls.iter().map(|c| c.to_json()).collect()),
            ));
        }
        if !self.tool_call_id.is_empty() {
            fields.push(("tool_call_id", s(&self.tool_call_id)));
        }
        if !self.name.is_empty() {
            fields.push(("name", s(&self.name)));
        }
        obj(fields)
    }
}

#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

impl ToolDef {
    pub fn to_json(&self) -> Value {
        obj(vec![
            ("type", s("function")),
            (
                "function",
                obj(vec![
                    ("name", s(&self.name)),
                    ("description", s(&self.description)),
                    ("parameters", self.parameters.clone()),
                ]),
            ),
        ])
    }
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub effort: String,
    pub preserve_reasoning: bool,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub seed: Option<i64>,
    pub top_k: Option<i64>,
    pub repeat_penalty: Option<f64>,
    pub caps: Caps,
    pub max_tokens: i64,
    pub session: String,
    pub request_id: String,
}

impl Default for ChatRequest {
    fn default() -> Self {
        ChatRequest {
            model: String::new(),
            messages: Vec::new(),
            tools: Vec::new(),
            effort: EFFORT_AUTO.into(),
            preserve_reasoning: false,
            temperature: None,
            top_p: None,
            seed: None,
            top_k: None,
            repeat_penalty: None,
            caps: Caps::default(),
            max_tokens: 0,
            session: String::new(),
            request_id: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapturedUsage {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub cached_tokens: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timings {
    pub prompt_n: i64,
    pub prompt_per_second: f64,
    pub predicted_n: i64,
    pub predicted_per_second: f64,
    pub cache_n: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Caps {
    pub known: bool,
    pub tool_calls: bool,
    pub parallel_tool_calls: bool,
    pub reasoning_effort: bool,
    pub system_role: bool,
    pub preserve_reasoning: bool,
}

impl Caps {
    pub fn known_default() -> Caps {
        Caps {
            known: true,
            tool_calls: true,
            parallel_tool_calls: true,
            reasoning_effort: false,
            system_role: true,
            preserve_reasoning: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Features {
    pub answer_now: bool,
    pub documents: bool,
    pub video: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Props {
    pub model: String,
    pub n_ctx: i64,
    pub total_slots: i64,
    pub build: String,
    pub sleeping: bool,
    pub caps: Caps,
    pub features: Features,
}

impl Props {
    pub fn ready(&self, source: &str) -> Ready {
        let mut r = Ready {
            n_ctx: 0,
            source: String::new(),
            caps: self.caps.clone(),
            features: self.features.clone(),
        };
        if self.n_ctx > 0 {
            r.n_ctx = self.n_ctx;
            r.source = source.to_string();
        }
        r
    }
}

#[derive(Debug, Clone, Default)]
pub struct Ready {
    pub n_ctx: i64,
    pub source: String,
    pub caps: Caps,
    pub features: Features,
}

#[derive(Debug, Clone, Default)]
pub struct Info {
    pub mode: String,
    pub model: String,
    pub n_ctx: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Model {
    pub id: String,
    pub status: String,
    pub failed: bool,
    pub exit_code: i32,
    pub modalities: Vec<String>,
    pub ctx_hint: i64,
    pub ctx_source: String,
    pub efforts: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Content,
    Reasoning,
    ToolCall,
    Finish,
    Usage,
    Timings,
}

#[derive(Debug, Clone, Default)]
pub struct Event {
    pub kind: Option<EventKind>,
    pub text: String,
    pub index: usize,
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub finish_reason: String,
    pub usage: Option<CapturedUsage>,
    pub timings: Option<Timings>,
}

impl Event {
    pub fn content(text: &str) -> Event {
        Event {
            kind: Some(EventKind::Content),
            text: text.to_string(),
            ..Default::default()
        }
    }
    pub fn reasoning(text: &str) -> Event {
        Event {
            kind: Some(EventKind::Reasoning),
            text: text.to_string(),
            ..Default::default()
        }
    }
    pub fn finish(reason: &str) -> Event {
        Event {
            kind: Some(EventKind::Finish),
            finish_reason: reason.to_string(),
            ..Default::default()
        }
    }
    pub fn usage(u: CapturedUsage) -> Event {
        Event {
            kind: Some(EventKind::Usage),
            usage: Some(u),
            ..Default::default()
        }
    }
    pub fn carries_output(&self) -> bool {
        matches!(
            self.kind,
            Some(EventKind::Content) | Some(EventKind::Reasoning) | Some(EventKind::ToolCall)
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct ResultData {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: String,
    pub usage: Option<CapturedUsage>,
    pub timings: Option<Timings>,
    pub chunks: usize,
    pub dropped: usize,
}

pub const FINISH_STOP: &str = "stop";
pub const FINISH_LENGTH: &str = "length";
pub const FINISH_TOOL_CALLS: &str = "tool_calls";

pub fn cut_off(reason: &str) -> bool {
    reason == FINISH_LENGTH
}

pub fn unparsed_tool_call(text: &str) -> bool {
    [
        "<tool_call>",
        "<function=",
        "[TOOL_CALLS]",
        "<|python_tag|>",
    ]
    .iter()
    .any(|m| text.contains(m))
}

// ---------- errors ----------

pub const KIND_UNREACHABLE: &str = "unreachable";
pub const KIND_AUTH: &str = "auth";
pub const KIND_NOT_FOUND: &str = "not_found";
pub const KIND_BAD_REQUEST: &str = "bad_request";
pub const KIND_MODEL_LOADING: &str = "model_loading";
pub const KIND_UPSTREAM: &str = "upstream";
pub const KIND_MALFORMED: &str = "malformed";
pub const KIND_CANCELED: &str = "canceled";
pub const KIND_STALLED: &str = "stalled";
pub const KIND_OVERFLOW: &str = "context_overflow";
pub const KIND_BUSY: &str = "busy";

#[derive(Debug, Clone)]
pub struct ApiError {
    pub kind: String,
    pub status: u16,
    pub message: String,
    pub body: String,
    pub op: String,
    pub retry_after: Duration,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ApiError {}

pub fn server_message(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(v) = json::parse(trimmed) {
        if let Some(err) = v.get("error") {
            if let Some(m) = err.opt_str("message") {
                return m;
            }
        }
        if let Some(m) = v.opt_str("message") {
            return m;
        }
    }
    if trimmed.chars().count() > 300 {
        return trimmed.chars().take(300).collect();
    }
    trimmed.to_string()
}

fn fallback(s: &str, d: &str) -> String {
    if s.trim().is_empty() {
        d.to_string()
    } else {
        s.to_string()
    }
}

/// Classify a transport error or non-2xx response into a readable error.
pub fn classify(
    op: &str,
    base_url: &str,
    model: &str,
    status: u16,
    body: &str,
    transport: Option<&http::HttpError>,
) -> ApiError {
    let mut e = ApiError {
        kind: String::new(),
        status,
        message: String::new(),
        body: body.to_string(),
        op: op.to_string(),
        retry_after: Duration::ZERO,
    };
    let msg = server_message(body);
    let low = msg.to_lowercase();
    let te = transport;
    match te {
        Some(t) if t.kind == http::HttpErrorKind::Canceled => {
            e.kind = KIND_CANCELED.into();
            e.message = "The request was cancelled".into();
        }
        Some(t) if t.kind == http::HttpErrorKind::Timeout => {
            e.kind = KIND_UNREACHABLE.into();
            e.message = format!("Reach {}: {}", base_url, t.message);
        }
        Some(t) if t.kind == http::HttpErrorKind::Connect => {
            e.kind = KIND_UNREACHABLE.into();
            e.message = format!(
                "Reach {}: the model server is not answering, check it is running and that the address is right",
                base_url
            );
            let _ = t;
        }
        _ if status == 401 || status == 403 => {
            e.kind = KIND_AUTH.into();
            e.message = format!(
                "Authenticate with {}: the key was rejected, check the API key for this address",
                base_url
            );
        }
        _ if status == 404
            || (status == 400 && low.contains("model") && low.contains("not found")) =>
        {
            e.kind = KIND_NOT_FOUND.into();
            e.message = format!(
                "Model \"{}\" is not on {}: pick another from the model list",
                model, base_url
            );
        }
        _ if status == 429 => {
            e.kind = KIND_BUSY.into();
            e.message = format!(
                "The model server is limiting requests: send the message again in a moment ({})",
                fallback(&msg, "rate limited")
            );
        }
        _ if status == 529 => {
            e.kind = KIND_BUSY.into();
            e.message = format!(
                "The model server is overloaded: send the message again in a moment ({})",
                fallback(&msg, "overloaded")
            );
        }
        _ if status == 503 && low.contains("loading") => {
            e.kind = KIND_MODEL_LOADING.into();
            e.message = format!(
                "Model \"{}\" is loading: send the message again in a moment",
                model
            );
        }
        _ if (400..500).contains(&status) => {
            e.kind = KIND_BAD_REQUEST.into();
            e.message = format!(
                "The model server refused the request: {}",
                fallback(&msg, "no reason given")
            );
        }
        _ if status >= 500 => {
            e.kind = KIND_UPSTREAM.into();
            e.message = format!(
                "The model server failed: {}",
                fallback(&msg, &format!("status {}", status))
            );
        }
        _ => {
            e.kind = KIND_UPSTREAM.into();
            e.message = format!(
                "The model server failed: {}",
                fallback(&msg, &format!("status {}", status))
            );
        }
    }
    e
}

/// Turn a bad request into an overflow when the backend's match recognises it.
pub fn mark_overflow(err: ApiError, matcher: impl Fn(&str) -> bool) -> ApiError {
    let mut e = err;
    if e.kind == KIND_BAD_REQUEST && matcher(&e.body) {
        e.kind = KIND_OVERFLOW.into();
        e.message =
            "The conversation is longer than the model's context window: compact it or start a new session"
                .into();
    }
    e
}

pub fn early_close_error(op: &str) -> ApiError {
    ApiError {
        kind: KIND_UPSTREAM.into(),
        status: 0,
        message: "The model server closed the stream early: send the message again".into(),
        body: String::new(),
        op: op.into(),
        retry_after: Duration::ZERO,
    }
}

pub fn stalled_error(op: &str, waited: Duration) -> ApiError {
    ApiError {
        kind: KIND_STALLED.into(),
        status: 0,
        message: format!(
            "The model server stopped sending for {} seconds: send the message again",
            waited.as_secs()
        ),
        body: String::new(),
        op: op.into(),
        retry_after: Duration::ZERO,
    }
}

pub fn malformed_error(op: &str, dropped: usize) -> ApiError {
    ApiError {
        kind: KIND_MALFORMED.into(),
        status: 0,
        message: format!(
            "The model server sent nothing usable: {} frames could not be read",
            dropped
        ),
        body: String::new(),
        op: op.into(),
        retry_after: Duration::ZERO,
    }
}

// ---------- pool ----------

pub struct Client {
    pub base_url: String,
    pub token: String,
    pub protocol: String,
    pub first_event: Duration,
    pub idle: Duration,
}

impl Client {
    pub fn new(base_url: &str, token: &str, protocol: &str) -> Client {
        Client {
            base_url: base_url.trim_end_matches('/').to_string(),
            token: token.to_string(),
            protocol: protocol.to_string(),
            first_event: Duration::from_secs(5 * 60),
            idle: Duration::from_secs(90),
        }
    }
}

pub struct Pool {
    clients: Mutex<HashMap<String, Arc<Client>>>,
}

impl Pool {
    pub fn new() -> Pool {
        Pool {
            clients: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, base_url: &str, token: &str, protocol: &str) -> Arc<Client> {
        let k = key(base_url, token, protocol);
        let mut held = self.clients.lock().unwrap();
        if let Some(c) = held.get(&k) {
            return c.clone();
        }
        let c = Arc::new(Client::new(base_url, token, protocol));
        held.insert(k, c.clone());
        c
    }

    pub fn retain(&self, live: &[String]) {
        let mut held = self.clients.lock().unwrap();
        held.retain(|k, _| live.contains(k));
    }
}

/// Key is the identity of a client: trimmed address, key and protocol.
pub fn key(base_url: &str, token: &str, protocol: &str) -> String {
    format!(
        "{}\0{}\0{}",
        base_url.trim_end_matches('/'),
        token,
        protocol
    )
}

/// A cancel flag shared by a request.
pub type Cancel = Arc<AtomicBool>;

pub fn new_cancel() -> Cancel {
    Arc::new(AtomicBool::new(false))
}

pub fn is_canceled(c: &Cancel) -> bool {
    c.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_reuses_and_retains() {
        let p = Pool::new();
        let a = p.get("http://x", "k", "chat");
        let b = p.get("http://x/", "k", "chat");
        assert!(Arc::ptr_eq(&a, &b));
        let c = p.get("http://x", "k2", "chat");
        assert!(!Arc::ptr_eq(&a, &c));
        p.retain(&[key("http://x", "k", "chat")]);
        assert_eq!(p.clients.lock().unwrap().len(), 1);
    }

    #[test]
    fn classifies_errors() {
        assert_eq!(
            classify("chat", "http://m", "x", 401, "", None).kind,
            KIND_AUTH
        );
        assert_eq!(
            classify("chat", "http://m", "x", 429, "", None).kind,
            KIND_BUSY
        );
        let e = classify("chat", "http://m", "x", 400, "ctx too long", None);
        assert_eq!(mark_overflow(e, |b| b.contains("ctx")).kind, KIND_OVERFLOW);
        assert!(unparsed_tool_call("hi <tool_call>"));
    }
}
