//! web_search: reach the provider the config names, share the whole character
//! budget across its results and cut the answer like every other tool.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::json::Value;
use crate::search::{self, Query};
use crate::tools::truncate::truncate;
use crate::tools::{Result_, Runner};

impl Runner {
    pub fn web_search(
        &self,
        args: &Value,
        cancel: &Arc<AtomicBool>,
    ) -> std::result::Result<Result_, String> {
        let query_text = args.opt_str("query").unwrap_or_default();
        if query_text.trim().is_empty() {
            return Err("web_search needs a query".into());
        }
        let cfg = self.search.lock().unwrap().clone().unwrap_or_default();
        if !cfg.enabled() {
            return Err("Web search is off: name a provider in Search settings".into());
        }
        let Some(account) = cfg.account().cloned() else {
            return Err("Web search is off: name a provider in Search settings".into());
        };
        let Some(provider) = search::build(&cfg.provider, &account.url, &account.key, cfg.timeout)
        else {
            return Err(format!("No search provider named {}", cfg.provider));
        };
        let q = Query {
            text: query_text,
            hits: args
                .opt_int("hits")
                .unwrap_or(cfg.max_hits)
                .clamp(1, cfg.max_hits.max(1)) as usize,
            full: args.opt_bool("full").unwrap_or(false),
            chars: cfg.max_chars as usize,
            since: args.opt_str("since").unwrap_or_default(),
        };
        let res = provider.search(&q, cancel).map_err(|e| e.to_string())?;
        let mut out = String::new();
        for (i, h) in res.hits.iter().enumerate() {
            out.push_str(&format!(
                "[{}] {}\n{}\n{}\n\n",
                i + 1,
                h.title,
                h.url,
                h.body
            ));
        }
        if res.dropped > 0 {
            out.push_str(&format!(
                "{} hits had no address and were dropped\n",
                res.dropped
            ));
        }
        if out.is_empty() {
            out = "No results.\n".to_string();
        }
        let (output, truncated) = truncate(&out, self.output_limit);
        Ok(Result_ {
            output,
            truncated,
            ..Default::default()
        })
    }
}
