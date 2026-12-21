//! JSON-RPC 2.0 frames shared by the transports and the client.

use crate::json::{self, obj, Value};

pub const CODE_METHOD_NOT_FOUND: i64 = -32601;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn message(&self) -> String {
        if self.message.is_empty() {
            format!("server error {}", self.code)
        } else {
            format!("server error {}: {}", self.code, self.message)
        }
    }
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![
            ("code", Value::Int(self.code)),
            ("message", json::s(&self.message)),
        ];
        if let Some(d) = &self.data {
            f.push(("data", d.clone()));
        }
        obj(f)
    }
    pub fn from_json(v: &Value) -> Option<RpcError> {
        let code = v.opt_int("code")?;
        Some(RpcError {
            code,
            message: v.str_or("message", ""),
            data: v.get("data").cloned(),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    pub params: Option<Value>,
    pub result: Option<Value>,
    pub error: Option<RpcError>,
}

impl Message {
    pub fn is_response(&self) -> bool {
        self.id.is_some() && self.method.is_empty()
    }
    pub fn is_request(&self) -> bool {
        self.id.is_some() && !self.method.is_empty()
    }
    pub fn int_id(&self) -> Option<i64> {
        match self.id.as_ref() {
            Some(Value::Int(n)) => Some(*n),
            Some(Value::Str(s)) => s.parse().ok(),
            Some(Value::Float(f)) if f.fract() == 0.0 => Some(*f as i64),
            _ => None,
        }
    }
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![("jsonrpc", json::s("2.0"))];
        if let Some(id) = &self.id {
            f.push(("id", id.clone()));
        }
        if !self.method.is_empty() {
            f.push(("method", json::s(&self.method)));
        }
        if let Some(p) = &self.params {
            f.push(("params", p.clone()));
        }
        if let Some(r) = &self.result {
            f.push(("result", r.clone()));
        }
        if let Some(e) = &self.error {
            f.push(("error", e.to_json()));
        }
        obj(f)
    }
    pub fn from_json(v: &Value) -> Option<Message> {
        if v.as_obj().is_none() {
            return None;
        }
        let mut m = Message {
            jsonrpc: v.str_or("jsonrpc", ""),
            id: v.get("id").filter(|x| !matches!(x, Value::Null)).cloned(),
            method: v.str_or("method", ""),
            params: v
                .get("params")
                .filter(|x| !matches!(x, Value::Null))
                .cloned(),
            result: v.get("result").cloned(),
            error: None,
        };
        if let Some(e) = v.get("error").filter(|x| !matches!(x, Value::Null)) {
            m.error = RpcError::from_json(e).or(Some(RpcError {
                code: 0,
                message: String::new(),
                data: None,
            }));
        }
        if m.method.is_empty() && m.id.is_none() {
            return None;
        }
        Some(m)
    }
}

/// Reads one newline-delimited frame as a message, dropping anything that is
/// not a JSON-RPC message.
pub fn parse_frame(text: &str) -> Result<Message, ()> {
    let v = json::parse(text).map_err(|_| ())?;
    Message::from_json(&v).ok_or(())
}

/// Reads one body that holds a message or a batch of them. A frame that is
/// not JSON-RPC is dropped, never fatal.
pub fn decode_frames(raw: &[u8]) -> Vec<Message> {
    let text = String::from_utf8_lossy(raw);
    let Ok(v) = json::parse(text.trim()) else {
        return Vec::new();
    };
    let items: Vec<Value> = match v {
        Value::Arr(a) => a,
        other => vec![other],
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(m) = Message::from_json(&item) {
            out.push(m);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_request_and_a_batch() {
        let m = Message {
            jsonrpc: "2.0".into(),
            id: Some(Value::Int(3)),
            method: "tools/list".into(),
            params: Some(obj(vec![])),
            result: None,
            error: None,
        };
        let v = m.to_json();
        let back = Message::from_json(&v).unwrap();
        assert_eq!(back.method, "tools/list");
        assert_eq!(back.int_id(), Some(3));
        let batch = br#"[{"jsonrpc":"2.0","id":1,"result":{}},{"jsonrpc":"2.0","method":"x"}]"#;
        assert_eq!(decode_frames(batch).len(), 2);
        assert!(decode_frames(b"not json").is_empty());
    }
}
