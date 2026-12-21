//! Exa: one request returns the excerpts that answer the query. The character
//! limit goes to the endpoint so it selects fewer excerpts rather than
//! returning a page to be cut here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::http::{self, ClientRequest};
use crate::json::{self, Value};
use crate::Result as CrateResult;

use super::{Hit, Provider, Query, Results, MODE_EXCERPTS, MODE_FULL};

pub struct Exa {
    pub base: String,
    pub key: String,
    pub timeout: Duration,
}

impl Provider for Exa {
    fn name(&self) -> String {
        "exa".into()
    }

    fn search(&self, q: &Query, cancel: &AtomicBool) -> CrateResult<Results> {
        if q.text.trim().is_empty() {
            return Err("The query is empty: say what to look for"
                .to_string()
                .into());
        }
        let chars = if q.chars > 0 { q.chars } else { 4000 };
        let hits = if q.hits > 0 { q.hits } else { 10 };
        let per = (chars / hits.max(1)).max(200);
        let contents = if q.full {
            json::obj(vec![
                ("text", json::Value::Bool(true)),
                ("livecrawl", json::s("fallback")),
            ])
        } else {
            json::obj(vec![
                (
                    "text",
                    json::obj(vec![("maxCharacters", json::i(per as i64))]),
                ),
                (
                    "highlights",
                    json::obj(vec![("maxCharacters", json::i(per as i64))]),
                ),
            ])
        };
        let mut body_fields = vec![
            ("query", json::s(&q.text)),
            ("numResults", json::i(hits as i64)),
            ("type", json::s("auto")),
            ("contents", contents),
        ];
        if !q.since.trim().is_empty() {
            body_fields.push((
                "startPublishedDate",
                json::s(format!("{}T00:00:00.000Z", q.since.trim())),
            ));
        }
        let body = json::write_compact(&json::obj(body_fields));
        let mut req = ClientRequest::new("POST", &format!("{}/search", self.base))
            .header("Content-Type", "application/json")
            .header("x-api-key", &self.key)
            .header("User-Agent", "stharness/0.1")
            .body(body.into_bytes());
        req.header_timeout = self.timeout;
        let (status, _, raw) = http::fetch_cancel(&req, cancel).map_err(|e| e.message)?;
        if cancel.load(Ordering::Relaxed) {
            return Err("search canceled".to_string().into());
        }
        if status == 401 {
            return Err("Exa refused the API key: set it in Search settings"
                .to_string()
                .into());
        }
        if status == 402 {
            return Err("Exa refused the request: check the plan or the query budget".into());
        }
        if status != 200 {
            return Err(format!("Exa answered {}", status).into());
        }
        let v = json::parse_bytes(&raw)
            .map_err(|e| format!("Exa sent a reply that is not JSON: {}", e))?;
        Ok(parse_results(&v, q.full, chars))
    }

    fn check(&self, cancel: &AtomicBool) -> CrateResult<()> {
        if self.key.trim().is_empty() {
            return Err("Set the Exa API key first".into());
        }
        let q = Query {
            text: "test".into(),
            hits: 1,
            full: false,
            chars: 200,
            since: String::new(),
        };
        self.search(&q, cancel).map(|_| ())
    }
}

fn parse_results(v: &Value, full: bool, chars: usize) -> Results {
    let mut out = Results {
        hits: Vec::new(),
        mode: if full { MODE_FULL } else { MODE_EXCERPTS }.to_string(),
        chars,
        dropped: 0,
    };
    let items = v.get("results").and_then(|r| r.as_arr()).unwrap_or(&[]);
    for item in items {
        let url = item.str_or("url", "");
        if url.trim().is_empty() {
            out.dropped += 1;
            continue;
        }
        let title = item.str_or("title", "");
        let published = item
            .opt_str("publishedDate")
            .or_else(|| item.opt_str("published_date"))
            .unwrap_or_default();
        let mut body = String::new();
        if let Some(text) = item.opt_str("text") {
            body = text;
        }
        if let Some(highlights) = item.get("highlights").and_then(|h| h.as_arr()) {
            let joined = highlights
                .iter()
                .filter_map(|h| h.str())
                .collect::<Vec<_>>()
                .join("\n");
            if !joined.is_empty() {
                body = joined;
            }
        }
        if body.trim().is_empty() {
            if let Some(snippet) = item.opt_str("snippet") {
                body = snippet;
            }
        }
        out.hits.push(Hit {
            title: strip_tags(&title),
            url,
            body: strip_tags(&body),
            published,
        });
    }
    out
}

fn strip_tags(s: &str) -> String {
    // Exa wraps highlights in <strong> tags; keep the text.
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}
