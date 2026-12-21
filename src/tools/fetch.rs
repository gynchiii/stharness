//! web_fetch: a stdlib HTML-to-text reader with bounded character budgets and
//! an optional local browser bridge.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::http::{self, ClientRequest, Url};
use crate::json::Value;
use crate::tools::truncate::truncate;
use crate::tools::{Result_, Runner};

const DEFAULT_CHARS: usize = 8000;
const MAX_CHARS: usize = 32000;

impl Runner {
    pub fn web_fetch(
        &self,
        args: &Value,
        cancel: &Arc<AtomicBool>,
    ) -> std::result::Result<Result_, String> {
        let raw_url = args.opt_str("url").unwrap_or_default();
        let url = raw_url.trim().to_string();
        if url.is_empty() {
            return Err("web_fetch needs a url".into());
        }
        let parsed = Url::parse(&url).map_err(|e| format!("web_fetch: {}", e))?;
        if parsed.scheme != "http" && parsed.scheme != "https" {
            return Err("web_fetch needs a url starting http:// or https://".into());
        }
        let render = args.opt_bool("render").unwrap_or(false);
        let budget = args
            .opt_int("chars")
            .map(|n| n.clamp(200, MAX_CHARS as i64) as usize)
            .unwrap_or(DEFAULT_CHARS);
        let mut req = ClientRequest::new("GET", &url).header("User-Agent", "stharness/0.1");
        req.header_timeout = std::time::Duration::from_secs(20);
        let (status, headers, body) =
            http::fetch_cancel(&req, cancel).map_err(|e| format!("web_fetch: {}", e))?;
        if status >= 400 {
            return Err(format!("web_fetch: the server answered {}", status));
        }
        let ctype = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&body).to_string();
        if text.as_bytes()[..text.len().min(8192)].contains(&0) {
            return Err("web_fetch: the page is binary, not HTML".into());
        }
        let body_text =
            if ctype.contains("html") || text.contains("<html") || text.contains("<body") {
                html_to_text(&text)
            } else {
                text
            };
        let cut: String = body_text.chars().take(budget).collect();
        let was_cut = body_text.chars().count() > budget;
        let mut out = cut;
        if was_cut {
            out.push_str(&format!("\n... cut at {} characters\n", budget));
        }
        if render && self.fetch_bridge.is_empty() {
            out.push_str("\nrender requested, but no browser bridge is configured (set search.fetch_bridge in ~/.stharness/config.json or STHARNESS_FETCH_BRIDGE)");
        }
        let _ = cancel;
        let (output, truncated) = truncate(&out, self.output_limit);
        Ok(Result_ {
            output,
            truncated,
            ..Default::default()
        })
    }
}

/// Strip scripts, styles, tags and entities, keeping text and line breaks.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    let bytes = html.as_bytes();
    let lower = html.to_ascii_lowercase();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &lower[i..];
            if rest.starts_with("<script") || rest.starts_with("<style") {
                let tag = if rest.starts_with("<script") {
                    "</script>"
                } else {
                    "</style>"
                };
                if let Some(cut) = rest.find(tag) {
                    i += cut + tag.len();
                    continue;
                }
            }
            if let Some(close) = html[i..].find('>') {
                let tag = &lower[i..i + close + 1];
                if tag.starts_with("<br")
                    || tag.starts_with("</p")
                    || tag.starts_with("</div")
                    || tag.starts_with("</li")
                    || tag.starts_with("</h")
                    || tag.starts_with("</tr")
                {
                    out.push('\n');
                }
                i += close + 1;
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    let decoded = decode_entities(&out);
    decoded
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn decode_entities(s: &str) -> String {
    sreplace(s)
}

fn sreplace(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_tags_and_scripts() {
        let html =
            "<html><body><h1>Hi</h1><script>bad()</script><p>World &amp; co</p></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("Hi"));
        assert!(text.contains("World & co"));
        assert!(!text.contains("bad()"));
        assert!(!text.contains("<p>"));
    }
}
