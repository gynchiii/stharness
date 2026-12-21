//! Shared transport helpers: the JSON GET every backend reads and the error
//! mapping from a non-2xx answer.

use crate::http::{self, ClientRequest};
use crate::json::{self, Value};
use crate::llm::types::*;

/// Request headers: a bearer token, or x-api-key for Anthropic.
pub fn auth_headers(c: &Client, extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if c.protocol == "anthropic" {
        out.push(("x-api-key".into(), c.token.clone()));
        out.push(("anthropic-version".into(), "2026-10-21".into()));
    } else if !c.token.is_empty() {
        out.push(("Authorization".into(), format!("Bearer {}", c.token)));
    }
    for (k, v) in extra {
        out.push((k.to_string(), v.to_string()));
    }
    out
}

pub fn get_json(
    c: &Client,
    op: &str,
    model: &str,
    url: &str,
    cancel: &Cancel,
) -> Result<Value, ApiError> {
    let mut req = ClientRequest::new("GET", url);
    req.header_timeout = c.first_event;
    req.headers = auth_headers(c, &[]);
    let (status, _, body) =
        http::fetch(&req).map_err(|e| classify(op, &c.base_url, model, 0, "", Some(&e)))?;
    let text = String::from_utf8_lossy(&body).to_string();
    if status < 200 || status > 299 {
        let mut e = classify(op, &c.base_url, model, status, &text, None);
        e.body = text.chars().take(8192).collect();
        return Err(e);
    }
    let _ = cancel;
    json::parse(&text).map_err(|err| ApiError {
        kind: KIND_MALFORMED.into(),
        status,
        message: format!("The model server sent a reply that is not JSON: {}", err),
        body: text,
        op: op.into(),
        retry_after: std::time::Duration::ZERO,
    })
}

pub fn post_json(
    c: &Client,
    op: &str,
    model: &str,
    url: &str,
    body: &str,
    extra: &[(&str, &str)],
    timeout: std::time::Duration,
    cancel: &Cancel,
) -> Result<(u16, Vec<(String, String)>, String), ApiError> {
    let mut req = ClientRequest::new("POST", url);
    req.header_timeout = timeout;
    req.headers = auth_headers(c, extra);
    req.headers
        .push(("Content-Type".into(), "application/json".into()));
    req.body = Some(body.as_bytes().to_vec());
    let (status, headers, raw) =
        http::fetch(&req).map_err(|e| classify(op, &c.base_url, model, 0, "", Some(&e)))?;
    let _ = cancel;
    Ok((status, headers, String::from_utf8_lossy(&raw).to_string()))
}
