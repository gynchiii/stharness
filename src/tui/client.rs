//! The TUI's HTTP client: one bearer-authenticated wrapper over crate::http.

use std::sync::Arc;

use crate::http::{self, ClientRequest, Url};
use crate::json::{self, obj, s, Value};

#[derive(Clone)]
pub struct Client {
    pub base: String,
    pub token: String,
}

impl Client {
    pub fn new(base: &str, token: &str) -> Client {
        Client {
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
        }
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> std::result::Result<Value, String> {
        let mut req = ClientRequest::new(method, &format!("{}{}", self.base, path))
            .header("Authorization", &format!("Bearer {}", self.token))
            .header("Accept", "application/json");
        req.header_timeout = std::time::Duration::from_secs(30);
        if let Some(b) = body {
            req.headers
                .push(("Content-Type".into(), "application/json".into()));
            req.body = Some(json::write_compact(b).into_bytes());
        }
        let (status, _, raw) = http::fetch(&req).map_err(|e| {
            format!(
                "The harness is not reachable at {} ({}): {}",
                self.base, e.message, e.message
            )
        })?;
        let text = String::from_utf8_lossy(&raw).to_string();
        if status >= 400 {
            let msg = json::parse(&text)
                .ok()
                .and_then(|v| v.opt_str("error"))
                .unwrap_or_else(|| format!("the server answered {}", status));
            return Err(msg);
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        json::parse(&text).map_err(|e| {
            format!(
                "Read {}: the harness sent a reply that is not JSON: {}",
                path, e
            )
        })
    }

    pub fn state(&self) -> std::result::Result<Value, String> {
        self.request("GET", "/api/state", None)
    }

    pub fn sessions(&self, project: &str) -> std::result::Result<Value, String> {
        let q = if project.is_empty() {
            String::new()
        } else {
            format!("?project={}", Url::query_value(project))
        };
        self.request("GET", &format!("/api/sessions{}", q), None)
    }

    pub fn session(&self, id: &str) -> std::result::Result<Value, String> {
        self.request("GET", &format!("/api/sessions/{}", id), None)
    }

    pub fn create_session(&self, project: &str) -> std::result::Result<Value, String> {
        let b = obj(vec![("project", s(project))]);
        self.request("POST", "/api/sessions", Some(&b))
    }

    pub fn send(
        &self,
        id: &str,
        text: &str,
        files: &[String],
    ) -> std::result::Result<Value, String> {
        let b = obj(vec![
            ("text", s(text)),
            ("files", Value::Arr(files.iter().map(|f| s(f)).collect())),
        ]);
        self.request("POST", &format!("/api/sessions/{}/message", id), Some(&b))
    }

    pub fn stop(&self, id: &str) -> std::result::Result<Value, String> {
        self.request("POST", &format!("/api/sessions/{}/stop", id), None)
    }

    pub fn compact(&self, id: &str) -> std::result::Result<Value, String> {
        self.request("POST", &format!("/api/sessions/{}/compact", id), None)
    }

    pub fn undo(&self, id: &str) -> std::result::Result<Value, String> {
        self.request("POST", &format!("/api/sessions/{}/undo", id), None)
    }

    pub fn rename(&self, id: &str, title: &str) -> std::result::Result<Value, String> {
        let b = obj(vec![("title", s(title))]);
        self.request("PUT", &format!("/api/sessions/{}", id), Some(&b))
    }

    pub fn delete_session(&self, id: &str) -> std::result::Result<Value, String> {
        self.request("DELETE", &format!("/api/sessions/{}", id), None)
    }

    pub fn set_mode(&self, id: &str, mode: &str) -> std::result::Result<Value, String> {
        let b = obj(vec![("mode", s(mode))]);
        self.request("PUT", &format!("/api/sessions/{}/mode", id), Some(&b))
    }

    pub fn set_permissions(&self, id: &str, mode: &str) -> std::result::Result<Value, String> {
        let b = obj(vec![("permissions", s(mode))]);
        self.request(
            "PUT",
            &format!("/api/sessions/{}/permissions", id),
            Some(&b),
        )
    }

    pub fn answer_permission(
        &self,
        id: &str,
        decision: &str,
        reason: &str,
    ) -> std::result::Result<Value, String> {
        let b = obj(vec![("decision", s(decision)), ("reason", s(reason))]);
        self.request("POST", &format!("/api/permissions/{}", id), Some(&b))
    }

    pub fn decide(&self, id: &str, body: &Value) -> std::result::Result<Value, String> {
        self.request("POST", &format!("/api/permissions/{}", id), Some(body))
    }

    pub fn answer_question(&self, id: &str, text: &str) -> std::result::Result<Value, String> {
        let b = obj(vec![("text", s(text))]);
        self.request("POST", &format!("/api/questions/{}", id), Some(&b))
    }

    pub fn select_agent(&self, id: &str) -> std::result::Result<Value, String> {
        self.request("POST", &format!("/api/agents/{}/select", id), None)
    }

    pub fn set_config(&self, b: &Value) -> std::result::Result<Value, String> {
        self.request("PUT", "/api/config", Some(b))
    }

    pub fn add_project(&self, path: &str) -> std::result::Result<Value, String> {
        let b = obj(vec![("path", s(path))]);
        self.request("POST", "/api/projects", Some(&b))
    }

    pub fn mcp(&self) -> std::result::Result<Value, String> {
        self.request("GET", "/api/mcp", None)
    }

    pub fn put_mcp(&self, servers: &Value) -> std::result::Result<Value, String> {
        let b = obj(vec![("servers", servers.clone())]);
        self.request("PUT", "/api/mcp", Some(&b))
    }

    pub fn probe_mcp(&self, body: &Value) -> std::result::Result<Value, String> {
        self.request("POST", "/api/mcp/probe", Some(body))
    }

    pub fn project_files(&self, project: &str, q: &str) -> std::result::Result<Value, String> {
        let url = format!(
            "/api/projects/files?project={}&q={}",
            Url::query_value(project),
            Url::query_value(q)
        );
        self.request("GET", &url, None)
    }

    pub fn git_status(&self, project: &str) -> std::result::Result<Value, String> {
        let url = format!("/api/git?project={}", Url::query_value(project));
        self.request("GET", &url, None)
    }

    pub fn git_log(&self, project: &str) -> std::result::Result<Value, String> {
        let url = format!("/api/git/log?project={}", Url::query_value(project));
        self.request("GET", &url, None)
    }

    pub fn git_show(&self, project: &str, hash: &str) -> std::result::Result<Value, String> {
        let url = format!(
            "/api/git/show?project={}&hash={}",
            Url::query_value(project),
            Url::query_value(hash)
        );
        self.request("GET", &url, None)
    }

    pub fn git_branches(&self, project: &str) -> std::result::Result<Value, String> {
        let url = format!("/api/git/branches?project={}", Url::query_value(project));
        self.request("GET", &url, None)
    }

    pub fn git_patch(&self, project: &str) -> std::result::Result<Value, String> {
        let url = format!("/api/git/patch?project={}", Url::query_value(project));
        self.request("GET", &url, None)
    }

    pub fn git_action(&self, op: &str, body: &Value) -> std::result::Result<Value, String> {
        self.request("POST", &format!("/api/git/{}", op), Some(body))
    }

    pub fn memory(&self) -> std::result::Result<Value, String> {
        self.request("GET", "/api/memory", None)
    }

    pub fn allowlist(&self, project: &str) -> std::result::Result<Value, String> {
        let url = format!("/api/allowlist?project={}", Url::query_value(project));
        self.request("GET", &url, None)
    }

    pub fn set_effort(&self, id: &str, effort: &str) -> std::result::Result<Value, String> {
        let b = obj(vec![("effort", s(effort))]);
        self.request("PUT", &format!("/api/sessions/{}/effort", id), Some(&b))
    }

    pub fn resend(&self, id: &str, seq: i64) -> std::result::Result<Value, String> {
        let b = obj(vec![("seq", Value::Int(seq))]);
        self.request("POST", &format!("/api/sessions/{}/resend", id), Some(&b))
    }

    /// The URL of the event stream for a session.
    pub fn events_url(&self, session: &str) -> String {
        if session.is_empty() {
            format!("{}/api/events", self.base)
        } else {
            format!(
                "{}/api/events?session={}",
                self.base,
                Url::query_value(session)
            )
        }
    }
}

/// Start an SSE reader thread feeding decoded events into a channel.
pub fn start_events(
    base: String,
    token: String,
    session: String,
    tx: std::sync::mpsc::Sender<Value>,
) -> Arc<std::sync::atomic::AtomicBool> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = stop.clone();
    std::thread::spawn(move || {
        let client = Client::new(&base, &token);
        let c = crate::llm::new_cancel();
        let url = client.events_url(&session);
        let mut req = ClientRequest::new("GET", &url)
            .header("Authorization", &format!("Bearer {}", token))
            .header("Accept", "text/event-stream");
        req.header_timeout = std::time::Duration::from_secs(30);
        let Ok(mut resp) = http::send(&req) else {
            return;
        };
        let mut pending = Vec::<u8>::new();
        let mut buf = [0u8; 4096];
        loop {
            if stop2.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            let n = match resp.next_chunk(&mut buf, std::time::Duration::from_secs(30), &c) {
                Ok(n) => n,
                Err(_) => break,
            };
            if n == 0 {
                break;
            }
            pending.extend_from_slice(&buf[..n]);
            loop {
                let Some(pos) = pending.iter().position(|&b| b == b'\n') else {
                    break;
                };
                let mut line: Vec<u8> = pending.drain(..=pos).collect();
                if line.last() == Some(&b'\n') {
                    line.pop();
                }
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if let Some(rest) = line.strip_prefix(b"data:") {
                    let text = String::from_utf8_lossy(rest).trim().to_string();
                    if let Ok(v) = json::parse(&text) {
                        if tx.send(v).is_err() {
                            return;
                        }
                    }
                }
            }
        }
    });
    stop
}
