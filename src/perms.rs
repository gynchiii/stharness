//! The permission broker decides and blocks: Evaluate applies the static policy
//! without blocking, Ask registers a pending request and waits for Resolve.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::config::config::{self};
use crate::config::Store;
use crate::json::{self, obj, s, Value};
use crate::store::PermissionRecord;
use crate::Result as CrateResult;

pub const ACTION_ALLOW: &str = "allow";
pub const ACTION_PROMPT: &str = "prompt";

pub const DECIDE_ONCE: &str = "once";
pub const DECIDE_ALWAYS: &str = "always";
pub const DECIDE_DENY: &str = "deny";

pub const ERR_NO_SUCH_REQUEST: &str = "That decision is no longer pending: the turn moved on";
pub const ERR_SESSION_CANCELED: &str = "the session was stopped";

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub id: String,
    pub session_id: String,
    pub route: String,
    pub agent: String,
    pub project: String,
    pub tool: String,
    pub command: String,
    pub path: String,
    pub prefix: String,
    pub args: String,
    pub description: String,
    pub server: String,
    pub mcp_tool: String,
    pub created: String,
}

impl Request {
    pub fn route(&self) -> &str {
        if self.route.is_empty() {
            &self.session_id
        } else {
            &self.route
        }
    }

    pub fn to_json(&self) -> Value {
        let mut f = vec![
            ("id", s(&self.id)),
            ("session", s(&self.session_id)),
            ("project", s(&self.project)),
            ("tool", s(&self.tool)),
            ("prefix", s(&self.prefix)),
            ("args", s(&self.args)),
            ("created", s(&self.created)),
        ];
        if !self.route.is_empty() {
            f.push(("route", s(&self.route)));
        }
        if !self.agent.is_empty() {
            f.push(("agent", s(&self.agent)));
        }
        if !self.command.is_empty() {
            f.push(("command", s(&self.command)));
        }
        if !self.path.is_empty() {
            f.push(("path", s(&self.path)));
        }
        if !self.description.is_empty() {
            f.push(("description", s(&self.description)));
        }
        if !self.server.is_empty() {
            f.push(("server", s(&self.server)));
        }
        if !self.mcp_tool.is_empty() {
            f.push(("mcp_tool", s(&self.mcp_tool)));
        }
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Decision {
    pub kind: String,
    pub prefix: String,
    pub reason: String,
    pub note: String,
}

pub fn new_request_id() -> String {
    let mut buf = [0u8; 8];
    if crate::fill_random(&mut buf).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        buf = nanos.to_le_bytes();
    }
    let mut h: u64 = 0xcbf29ce484222325;
    for b in buf {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("req_{:016x}", h)
}

type Waiter = Arc<(
    Mutex<Option<std::result::Result<Decision, String>>>,
    Condvar,
)>;

pub type Emit = Arc<dyn Fn(&str, &Request) + Send + Sync>;

pub struct Broker {
    cfg: Arc<Store>,
    emit: Option<Emit>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    wait: HashMap<String, Waiter>,
    pending: HashMap<String, Request>,
    by_s: HashMap<String, Vec<String>>,
    by_route: HashMap<String, Vec<String>>,
}

impl Broker {
    pub fn new(cfg: Arc<Store>, emit: Option<Emit>) -> Broker {
        Broker {
            cfg,
            emit,
            state: Mutex::new(State::default()),
        }
    }

    /// Apply the static policy without blocking.
    pub fn evaluate(
        &self,
        project: &str,
        tool: &str,
        command: &str,
        path: &str,
        outside: bool,
        mode: &str,
    ) -> String {
        if mode == config::MODE_FULL {
            return ACTION_ALLOW.into();
        }
        let auto = mode == config::MODE_ALLOWLIST;
        if tool.starts_with("mcp__") {
            if auto && self.cfg.mcp_allows(tool) {
                return ACTION_ALLOW.into();
            }
            return ACTION_PROMPT.into();
        }
        match tool {
            "read" | "read_image" | "grep" => {
                if outside {
                    ACTION_PROMPT.into()
                } else {
                    ACTION_ALLOW.into()
                }
            }
            "processes" | "todo_write" | "write_plan" | "ask_user_question" | "exit_plan_mode"
            | "subagent" | "send_message" => ACTION_ALLOW.into(),
            "write" | "edit" => {
                if auto && !outside && !under_git(project, path) {
                    ACTION_ALLOW.into()
                } else {
                    ACTION_PROMPT.into()
                }
            }
            "web_search" | "web_fetch" => {
                if auto {
                    ACTION_ALLOW.into()
                } else {
                    ACTION_PROMPT.into()
                }
            }
            "bash" => {
                if !auto {
                    return ACTION_PROMPT.into();
                }
                if has_operator(command) {
                    return ACTION_PROMPT.into();
                }
                if self.cfg.allow_match(project, command).is_some() {
                    ACTION_ALLOW.into()
                } else {
                    ACTION_PROMPT.into()
                }
            }
            _ => ACTION_PROMPT.into(),
        }
    }

    /// Register a pending request, publish it and block until answered or
    /// cancelled. A cancel flag is checked while waiting.
    pub fn ask(&self, mut r: Request, cancel: &Arc<AtomicBool>) -> CrateResult<Decision> {
        if r.id.is_empty() {
            r.id = new_request_id();
        }
        if r.created.is_empty() {
            r.created = crate::store::now_rfc3339();
        }
        let waiter: Waiter = Arc::new((Mutex::new(None), Condvar::new()));
        {
            let mut st = self.state.lock().unwrap();
            st.wait.insert(r.id.clone(), waiter.clone());
            st.pending.insert(r.id.clone(), r.clone());
            st.by_s
                .entry(r.session_id.clone())
                .or_default()
                .push(r.id.clone());
            let route = r.route().to_string();
            st.by_route.entry(route).or_default().push(r.id.clone());
        }
        if let Some(emit) = &self.emit {
            emit(r.route(), &r);
        }
        let (lock, cv) = &*waiter;
        let mut guard = lock.lock().unwrap();
        loop {
            if let Some(res) = guard.take() {
                return match res {
                    Ok(d) => Ok(d),
                    Err(msg) => Err(msg.into()),
                };
            }
            if cancel.load(Ordering::Relaxed) {
                drop(guard);
                self.forget(&r.id, &r.session_id);
                return Err(ERR_SESSION_CANCELED.into());
            }
            let (g, _) = cv
                .wait_timeout(guard, std::time::Duration::from_millis(100))
                .unwrap();
            guard = g;
        }
    }

    /// Answer a pending request. An unknown id is what a second click gives.
    pub fn resolve(&self, id: &str, mut d: Decision) -> CrateResult<()> {
        let (waiter, req) = {
            let mut st = self.state.lock().unwrap();
            let waiter = st.wait.remove(id);
            let req = st.pending.remove(id);
            if let Some(r) = &req {
                drop_id(&mut st, r, id);
            }
            match (waiter, req) {
                (Some(w), Some(r)) => (w, r),
                _ => return Err(ERR_NO_SUCH_REQUEST.into()),
            }
        };
        if d.kind == DECIDE_ALWAYS && !req.server.is_empty() {
            if let Err(e) = self.cfg.allow_mcp(&req.server, &req.mcp_tool) {
                d.kind = DECIDE_ONCE.into();
                d.note = format!(
                    "save mcp.json: {}: the tool ran, but the rule was not kept",
                    e
                );
            }
        } else if d.kind == DECIDE_ALWAYS {
            if let Err(e) = self.cfg.add_allow(&req.project, &d.prefix) {
                d.kind = DECIDE_ONCE.into();
                d.note = format!(
                    "save allowlist: {}: the command ran, but the rule was not kept",
                    e
                );
            }
        }
        let (lock, cv) = &*waiter;
        *lock.lock().unwrap() = Some(Ok(d));
        cv.notify_all();
        Ok(())
    }

    pub fn lookup(&self, id: &str) -> Option<Request> {
        self.state.lock().unwrap().pending.get(id).cloned()
    }

    pub fn pending(&self, session_id: &str) -> Vec<Request> {
        let st = self.state.lock().unwrap();
        st.by_route
            .get(session_id)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| st.pending.get(id).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Cancel every pending request for a session.
    pub fn cancel_session(&self, session_id: &str, message: &str) {
        let mut st = self.state.lock().unwrap();
        let ids = st.by_s.remove(session_id).unwrap_or_default();
        for id in ids {
            if let Some(w) = st.wait.remove(&id) {
                let (lock, cv) = &*w;
                *lock.lock().unwrap() = Some(Err(message.to_string()));
                cv.notify_all();
            }
            if let Some(r) = st.pending.remove(&id) {
                drop_id(&mut st, &r, &id);
            }
        }
    }

    /// Cancel every pending request.
    pub fn cancel_all(&self) {
        let mut st = self.state.lock().unwrap();
        for (_, w) in st.wait.drain() {
            let (lock, cv) = &*w;
            *lock.lock().unwrap() = Some(Err(ERR_SESSION_CANCELED.to_string()));
            cv.notify_all();
        }
        st.pending.clear();
        st.by_s.clear();
        st.by_route.clear();
    }

    fn forget(&self, id: &str, session_id: &str) {
        let mut st = self.state.lock().unwrap();
        if let Some(r) = st.pending.remove(id) {
            drop_id(&mut st, &r, id);
        }
        st.wait.remove(id);
        if let Some(list) = st.by_s.get_mut(session_id) {
            list.retain(|x| x != id);
        }
    }
}

fn drop_id(st: &mut State, r: &Request, id: &str) {
    if let Some(list) = st.by_s.get_mut(&r.session_id) {
        list.retain(|x| x != id);
    }
    let route = r.route().to_string();
    if let Some(list) = st.by_route.get_mut(&route) {
        list.retain(|x| x != id);
    }
}

/// Shell operators are a substring scan: ; & | > < backtick, $(, newline, CR.
pub fn has_operator(command: &str) -> bool {
    command.contains(';')
        || command.contains('&')
        || command.contains('|')
        || command.contains('>')
        || command.contains('<')
        || command.contains('`')
        || command.contains("$(")
        || command.contains('\n')
        || command.contains('\r')
}

/// True when the path under the project passes through a .git folder, before
/// or after its links are followed.
pub fn under_git(project: &str, path: &str) -> bool {
    let abs = std::path::absolute(path).unwrap_or_else(|_| std::path::PathBuf::from(path));
    if abs.components().any(|c| c.as_os_str() == ".git") {
        return true;
    }
    let real = std::fs::canonicalize(&abs).unwrap_or(abs);
    if real.components().any(|c| c.as_os_str() == ".git") {
        return true;
    }
    let _ = project;
    false
}

/// Record a permission decision onto an entry record.
pub fn record_from(r: &Request, d: &Decision) -> PermissionRecord {
    PermissionRecord {
        id: r.id.clone(),
        tool: r.tool.clone(),
        command: r.command.clone(),
        path: r.path.clone(),
        decision: d.kind.clone(),
        prefix: d.prefix.clone(),
        reason: d.reason.clone(),
    }
}

pub fn decision_from_json(v: &Value) -> Decision {
    Decision {
        kind: v.str_or("decision", ""),
        prefix: v.str_or("prefix", ""),
        reason: v.str_or("reason", ""),
        note: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operator_scan() {
        assert!(has_operator("echo a; echo b"));
        assert!(has_operator("ls | wc"));
        assert!(has_operator("echo $(date)"));
        assert!(!has_operator("git status"));
        assert!(!has_operator("echo ${HOME}"));
    }

    #[test]
    fn evaluate_matrix() {
        let dir = std::env::temp_dir().join(format!("st-perms-{}", std::process::id()));
        let p = crate::config::paths::discover_paths_in(&dir);
        p.ensure_dirs().unwrap();
        let store = Arc::new(crate::config::store::open(p.clone()).unwrap());
        let b = Broker::new(store, None);
        assert_eq!(
            b.evaluate("/p", "bash", "ls", "", false, "full"),
            ACTION_ALLOW
        );
        assert_eq!(
            b.evaluate("/p", "bash", "ls", "", false, "ask"),
            ACTION_PROMPT
        );
        assert_eq!(b.evaluate("/p", "read", "", "", false, "ask"), ACTION_ALLOW);
        assert_eq!(b.evaluate("/p", "read", "", "", true, "ask"), ACTION_PROMPT);
        assert_eq!(
            b.evaluate("/p", "write", "", "/p/a", false, "allowlist"),
            ACTION_ALLOW
        );
        assert_eq!(
            b.evaluate("/p", "bash", "ls; rm", "", false, "allowlist"),
            ACTION_PROMPT
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ask_blocks_until_resolved() {
        let dir = std::env::temp_dir().join(format!("st-perms-ask-{}", std::process::id()));
        let p = crate::config::paths::discover_paths_in(&dir);
        p.ensure_dirs().unwrap();
        let store = Arc::new(crate::config::store::open(p.clone()).unwrap());
        let b = Arc::new(Broker::new(store, None));
        let cancel = Arc::new(AtomicBool::new(false));
        let b2 = b.clone();
        let cancel2 = cancel.clone();
        let h = std::thread::spawn(move || {
            b2.ask(
                Request {
                    session_id: "s1".into(),
                    project: "/p".into(),
                    tool: "bash".into(),
                    command: "ls".into(),
                    ..Default::default()
                },
                &cancel2,
            )
        });
        let mut id = String::new();
        for _ in 0..100 {
            let pending = b.pending("s1");
            if let Some(r) = pending.first() {
                id = r.id.clone();
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!id.is_empty());
        b.resolve(
            &id,
            Decision {
                kind: DECIDE_ONCE.into(),
                ..Default::default()
            },
        )
        .unwrap();
        let d = h.join().unwrap().unwrap();
        assert_eq!(d.kind, DECIDE_ONCE);
        assert!(b
            .resolve(
                &id,
                Decision {
                    kind: DECIDE_ONCE.into(),
                    ..Default::default()
                }
            )
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_releases_a_blocked_ask() {
        let dir = std::env::temp_dir().join(format!("st-perms-cancel-{}", std::process::id()));
        let p = crate::config::paths::discover_paths_in(&dir);
        p.ensure_dirs().unwrap();
        let store = Arc::new(crate::config::store::open(p.clone()).unwrap());
        let b = Arc::new(Broker::new(store, None));
        let cancel = Arc::new(AtomicBool::new(false));
        let b2 = b.clone();
        let cancel2 = cancel.clone();
        let h = std::thread::spawn(move || {
            b2.ask(
                Request {
                    session_id: "s1".into(),
                    ..Default::default()
                },
                &cancel2,
            )
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        b.cancel_session("s1", ERR_SESSION_CANCELED);
        assert!(h.join().unwrap().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn request_serialises() {
        let r = Request {
            id: "r1".into(),
            session_id: "s".into(),
            tool: "bash".into(),
            ..Default::default()
        };
        let text = json::write_compact(&r.to_json());
        assert!(text.contains("\"tool\":\"bash\""));
    }
}
