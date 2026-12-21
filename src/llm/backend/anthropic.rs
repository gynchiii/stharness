//! The Anthropic Messages API: the model list carries each model's window, the
//! conversation travels as content blocks with the system prompt in a field of
//! its own, and the reply arrives as named block events.

use crate::http::{self, ClientRequest, Url};
use crate::json::{self, obj, s, Value};
use crate::llm::stream;
use crate::llm::types::*;

use super::shared;

const MESSAGES_PATH: &str = "/v1/messages";
const MODELS_PATH: &str = "/v1/models";
const ANTHROPIC_VERSION: &str = "2026-10-21";

pub fn models(c: &Client, cancel: &Cancel) -> Result<Vec<Model>, ApiError> {
    let mut out = Vec::new();
    let mut after = String::new();
    for _ in 0..10 {
        let mut url = format!("{}{}?limit=100", c.base_url, MODELS_PATH);
        if !after.is_empty() {
            url.push_str(&format!("&after_id={}", Url::query_value(&after)));
        }
        let v = shared::get_json(c, "models", "", &url, cancel)?;
        for item in v.get("data").and_then(|d| d.as_arr()).unwrap_or(&[]) {
            let id = item.str_or("id", "");
            if id.is_empty() {
                continue;
            }
            let hint = item.opt_int("max_input_tokens").unwrap_or(0);
            out.push(Model {
                id,
                ctx_hint: hint,
                ctx_source: if hint > 0 {
                    "max_input_tokens".into()
                } else {
                    String::new()
                },
                ..Default::default()
            });
        }
        if v.opt_bool("has_more").unwrap_or(false) {
            if let Some(last) = v.get("last_id").and_then(|x| x.str()) {
                after = last.to_string();
                continue;
            }
        }
        break;
    }
    Ok(out)
}

pub fn detect(c: &Client, cancel: &Cancel) -> Result<Info, ApiError> {
    let list = models(c, cancel)?;
    Ok(Info {
        mode: MODE_LIST.into(),
        model: if list.len() == 1 {
            list[0].id.clone()
        } else {
            String::new()
        },
        n_ctx: if list.len() == 1 { list[0].ctx_hint } else { 0 },
    })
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
        None => Err(super::chat::not_found(c, model)),
    }
}

pub fn props(c: &Client, model: &str, cancel: &Cancel) -> Result<Props, ApiError> {
    let _ = prepare(c, model, cancel)?;
    let mut p = Props::default();
    p.caps = Caps::known_default();
    Ok(p)
}

fn split_data_uri(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix("data:")?;
    let (head, data) = rest.split_once(',')?;
    let (mime, enc) = head.split_once(';')?;
    if enc != "base64" || mime.is_empty() {
        return None;
    }
    Some((mime, data))
}

fn anthropic_content(m: &Message) -> Value {
    if m.parts.is_empty() {
        if m.content.is_empty() {
            return Value::Null;
        }
        return Value::Arr(vec![obj(vec![
            ("type", s("text")),
            ("text", s(&m.content)),
        ])]);
    }
    let mut blocks = Vec::new();
    for p in &m.parts {
        match p.kind.as_str() {
            "text" => {
                if !p.text.is_empty() {
                    blocks.push(obj(vec![("type", s("text")), ("text", s(&p.text))]));
                }
            }
            "image_url" => {
                if let Some(u) = &p.image_url {
                    if let Some((mime, data)) = split_data_uri(&u.url) {
                        blocks.push(obj(vec![
                            ("type", s("image")),
                            (
                                "source",
                                obj(vec![
                                    ("type", s("base64")),
                                    ("media_type", s(mime)),
                                    ("data", s(data)),
                                ]),
                            ),
                        ]));
                    }
                }
            }
            "file" => {
                if let Some(f) = &p.file {
                    if let Some((mime, data)) = split_data_uri(&f.file_data) {
                        if mime == "application/pdf" {
                            blocks.push(obj(vec![
                                ("type", s("document")),
                                ("title", s(&f.filename)),
                                (
                                    "source",
                                    obj(vec![
                                        ("type", s("base64")),
                                        ("media_type", s(mime)),
                                        ("data", s(data)),
                                    ]),
                                ),
                            ]));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if blocks.is_empty() {
        Value::Null
    } else {
        Value::Arr(blocks)
    }
}

fn body(req: &ChatRequest) -> Value {
    let mut system = String::new();
    let mut messages = Vec::new();
    for m in &req.messages {
        match m.role.as_str() {
            "system" => {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&m.content);
            }
            "assistant" => {
                let mut blocks = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(obj(vec![("type", s("text")), ("text", s(&m.content))]));
                }
                for c in &m.tool_calls {
                    let input = json::parse(&c.args).unwrap_or_else(|_| obj(vec![]));
                    blocks.push(obj(vec![
                        ("type", s("tool_use")),
                        ("id", s(&c.id)),
                        ("name", s(&c.name)),
                        ("input", input),
                    ]));
                }
                if !blocks.is_empty() {
                    messages.push(obj(vec![
                        ("role", s("assistant")),
                        ("content", Value::Arr(blocks)),
                    ]));
                }
            }
            "tool" => {
                messages.push(obj(vec![
                    ("role", s("user")),
                    (
                        "content",
                        Value::Arr(vec![obj(vec![
                            ("type", s("tool_result")),
                            ("tool_use_id", s(&m.tool_call_id)),
                            ("content", anthropic_content(m)),
                        ])]),
                    ),
                ]));
            }
            _ => {
                messages.push(obj(vec![
                    ("role", s("user")),
                    ("content", anthropic_content(m)),
                ]));
            }
        }
    }
    let mut fields = vec![
        ("model", s(&req.model)),
        (
            "max_tokens",
            Value::Int(if req.max_tokens > 0 {
                req.max_tokens
            } else {
                4096
            }),
        ),
        ("messages", Value::Arr(messages)),
        ("stream", Value::Bool(true)),
    ];
    if !system.is_empty() {
        fields.push(("system", s(&system)));
    }
    if !req.tools.is_empty() {
        fields.push((
            "tools",
            Value::Arr(
                req.tools
                    .iter()
                    .map(|t| {
                        obj(vec![
                            ("name", s(&t.name)),
                            ("description", s(&t.description)),
                            ("input_schema", t.parameters.clone()),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    obj(fields)
}

pub fn chat(
    c: &Client,
    req: &ChatRequest,
    cancel: &Cancel,
    on: &mut dyn FnMut(Event),
) -> Result<ResultData, ApiError> {
    let wire = json::write_compact(&body(req));
    let url = format!("{}{}", c.base_url, MESSAGES_PATH);
    let mut hreq = ClientRequest::new("POST", &url);
    hreq.header_timeout = c.first_event;
    hreq.headers = shared::auth_headers(c, &[("anthropic-version", ANTHROPIC_VERSION)]);
    hreq.headers
        .push(("Content-Type".into(), "application/json".into()));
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
    blocks: Vec<(usize, String)>,     // (block index, kind)
    call_blocks: Vec<(usize, usize)>, // (block index, calls index)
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
        "message_start" => {
            if let Some(m) = v.get("message") {
                if let Some(u) = m.get("usage") {
                    acc.usage = stream::parse_usage(u);
                }
            }
        }
        "content_block_start" => {
            let index = v.opt_int("index").unwrap_or(0) as usize;
            if let Some(block) = v.get("content_block") {
                let bt = block.str_or("type", "");
                if bt == "tool_use" {
                    let id = block.str_or("id", "");
                    let name = block.str_or("name", "");
                    let call_index = acc.calls.len();
                    acc.calls.push(ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        args: String::new(),
                    });
                    acc.call_blocks.push((index, call_index));
                    on(Event {
                        kind: Some(EventKind::ToolCall),
                        index,
                        id,
                        name,
                        ..Default::default()
                    });
                }
                acc.blocks.push((index, bt));
            }
        }
        "content_block_delta" => {
            let index = v.opt_int("index").unwrap_or(0) as usize;
            if let Some(delta) = v.get("delta") {
                match delta.str_or("type", "").as_str() {
                    "text_delta" => {
                        if let Some(t) = delta.opt_str("text") {
                            acc.content.push_str(&t);
                            on(Event::content(&t));
                        }
                    }
                    "thinking_delta" => {
                        if let Some(t) = delta.opt_str("thinking") {
                            acc.reasoning.push_str(&t);
                            on(Event::reasoning(&t));
                        }
                    }
                    "input_json_delta" => {
                        if let Some(t) = delta.opt_str("partial_json") {
                            let ci = match acc
                                .call_blocks
                                .iter()
                                .rev()
                                .find(|(block, _)| *block == index)
                                .map(|(_, ci)| *ci)
                            {
                                Some(ci) => ci,
                                None => {
                                    acc.calls.push(ToolCall::default());
                                    let ci = acc.calls.len() - 1;
                                    acc.call_blocks.push((index, ci));
                                    ci
                                }
                            };
                            acc.calls[ci].args.push_str(&t);
                            on(Event {
                                kind: Some(EventKind::ToolCall),
                                index,
                                id: acc.calls[ci].id.clone(),
                                name: acc.calls[ci].name.clone(),
                                arguments: t,
                                ..Default::default()
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        "message_delta" => {
            if let Some(delta) = v.get("delta") {
                match delta.str_or("stop_reason", "").as_str() {
                    "end_turn" => acc.finish_reason = FINISH_STOP.into(),
                    "max_tokens" => acc.finish_reason = FINISH_LENGTH.into(),
                    "tool_use" => acc.finish_reason = FINISH_TOOL_CALLS.into(),
                    "" => {}
                    other => acc.finish_reason = other.to_string(),
                }
                on(Event::finish(&acc.finish_reason));
            }
            if let Some(u) = v.get("usage") {
                if let Some(mut parsed) = stream::parse_usage(u) {
                    if let Some(old) = &acc.usage {
                        parsed.prompt_tokens = old.prompt_tokens;
                        parsed.total_tokens = parsed.prompt_tokens + parsed.completion_tokens;
                    }
                    acc.usage = Some(parsed.clone());
                    on(Event::usage(parsed));
                }
            }
        }
        "message_stop" => {
            acc.chunks += 1;
        }
        "error" => {
            let msg = v
                .get("error")
                .and_then(|e| e.opt_str("message"))
                .unwrap_or_else(|| "the model server reported an error".into());
            on(Event::content(""));
            let _ = msg;
        }
        _ => {}
    }
}
