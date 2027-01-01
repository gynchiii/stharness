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

    pub fn session_since(&self, id: &str, since_seq: i64) -> std::result::Result<Value, String> {
        self.request(
            "GET",
            &format!("/api/sessions/{}?since_seq={}", id, since_seq),
            None,
        )
    }

    pub fn create_session(&self, project: &str, agent: &str) -> std::result::Result<Value, String> {
        let b = obj(vec![("project", s(project)), ("agent", s(agent))]);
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

    /// Stores pasted image or file bytes in the harness's local uploads
    /// directory and returns the saved path.
    pub fn paste_upload(&self, name: &str, data: &[u8]) -> std::result::Result<String, String> {
        let b = obj(vec![
            ("name", s(name)),
            ("data", s(&crate::base64::encode(data))),
        ]);
        let v = self.request("POST", "/api/fs/paste", Some(&b))?;
        Ok(v.str_or("path", "").to_string())
    }

    pub fn stop(&self, id: &str) -> std::result::Result<Value, String> {
        self.request("POST", &format!("/api/sessions/{}/stop", id), None)
    }

    /// Ask the daemon process to exit cleanly so the next start runs the
    /// binary that is on disk now.
    pub fn shutdown(&self) -> std::result::Result<Value, String> {
        self.request("POST", "/api/shutdown", None)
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

    pub fn set_session_agent(
        &self,
        id: &str,
        agent_id: &str,
    ) -> std::result::Result<Value, String> {
        let b = obj(vec![("agent", s(agent_id))]);
        self.request("PUT", &format!("/api/sessions/{}/agent", id), Some(&b))
    }

    pub fn delete_steer(&self, id: &str, steer: &str) -> std::result::Result<Value, String> {
        self.request(
            "DELETE",
            &format!("/api/sessions/{}/steers/{}", id, steer),
            None,
        )
    }

    pub fn move_steer(
        &self,
        id: &str,
        steer: &str,
        dir: i64,
    ) -> std::result::Result<Value, String> {
        let b = obj(vec![("dir", Value::Int(dir))]);
        self.request(
            "POST",
            &format!("/api/sessions/{}/steers/{}/move", id, steer),
            Some(&b),
        )
    }

    pub fn steer_now(&self, id: &str, steer: &str) -> std::result::Result<Value, String> {
        self.request(
            "POST",
            &format!("/api/sessions/{}/steers/{}/now", id, steer),
            None,
        )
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

fn wait_stop(stop: &Arc<std::sync::atomic::AtomicBool>, d: std::time::Duration) {
    let deadline = std::time::Instant::now() + d;
    while std::time::Instant::now() < deadline {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
}

/// Start an SSE reader thread feeding decoded events into a channel. The
/// thread reconnects at the last applied event id after transport failures,
/// so a dropped stream no longer silences the transcript until a restart.
pub fn start_events(
    base: String,
    token: String,
    session: String,
    from: Option<i64>,
    tx: std::sync::mpsc::Sender<Value>,
) -> Arc<std::sync::atomic::AtomicBool> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = stop.clone();
    std::thread::spawn(move || {
        let client = Client::new(&base, &token);
        let mut last_seq = from;
        let mut fails = 0usize;
        const BACKOFF: [u64; 4] = [500, 1000, 2000, 3000];
        while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
            let mut url = client.events_url(&session);
            if let Some(n) = last_seq {
                let sep = if url.contains('?') { '&' } else { '?' };
                url.push_str(&format!("{}from={}", sep, n));
            }
            let mut req = ClientRequest::new("GET", &url)
                .header("Authorization", &format!("Bearer {}", token))
                .header("Accept", "text/event-stream");
            if let Some(n) = last_seq {
                req.headers.push(("Last-Event-ID".into(), n.to_string()));
            }
            req.header_timeout = std::time::Duration::from_secs(30);
            let mut resp = match http::send(&req) {
                Ok(r) => r,
                Err(_) => {
                    let d = BACKOFF[fails.min(BACKOFF.len() - 1)];
                    fails += 1;
                    wait_stop(&stop2, std::time::Duration::from_millis(d));
                    continue;
                }
            };
            fails = 0;
            let mut pending = Vec::<u8>::new();
            let mut buf = [0u8; 8192];
            loop {
                if stop2.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let n = match resp.next_chunk(&mut buf, std::time::Duration::from_secs(30), &stop2)
                {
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
                    if let Some(rest) = line.strip_prefix(b"id:") {
                        let text = String::from_utf8_lossy(rest).trim().to_string();
                        if let Ok(n) = text.parse::<i64>() {
                            last_seq = Some(last_seq.map(|x| x.max(n)).unwrap_or(n));
                        }
                    } else if let Some(rest) = line.strip_prefix(b"data:") {
                        let text = String::from_utf8_lossy(rest).trim().to_string();
                        if let Ok(v) = json::parse(&text) {
                            if tx.send(v).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
            if stop2.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            wait_stop(&stop2, std::time::Duration::from_millis(BACKOFF[0]));
        }
    });
    stop
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    fn read_request(stream: &mut std::net::TcpStream) -> String {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).unwrap_or(0) == 0 {
                break;
            }
            buf.push(byte[0]);
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    #[test]
    fn shutdown_posts_to_the_shutdown_route_with_the_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let head = read_request(&mut stream);
            seen2.lock().unwrap().push_str(&head);
            let body = "{\"stopping\":true}";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });
        let client = Client::new(&format!("http://{}", addr), "tok");
        let got = client.shutdown().unwrap();
        assert_eq!(got.opt_bool("stopping"), Some(true));
        let head = seen.lock().unwrap().clone();
        assert!(head.starts_with("POST /api/shutdown "), "{}", head);
        assert!(head.contains("Authorization: Bearer tok"), "{}", head);
    }

    #[test]
    fn events_reconnect_from_last_event_id() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for (i, req) in [
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nid: 1\ndata: {\"type\":\"delta\",\"text\":\"a\"}\n\n",
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nid: 2\ndata: {\"type\":\"delta\",\"text\":\"b\"}\n\n",
            ]
            .iter()
            .enumerate()
            {
                let (mut stream, _) = listener.accept().unwrap();
                let head = read_request(&mut stream);
                seen2.lock().unwrap().push(head);
                let _ = stream.write_all(req.as_bytes());
                let _ = stream.flush();
                let _ = i;
            }
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = start_events(
            format!("http://{}", addr),
            "t".into(),
            "s1".into(),
            Some(0),
            tx,
        );
        let first = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(first.str_or("text", ""), "a");
        let second = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(second.str_or("text", ""), "b");
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let heads = seen.lock().unwrap();
        assert_eq!(heads.len(), 2);
        assert!(heads[0].contains("from=0"), "{}", heads[0]);
        assert!(heads[1].contains("from=1"), "{}", heads[1]);
        assert!(heads[1].contains("Last-Event-ID: 1"), "{}", heads[1]);
        let _ = stop;
    }
}
