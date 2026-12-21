//! SearXNG: a self-hosted meta search that needs no key. One GET returns the
//! results; the whole character budget is shared across what it returns.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::http::{self, ClientRequest, Url};
use crate::json;
use crate::Result as CrateResult;

use super::{Hit, Provider, Query, Results, MODE_EXCERPTS, MODE_FULL};

pub struct SearXNG {
    pub base: String,
    pub timeout: Duration,
}

impl Provider for SearXNG {
    fn name(&self) -> String {
        "searxng".into()
    }

    fn search(&self, q: &Query, cancel: &AtomicBool) -> CrateResult<Results> {
        if q.text.trim().is_empty() {
            return Err("The query is empty: say what to look for"
                .to_string()
                .into());
        }
        let hits = if q.hits > 0 { q.hits } else { 10 };
        let query = format!(
            "{}/search?format=json&q={}",
            self.base,
            Url::query_value(q.text.trim())
        );
        let query = if !q.since.trim().is_empty() {
            format!(
                "{}&time_range={}",
                query,
                Url::query_value(&time_range(&q.since))
            )
        } else {
            query
        };
        let mut req = ClientRequest::new("GET", &query).header("User-Agent", "stharness/0.1");
        req.header_timeout = self.timeout;
        let (status, _, raw) = http::fetch_cancel(&req, cancel).map_err(|e| e.message)?;
        if cancel.load(Ordering::Relaxed) {
            return Err("search canceled".to_string().into());
        }
        if status != 200 {
            return Err(format!("SearXNG answered {}", status).into());
        }
        let v = json::parse_bytes(&raw)
            .map_err(|e| format!("SearXNG sent a reply that is not JSON: {}", e))?;
        let chars = if q.chars > 0 { q.chars } else { 4000 };
        let mut out = Results {
            hits: Vec::new(),
            mode: if q.full { MODE_FULL } else { MODE_EXCERPTS }.to_string(),
            chars,
            dropped: 0,
        };
        let mut remaining = chars;
        let items = v.get("results").and_then(|r| r.as_arr()).unwrap_or(&[]);
        for item in items {
            if out.hits.len() >= hits {
                break;
            }
            let url = item.str_or("url", "");
            if url.trim().is_empty() {
                out.dropped += 1;
                continue;
            }
            let body = item
                .opt_str("content")
                .or_else(|| item.opt_str("snippet"))
                .unwrap_or_default();
            let body = take_chars(&body, &mut remaining);
            out.hits.push(Hit {
                title: item.str_or("title", ""),
                url,
                body,
                published: item.opt_str("publishedDate").unwrap_or_default(),
            });
        }
        Ok(out)
    }

    fn check(&self, cancel: &AtomicBool) -> CrateResult<()> {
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

fn time_range(since: &str) -> String {
    let s = since.trim();
    let now_year = current_year();
    if let Some(y) = s.get(0..4).and_then(|y| y.parse::<i32>().ok()) {
        if y == now_year {
            return "year".into();
        }
    }
    String::new()
}

fn current_year() -> i32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs / 86400;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as i64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }) as i32
}

fn take_chars(s: &str, remaining: &mut usize) -> String {
    if *remaining == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= *remaining {
        *remaining -= count;
        return s.to_string();
    }
    let cut: String = s.chars().take(*remaining).collect();
    *remaining = 0;
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_range_maps_the_current_year() {
        let y = format!("{}-01-01", current_year());
        assert_eq!(time_range(&y), "year");
        assert_eq!(time_range("1999-01-01"), "");
    }
}
