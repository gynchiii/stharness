//! Live session state: turn status, the stop flag and queued steers.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::json::{self, obj, s, Value};
use crate::store;

pub const STATE_IDLE: &str = "idle";
pub const STATE_PREFLIGHT: &str = "preflight";
pub const STATE_STREAMING: &str = "streaming";
pub const STATE_DECIDING: &str = "deciding";
pub const STATE_EXECUTING: &str = "executing";
pub const STATE_FINAL: &str = "final";
pub const STATE_COMPACTING: &str = "compacting";
pub const STATE_LOADING: &str = "loading";
pub const STATE_STOPPED: &str = "stopped";
pub const STATE_FAILED: &str = "failed";

#[derive(Debug, Clone)]
pub struct Steer {
    pub id: String,
    pub text: String,
    pub attachments: Vec<store::Attachment>,
}

/// Wire shape of one queued message: id, text and its attachments.
pub fn steer_json(st: &Steer) -> Value {
    obj(vec![
        ("id", s(&st.id)),
        ("text", s(&st.text)),
        (
            "attachments",
            Value::Arr(st.attachments.iter().map(store::attachment_json).collect()),
        ),
    ])
}

pub fn steers_json(st: &[Steer]) -> Value {
    Value::Arr(st.iter().map(steer_json).collect())
}

#[derive(Debug, Clone, Default)]
pub struct LiveState {
    pub busy: bool,
    pub status: String,
    pub fill: i64,
    pub steers: Vec<Steer>,
    pub started: Option<Instant>,
}

/// One live conversation. A cancel flag stops the turn thread; the state lock
/// is held for short reads only.
#[derive(Debug, Clone)]
pub struct UndoItem {
    pub path: String,
    pub before: Option<Vec<u8>>,
    pub existed: bool,
}

pub struct Live {
    pub session: Mutex<store::Session>,
    pub state: Mutex<LiveState>,
    pub cancel: Arc<AtomicBool>,
    pub undo: Mutex<Vec<UndoItem>>,
    pub question: Mutex<Option<String>>,
    pub mcp_tools: Mutex<Vec<crate::mcp::manager::Offered>>,
    pub procs: Mutex<Vec<crate::agent::procs::Proc>>,
}

impl Live {
    pub fn new(sess: store::Session) -> Live {
        let fill = crate::agent::engine::compute_fill(&sess);
        Live {
            session: Mutex::new(sess),
            state: Mutex::new(LiveState {
                status: STATE_IDLE.into(),
                fill,
                ..Default::default()
            }),
            cancel: Arc::new(AtomicBool::new(false)),
            undo: Mutex::new(Vec::new()),
            question: Mutex::new(None),
            mcp_tools: Mutex::new(Vec::new()),
            procs: Mutex::new(Vec::new()),
        }
    }

    pub fn status(&self) -> String {
        let st = self.state.lock().unwrap();
        if st.busy {
            st.status.clone()
        } else if st.status == STATE_FAILED || st.status == STATE_STOPPED {
            st.status.clone()
        } else {
            STATE_IDLE.into()
        }
    }

    pub fn busy(&self) -> bool {
        self.state.lock().unwrap().busy
    }

    pub fn state_json(&self) -> Value {
        let st = self.state.lock().unwrap();
        obj(vec![
            ("busy", Value::Bool(st.busy)),
            ("status", s(&st.status)),
            ("fill", Value::Int(st.fill)),
            ("steers", steers_json(&st.steers)),
        ])
    }

    pub fn add_steer(&self, text: &str, attachments: Vec<store::Attachment>) -> String {
        let id = crate::store::new_id();
        let mut st = self.state.lock().unwrap();
        st.steers.push(Steer {
            id: id.clone(),
            text: text.to_string(),
            attachments,
        });
        id
    }

    pub fn has_steers(&self) -> bool {
        !self.state.lock().unwrap().steers.is_empty()
    }

    pub fn delete_steer(&self, id: &str) -> Option<Steer> {
        let mut st = self.state.lock().unwrap();
        let idx = st.steers.iter().position(|x| x.id == id)?;
        Some(st.steers.remove(idx))
    }

    /// Swap a queued message one slot earlier (dir < 0) or later (dir > 0).
    pub fn move_steer(&self, id: &str, dir: i64) -> bool {
        let mut st = self.state.lock().unwrap();
        let Some(idx) = st.steers.iter().position(|x| x.id == id) else {
            return false;
        };
        let target = idx as i64 + if dir < 0 { -1 } else { 1 };
        if target < 0 || target as usize >= st.steers.len() {
            return false;
        }
        st.steers.swap(idx, target as usize);
        true
    }

    /// Move a queued message to the front so the next turn takes it first.
    pub fn front_steer(&self, id: &str) -> bool {
        let mut st = self.state.lock().unwrap();
        let Some(idx) = st.steers.iter().position(|x| x.id == id) else {
            return false;
        };
        if idx > 0 {
            let chosen = st.steers.remove(idx);
            st.steers.insert(0, chosen);
        }
        true
    }

    /// Take the oldest queued steer, for the preflight to absorb.
    pub fn take_steer(&self) -> Option<Steer> {
        let mut st = self.state.lock().unwrap();
        if st.steers.is_empty() {
            None
        } else {
            Some(st.steers.remove(0))
        }
    }

    pub fn wait_idle(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !self.busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A pending ask_user_question answer.
#[derive(Debug, Clone)]
pub struct Question {
    pub id: String,
    pub session_id: String,
    pub question: String,
    pub options: Vec<String>,
}

/// Refuse the wire shape of a permission decision.
pub fn decision_json(d: &crate::perms::Decision) -> Value {
    let mut f = vec![("decision", s(&d.kind))];
    if !d.prefix.is_empty() {
        f.push(("prefix", s(&d.prefix)));
    }
    if !d.reason.is_empty() {
        f.push(("reason", s(&d.reason)));
    }
    if !d.note.is_empty() {
        f.push(("note", s(&d.note)));
    }
    json::obj(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steers_queue_in_order() {
        let live = Live::new(store::Session::default());
        let a = live.add_steer("one", Vec::new());
        live.add_steer("two", Vec::new());
        assert!(!a.is_empty());
        assert_eq!(live.take_steer().unwrap().text, "one");
        assert_eq!(live.take_steer().unwrap().text, "two");
        assert!(live.take_steer().is_none());
    }

    #[test]
    fn steers_reorder_and_delete_by_id() {
        let live = Live::new(store::Session::default());
        let a = live.add_steer("one", Vec::new());
        let b = live.add_steer("two", Vec::new());
        assert!(live.move_steer(&b, -1));
        let order: Vec<String> = live
            .state
            .lock()
            .unwrap()
            .steers
            .iter()
            .map(|x| x.text.clone())
            .collect();
        assert_eq!(order, vec!["two", "one"]);
        assert!(live.front_steer(&a));
        assert_eq!(live.take_steer().unwrap().text, "one");
        assert!(live.delete_steer(&b).is_some());
        assert!(live.delete_steer(&b).is_none());
    }

    #[test]
    fn status_reflects_busy() {
        let live = Live::new(store::Session::default());
        assert_eq!(live.status(), STATE_IDLE);
        {
            let mut st = live.state.lock().unwrap();
            st.busy = true;
            st.status = STATE_STREAMING.into();
        }
        assert_eq!(live.status(), STATE_STREAMING);
        assert!(live.busy());
        assert_eq!(live.cancel.load(Ordering::Relaxed), false);
    }
}
