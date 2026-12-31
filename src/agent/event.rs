//! Wire event shapes published to the SSE hub and read by the TUI.

use crate::json::{self, obj, s, Value};
use crate::perms;

/// Who receives a published event: the hub in a server, a collector in tests.
pub trait Publisher: Send + Sync {
    fn publish(&self, session_id: &str, event: Value);
}

pub fn permission_event(r: &perms::Request) -> Value {
    let mut fields = r.to_json();
    if let Value::Obj(ref mut f) = fields {
        f.insert(0, ("type".to_string(), s("permission")));
    }
    fields
}

pub fn status_event(status: &str, fill: i64) -> Value {
    obj(vec![
        ("type", s("status")),
        ("status", s(status)),
        ("fill", json::Value::Int(fill)),
    ])
}

/// The queue changed: browsers redraw their queued prompt cards from this.
pub fn queued_event(steers: &[crate::agent::session::Steer]) -> Value {
    obj(vec![
        ("type", s("queued")),
        ("steers", crate::agent::session::steers_json(steers)),
    ])
}

pub fn delta_event(text: &str) -> Value {
    obj(vec![("type", s("delta")), ("text", s(text))])
}

pub fn reasoning_event(text: &str) -> Value {
    obj(vec![("type", s("reasoning")), ("text", s(text))])
}

pub fn tool_call_event(index: usize, id: &str, name: &str, arguments: &str) -> Value {
    obj(vec![
        ("type", s("tool_call")),
        ("index", json::Value::Int(index as i64)),
        ("id", s(id)),
        ("name", s(name)),
        ("arguments", s(arguments)),
    ])
}

pub fn usage_event(u: &crate::store::CallUsage) -> Value {
    usage_fill_event(Some(u), u.prompt + u.completion, 0)
}

pub fn usage_fill_event(u: Option<&crate::store::CallUsage>, fill: i64, n_ctx: i64) -> Value {
    let mut fields = vec![("type", s("usage")), ("fill", json::Value::Int(fill))];
    if let Some(u) = u {
        fields.push(("prompt", json::Value::Int(u.prompt)));
        fields.push(("completion", json::Value::Int(u.completion)));
        fields.push((
            "cached",
            match u.cached {
                Some(c) => json::Value::Int(c),
                None => json::Value::Null,
            },
        ));
    }
    if n_ctx > 0 {
        fields.push(("n_ctx", json::Value::Int(n_ctx)));
    }
    obj(fields)
}

pub fn compacted_event(before: i64, after: i64, summary: &str, entry_seq: i64) -> Value {
    obj(vec![
        ("type", s("compacted")),
        ("before", json::Value::Int(before)),
        ("after", json::Value::Int(after)),
        ("summary", s(summary)),
        ("entry", json::Value::Int(entry_seq)),
    ])
}

/// A stored entry arrives as the full session shape: tool results carry their
/// call id, attachments, exit code and metadata, so the transcript can be
/// updated without refetching the session on every event.
pub fn message_event(entry: &crate::store::Entry) -> Value {
    let mut fields = match entry.to_json() {
        Value::Obj(fields) => fields,
        _ => Vec::new(),
    };
    fields.insert(0, ("type".to_string(), s("message")));
    // Preserve the stored entry sequence separately because the SSE hub
    // overwrites top-level `seq` with the channel's monotonic event id.
    fields.push(("entry_seq".to_string(), json::Value::Int(entry.seq)));
    Value::Obj(fields)
}

pub fn done_event(busy: bool, status: &str, fill: i64) -> Value {
    done_event_with_card(busy, status, fill, None)
}

/// The done event carries the turn's telemetry card alongside the transport
/// fields, like the Go engine: Tok/s, duration, token counts and model.
pub fn done_event_with_card(busy: bool, status: &str, fill: i64, card: Option<&Value>) -> Value {
    let mut fields = vec![
        ("type".to_string(), s("done")),
        ("busy".to_string(), json::Value::Bool(busy)),
        ("status".to_string(), s(status)),
        ("fill".to_string(), json::Value::Int(fill)),
    ];
    if let Some(Value::Obj(card_fields)) = card {
        for (k, v) in card_fields {
            fields.retain(|(name, _)| name != k);
            fields.push((k.clone(), v.clone()));
        }
    }
    Value::Obj(fields)
}

pub fn error_event(message: &str) -> Value {
    obj(vec![("type", s("error")), ("message", s(message))])
}

pub fn question_event(id: &str, question: &str, options: &[String]) -> Value {
    obj(vec![
        ("type", s("question")),
        ("id", s(id)),
        ("question", s(question)),
        (
            "options",
            json::Value::Arr(options.iter().map(|o| s(o)).collect()),
        ),
    ])
}

pub fn question_done_event(id: &str, answer: &str) -> Value {
    obj(vec![
        ("type", s("question_done")),
        ("id", s(id)),
        ("answer", s(answer)),
    ])
}
