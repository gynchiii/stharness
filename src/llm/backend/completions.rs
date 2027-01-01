//! The OpenAI chat completions wire format, shared by llama.cpp, Basalt and any
//! OpenAI-compatible server: the model list, the request body and the stream.

use crate::http::{self, ClientRequest, Url};
use crate::json::{self, obj, s, Value};
use crate::llm::stream;
use crate::llm::types::*;

use super::shared;

pub const MODELS_PATH: &str = "/v1/models";
pub const CHAT_PATH: &str = "/v1/chat/completions";

/// Read GET /v1/models, shared by both OpenAI protocols.
pub fn list_openai_models(c: &Client, cancel: &Cancel) -> Result<Vec<Model>, ApiError> {
    let url = format!("{}{}", c.base_url, MODELS_PATH);
    let v = shared::get_json(c, "models", "", &url, cancel)?;
    let mut out = Vec::new();
    for item in v.get("data").and_then(|d| d.as_arr()).unwrap_or(&[]) {
        let id = item.str_or("id", "");
        if id.is_empty() {
            continue;
        }
        let (hint, source) = if let Some(n) = item.opt_int("max_model_len") {
            (n, "max_model_len")
        } else if let Some(n) = item.opt_int("context_length") {
            (n, "context_length")
        } else {
            (0, "")
        };
        out.push(Model {
            id,
            ctx_hint: hint,
            ctx_source: source.to_string(),
            ..Default::default()
        });
    }
    Ok(out)
}

/// Build the chat request body for an OpenAI-compatible endpoint.
pub fn chat_body(c: &Client, req: &ChatRequest, llama_fields: bool) -> Value {
    let mut fields = vec![
        ("model", s(&req.model)),
        (
            "messages",
            Value::Arr(req.messages.iter().map(|m| m.to_json()).collect()),
        ),
        ("stream", Value::Bool(true)),
        (
            "stream_options",
            obj(vec![("include_usage", Value::Bool(true))]),
        ),
    ];
    if !req.tools.is_empty() {
        fields.push((
            "tools",
            Value::Arr(req.tools.iter().map(|t| t.to_json()).collect()),
        ));
        fields.push(("tool_choice", s("auto")));
    }
    if let Some(t) = req.temperature {
        fields.push(("temperature", Value::Float(t)));
    }
    if let Some(p) = req.top_p {
        fields.push(("top_p", Value::Float(p)));
    }
    if let Some(seed) = req.seed {
        fields.push(("seed", Value::Int(seed)));
    }
    if llama_fields {
        if let Some(k) = req.top_k {
            fields.push(("top_k", Value::Int(k)));
        }
        if let Some(r) = req.repeat_penalty {
            fields.push(("repeat_penalty", Value::Float(r)));
        }
    }
    if req.max_tokens > 0 {
        fields.push(("max_tokens", Value::Int(req.max_tokens)));
    }
    // A server whose template reads earlier thinking takes the choice as a
    // request field; without it the reasoning sent in the messages is dropped.
    if llama_fields && req.caps.known && req.caps.preserve_reasoning {
        fields.push(("preserve_reasoning", Value::Bool(req.preserve_reasoning)));
    }
    // Effort: the chat backend always sends reasoning_effort; llama.cpp reads
    // the template's capability and otherwise uses a budget.
    if !llama_fields {
        if req.effort != EFFORT_AUTO {
            let level = if req.effort == EFFORT_OFF {
                "none".to_string()
            } else {
                req.effort.clone()
            };
            fields.push(("reasoning_effort", s(level)));
        }
    } else if c.protocol == "llamacpp" {
        fields.push(("reasoning_format", s("deepseek")));
        if req.caps.reasoning_effort {
            if req.effort != EFFORT_AUTO {
                let level = if req.effort == EFFORT_OFF {
                    "none".to_string()
                } else {
                    req.effort.clone()
                };
                fields.push(("reasoning_effort", s(level)));
            }
        } else {
            match req.effort.as_str() {
                EFFORT_OFF => {
                    fields.push(("reasoning_budget", Value::Int(0)));
                    fields.push(("enable_thinking", Value::Bool(false)));
                }
                EFFORT_LOW => fields.push(("reasoning_budget", Value::Int(2048))),
                EFFORT_MEDIUM => fields.push(("reasoning_budget", Value::Int(8192))),
                EFFORT_HIGH | EFFORT_XHIGH => fields.push(("reasoning_budget", Value::Int(-1))),
                _ => {}
            }
        }
    }
    obj(fields)
}

/// Send a chat request and fold its stream into a Result.
pub fn do_chat(
    c: &Client,
    req: &ChatRequest,
    extra: &[(&str, &str)],
    llama_fields: bool,
    cancel: &Cancel,
    on: &mut dyn FnMut(Event),
) -> Result<ResultData, ApiError> {
    let body = json::write_compact(&chat_body(c, req, llama_fields));
    let url = format!("{}{}", c.base_url, CHAT_PATH);
    let mut hreq = ClientRequest::new("POST", &url);
    hreq.header_timeout = c.first_event;
    hreq.headers = shared::auth_headers(c, extra);
    hreq.headers
        .push(("Content-Type".into(), "application/json".into()));
    hreq.headers
        .push(("Accept".into(), "text/event-stream".into()));
    hreq.headers
        .push(("Cache-Control".into(), "no-store".into()));
    hreq.body = Some(body.into_bytes());
    let mut resp = http::send_cancel(&hreq, cancel)
        .map_err(|e| classify("chat", &c.base_url, &req.model, 0, "", Some(&e)))?;
    let status = resp.status();
    if !(200..300).contains(&status) {
        let raw = stream::read_whole(&mut resp, cancel, c.idle, 8192)?;
        let text = String::from_utf8_lossy(&raw).to_string();
        let mut e = classify("chat", &c.base_url, &req.model, status, &text, None);
        if let Some(ra) = resp
            .header("retry-after")
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            e.retry_after = std::time::Duration::from_secs(ra);
        }
        return Err(e);
    }
    let is_sse = resp
        .header("content-type")
        .map(|v| v.contains("text/event-stream"))
        .unwrap_or(false);
    let mut acc = Accum::new();
    if is_sse {
        let mut dropped = 0usize;
        loop {
            let mut stop = false;
            let mut chunk_err: Option<ApiError> = None;
            dropped +=
                stream::read_sse(&mut resp, cancel, c.first_event, c.idle, &mut |payload| {
                    match dispatch_chat(&mut acc, payload, on) {
                        Ok(done) => {
                            stop = done;
                            Ok(done)
                        }
                        Err(e) => {
                            chunk_err = Some(e.clone());
                            Err(e)
                        }
                    }
                })?;
            acc.dropped += dropped;
            if stop || chunk_err.is_some() {
                break;
            }
            break;
        }
    } else {
        let raw = stream::read_whole(&mut resp, cancel, c.idle, 32 << 20)?;
        if let Ok(v) = json::parse(&String::from_utf8_lossy(&raw)) {
            whole_chat(&mut acc, &v, on);
        } else {
            acc.dropped += 1;
        }
    }
    acc.finish()
}

fn whole_chat(acc: &mut Accum, v: &Value, on: &mut dyn FnMut(Event)) {
    acc.chunks += 1;
    if let Some(choices) = v.get("choices").and_then(|c| c.as_arr()) {
        if let Some(choice) = choices.first() {
            if let Some(msg) = choice.get("message") {
                if let Some(c) = msg.opt_str("content") {
                    acc.content.push_str(&c);
                    on(Event::content(&c));
                }
                if let Some(r) = msg.opt_str("reasoning_content") {
                    acc.reasoning.push_str(&r);
                    on(Event::reasoning(&r));
                }
                if let Some(calls) = msg.get("tool_calls").and_then(|c| c.as_arr()) {
                    for (i, call) in calls.iter().enumerate() {
                        let tc = ToolCall::from_json(call);
                        on(Event {
                            kind: Some(EventKind::ToolCall),
                            index: i,
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            arguments: tc.args.clone(),
                            ..Default::default()
                        });
                        acc.tool_calls.push(tc);
                    }
                }
            }
            if let Some(fr) = choice.opt_str("finish_reason") {
                acc.finish_reason = normalise_finish(&fr);
                on(Event::finish(&acc.finish_reason));
            }
        }
    }
    if let Some(u) = v.get("usage") {
        if let Some(u) = stream::parse_usage(u) {
            acc.usage = Some(u.clone());
            on(Event::usage(u));
        }
    }
}

fn normalise_finish(r: &str) -> String {
    match r {
        "stop" => FINISH_STOP.to_string(),
        "length" => FINISH_LENGTH.to_string(),
        "tool_calls" | "function_call" => FINISH_TOOL_CALLS.to_string(),
        other => other.to_string(),
    }
}

fn append_once(dst: &mut String, piece: &str) {
    // A server may resend the whole id or name on every fragment; a real
    // streamed piece is only skipped when it equals what we already hold.
    if piece.is_empty() || dst == piece {
        return;
    }
    dst.push_str(piece);
}

struct Accum {
    content: String,
    reasoning: String,
    tool_calls: Vec<ToolCall>,
    last_tool_idx: Option<usize>,
    finish_reason: String,
    usage: Option<CapturedUsage>,
    timings: Option<Timings>,
    chunks: usize,
    dropped: usize,
    done: bool,
}

impl Accum {
    fn new() -> Accum {
        Accum {
            content: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            last_tool_idx: None,
            finish_reason: String::new(),
            usage: None,
            timings: None,
            chunks: 0,
            dropped: 0,
            done: false,
        }
    }

    fn finish(self) -> Result<ResultData, ApiError> {
        if self.chunks == 0 {
            return Err(malformed_error("chat", self.dropped));
        }
        if self.finish_reason.is_empty() && !self.done {
            if self.content.is_empty() && self.tool_calls.is_empty() {
                return Err(malformed_error("chat", self.dropped));
            }
        }
        Ok(ResultData {
            content: self.content,
            reasoning: self.reasoning,
            tool_calls: self.tool_calls,
            finish_reason: self.finish_reason,
            usage: self.usage,
            timings: self.timings,
            chunks: self.chunks,
            dropped: self.dropped,
        })
    }
}

fn dispatch_chat(
    acc: &mut Accum,
    payload: &str,
    on: &mut dyn FnMut(Event),
) -> Result<bool, ApiError> {
    if payload.trim() == "[DONE]" {
        acc.done = true;
        return Ok(true);
    }
    let Ok(v) = json::parse(payload) else {
        acc.dropped += 1;
        return Ok(false);
    };
    if let Some(err) = v.get("error") {
        let msg = err.str_or("message", "the model server reported an error");
        return Err(ApiError {
            kind: KIND_UPSTREAM.into(),
            status: 0,
            message: msg,
            body: payload.to_string(),
            op: "chat".into(),
            retry_after: std::time::Duration::ZERO,
        });
    }
    acc.chunks += 1;
    if let Some(u) = v.get("usage") {
        if let Some(u) = stream::parse_usage(u) {
            acc.usage = Some(u.clone());
            on(Event::usage(u));
        }
    }
    if let Some(model) = v.opt_str("model") {
        let _ = model;
    }
    let Some(choice) = v
        .get("choices")
        .and_then(|c| c.as_arr())
        .and_then(|a| a.first())
    else {
        return Ok(false);
    };
    if let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) {
        if let Some(c) = delta.opt_str("content") {
            if !c.is_empty() {
                acc.content.push_str(&c);
                on(Event::content(&c));
            }
        }
        let reasoning = delta
            .opt_str("reasoning_content")
            .filter(|s| !s.is_empty())
            .or_else(|| delta.opt_str("reasoning"));
        if let Some(r) = reasoning {
            if !r.is_empty() {
                acc.reasoning.push_str(&r);
                on(Event::reasoning(&r));
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_arr()) {
            for call in calls.iter() {
                // An absent index reuses the last one seen, like Go's stream
                // state when a server omits the index on fragments.
                let index = call
                    .opt_int("index")
                    .map(|n| n.max(0) as usize)
                    .or(acc.last_tool_idx)
                    .unwrap_or(0);
                acc.last_tool_idx = Some(index);
                let id_frag = call.str_or("id", "");
                let (name_frag, args_frag) = match call.get("function") {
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
                while acc.tool_calls.len() <= index {
                    acc.tool_calls.push(ToolCall::default());
                }
                append_once(&mut acc.tool_calls[index].id, &id_frag);
                append_once(&mut acc.tool_calls[index].name, &name_frag);
                acc.tool_calls[index].args.push_str(&args_frag);
                // Every fragment carries the stable call id and name so the
                // transcript appends arguments to one row, never one row per
                // token fragment.
                on(Event {
                    kind: Some(EventKind::ToolCall),
                    index,
                    id: acc.tool_calls[index].id.clone(),
                    name: acc.tool_calls[index].name.clone(),
                    arguments: args_frag,
                    ..Default::default()
                });
            }
        }
    }
    if let Some(fr) = choice.opt_str("finish_reason") {
        if !fr.is_empty() {
            acc.finish_reason = normalise_finish(&fr);
            on(Event::finish(&acc.finish_reason));
        }
    }
    Ok(false)
}

/// Build a chat endpoint URL with the model id as a query parameter.
pub fn with_model(base: &str, path: &str, model: &str) -> String {
    if model.is_empty() {
        return format!("{}{}", base, path);
    }
    format!("{}{}?model={}", base, path, Url::query_value(model))
}

/// Build a model-scoped GET that states whether the server may load the model
/// to answer; reads pass false, Prepare passes true.
pub fn with_model_autoload(base: &str, path: &str, model: &str, autoload: bool) -> String {
    if model.is_empty() {
        return format!("{}{}", base, path);
    }
    format!(
        "{}{}?autoload={}&model={}",
        base,
        path,
        autoload,
        Url::query_value(model)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llama_body_carries_preserve_reasoning_only_when_caps_allow() {
        let client = Client::new("http://127.0.0.1:1", "", "llamacpp");
        let mut req = ChatRequest::default();
        req.model = "m".into();
        req.preserve_reasoning = true;
        req.caps = Caps {
            known: true,
            preserve_reasoning: true,
            ..Default::default()
        };
        let body = chat_body(&client, &req, true);
        assert_eq!(body.opt_bool("preserve_reasoning"), Some(true));
        req.preserve_reasoning = false;
        let body = chat_body(&client, &req, true);
        assert_eq!(body.opt_bool("preserve_reasoning"), Some(false));
        // Caps that do not name the field, or the plain chat protocol, leave
        // the server on its own default.
        req.preserve_reasoning = true;
        req.caps = Caps {
            known: true,
            preserve_reasoning: false,
            ..Default::default()
        };
        assert!(chat_body(&client, &req, true)
            .opt_bool("preserve_reasoning")
            .is_none());
        req.caps = Caps {
            known: true,
            preserve_reasoning: true,
            ..Default::default()
        };
        let chat = Client::new("https://api.example.com", "", "chat");
        assert!(chat_body(&chat, &req, false)
            .opt_bool("preserve_reasoning")
            .is_none());
    }

    #[test]
    fn model_url_states_autoload() {
        let off = with_model_autoload("http://example", "/props", "Beta 30B Q5", false);
        assert!(off.contains("autoload=false"));
        assert!(off.contains("model=Beta+30B+Q5"));
        let on = with_model_autoload("http://example", "/props", "Beta 30B Q5", true);
        assert!(on.contains("autoload=true"));
        assert_eq!(
            with_model_autoload("http://example", "/props", "", false),
            "http://example/props"
        );
    }

    #[test]
    fn tool_call_fragments_keep_stable_id_name_and_index() {
        let mut acc = Accum::new();
        let mut calls = Vec::<Event>::new();
        let mut on = |ev: Event| {
            if matches!(ev.kind, Some(EventKind::ToolCall)) {
                calls.push(ev);
            }
        };
        dispatch_chat(
            &mut acc,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_b","type":"function","function":{"name":"bash","arguments":"{\"command\":\""}}]}}],"model":"m"}"#,
            &mut on,
        )
        .unwrap();
        dispatch_chat(
            &mut acc,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"git show"}}]}}]}"#,
            &mut on,
        )
        .unwrap();
        // Some builds resend the whole id/name on later fragments.
        dispatch_chat(
            &mut acc,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_b","function":{"name":"bash","arguments":" --stat\"}"}}]}}]}"#,
            &mut on,
        )
        .unwrap();
        assert_eq!(calls.len(), 3);
        for ev in &calls {
            assert_eq!(ev.id, "call_b");
            assert_eq!(ev.name, "bash");
            assert_eq!(ev.index, 0);
        }
        assert_eq!(acc.tool_calls[0].args, r#"{"command":"git show --stat"}"#);
        assert_eq!(acc.tool_calls[0].id, "call_b");
        assert_eq!(acc.tool_calls[0].name, "bash");
    }

    #[test]
    fn absent_index_reuses_last_tool_call() {
        let mut acc = Accum::new();
        let mut calls = Vec::<Event>::new();
        let mut on = |ev: Event| {
            if matches!(ev.kind, Some(EventKind::ToolCall)) {
                calls.push(ev);
            }
        };
        dispatch_chat(
            &mut acc,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_z","function":{"name":"read","arguments":"{\"path\":"}}]}}]}"#,
            &mut on,
        )
        .unwrap();
        dispatch_chat(
            &mut acc,
            r#"{"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"\"a.txt\"}"}}]}}]}"#,
            &mut on,
        )
        .unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|ev| ev.id == "call_z" && ev.index == 1));
        assert_eq!(acc.tool_calls[1].args, r#"{"path":"a.txt"}"#);
    }

    #[test]
    fn cancel_interrupts_waiting_for_response_headers() {
        use std::io::Read;
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::time::Duration;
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
        let mut client = Client::new(&format!("http://127.0.0.1:{}", port), "", "chat");
        client.first_event = Duration::from_secs(5);
        let mut req = ChatRequest::default();
        req.model = "m".into();
        req.messages.push(Message::text("user", "hi"));
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            c2.store(true, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        let mut on = |_ev: Event| {};
        let err = do_chat(&client, &req, &[], false, &cancel, &mut on).unwrap_err();
        assert_eq!(err.kind, KIND_CANCELED);
        assert!(started.elapsed() < Duration::from_secs(1));
        done.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }
}
