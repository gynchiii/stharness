//! The OpenAI Responses API: the conversation travels as input items and the
//! reply arrives as named events.

use crate::http::{self, ClientRequest};
use crate::json::{self, obj, s, Value};
use crate::llm::stream;
use crate::llm::types::*;

use super::{chat, shared};

const RESPONSES_PATH: &str = "/v1/responses";

pub fn models(c: &Client, cancel: &Cancel) -> Result<Vec<Model>, ApiError> {
    super::completions::list_openai_models(c, cancel)
}

pub fn detect(c: &Client, cancel: &Cancel) -> Result<Info, ApiError> {
    let list = models(c, cancel)?;
    let mut info = Info {
        mode: MODE_LIST.into(),
        ..Default::default()
    };
    if list.len() == 1 {
        info.model = list[0].id.clone();
        info.n_ctx = list[0].ctx_hint;
    }
    Ok(info)
}

pub fn prepare(c: &Client, model: &str, cancel: &Cancel) -> Result<Ready, ApiError> {
    let list = models(c, cancel)?;
    match list.iter().find(|m| m.id == model) {
        Some(m) => Ok(Ready {
            n_ctx: m.ctx_hint,
            source: if m.ctx_hint > 0 {
                m.ctx_source.clone()
            } else {
                String::new()
            },
            caps: Caps::known_default(),
            features: Features::default(),
        }),
        None => Err(chat::not_found(c, model)),
    }
}

pub fn props(c: &Client, model: &str, cancel: &Cancel) -> Result<Props, ApiError> {
    let _ = prepare(c, model, cancel)?;
    let mut p = Props::default();
    p.caps = Caps::known_default();
    Ok(p)
}

fn user_content(m: &Message) -> Value {
    if m.parts.is_empty() {
        return s(&m.content);
    }
    let mut out = Vec::new();
    for p in &m.parts {
        match p.kind.as_str() {
            "text" => out.push(obj(vec![("type", s("input_text")), ("text", s(&p.text))])),
            "image_url" => {
                if let Some(u) = &p.image_url {
                    out.push(obj(vec![
                        ("type", s("input_image")),
                        ("image_url", s(&u.url)),
                    ]));
                }
            }
            "file" => {
                if let Some(f) = &p.file {
                    out.push(obj(vec![
                        ("type", s("input_file")),
                        ("filename", s(&f.filename)),
                        ("file_data", s(&f.file_data)),
                    ]));
                }
            }
            "video_url" => {
                if let Some(u) = &p.video_url {
                    out.push(obj(vec![
                        ("type", s("input_video")),
                        ("video_url", s(&u.url)),
                    ]));
                }
            }
            _ => {}
        }
    }
    Value::Arr(out)
}

fn input_items(req: &ChatRequest) -> Value {
    let mut items = Vec::new();
    for m in &req.messages {
        match m.role.as_str() {
            "assistant" | "tool" => {
                if !m.content.is_empty() || !m.reasoning_content.is_empty() {
                    items.push(obj(vec![
                        ("type", s("message")),
                        ("role", s("assistant")),
                        (
                            "content",
                            Value::Arr(vec![obj(vec![
                                ("type", s("output_text")),
                                ("text", s(&m.content)),
                            ])]),
                        ),
                    ]));
                }
                for c in &m.tool_calls {
                    items.push(obj(vec![
                        ("type", s("function_call")),
                        ("call_id", s(&c.id)),
                        ("name", s(&c.name)),
                        ("arguments", s(&c.args)),
                    ]));
                }
                if m.role == "tool" {
                    items.push(obj(vec![
                        ("type", s("function_call_output")),
                        ("call_id", s(&m.tool_call_id)),
                        ("output", user_content(m)),
                    ]));
                }
            }
            _ => {
                items.push(obj(vec![
                    ("role", s(&m.role)),
                    ("content", user_content(m)),
                ]));
            }
        }
    }
    Value::Arr(items)
}

fn body(c: &Client, req: &ChatRequest) -> Value {
    let mut fields = vec![
        ("model", s(&req.model)),
        ("input", input_items(req)),
        ("stream", Value::Bool(true)),
        ("store", Value::Bool(false)),
    ];
    if !req.tools.is_empty() {
        fields.push((
            "tools",
            Value::Arr(
                req.tools
                    .iter()
                    .map(|t| {
                        obj(vec![
                            ("type", s("function")),
                            ("name", s(&t.name)),
                            ("description", s(&t.description)),
                            ("parameters", t.parameters.clone()),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    if let Some(t) = req.temperature {
        fields.push(("temperature", Value::Float(t)));
    }
    if let Some(p) = req.top_p {
        fields.push(("top_p", Value::Float(p)));
    }
    if req.effort != EFFORT_AUTO {
        let level = if req.effort == EFFORT_OFF {
            "none".to_string()
        } else {
            req.effort.clone()
        };
        fields.push(("reasoning", obj(vec![("effort", s(level))])));
    }
    if req.max_tokens > 0 {
        fields.push(("max_output_tokens", Value::Int(req.max_tokens)));
    }
    let _ = c;
    obj(fields)
}

pub fn chat(
    c: &Client,
    req: &ChatRequest,
    cancel: &Cancel,
    on: &mut dyn FnMut(Event),
) -> Result<ResultData, ApiError> {
    let wire = json::write_compact(&body(c, req));
    let url = format!("{}{}", c.base_url, RESPONSES_PATH);
    let mut hreq = ClientRequest::new("POST", &url);
    hreq.header_timeout = c.first_event;
    hreq.headers = shared::auth_headers(c, &[]);
    hreq.headers
        .push(("Content-Type".into(), "application/json".into()));
    hreq.headers
        .push(("Accept".into(), "text/event-stream".into()));
    hreq.body = Some(wire.into_bytes());
    let mut resp = http::send_cancel(&hreq, cancel)
        .map_err(|e| classify("chat", &c.base_url, &req.model, 0, "", Some(&e)))?;
    let status = resp.status();
    if !(200..300).contains(&status) {
        let raw = stream::read_whole(&mut resp, cancel, c.idle, 8192)?;
        let text = String::from_utf8_lossy(&raw).to_string();
        return Err(classify(
            "chat",
            &c.base_url,
            &req.model,
            status,
            &text,
            None,
        ));
    }
    let mut acc = Acc::default();
    let _ = stream::read_sse(&mut resp, cancel, c.first_event, c.idle, &mut |payload| {
        let Ok(v) = json::parse(payload) else {
            acc.dropped += 1;
            return Ok(false);
        };
        dispatch(&mut acc, &v, on);
        Ok(false)
    })?;
    acc.finish()
}

#[derive(Default)]
struct Acc {
    content: String,
    reasoning: String,
    calls: Vec<ToolCall>,
    finish_reason: String,
    usage: Option<CapturedUsage>,
    chunks: usize,
    dropped: usize,
}

impl Acc {
    fn finish(self) -> Result<ResultData, ApiError> {
        if self.chunks == 0 {
            return Err(malformed_error("chat", self.dropped));
        }
        Ok(ResultData {
            content: self.content,
            reasoning: self.reasoning,
            tool_calls: self.calls,
            finish_reason: if self.finish_reason.is_empty() {
                FINISH_STOP.into()
            } else {
                self.finish_reason
            },
            usage: self.usage,
            timings: None,
            chunks: self.chunks,
            dropped: self.dropped,
        })
    }
}

fn dispatch(acc: &mut Acc, v: &Value, on: &mut dyn FnMut(Event)) {
    let kind = v.str_or("type", "");
    acc.chunks += 1;
    match kind.as_str() {
        "response.output_text.delta" => {
            if let Some(d) = v.opt_str("delta") {
                acc.content.push_str(&d);
                on(Event::content(&d));
            }
        }
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            if let Some(d) = v.opt_str("delta") {
                acc.reasoning.push_str(&d);
                on(Event::reasoning(&d));
            }
        }
        "response.output_item.added" => {
            if let Some(item) = v.get("item") {
                if item.str_or("type", "") == "function_call" {
                    let id = item.str_or("call_id", "");
                    let name = item.str_or("name", "");
                    let index = v.opt_int("output_index").unwrap_or(0) as usize;
                    while acc.calls.len() <= index {
                        acc.calls.push(ToolCall::default());
                    }
                    acc.calls[index].id = id.clone();
                    acc.calls[index].name = name.clone();
                    on(Event {
                        kind: Some(EventKind::ToolCall),
                        index,
                        id,
                        name,
                        ..Default::default()
                    });
                }
            }
        }
        "response.function_call_arguments.delta" => {
            let index = v.opt_int("output_index").unwrap_or(0) as usize;
            let d = v.str_or("delta", "");
            while acc.calls.len() <= index {
                acc.calls.push(ToolCall::default());
            }
            acc.calls[index].args.push_str(&d);
            on(Event {
                kind: Some(EventKind::ToolCall),
                index,
                id: acc.calls[index].id.clone(),
                name: acc.calls[index].name.clone(),
                arguments: d,
                ..Default::default()
            });
        }
        "response.completed" | "response.incomplete" => {
            if let Some(resp) = v.get("response") {
                if let Some(u) = resp.get("usage") {
                    if let Some(u) = stream::parse_usage(u) {
                        acc.usage = Some(u.clone());
                        on(Event::usage(u));
                    }
                }
                if kind == "response.incomplete" {
                    acc.finish_reason = FINISH_LENGTH.into();
                    on(Event::finish(FINISH_LENGTH));
                } else if !acc.calls.is_empty() {
                    acc.finish_reason = FINISH_TOOL_CALLS.into();
                    on(Event::finish(FINISH_TOOL_CALLS));
                } else {
                    acc.finish_reason = FINISH_STOP.into();
                    on(Event::finish(FINISH_STOP));
                }
            }
        }
        "response.failed" => {
            let msg = v
                .get("response")
                .and_then(|r| r.get("error"))
                .and_then(|e| e.opt_str("message"))
                .unwrap_or_else(|| "the model server reported an error".into());
            on(Event {
                kind: Some(EventKind::Content),
                text: String::new(),
                ..Default::default()
            });
            acc.finish_reason = msg;
        }
        _ => {}
    }
}
