//! The Engine owns live sessions and runs one turn thread per Send. Every
//! model call and tool call publishes events to the publisher (the SSE hub in
//! a server) and persists the session after each entry.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::agent::event::{self, Publisher};
use crate::agent::session::{Live, LiveState, Question, STATE_COMPACTING};
use crate::agent::session::{
    Steer, STATE_DECIDING, STATE_EXECUTING, STATE_FAILED, STATE_FINAL, STATE_IDLE, STATE_LOADING,
    STATE_PREFLIGHT, STATE_STOPPED, STATE_STREAMING,
};
use crate::config::config::{self, Config};
use crate::config::Store;
use crate::json::{self, Value};
use crate::llm;
use crate::llm::backend::{self, Backend};
use crate::llm::types::*;
use crate::perms::{self, Broker, Request as PermRequest};
use crate::prompts;
use crate::store::{self, CallUsage, Entry, Files, PermissionRecord, Session, Sessions};
use crate::tools::{self, Runner};
use crate::Result as CrateResult;

type AnswerWaiter = Arc<(Mutex<Option<String>>, Condvar)>;

struct QuestionBoard {
    pending: Mutex<HashMap<String, (Question, AnswerWaiter)>>,
}

impl QuestionBoard {
    fn new() -> QuestionBoard {
        QuestionBoard {
            pending: Mutex::new(HashMap::new()),
        }
    }
    fn ask(&self, q: Question, cancel: &Arc<std::sync::atomic::AtomicBool>) -> Option<String> {
        let waiter: AnswerWaiter = Arc::new((Mutex::new(None), Condvar::new()));
        self.pending
            .lock()
            .unwrap()
            .insert(q.id.clone(), (q.clone(), waiter.clone()));
        let (lock, cv) = &*waiter;
        let mut guard = lock.lock().unwrap();
        loop {
            if let Some(ans) = guard.take() {
                self.pending.lock().unwrap().remove(&q.id);
                return Some(ans);
            }
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                self.pending.lock().unwrap().remove(&q.id);
                return None;
            }
            let (g, _) = cv.wait_timeout(guard, Duration::from_millis(100)).unwrap();
            guard = g;
        }
    }
    fn answer(&self, id: &str, text: &str) -> bool {
        let held = self.pending.lock().unwrap();
        if let Some((_, waiter)) = held.get(id) {
            let (lock, cv) = &**waiter;
            *lock.lock().unwrap() = Some(text.to_string());
            cv.notify_all();
            return true;
        }
        false
    }
    fn pending(&self, session_id: &str) -> Vec<Question> {
        self.pending
            .lock()
            .unwrap()
            .values()
            .filter(|(q, _)| q.session_id == session_id || q.session_id.is_empty())
            .map(|(q, _)| q.clone())
            .collect()
    }
}

pub struct Engine {
    cfg: Arc<Store>,
    sessions: Arc<Sessions>,
    files: Arc<Files>,
    pool: Arc<llm::Pool>,
    broker: Arc<Broker>,
    publisher: Mutex<Option<Arc<dyn Publisher>>>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    questions: QuestionBoard,
    me: Mutex<Option<Weak<Engine>>>,
    mcp: Mutex<Option<Arc<crate::mcp::Manager>>>,
    /// Test seam passed to every runner this engine builds.
    #[cfg(test)]
    read_hook: Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>,
}

#[derive(Debug, Clone, Default)]
pub struct Sent {
    pub seq: i64,
    pub busy: bool,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The agent a session runs with: its own selection when that agent still
/// exists, otherwise the configured default for legacy or orphaned sessions.
pub fn session_agent(cfg: &Config, sess: &Session) -> Option<config::Agent> {
    if !sess.agent.is_empty() {
        if let Some(a) = cfg.agent_by_id(&sess.agent) {
            return Some(a.clone());
        }
    }
    cfg.agent().cloned()
}

/// Backoff between chat attempts: 5s, 10s, 15s, 25s, 30s, 45s, 50s, 60s,
/// 75s and finally 90s. When the last wait ends and the request still fails,
/// the turn returns the error instead of retrying forever.
pub const CHAT_RETRY_DELAYS: [Duration; 10] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
    Duration::from_secs(25),
    Duration::from_secs(30),
    Duration::from_secs(45),
    Duration::from_secs(50),
    Duration::from_secs(60),
    Duration::from_secs(75),
    Duration::from_secs(90),
];
pub const RETRY_AFTER_MAX: Duration = Duration::from_secs(90);

/// How often a reply still streaming is written to the partial file.
const PARTIAL_EVERY: Duration = Duration::from_millis(500);

/// Failures worth sending again with the same request: a provider timeout or
/// stalled stream, rate limits, server errors and a model still loading.
pub fn chat_retryable(e: &ApiError) -> bool {
    matches!(
        e.kind.as_str(),
        KIND_STALLED
            | KIND_UPSTREAM
            | KIND_BUSY
            | KIND_MALFORMED
            | KIND_MODEL_LOADING
            | KIND_UNREACHABLE
    )
}

fn chat_retry_wait(delay: Duration, cancel: &std::sync::atomic::AtomicBool) -> bool {
    let deadline = Instant::now() + delay;
    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

fn retry_delay_for(err: &ApiError, attempt: usize) -> Option<Duration> {
    let base = *CHAT_RETRY_DELAYS.get(attempt)?;
    if err.retry_after > RETRY_AFTER_MAX {
        return None;
    }
    if err.retry_after > base {
        Some(err.retry_after)
    } else {
        Some(base)
    }
}

/// turn_start_index is the newest user message that is neither a steer nor a
/// plan carry-on nudge; everything after it belongs to this turn.
fn turn_start_index(entries: &[Entry]) -> usize {
    for (i, e) in entries.iter().enumerate().rev() {
        if e.kind != "user" {
            continue;
        }
        if entry_meta_bool(e, "steer") || entry_meta_bool(e, "continue") {
            continue;
        }
        return i;
    }
    0
}

fn entry_meta_bool(e: &Entry, key: &str) -> bool {
    e.meta
        .iter()
        .any(|(k, v)| k == key && matches!(v, Value::Bool(true)))
}

fn turn_end_index(entries: &[Entry], from: usize) -> Option<usize> {
    (from + 1..entries.len())
        .rev()
        .find(|i| entries[*i].kind == "assistant")
}

fn set_entry_meta(entry: &mut Entry, key: &str, value: Value) {
    if let Some((_, slot)) = entry.meta.iter_mut().find(|(k, _)| k == key) {
        *slot = value;
        return;
    }
    entry.meta.push((key.to_string(), value));
}

/// TurnUsage is what a turn spent, summed over every call its entries recorded
/// after the user message it answers.
#[derive(Debug, Clone, Default)]
struct TurnUsage {
    calls: i64,
    unrecorded: i64,
    stopped: i64,
    prompt: i64,
    completion: i64,
    cached: Option<i64>,
    window: i64,
    first_ms: i64,
    gen_ms: i64,
    total_ms: i64,
    per_second: f64,
    each: Vec<CallUsage>,
}

fn turn_usage_of(entries: &[Entry], from: usize) -> TurnUsage {
    let mut u = TurnUsage::default();
    if from + 1 > entries.len() {
        return u;
    }
    for e in &entries[from + 1..] {
        let Some(c) = &e.usage else {
            continue;
        };
        u.calls += 1;
        u.each.push(c.clone());
        if !c.reported {
            u.unrecorded += 1;
            if c.stopped {
                u.stopped += 1;
            }
            continue;
        }
        u.prompt += c.prompt;
        u.completion += c.completion;
        if let Some(x) = c.cached {
            u.cached = Some(u.cached.unwrap_or(0) + x);
        }
        u.first_ms += c.first_ms;
        u.gen_ms += c.gen_ms;
        u.total_ms += c.total_ms;
        if c.per_second > 0.0 {
            u.per_second = c.per_second;
        }
        if !c.compaction {
            u.window = c.prompt;
        }
    }
    u
}

impl Engine {
    pub fn new(
        cfg: Arc<Store>,
        sessions: Arc<Sessions>,
        files: Arc<Files>,
        pool: Arc<llm::Pool>,
        broker: Arc<Broker>,
    ) -> Arc<Engine> {
        let arc = Arc::new(Engine {
            cfg,
            sessions,
            files,
            pool,
            broker,
            publisher: Mutex::new(None),
            live: Mutex::new(HashMap::new()),
            questions: QuestionBoard::new(),
            me: Mutex::new(None),
            mcp: Mutex::new(None),
            #[cfg(test)]
            read_hook: Mutex::new(None),
        });
        *arc.me.lock().unwrap() = Some(Arc::downgrade(&arc));
        arc
    }

    pub fn set_publisher(&self, p: Arc<dyn Publisher>) {
        *self.publisher.lock().unwrap() = Some(p);
    }

    /// Gives the engine the MCP servers to offer. Called once, before any turn.
    pub fn set_mcp(&self, m: Arc<crate::mcp::Manager>) {
        *self.mcp.lock().unwrap() = Some(m);
    }

    /// The manager set_mcp gave, None when there is none.
    pub fn mcp(&self) -> Option<Arc<crate::mcp::Manager>> {
        self.mcp.lock().unwrap().clone()
    }

    fn mcp_offered(&self, sess: &Session, _cfg: &Config) -> Vec<crate::mcp::manager::Offered> {
        let Some(m) = self.mcp() else {
            return Vec::new();
        };
        let set = if sess.toolset.is_empty() {
            config::TOOLSET_FULL
        } else {
            sess.toolset.as_str()
        };
        if set != config::TOOLSET_FULL && set != config::TOOLSET_CUSTOM {
            return Vec::new();
        }
        let (offered, _notes) = m.tools(&sess.project, Duration::from_secs(30));
        offered
    }

    fn tool_defs_for(
        &self,
        names: &[String],
        offered: &[crate::mcp::manager::Offered],
    ) -> Vec<ToolDef> {
        let mut defs = tools::schemas::tool_defs(names);
        for o in offered {
            if names.iter().any(|n| n == &o.wire) {
                defs.push(ToolDef {
                    name: o.wire.clone(),
                    description: o.description.clone(),
                    parameters: o.schema.clone(),
                });
            }
        }
        defs.retain(|d| names.contains(&d.name));
        defs
    }

    /// Start one bash call with background:true and report its tail via events.
    fn start_background(
        &self,
        live: &Arc<Live>,
        id: &str,
        args: &Value,
        runner: &Runner,
    ) -> std::result::Result<tools::Result_, String> {
        let running = live
            .procs
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.running())
            .count();
        if running >= 8 {
            return Err("This session already has 8 commands running in the background".into());
        }
        let command = args.str_or("command", "");
        let promoted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let on_end = self.proc_end_handler(live, id, promoted);
        let proc = crate::agent::procs::spawn(&command, &runner.shell, &runner.root, on_end)?;
        let started = prompts::bash_started(&proc.id, proc.pid as i64, "");
        {
            let mut held = live.procs.lock().unwrap();
            held.push(proc.clone());
            if held.len() > 32 {
                let cut = held.len() - 32;
                held.drain(..cut);
            }
        }
        let list = live.procs.lock().unwrap().clone();
        self.publish(id, crate::agent::procs::procs_event(&list));
        // A command that already ended before it was listed still gets its
        // notice, since its end callback ran before the list held it.
        self.notify_finished_procs(live, id);
        Ok(tools::Result_ {
            output: started,
            ..Default::default()
        })
    }

    /// Callback for a tracked process ending: publishes the new count and
    /// tells the conversation how each finished process ended. `promoted`
    /// stays false for a foreground bash call that was never moved to the
    /// background, whose own result answers the model instead.
    fn proc_end_handler(
        &self,
        live: &Arc<Live>,
        id: &str,
        promoted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> std::sync::Arc<dyn Fn() + Send + Sync> {
        let pubr = self.publisher.lock().unwrap().clone();
        let sid = id.to_string();
        let live_cb = live.clone();
        let engine = self.me.lock().unwrap().as_ref().and_then(|w| w.upgrade());
        std::sync::Arc::new(move || {
            if !promoted.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let list = live_cb
                .procs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(p) = pubr.clone() {
                p.publish(&sid, crate::agent::procs::procs_event(&list));
            }
            if let Some(e) = engine.clone() {
                e.notify_finished_procs(&live_cb, &sid);
            }
        })
    }

    /// Send the exit notice of every tracked process that ended and has not
    /// been reported yet. Runs outside the procs lock because send may queue
    /// or start a turn.
    fn notify_finished_procs(&self, live: &Arc<Live>, id: &str) {
        let finished: Vec<crate::agent::procs::Proc> = {
            let list = live.procs.lock().unwrap_or_else(|e| e.into_inner());
            list.iter()
                .filter(|p| {
                    !p.running()
                        && !p.silent.load(std::sync::atomic::Ordering::Relaxed)
                        && !p.notified.swap(true, std::sync::atomic::Ordering::SeqCst)
                })
                .cloned()
                .collect()
        };
        for p in finished {
            let _ = self.send(id, &proc_exit_notice(&p), &[]);
        }
    }

    /// Run one foreground bash call: wait for it, and when it outlives the
    /// configured background wait, hand the still-running child to the procs
    /// list so the call returns what was printed so far and the end arrives
    /// as a notice later.
    fn run_bash(
        &self,
        live: &Arc<Live>,
        id: &str,
        args: &Value,
        runner: &Runner,
    ) -> std::result::Result<tools::Result_, String> {
        let command = args.str_or("command", "");
        if command.trim().is_empty() {
            return Err("bash needs a command".into());
        }
        let timeout = runner.bash_timeout(args);
        let after = runner.background_after;
        let wait_for_promotion = if after > Duration::ZERO && after < timeout {
            Some(after)
        } else {
            None
        };
        let promoted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let on_end = self.proc_end_handler(live, id, promoted.clone());
        let watched = crate::agent::procs::watch(&command, &runner.shell, &runner.root, on_end)?;
        let proc = watched.proc.clone();
        let started = Instant::now();
        let mut timed_out = false;
        loop {
            if !proc.running() {
                break;
            }
            if live.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                proc.stop();
                break;
            }
            let elapsed = started.elapsed();
            if let Some(after) = wait_for_promotion {
                if elapsed >= after && proc.running() {
                    promoted.store(true, std::sync::atomic::Ordering::Relaxed);
                    watched
                        .collect
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    live.procs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(proc.clone());
                    let printed = {
                        let bytes = watched.bytes.lock().unwrap_or_else(|e| e.into_inner());
                        String::from_utf8_lossy(&bytes).to_string()
                    };
                    let (head, _) = tools::truncate::truncate(&printed, runner.output_limit);
                    let why = format!("Still running after {}s", after.as_secs());
                    let text =
                        prompts::bash_moved(&why, &proc.id, proc.pid as i64, head.trim_end());
                    let list = live.procs.lock().unwrap().clone();
                    self.publish(id, crate::agent::procs::procs_event(&list));
                    self.notify_finished_procs(live, id);
                    return Ok(tools::Result_ {
                        output: text,
                        ..Default::default()
                    });
                }
            }
            if elapsed > timeout {
                timed_out = true;
                proc.stop();
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        // Let the waiter thread record the exit code and close the pipe.
        let deadline = Instant::now() + Duration::from_secs(2);
        while proc.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let printed = {
            let bytes = watched.bytes.lock().unwrap_or_else(|e| e.into_inner());
            String::from_utf8_lossy(&bytes).to_string()
        };
        let code = *proc.exit.lock().unwrap_or_else(|e| e.into_inner());
        let canceled = live.cancel.load(std::sync::atomic::Ordering::Relaxed);
        Ok(runner.render_bash_result(&printed, code, canceled, timed_out, timeout))
    }

    fn execute_mcp(
        &self,
        live: &Arc<Live>,
        name: &str,
        args: &Value,
        cfg: &Config,
    ) -> std::result::Result<tools::Result_, String> {
        let Some(m) = self.mcp() else {
            return Err(format!(
                "no tool named {}: no MCP server offers it this turn",
                name
            ));
        };
        let offered = live
            .mcp_tools
            .lock()
            .unwrap()
            .iter()
            .find(|o| o.wire == name)
            .cloned();
        let Some(o) = offered else {
            return Err(format!(
                "no tool named {}: no MCP server offers it this turn",
                name
            ));
        };
        let (mode, project) = {
            let s = live.session.lock().unwrap();
            (s.mode.clone(), s.project.clone())
        };
        if mode == config::WORK_PLAN && !o.read_only {
            return Err(format!("{} is not available in plan mode", name));
        }
        match m.call(&project, &o.server, &o.tool, args, cfg.command_timeout) {
            Ok(r) => {
                let (out, cut) =
                    tools::truncate::truncate(&r.text, cfg.output_limit_bytes as usize);
                Ok(tools::Result_ {
                    output: out,
                    exit_code: None,
                    truncated: cut,
                    is_error: r.is_error,
                    ..Default::default()
                })
            }
            Err(e) => Err(e.message),
        }
    }

    fn publish(&self, session_id: &str, ev: Value) {
        if let Some(p) = self.publisher.lock().unwrap().clone() {
            p.publish(session_id, ev);
        }
    }

    /// Record a visible status entry the model does not read back, so an
    /// event the transcript should keep stays after the notice fades.
    fn note_status(&self, live: &Live, id: &str, text: &str) {
        let entry = {
            let mut sess = live.session.lock().unwrap_or_else(|e| e.into_inner());
            let seq = next_seq(&sess);
            let mut entry = Entry {
                kind: "status".into(),
                role: "system".into(),
                content: text.to_string(),
                in_context: false,
                visible: true,
                at: store::now_rfc3339(),
                ..Default::default()
            };
            entry.seq = seq;
            sess.entries.push(entry.clone());
            entry
        };
        let _ = self.save(live);
        self.publish(id, event::message_event(&entry));
    }

    pub fn broker(&self) -> &Arc<Broker> {
        &self.broker
    }

    pub fn files(&self) -> &Arc<Files> {
        &self.files
    }

    pub fn live_for(&self, id: &str) -> CrateResult<Arc<Live>> {
        if let Some(l) = self.live.lock().unwrap().get(id) {
            return Ok(l.clone());
        }
        let mut sess = self.sessions.load(id)?;
        // A partial reply survives a crash mid-stream. Attach it once, close
        // calls it left unanswered, then drop the file so a reload never
        // duplicates the reply.
        let partial = self.sessions.partial(id);
        let had_partial = partial.is_some();
        let mut changed = close_interrupted(&mut sess, partial);
        if had_partial {
            self.sessions.drop_partial(id);
        }
        // A todo list left by an ordinary task with no approved plan is stale
        // once the daemon reloads the session; clear it so old [3/5] strips do
        // not outlive the work that created them.
        if clear_stale_execute_todos(&mut sess) {
            changed = true;
        }
        if changed {
            let _ = self.sessions.save(&sess);
        }
        let live = Arc::new(Live::new(sess));
        let mut held = self.live.lock().unwrap();
        let entry = held.entry(id.to_string()).or_insert_with(|| live.clone());
        Ok(entry.clone())
    }

    pub fn create(&self, project: &str) -> CrateResult<Session> {
        self.create_with_agent(project, "")
    }

    /// Creates a session for the requested agent when one is given, so a
    /// sessionless pane can pick its own model without changing the global
    /// default used by other new sessions.
    pub fn create_with_agent(&self, project: &str, preferred: &str) -> CrateResult<Session> {
        let cfg = self.cfg.config();
        let agent = if preferred.is_empty() {
            cfg.agent().cloned().unwrap_or_default()
        } else {
            let Some(agent) = cfg.agent_by_id(preferred) else {
                return Err(crate::config::store::NO_SUCH_AGENT.into());
            };
            if !agent.enabled {
                return Err(format!(
                    "Agent \"{}\" is disabled: enable it to select it",
                    agent.name
                )
                .into());
            }
            agent.clone()
        };
        let now = store::now_rfc3339();
        let sess = Session {
            id: store::new_id(),
            project: project.to_string(),
            agent: agent.id.clone(),
            model: agent.model.clone(),
            mode: config::WORK_EXECUTE.into(),
            toolset: cfg.toolset.clone(),
            tools: cfg.tools.clone(),
            created: now.clone(),
            updated: now,
            ..Default::default()
        };
        // A new session is kept only in memory until its first message lands;
        // empty sessions are not written to disk.
        let live = Arc::new(Live::new(sess.clone()));
        self.live.lock().unwrap().insert(sess.id.clone(), live);
        Ok(sess)
    }

    fn prompt_signatures(&self, project: &str) -> Vec<(String, String)> {
        let paths = self.cfg.paths();
        let read = |p: &std::path::Path| std::fs::read(p).unwrap_or_default();
        let global = read(&paths.home.join("AGENTS.md"));
        let project_rules = if project.is_empty() {
            Vec::new()
        } else {
            read(&std::path::Path::new(project).join("AGENTS.md"))
        };
        let memory = self.cfg.memory().unwrap_or_default().join("\n");
        let config = read(&paths.config);
        let mcp = read(&paths.mcp);
        vec![
            ("core/date".to_string(), today()),
            ("core/instructions".to_string(), sig_bytes(&global)),
            ("core/config".to_string(), sig_bytes(&config)),
            ("core/memory".to_string(), sig_bytes(memory.as_bytes())),
            ("core/mcp".to_string(), sig_bytes(&mcp)),
            (
                "project/instructions".to_string(),
                sig_bytes(&project_rules),
            ),
        ]
    }

    /// Records prompt-component signatures for a session and appends a visible
    /// notice whenever instructions, config, memory or the date change.
    pub fn check_instruction_changes(&self, id: &str) -> bool {
        let _ = self.cfg.reload_if_changed();
        let Ok(live) = self.live_for(id) else {
            return false;
        };
        let (project, prev) = {
            let sess = live.session.lock().unwrap();
            (sess.project.clone(), sess.prompt_state.clone())
        };
        let cur = self.prompt_signatures(&project);
        let first = prev.is_empty();
        let changed: Vec<String> = if first {
            Vec::new()
        } else {
            cur.iter()
                .filter(|(k, v)| {
                    prev.iter()
                        .find(|(pk, _)| pk == k)
                        .map(|(_, pv)| pv != v)
                        .unwrap_or(true)
                })
                .map(|(k, _)| k.clone())
                .collect()
        };
        let text = if changed.is_empty() {
            String::new()
        } else {
            format!("Instructions updated: {}", changed.join(", "))
        };
        let appended;
        {
            let mut sess = live.session.lock().unwrap();
            if sess.prompt_state == cur {
                return false;
            }
            appended = !changed.is_empty();
            if appended {
                let seq = next_seq(&sess);
                sess.entries.push(Entry {
                    seq,
                    kind: "status".into(),
                    role: "system".into(),
                    content: text.clone(),
                    in_context: false,
                    visible: true,
                    at: store::now_rfc3339(),
                    ..Default::default()
                });
            }
            sess.prompt_state = cur;
        }
        let _ = self.save(&live);
        if appended {
            self.publish(
                id,
                json::obj(vec![
                    ("type", json::s("status_entry")),
                    ("content", json::s(&text)),
                ]),
            );
        }
        appended
    }

    /// Polls instruction files once for every live session; the daemon calls
    /// this on a short timer so edits show up while the session is idle.
    pub fn watch_instructions_once(&self) {
        let _ = self.cfg.reload_if_changed();
        let ids: Vec<String> = self.live.lock().unwrap().keys().cloned().collect();
        for id in ids {
            self.check_instruction_changes(&id);
        }
    }

    pub fn get(&self, id: &str) -> CrateResult<Session> {
        let live = self.live_for(id)?;
        let sess = live.session.lock().unwrap().clone();
        Ok(sess)
    }

    pub fn list(&self, project: &str) -> Vec<store::Summary> {
        self.sessions.list(project)
    }

    pub fn children(&self, parent: &str) -> Vec<store::Summary> {
        self.sessions.children(parent)
    }

    pub fn state_json(&self, id: &str) -> CrateResult<Value> {
        let live = self.live_for(id)?;
        Ok(live.state_json())
    }

    pub fn busy_map(&self) -> HashMap<String, String> {
        let held = self.live.lock().unwrap();
        held.iter()
            .filter(|(_, l)| l.busy())
            .map(|(id, l)| (id.clone(), l.status()))
            .collect()
    }

    fn set_state(&self, live: &Live, id: &str, status: &str, busy: bool) {
        let mut st = live.state.lock().unwrap();
        st.status = status.to_string();
        st.busy = busy;
        let fill = st.fill;
        drop(st);
        self.publish(id, event::status_event(status, fill));
    }

    fn set_fill(&self, live: &Live, id: &str, agent: &config::Agent, usage: &CallUsage) {
        if usage.reported {
            let (fill, n_ctx) = {
                let sess = live.session.lock().unwrap();
                let (n_ctx, _) = agent.window(sess.n_ctx, &sess.n_ctx_source);
                (compute_fill(&sess), n_ctx)
            };
            live.state.lock().unwrap().fill = fill;
            self.publish(id, event::usage_fill_event(Some(usage), fill, n_ctx));
        }
    }

    fn save(&self, live: &Live) -> CrateResult<()> {
        let sess = live.session.lock().unwrap();
        self.sessions.save(&sess)
    }

    pub fn send(&self, id: &str, text: &str, files: &[String]) -> CrateResult<Sent> {
        self.check_instruction_changes(id);
        let live = self.live_for(id)?;
        if live.busy() {
            let attachments = self.read_attachments(files);
            live.add_steer(text, attachments);
            let (steers, fill) = {
                let st = live.state.lock().unwrap();
                (st.steers.clone(), st.fill)
            };
            self.publish(id, event::queued_event(&steers));
            self.publish(id, event::status_event(&live.status(), fill));
            return Ok(Sent { seq: 0, busy: true });
        }
        let attachments = self.read_attachments(files);
        let entry = Entry {
            seq: 0,
            kind: "user".into(),
            role: "user".into(),
            content: text.to_string(),
            attachments,
            in_context: true,
            visible: true,
            at: store::now_rfc3339(),
            ..Default::default()
        };
        let seq = {
            let mut sess = live.session.lock().unwrap();
            let seq = next_seq(&sess);
            let mut e = entry;
            e.seq = seq;
            sess.entries.push(e.clone());
            if sess.title.is_empty() && !sess.named {
                sess.title = store::title_from(text);
            }
            let cleared = clear_stale_execute_todos(&mut sess);
            self.sessions.save(&sess)?;
            self.publish(id, event::message_event(&e));
            if cleared {
                self.publish(
                    id,
                    json::obj(vec![
                        ("type", json::s("todos")),
                        ("todos", Value::Arr(Vec::new())),
                    ]),
                );
            }
            seq
        };
        live.cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        {
            let mut st = live.state.lock().unwrap();
            st.busy = true;
            st.started = Some(Instant::now());
        }
        let engine = self
            .me
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
            .unwrap_or_else(|| panic!("engine dropped"));
        let s_id = id.to_string();
        let live2 = live.clone();
        std::thread::spawn(move || {
            engine.run_turn(&s_id, &live2);
        });
        Ok(Sent { seq, busy: true })
    }

    fn read_attachments(&self, paths: &[String]) -> Vec<store::Attachment> {
        let mut out = Vec::new();
        for p in paths {
            let path = std::path::Path::new(p);
            let Ok(data) = std::fs::read(path) else {
                continue;
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.clone());
            let mime = mime_of(&data, &name);
            if mime.starts_with("image/") {
                let id = self.files.put_bytes(&data).unwrap_or_default();
                out.push(store::Attachment {
                    path: p.clone(),
                    kind: "image".into(),
                    mime,
                    bytes: data.len() as i64,
                    file: id,
                    ..Default::default()
                });
            } else {
                let text = String::from_utf8_lossy(&data).to_string();
                out.push(store::Attachment {
                    path: p.clone(),
                    kind: "text".into(),
                    mime,
                    bytes: data.len() as i64,
                    content: text,
                    ..Default::default()
                });
            }
        }
        out
    }

    fn turn_card(&self, live: &Live, started: Instant) -> Option<Value> {
        let sess = live.session.lock().unwrap_or_else(|e| e.into_inner());
        let from = turn_start_index(&sess.entries);
        let u = turn_usage_of(&sess.entries, from);
        if u.calls == 0 {
            return None;
        }
        let rate = if u.gen_ms > 0 {
            u.completion as f64 / (u.gen_ms as f64 / 1000.0)
        } else if u.per_second > 0.0 {
            u.per_second
        } else if u.completion > 0 && u.total_ms > 0 {
            u.completion as f64 / (u.total_ms as f64 / 1000.0)
        } else {
            0.0
        };
        let mut fields: Vec<(String, Value)> = vec![
            ("tokens".to_string(), Value::Int(u.completion)),
            ("input_tokens".to_string(), Value::Int(u.prompt)),
            (
                "ms".to_string(),
                Value::Int(started.elapsed().as_millis() as i64),
            ),
            ("llm_ms".to_string(), Value::Int(u.total_ms)),
            ("gen_ms".to_string(), Value::Int(u.gen_ms)),
            ("first_ms".to_string(), Value::Int(u.first_ms)),
            ("tool_ms".to_string(), Value::Int(0)),
            ("tok_per_s".to_string(), Value::Float(rate)),
            ("requests".to_string(), Value::Int(u.calls)),
        ];
        let mut rows = Vec::new();
        for c in &u.each {
            let mut row = vec![
                ("first_ms".to_string(), Value::Int(c.first_ms)),
                ("gen_ms".to_string(), Value::Int(c.gen_ms)),
            ];
            if c.reported {
                row.push(("tokens".to_string(), Value::Int(c.completion)));
                if !c.compaction && c.prompt > 0 {
                    row.push(("window_tokens".to_string(), Value::Int(c.prompt)));
                }
            }
            rows.push(Value::Obj(row));
        }
        fields.push(("per_request".to_string(), Value::Arr(rows)));
        if u.window > 0 {
            fields.push(("window_tokens".to_string(), Value::Int(u.window)));
        }
        if let Some(c) = u.cached {
            fields.push(("cached_tokens".to_string(), Value::Int(c)));
        }
        if u.unrecorded > 0 {
            fields.push(("unrecorded".to_string(), Value::Int(u.unrecorded)));
        }
        if u.stopped > 0 {
            fields.push(("stopped".to_string(), Value::Int(u.stopped)));
        }
        if !sess.agent.is_empty() {
            fields.push(("agent".to_string(), json::s(&sess.agent)));
        }
        if !sess.model.is_empty() {
            fields.push(("model".to_string(), json::s(&sess.model)));
        }
        if !sess.mode.is_empty() {
            fields.push(("mode".to_string(), json::s(&sess.mode)));
        }
        Some(Value::Obj(fields))
    }

    fn note_card(&self, live: &Live, card: &Option<Value>) {
        let Some(Value::Obj(fields)) = card else {
            return;
        };
        let mut sess = live.session.lock().unwrap_or_else(|e| e.into_inner());
        let from = turn_start_index(&sess.entries);
        let Some(i) = turn_end_index(&sess.entries, from) else {
            return;
        };
        for (k, v) in fields {
            set_entry_meta(&mut sess.entries[i], k, v.clone());
        }
        drop(sess);
        let _ = self.save(live);
    }

    fn run_turn(self: &Arc<Self>, id: &str, live: &Arc<Live>) {
        let started = Instant::now();
        // A list whose every step is completed is cleared at the start of the
        // next turn so an old plan never sticks in the activity strip.
        {
            let finished = {
                let mut sess = live.session.lock().unwrap();
                clear_finished_todos(&mut sess)
            };
            if finished {
                let _ = self.save(live);
                self.publish(
                    id,
                    json::obj(vec![
                        ("type", json::s("todos")),
                        ("todos", Value::Arr(Vec::new())),
                    ]),
                );
            }
        }
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.run_turn_inner(id, live)
        })) {
            Ok(r) => r,
            // A panic in a tool or parser must end this turn with an error
            // rather than leave the session busy forever.
            Err(payload) => {
                let what = if let Some(s) = payload.downcast_ref::<&str>() {
                    (*s).to_string()
                } else if let Some(s) = payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "unknown panic".to_string()
                };
                Err(format!(
                    "The harness stopped on an internal error: {}. Send a message to continue.",
                    what
                ))
            }
        };
        let card = self.turn_card(live, started);
        self.note_card(live, &card);
        let mut st = live.state.lock().unwrap_or_else(|e| e.into_inner());
        st.busy = false;
        if let Err(msg) = result {
            // A cancelled turn is a stop, not a failure.
            let status = if matches!(msg.as_str(), "stopped") {
                STATE_STOPPED.to_string()
            } else {
                let mut sess = live.session.lock().unwrap_or_else(|e| e.into_inner());
                let __seq = next_seq(&sess);
                let mut __entry = Entry {
                    kind: "status".into(),
                    role: "system".into(),
                    content: msg.clone(),
                    in_context: true,
                    visible: true,
                    at: store::now_rfc3339(),
                    ..Default::default()
                };
                __entry.seq = __seq;
                sess.entries.push(__entry);
                STATE_FAILED.to_string()
            };
            st.status = status.clone();
            drop(st);
            let _ = self.save(live);
            self.publish(id, event::error_event(&msg));
            self.publish(
                id,
                event::done_event_with_card(
                    false,
                    &status,
                    live.state.lock().unwrap_or_else(|e| e.into_inner()).fill,
                    card.as_ref(),
                ),
            );
            if status == STATE_STOPPED {
                self.flush_steer(id, live);
            }
            return;
        }
        let fill = st.fill;
        st.status = STATE_FINAL.to_string();
        st.busy = false;
        drop(st);
        let _ = self.save(live);
        self.publish(id, event::status_event(STATE_IDLE, fill));
        self.publish(
            id,
            event::done_event_with_card(false, STATE_IDLE, fill, card.as_ref()),
        );
        self.flush_steer(id, live);
    }

    /// Deliver the queued message that is now first in a new turn when a turn
    /// ended before it could absorb it (a stop or a late arrival).
    fn flush_steer(self: &Arc<Self>, id: &str, live: &Arc<Live>) {
        if live.busy() {
            return;
        }
        let Some(st) = live.take_steer() else {
            return;
        };
        let steers = live.state.lock().unwrap().steers.clone();
        self.publish(id, event::queued_event(&steers));
        self.start_steer_turn(id, live, st);
    }

    /// Append one queued message as a steered user entry and run its turn.
    fn start_steer_turn(self: &Arc<Self>, id: &str, live: &Arc<Live>, st: Steer) {
        let entry = {
            let mut sess = live.session.lock().unwrap();
            let seq = next_seq(&sess);
            let mut e = Entry {
                seq,
                kind: "user".into(),
                role: "user".into(),
                content: st.text,
                attachments: st.attachments,
                in_context: true,
                visible: true,
                at: store::now_rfc3339(),
                meta: vec![("steer".to_string(), Value::Bool(true))],
                ..Default::default()
            };
            e.seq = seq;
            sess.entries.push(e.clone());
            e
        };
        let _ = self.sessions.save_no_sync(&live.session.lock().unwrap());
        self.publish(id, event::message_event(&entry));
        live.cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let fill = {
            let mut st = live.state.lock().unwrap();
            st.busy = true;
            st.status = STATE_PREFLIGHT.into();
            st.started = Some(Instant::now());
            st.fill
        };
        self.publish(id, event::status_event(&live.status(), fill));
        let engine = self.clone();
        let s_id = id.to_string();
        let live2 = live.clone();
        std::thread::spawn(move || {
            engine.run_turn(&s_id, &live2);
        });
    }

    fn run_turn_inner(&self, id: &str, live: &Arc<Live>) -> std::result::Result<(), String> {
        // Turn start: take the session's agent once and hold it for the turn.
        let cfg = self.cfg.config();
        let chosen = {
            let sess = live.session.lock().unwrap();
            session_agent(&cfg, &sess)
        };
        let Some(agent) = chosen else {
            return Err("No agent configured: add one in /model".to_string());
        };
        if agent.url.is_empty() || agent.model.is_empty() {
            return Err("The active agent has no address or model: edit it in /model".to_string());
        }
        let client = self.pool.get(&agent.url, &agent.key, &agent.protocol);
        let back: Arc<dyn Backend> = backend::make(client.clone());
        let need_prepare = {
            let mut sess = live.session.lock().unwrap();
            if sess.agent != agent.id || sess.model != agent.model {
                sess.agent = agent.id.clone();
                sess.model = agent.model.clone();
                sess.n_ctx = 0;
                sess.n_ctx_source.clear();
                sess.caps = Caps::default();
                sess.features = Features::default();
                sess.prepared = false;
            }
            !sess.prepared
        };
        // A router keeps a model unloaded until its first use. Preparing the
        // model before the turn makes it answerable and reads its window and
        // template once, so the first token does not pay for that discovery.
        if need_prepare {
            self.set_state(live, id, STATE_LOADING, true);
            let cancel = live.cancel.clone();
            let ready = match back.prepare(&agent.model, &cancel) {
                Ok(r) => r,
                Err(e) => {
                    return Err(if e.kind == KIND_CANCELED {
                        "stopped".to_string()
                    } else {
                        e.message
                    });
                }
            };
            let mut sess = live.session.lock().unwrap();
            if sess.agent == agent.id && sess.model == agent.model {
                if ready.n_ctx > 0 {
                    sess.n_ctx = ready.n_ctx;
                    sess.n_ctx_source = ready.source.clone();
                }
                sess.caps = ready.caps.clone();
                sess.features = ready.features.clone();
                sess.prepared = true;
            }
            drop(sess);
            let _ = self.save(live);
        }
        let runner = self.runner_for(live, &cfg);

        // Undo snapshots reset per turn.
        live.undo.lock().unwrap().clear();
        let undo_buf = Arc::new(Mutex::new(Vec::<crate::agent::session::UndoItem>::new()));
        let mut runner = runner;
        {
            let root = runner.root.clone();
            let ub = undo_buf.clone();
            runner.before_modify = Some(Arc::new(move |_rel: &str, path: &str| {
                let before = std::fs::read(path).ok();
                let existed = before.is_some();
                ub.lock().unwrap().push(crate::agent::session::UndoItem {
                    path: path.to_string(),
                    before,
                    existed,
                });
                let _ = &root;
            }));
        }

        let max_calls = cfg.max_tool_calls.max(0);
        let mut calls_made = 0i64;
        let mut iteration = 0usize;
        let mut overflowed = false;
        let mut carry_rounds = 0i32;
        let mut carry_stalled = 0i32;
        let mut carry_done = -1i32;
        let mut last_status = STATE_PREFLIGHT.to_string();
        loop {
            if live.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("stopped".into());
            }
            iteration += 1;
            self.set_state(live, id, STATE_PREFLIGHT, true);
            last_status = STATE_PREFLIGHT.to_string();

            // Absorb a queued message into the running turn before measuring context.
            if let Some(st) = live.take_steer() {
                let entry = {
                    let mut sess = live.session.lock().unwrap();
                    let seq = next_seq(&sess);
                    let mut e = Entry {
                        seq,
                        kind: "user".into(),
                        role: "user".into(),
                        content: st.text,
                        attachments: st.attachments,
                        in_context: true,
                        visible: true,
                        at: store::now_rfc3339(),
                        meta: vec![("steer".to_string(), Value::Bool(true))],
                        ..Default::default()
                    };
                    e.seq = seq;
                    sess.entries.push(e.clone());
                    e
                };
                let _ = self.sessions.save_no_sync(&live.session.lock().unwrap());
                let steers = live.state.lock().unwrap().steers.clone();
                self.publish(id, event::queued_event(&steers));
                self.publish(id, event::message_event(&entry));
            }
            let (tool_names, offered) = {
                let mut sess = live.session.lock().unwrap();
                let offered = self.mcp_offered(&sess, &cfg);
                let names = self.tool_names(&sess, &cfg, &agent);
                (names, offered)
            };
            *live.mcp_tools.lock().unwrap() = offered.clone();
            let tool_defs = self.tool_defs_for(&tool_names, &offered);

            // Auto-compact once estimated fill reaches the configured window share.
            let (fill, n_ctx, enough) = {
                let sess = live.session.lock().unwrap();
                let (n_ctx, _) = agent.window(sess.n_ctx, &sess.n_ctx_source);
                (compute_fill(&sess), n_ctx, compactable(&sess))
            };
            if n_ctx > 0
                && (fill as f64) >= compact_limit(n_ctx, cfg.compact_at, agent.max_tokens)
                && enough
            {
                self.set_state(live, id, STATE_COMPACTING, true);
                last_status = STATE_COMPACTING.to_string();
                let res = self.compact_inner(
                    id,
                    live,
                    &back,
                    &cfg,
                    &agent,
                    &tool_names,
                    &tool_defs,
                    true,
                );
                if let Err(e) = res {
                    if e.kind == KIND_OVERFLOW {
                        self.compact_inner(
                            id,
                            live,
                            &back,
                            &cfg,
                            &agent,
                            &tool_names,
                            &tool_defs,
                            false,
                        )
                        .map_err(compact_err_text)?;
                    } else {
                        return Err(compact_err_text(e));
                    }
                }
            }

            let (sess_project, sess_effort, sess_routine, sess_permissions, sess_caps, messages) = {
                let sess = live.session.lock().unwrap();
                let msgs = self.build_messages(&sess, &cfg, &agent, &tool_names);
                (
                    sess.project.clone(),
                    sess.effort.clone(),
                    sess.routine_mode.clone(),
                    sess.permissions.clone(),
                    sess.caps.clone(),
                    msgs,
                )
            };

            self.set_state(live, id, STATE_STREAMING, true);
            last_status = STATE_STREAMING.to_string();
            let req = ChatRequest {
                model: agent.model.clone(),
                messages,
                tools: tool_defs.clone(),
                effort: if sess_effort.is_empty() {
                    agent.effort.clone()
                } else {
                    sess_effort.clone()
                },
                preserve_reasoning: agent.preserve_reasoning,
                temperature: agent.temperature,
                top_p: agent.top_p,
                seed: agent.seed,
                top_k: agent.top_k,
                repeat_penalty: agent.repeat_penalty,
                caps: sess_caps.clone(),
                max_tokens: agent.max_tokens.unwrap_or(0),
                session: id.to_string(),
                request_id: format!("req-{}", now_ms()),
            };
            // Stopping a turn flips the live cancel flag; the streaming read
            // polls it every tick so Esc stops within a few hundred ms.
            let cancel = live.cancel.clone();
            let turn_started = Instant::now();
            // The reply streamed so far is written beside the session a few
            // times a second, so a crash mid-stream leaves readable text on
            // disk for the next load to pick up.
            let partial_after = {
                let sess = live.session.lock().unwrap();
                sess.entries.last().map(|e| e.seq).unwrap_or(0)
            };
            let mut content_acc = String::new();
            let mut reasoning_acc = String::new();
            let mut last_partial: Option<Instant> = None;
            let mut first_at = std::cell::Cell::new(None::<Instant>);
            let mut attempt = 0usize;
            let result = loop {
                first_at.set(None);
                content_acc.clear();
                reasoning_acc.clear();
                last_partial = None;
                self.sessions.drop_partial(id);
                let mut on_event = |ev: Event| {
                    if first_at.get().is_none()
                        && matches!(
                            ev.kind,
                            Some(EventKind::Content | EventKind::Reasoning | EventKind::ToolCall)
                        )
                    {
                        first_at.set(Some(Instant::now()));
                    }
                    match ev.kind {
                        Some(EventKind::Content) => {
                            self.publish(id, event::delta_event(&ev.text));
                            content_acc.push_str(&ev.text);
                        }
                        Some(EventKind::Reasoning) => {
                            self.publish(id, event::reasoning_event(&ev.text));
                            reasoning_acc.push_str(&ev.text);
                        }
                        Some(EventKind::ToolCall) => self.publish(
                            id,
                            event::tool_call_event(ev.index, &ev.id, &ev.name, &ev.arguments),
                        ),
                        _ => {}
                    }
                    if matches!(ev.kind, Some(EventKind::Content | EventKind::Reasoning))
                        && last_partial.is_none_or(|t| t.elapsed() >= PARTIAL_EVERY)
                    {
                        last_partial = Some(Instant::now());
                        let _ = self.sessions.save_partial(
                            id,
                            &store::Partial {
                                after: partial_after,
                                content: content_acc.clone(),
                                reasoning: reasoning_acc.clone(),
                            },
                        );
                    }
                };
                let result = back.chat(&req, &cancel, &mut on_event);
                let err = match result {
                    Ok(r) => break Ok(r),
                    Err(e) => e,
                };
                let Some(wait) = (if chat_retryable(&err) {
                    retry_delay_for(&err, attempt)
                } else {
                    None
                }) else {
                    break Err(err);
                };
                if live.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break Err(err);
                }
                let msg = err.message.trim_end_matches('.').to_string();
                self.publish(
                    id,
                    json::obj(vec![
                        ("type", json::s("retry")),
                        ("message", json::s(&msg)),
                        ("wait_ms", Value::Int(wait.as_millis() as i64)),
                        ("attempt", Value::Int(attempt as i64 + 1)),
                        ("total", Value::Int(CHAT_RETRY_DELAYS.len() as i64 + 1)),
                    ]),
                );
                if !chat_retry_wait(wait, &cancel) {
                    break Err(err);
                }
                attempt += 1;
                self.set_state(live, id, STATE_STREAMING, true);
                last_status = STATE_STREAMING.to_string();
            };
            let ended = Instant::now();
            let first = first_at.get();
            let first_ms = first
                .map(|f| f.duration_since(turn_started).as_millis() as i64)
                .unwrap_or(0);
            let gen_ms = first
                .map(|f| ended.duration_since(f).as_millis() as i64)
                .unwrap_or(0);
            // Check cancel was requested during the stream.
            if live.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                self.sessions.drop_partial(id);
                return Err("stopped".into());
            }
            let res = match result {
                Ok(r) => r,
                Err(e) => {
                    self.sessions.drop_partial(id);
                    if e.kind == KIND_OVERFLOW
                        && !overflowed
                        && compactable(&live.session.lock().unwrap())
                    {
                        overflowed = true;
                        self.set_state(live, id, STATE_COMPACTING, true);
                        last_status = STATE_COMPACTING.to_string();
                        self.compact_inner(
                            id,
                            live,
                            &back,
                            &cfg,
                            &agent,
                            &tool_names,
                            &tool_defs,
                            false,
                        )
                        .map_err(compact_err_text)?;
                        continue;
                    }
                    let mut usage = CallUsage::default();
                    usage.stopped = e.kind == KIND_CANCELED;
                    usage.first_ms = first_ms;
                    usage.gen_ms = gen_ms;
                    usage.total_ms = ended.duration_since(turn_started).as_millis() as i64;
                    self.record_call(live, id, &mut Vec::new(), &usage);
                    return Err(if e.kind == KIND_CANCELED {
                        "stopped".to_string()
                    } else {
                        e.message
                    });
                }
            };
            let usage = CallUsage {
                reported: res.usage.is_some(),
                prompt: res.usage.as_ref().map(|u| u.prompt_tokens).unwrap_or(0),
                completion: res.usage.as_ref().map(|u| u.completion_tokens).unwrap_or(0),
                cached: res.usage.as_ref().and_then(|u| u.cached_tokens),
                first_ms,
                gen_ms,
                total_ms: ended.duration_since(turn_started).as_millis() as i64,
                per_second: res
                    .timings
                    .as_ref()
                    .map(|t| t.predicted_per_second)
                    .unwrap_or(0.0),
                ..Default::default()
            };
            let finish = res.finish_reason.clone();
            if res.dropped > 0 {
                // A frame that could not be read is lost model output; say so
                // instead of letting the reply look complete.
                self.publish(
                    id,
                    event::error_event(&format!(
                        "The model server sent {} frames that could not be read: some output was lost",
                        res.dropped
                    )),
                );
            }

            // Append the assistant entry.
            let assistant_entry = Entry {
                seq: 0,
                kind: "assistant".into(),
                role: "assistant".into(),
                content: res.content.clone(),
                reasoning: res.reasoning.clone(),
                tool_calls: res.tool_calls.clone(),
                meta: outcome_meta(&res),
                in_context: true,
                visible: true,
                at: store::now_rfc3339(),
                ..Default::default()
            };
            let assistant_seq = {
                let mut sess = live.session.lock().unwrap();
                let mut e = assistant_entry.clone();
                e.seq = next_seq(&sess);
                e.usage = Some(usage.clone());
                sess.entries.push(e.clone());
                let seq = e.seq;
                self.publish(id, event::message_event(&e));
                seq
            };
            self.set_fill(live, id, &agent, &usage);
            self.sessions
                .save_no_sync(&live.session.lock().unwrap())
                .ok();
            // The full reply is on disk now, so the partial copy is stale.
            self.sessions.drop_partial(id);

            if res.tool_calls.is_empty() {
                // No tool calls: the turn ended on the reply unless an approved
                // plan still has steps left and this turn is its kickoff.
                let _ = assistant_seq;
                if llm::types::unparsed_tool_call(&res.content) {
                    // The text carries a tool call the server did not parse;
                    // nothing ran, so the transcript says so instead of looking
                    // like a finished answer.
                    self.note_status(
                        live,
                        id,
                        "The answer carries a tool call the model server did not parse: nothing was run and the turn ended",
                    );
                }
                if !llm::types::cut_off(&res.finish_reason)
                    && self.carry_on(
                        id,
                        live,
                        &mut carry_rounds,
                        &mut carry_stalled,
                        &mut carry_done,
                    )
                {
                    continue;
                }
                if live.has_steers() {
                    continue;
                }
                let _ = finish;
                break;
            }

            // Decide and execute each call in model order.
            let mut refused_after_limit = false;
            let sess_mode_eff = if !sess_routine.is_empty() {
                sess_routine.clone()
            } else if !sess_permissions.is_empty() {
                sess_permissions.clone()
            } else {
                cfg.mode.clone()
            };
            let mut index = 0usize;
            while index < res.tool_calls.len() {
                let this = index;
                index += 1;
                let call = &res.tool_calls[this];
                if live.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    let out = prompts::not_run();
                    for rem in &res.tool_calls[this..] {
                        self.append_tool_result(
                            live,
                            id,
                            &assistant_seq,
                            rem,
                            &out,
                            "",
                            None,
                            false,
                            None,
                            Vec::new(),
                            Vec::new(),
                        );
                    }
                    return Err("stopped".into());
                }
                if max_calls > 0 && calls_made >= max_calls {
                    refused_after_limit = true;
                    let out = prompts::budget_spent();
                    let note =
                        todo_note_for(&live.session.lock().unwrap(), &call.name, &tool_names);
                    self.append_tool_result(
                        live,
                        id,
                        &assistant_seq,
                        call,
                        &out,
                        &note,
                        None,
                        false,
                        None,
                        Vec::new(),
                        Vec::new(),
                    );
                    continue;
                }
                // Consecutive reads inside the project need no card, so they
                // run at the same time and their results land in model order.
                let budget_left = if max_calls > 0 {
                    max_calls - calls_made
                } else {
                    -1
                };
                let batch = self.read_batch(
                    &sess_project,
                    &sess_mode_eff,
                    &runner,
                    &res.tool_calls[this..],
                    budget_left,
                );
                if !batch.is_empty() {
                    let run_len = batch.len();
                    calls_made += run_len as i64;
                    self.set_state(live, id, STATE_EXECUTING, true);
                    last_status = STATE_EXECUTING.to_string();
                    let cancel = live.cancel.clone();
                    let runner_ref = &runner;
                    let cancel_ref = &cancel;
                    let outs: Vec<std::result::Result<tools::Result_, String>> =
                        std::thread::scope(|scope| {
                            let handles: Vec<_> = batch
                                .iter()
                                .map(|(c, a)| {
                                    let runner_ref = runner_ref;
                                    let cancel_ref = cancel_ref;
                                    scope.spawn(move || runner_ref.execute(&c.name, a, cancel_ref))
                                })
                                .collect();
                            handles
                                .into_iter()
                                .map(|h| {
                                    h.join()
                                        .unwrap_or_else(|_| Err("the tool crashed".to_string()))
                                })
                                .collect()
                        });
                    for ((c, a), ran) in batch.iter().zip(outs) {
                        let perms_req =
                            self.permission_request(&c.name, a, &sess_project, &sess_project);
                        let decision = perms::Decision {
                            kind: perms::DECIDE_ONCE.into(),
                            ..Default::default()
                        };
                        let record = Some(perms::record_from(&perms_req, &decision));
                        let mut outcome_text = String::new();
                        let mut exit_code: Option<i64> = None;
                        let mut truncated = false;
                        let mut attachments: Vec<store::Attachment> = Vec::new();
                        let mut extra_meta: Vec<(String, Value)> = Vec::new();
                        match ran {
                            Ok(r) => {
                                outcome_text = r.output;
                                exit_code = r.exit_code;
                                truncated = r.truncated;
                                if let Some(img) = r.image {
                                    self.keep_image(
                                        &img,
                                        &mut outcome_text,
                                        &mut attachments,
                                        &mut extra_meta,
                                    );
                                }
                            }
                            Err(e) => outcome_text = format!("Error: {}", e),
                        }
                        let note =
                            todo_note_for(&live.session.lock().unwrap(), &c.name, &tool_names);
                        self.append_tool_result(
                            live,
                            id,
                            &assistant_seq,
                            c,
                            &outcome_text,
                            &note,
                            record,
                            truncated,
                            exit_code,
                            attachments,
                            extra_meta,
                        );
                    }
                    index = this + run_len;
                    continue;
                }
                calls_made += 1;
                self.set_state(live, id, STATE_DECIDING, true);
                last_status = STATE_DECIDING.to_string();
                // A call whose arguments do not parse is answered as a tool
                // error instead of running the tool on empty input, which
                // would tell the model a misleading reason for the failure.
                let raw_args = call.args.trim();
                let parsed_args = if raw_args.is_empty() {
                    Ok(Value::Obj(Vec::new()))
                } else {
                    json::parse(raw_args)
                };
                let args = match parsed_args {
                    Ok(v @ Value::Obj(_)) => v,
                    Ok(_) => {
                        let out = bad_args_text(
                            &call.name,
                            "the arguments are not a JSON object",
                            raw_args,
                        );
                        let note =
                            todo_note_for(&live.session.lock().unwrap(), &call.name, &tool_names);
                        self.append_tool_result(
                            live,
                            id,
                            &assistant_seq,
                            call,
                            &out,
                            &note,
                            None,
                            false,
                            None,
                            Vec::new(),
                            Vec::new(),
                        );
                        continue;
                    }
                    Err(e) => {
                        let out = bad_args_text(
                            &call.name,
                            &format!("the arguments are not valid JSON: {}", e),
                            raw_args,
                        );
                        let note =
                            todo_note_for(&live.session.lock().unwrap(), &call.name, &tool_names);
                        self.append_tool_result(
                            live,
                            id,
                            &assistant_seq,
                            call,
                            &out,
                            &note,
                            None,
                            false,
                            None,
                            Vec::new(),
                            Vec::new(),
                        );
                        continue;
                    }
                };
                let project = sess_project.clone();
                let mut outcome_text = String::new();
                let mut exit_code: Option<i64> = None;
                let mut truncated = false;
                let mut record: Option<PermissionRecord> = None;
                let mut attachments: Vec<store::Attachment> = Vec::new();
                let mut extra_meta: Vec<(String, Value)> = Vec::new();

                // Session tools are answered by the agent itself.
                let is_session_tool = matches!(
                    call.name.as_str(),
                    "todo_write"
                        | "write_plan"
                        | "exit_plan_mode"
                        | "ask_user_question"
                        | "remember"
                        | "subagent"
                        | "send_message"
                        | "processes"
                );
                if is_session_tool {
                    match self.run_session_tool(id, live, &call.name, &args, &cfg, &agent) {
                        Ok(text) => outcome_text = text,
                        Err(e) => outcome_text = format!("Error: {}", e),
                    }
                    // todo_write and write_plan are always allowed; others draw no card either.
                    let perms_req = self.permission_request(&call.name, &args, &project, &project);
                    record = Some(PermissionRecord {
                        id: perms_req.id.clone(),
                        tool: call.name.clone(),
                        command: perms_req.command.clone(),
                        path: perms_req.path.clone(),
                        decision: perms::DECIDE_ONCE.into(),
                        ..Default::default()
                    });
                } else {
                    // Permission policy: an active routine pins its mode, then
                    // the session's own policy, then the global default.
                    let mode_eff = sess_mode_eff.clone();
                    let cmd = args.str_or("command", "");
                    let path_arg = args.str_or("path", "");
                    let outside = runner.outside(&path_arg);
                    let action = self
                        .broker
                        .evaluate(&project, &call.name, &cmd, &path_arg, outside, &mode_eff);
                    let mut decision = perms::Decision {
                        kind: perms::DECIDE_ONCE.into(),
                        ..Default::default()
                    };
                    let mut perms_req =
                        self.permission_request(&call.name, &args, &project, &project);
                    perms_req.outside_hint(outside, &runner);
                    if action == perms::ACTION_PROMPT {
                        perms_req.prefix = default_prefix(&call.name, &cmd);
                        self.publish(id, event::permission_event(&perms_req));
                        live.state.lock().unwrap().status = STATE_DECIDING.into();
                        match self.broker.ask(perms_req.clone(), &live.cancel) {
                            Ok(d) => decision = d,
                            Err(e) => {
                                if e.to_string().contains("stopped") {
                                    return Err("stopped".into());
                                }
                                decision.kind = perms::DECIDE_DENY.into();
                                decision.reason = e.to_string();
                            }
                        }
                        let mut done = event::permission_event(&perms_req);
                        if let Value::Obj(ref mut f) = done {
                            f.insert(0, ("type".to_string(), json::s("permission_done")));
                            f.push(("decision".to_string(), json::s(&decision.kind)));
                        }
                        self.publish(id, done);
                    }
                    record = Some(perms::record_from(&perms_req, &decision));
                    if decision.kind == perms::DECIDE_DENY {
                        let reason = decision.reason.trim();
                        let text = if reason.is_empty() {
                            prompts::denial("")
                        } else {
                            prompts::denial(reason)
                        };
                        outcome_text = text;
                    } else {
                        self.set_state(live, id, STATE_EXECUTING, true);
                        last_status = STATE_EXECUTING.to_string();
                        // Record that the call may change something before it
                        // starts, so a reload after a crash answers it with
                        // outcome unknown instead of not run.
                        if matches!(call.name.as_str(), "write" | "edit" | "bash")
                            || call.name.starts_with("mcp__")
                        {
                            self.mark_call_started(live, assistant_seq, &call.id);
                            let _ = self.sessions.save(&live.session.lock().unwrap());
                        }
                        let ran = if call.name == "bash" {
                            if args.opt_bool("background").unwrap_or(false) {
                                self.start_background(live, id, &args, &runner)
                            } else {
                                self.run_bash(live, id, &args, &runner)
                            }
                        } else if call.name.starts_with("mcp__") {
                            self.execute_mcp(live, &call.name, &args, &cfg)
                        } else {
                            runner.execute(&call.name, &args, &live.cancel)
                        };
                        match ran {
                            Ok(r) => {
                                outcome_text = r.output;
                                exit_code = r.exit_code;
                                truncated = r.truncated;
                                if let Some(img) = r.image {
                                    self.keep_image(
                                        &img,
                                        &mut outcome_text,
                                        &mut attachments,
                                        &mut extra_meta,
                                    );
                                }
                            }
                            Err(e) => outcome_text = format!("Error: {}", e),
                        }
                    }
                }
                let note = todo_note_for(&live.session.lock().unwrap(), &call.name, &tool_names);
                self.append_tool_result(
                    live,
                    id,
                    &assistant_seq,
                    call,
                    &outcome_text,
                    &note,
                    record,
                    truncated,
                    exit_code,
                    attachments,
                    extra_meta,
                );
                let _ = index;
            }
            // Move undo snapshots onto the live session.
            if !undo_buf.lock().unwrap().is_empty() {
                live.undo
                    .lock()
                    .unwrap()
                    .extend(undo_buf.lock().unwrap().drain(..));
            }
            if refused_after_limit {
                // One more reply after the budget is spent ends the turn.
                // Continue the loop so the model answers the refusals once;
                // a further tool call ends it.
                if iteration > 4 {
                    break;
                }
            }
            let _ = last_status;
        }
        // Undo snapshots from the last iteration too.
        if !undo_buf.lock().unwrap().is_empty() {
            live.undo
                .lock()
                .unwrap()
                .extend(undo_buf.lock().unwrap().drain(..));
        }
        Ok(())
    }

    fn record_call(&self, live: &Live, id: &str, _msgs: &mut Vec<Message>, usage: &CallUsage) {
        let mut sess = live.session.lock().unwrap();
        let __seq = next_seq(&sess);
        let mut __entry = Entry {
            kind: "status".into(),
            role: "assistant".into(),
            usage: Some(usage.clone()),
            in_context: false,
            visible: true,
            at: store::now_rfc3339(),
            ..Default::default()
        };
        __entry.seq = __seq;
        sess.entries.push(__entry);
        let _ = id;
    }

    /// Copies a result's picture into the file store so every later request
    /// sends the bytes that were read rather than the file as it stands. The
    /// id goes in the metadata as well, which is how the transcript finds it.
    fn keep_image(
        &self,
        img: &crate::tools::image::Image,
        outcome_text: &mut String,
        attachments: &mut Vec<store::Attachment>,
        meta: &mut Vec<(String, Value)>,
    ) {
        let data = match std::fs::read(&img.abs) {
            Ok(d) => d,
            Err(e) => {
                *outcome_text = format!("{} could not be kept for the model: {}", img.path, e);
                meta.retain(|(k, _)| k != "error");
                meta.push(("error".to_string(), Value::Bool(true)));
                return;
            }
        };
        let id = match self.files.put_bytes(&data) {
            Ok(id) => id,
            Err(e) => {
                *outcome_text = format!("{} could not be kept for the model: {}", img.path, e);
                meta.retain(|(k, _)| k != "error");
                meta.push(("error".to_string(), Value::Bool(true)));
                return;
            }
        };
        attachments.push(store::Attachment {
            path: img.path.clone(),
            kind: "image".into(),
            mime: img.mime.clone(),
            bytes: data.len() as i64,
            file: id.clone(),
            ..Default::default()
        });
        if !meta.iter().any(|(k, _)| k == "image") {
            meta.push(("image".to_string(), Value::Str(id.clone())));
        }
        let mut ids: Vec<Value> = meta
            .iter()
            .find(|(k, _)| k == "images")
            .and_then(|(_, v)| v.as_arr())
            .map(|a| a.to_vec())
            .unwrap_or_default();
        ids.push(Value::Str(id));
        meta.retain(|(k, _)| k != "images");
        meta.push(("images".to_string(), Value::Arr(ids)));
    }

    /// The run of at least two consecutive read-only calls at the start of
    /// `calls` that the policy allows without a card. Anything that needs a
    /// card, has bad arguments or is one call short stops the run, so the
    /// sequential path handles it as before.
    fn read_batch(
        &self,
        project: &str,
        mode_eff: &str,
        runner: &Runner,
        calls: &[ToolCall],
        budget_left: i64,
    ) -> Vec<(ToolCall, Value)> {
        let mut out = Vec::new();
        for call in calls {
            if budget_left >= 0 && out.len() as i64 >= budget_left {
                break;
            }
            if !matches!(call.name.as_str(), "read" | "read_image" | "grep") {
                break;
            }
            let raw = call.args.trim();
            let parsed = if raw.is_empty() {
                Ok(Value::Obj(Vec::new()))
            } else {
                json::parse(raw)
            };
            let Ok(args @ Value::Obj(_)) = parsed else {
                break;
            };
            let path_arg = args.str_or("path", "");
            let outside = runner.outside(&path_arg);
            let action = self
                .broker
                .evaluate(project, &call.name, "", &path_arg, outside, mode_eff);
            if action != perms::ACTION_ALLOW {
                break;
            }
            out.push((call.clone(), args));
        }
        if out.len() >= 2 {
            out
        } else {
            Vec::new()
        }
    }

    /// Adds a call id to the assistant entry's started list.
    fn mark_call_started(&self, live: &Live, assistant_seq: i64, call_id: &str) {
        let mut sess = live.session.lock().unwrap();
        let Some(e) = sess.entries.iter_mut().find(|e| e.seq == assistant_seq) else {
            return;
        };
        match e.meta.iter_mut().find(|(k, _)| k == "started") {
            Some((_, Value::Arr(a))) => {
                if !a.iter().any(|x| x.str() == Some(call_id)) {
                    a.push(Value::Str(call_id.to_string()));
                }
            }
            Some((_, v)) => {
                *v = Value::Arr(vec![Value::Str(call_id.to_string())]);
            }
            None => e.meta.push((
                "started".to_string(),
                Value::Arr(vec![Value::Str(call_id.to_string())]),
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn append_tool_result(
        &self,
        live: &Live,
        id: &str,
        _assistant_seq: &i64,
        call: &ToolCall,
        output: &str,
        todo_note: &str,
        record: Option<PermissionRecord>,
        truncated: bool,
        exit_code: Option<i64>,
        attachments: Vec<store::Attachment>,
        meta: Vec<(String, Value)>,
    ) {
        let mut sess = live.session.lock().unwrap();
        let mut e = Entry {
            seq: next_seq(&sess),
            kind: "tool".into(),
            role: "tool".into(),
            content: output.to_string(),
            tool_call_id: call.id.clone(),
            tool_name: call.name.clone(),
            todo_note: todo_note.to_string(),
            permission: record,
            truncated,
            exit_code,
            attachments,
            meta,
            in_context: true,
            visible: true,
            at: store::now_rfc3339(),
            ..Default::default()
        };
        sess.entries.push(e.clone());
        let fill = compute_fill(&sess);
        e.at = String::new();
        self.publish(id, event::message_event(&e));
        drop(sess);
        live.state.lock().unwrap().fill = fill;
        let snap = live.session.lock().unwrap();
        let _ = self.sessions.save_no_sync(&snap);
        drop(snap);
    }

    fn permission_request(
        &self,
        tool: &str,
        args: &Value,
        project: &str,
        session_id: &str,
    ) -> PermRequest {
        let mut r = PermRequest {
            session_id: session_id.to_string(),
            project: project.to_string(),
            tool: tool.to_string(),
            args: json::write_compact(args),
            command: args.str_or("command", ""),
            path: args.str_or("path", ""),
            ..Default::default()
        };
        if tool.starts_with("mcp__") {
            let parts: Vec<&str> = tool.split("__").collect();
            if parts.len() == 3 {
                r.server = parts[1].to_string();
                r.mcp_tool = parts[2].to_string();
            }
        }
        r
    }

    fn runner_for(&self, live: &Live, cfg: &Config) -> Runner {
        let sess = live.session.lock().unwrap();
        let mut r = Runner::new(&sess.project, cfg);
        r.spill = self
            .sessions
            .spill_dir(&sess.id)
            .to_string_lossy()
            .to_string();
        r.hidden = self.cfg.paths().home.to_string_lossy().to_string();
        #[cfg(test)]
        {
            r.on_read = self.read_hook.lock().unwrap().clone();
        }
        r
    }

    fn tool_names(&self, sess: &Session, cfg: &Config, agent: &config::Agent) -> Vec<String> {
        let all: Vec<String> = match sess.toolset.as_str() {
            config::TOOLSET_READONLY => vec!["read", "read_image", "grep", "processes"]
                .into_iter()
                .map(|x| x.to_string())
                .collect(),
            config::TOOLSET_MINIMAL => vec!["read", "grep", "edit", "write", "bash", "todo_write"]
                .into_iter()
                .map(|x| x.to_string())
                .collect(),
            config::TOOLSET_CUSTOM => sess.tools.clone(),
            _ => tools::schemas::ALL_TOOLS
                .iter()
                .map(|x| x.to_string())
                .collect(),
        };
        let mut out = Vec::new();
        let isolation = !sess.parent.is_empty();
        for name in all {
            if name == "web_search" && !cfg.search.enabled() {
                continue;
            }
            if isolation && (name == "subagent" || name == "ask_user_question") {
                continue;
            }
            if name == "subagent" && agent.calls.is_empty() {
                continue;
            }
            if sess.mode == config::WORK_PLAN
                && matches!(name.as_str(), "write" | "edit" | "bash" | "write_plan")
                && name != "write_plan"
            {
                continue;
            }
            out.push(name);
        }
        if sess.mode == config::WORK_PLAN && !out.contains(&"write_plan".to_string()) {
            out.push("write_plan".to_string());
            out.push("exit_plan_mode".to_string());
        }
        for o in self.mcp_offered(sess, cfg) {
            if !out.contains(&o.wire) {
                out.push(o.wire);
            }
        }
        out
    }

    fn build_messages(
        &self,
        sess: &Session,
        cfg: &Config,
        agent: &config::Agent,
        tool_names: &[String],
    ) -> Vec<Message> {
        self.build_messages_until(sess, cfg, agent, tool_names, sess.entries.len())
    }

    fn build_messages_until(
        &self,
        sess: &Session,
        cfg: &Config,
        agent: &config::Agent,
        tool_names: &[String],
        end: usize,
    ) -> Vec<Message> {
        let end = end.min(sess.entries.len());
        let paths = self.cfg.paths();
        let global_rules =
            std::fs::read_to_string(paths.home.join("AGENTS.md")).unwrap_or_default();
        let rules_name = "AGENTS.md";
        let rules = std::fs::read_to_string(std::path::Path::new(&sess.project).join(rules_name))
            .unwrap_or_default();
        let memory = if sess.memory.is_empty() {
            self.cfg.memory().unwrap_or_default()
        } else {
            sess.memory.clone()
        };
        let briefs: Vec<prompts::AgentBrief> = cfg
            .agents
            .iter()
            .filter(|a| a.enabled && a.id != agent.id && agent.calls.contains(&a.id))
            .map(|a| prompts::AgentBrief {
                name: a.name.clone(),
                role: if a.description.is_empty() {
                    a.instructions.lines().next().unwrap_or("").to_string()
                } else {
                    a.description.clone()
                },
                slots: a.concurrency,
            })
            .collect();
        let summary_idx = latest_summary(&sess.entries[..end]);
        let fallback_today = today();
        let head_date = prompt_date_at(sess, summary_idx, &fallback_today);
        let session_ctx = prompts::session_context(&prompts::SessionContextVars {
            project: sess.project.clone(),
            rules,
            rules_name: rules_name.to_string(),
            memory,
        });
        // Keep per-project path, project rules and session memory out of the
        // system message. Chat templates place tool schemas after the system
        // message, so keeping the system head project-agnostic preserves the
        // entire system + tools KV prefix cache across projects and sessions.
        let sv = prompts::SystemVars {
            project: String::new(),
            os: std::env::consts::OS.to_string(),
            date: head_date.clone(),
            can_ask: tool_names.iter().any(|t| t == "ask_user_question"),
            can_message: tool_names.iter().any(|t| t == "send_message"),
            can_search: tool_names.iter().any(|t| t == "web_search"),
            agents: briefs,
            subagent_wait: cfg.subagent_wait,
            launcher: String::new(),
            instructions: agent.instructions.clone(),
            memory: Vec::new(),
            global_rules,
            global_rules_path: paths.home.join("AGENTS.md").to_string_lossy().to_string(),
            rules: String::new(),
            rules_name: String::new(),
            tools: tool_names.to_vec(),
            not_all_tools: sess.toolset != config::TOOLSET_FULL,
            mcp_servers: {
                let offered = self.mcp_offered(sess, cfg);
                let mut names: Vec<String> = Vec::new();
                for o in offered {
                    if names.last().map(|x| x != &o.server).unwrap_or(true) {
                        names.push(o.server);
                    }
                }
                names
            },
        };
        // Read stored picture bytes for every in-context attachment so user
        // messages and tool results travel as content parts, not file paths.
        let mut images: std::collections::HashMap<String, Part> = std::collections::HashMap::new();
        for e in &sess.entries[..end] {
            if !e.in_context {
                continue;
            }
            for a in &e.attachments {
                if a.kind != "image" || a.file.is_empty() || !a.refused.is_empty() {
                    continue;
                }
                if images.contains_key(&a.file) {
                    continue;
                }
                if let Ok(raw) = self.files.read(&a.file) {
                    let mime = mime_of(&raw, &a.path);
                    images.insert(a.file.clone(), Part::image(&mime, &raw));
                }
            }
        }
        let mut out = vec![Message::text("system", &prompts::system(&sv))];
        // The system prompt keeps the calendar day pinned to the session head,
        // so the prompt prefix stays byte-identical across days and the KV
        // cache is kept. A later day is announced by a note in the message
        // history where the day actually changed, like ronto.
        let mut cur_date = head_date.clone();
        let mut ctx_injected = session_ctx.is_empty();
        // Emit the active compaction summary ahead of any kept tail entries so
        // the model reads the summary first and the kept exchange after it.
        if let Some(idx) = summary_idx {
            let mut comp_text = render_compaction_entry(&sess.entries[idx]);
            if !ctx_injected {
                ctx_injected = true;
                if comp_text.is_empty() {
                    comp_text = session_ctx.clone();
                } else {
                    comp_text = format!("{}\n\n{}", session_ctx, comp_text);
                }
            }
            out.push(Message::text("user", &comp_text));
        }
        for i in 0..end {
            let e = &sess.entries[i];
            if !e.in_context {
                continue;
            }
            match e.kind.as_str() {
                "user" => {
                    let mut text = e.content.clone();
                    if let Some(note) = date_change_note(&mut cur_date, &e.at) {
                        if text.is_empty() {
                            text = note;
                        } else {
                            text = format!("{}\n\n{}", note, text);
                        }
                    }
                    if !ctx_injected {
                        ctx_injected = true;
                        if text.is_empty() {
                            text = session_ctx.clone();
                        } else {
                            text = format!("{}\n\n{}", session_ctx, text);
                        }
                    }
                    let mut parts: Vec<Part> = Vec::new();
                    for a in &e.attachments {
                        match a.kind.as_str() {
                            "image" => {
                                if let Some(p) = images.get(&a.file) {
                                    parts.push(p.clone());
                                }
                            }
                            "document" | "video" => {
                                if let Some(p) = images.get(&a.file) {
                                    parts.push(p.clone());
                                } else {
                                    text.push_str(&format!("\n\n[Attachment: {}]", a.path));
                                }
                            }
                            _ => {
                                if !a.content.is_empty() {
                                    text.push_str("\n\n");
                                    text.push_str(&prompts::attachment(&a.path, &a.content));
                                }
                            }
                        }
                    }
                    if parts.is_empty() {
                        out.push(Message::text("user", &text));
                    } else {
                        let mut m = Message::text("user", &text);
                        if !text.is_empty() {
                            m.parts.push(Part::text(&text));
                        }
                        m.parts.extend(parts);
                        out.push(m);
                    }
                }
                "assistant" => {
                    out.push(Message::assistant(
                        &e.content,
                        &e.reasoning,
                        e.tool_calls.clone(),
                    ));
                    if !e.tool_calls.is_empty() {
                        out.extend(repair_tool_results(
                            &sess.entries[..end],
                            i,
                            &e.tool_calls,
                            &images,
                        ));
                    }
                }
                "tool" => {
                    // Tool results are emitted beside their assistant entry so
                    // an orphaned result is never sent without its call.
                }
                "compaction" => {
                    // Emitted ahead of the kept messages above.
                }
                _ => {}
            }
        }
        out
    }

    /// Run one of the tools whose effect is on the session rather than the machine.
    fn run_session_tool(
        &self,
        id: &str,
        live: &Arc<Live>,
        name: &str,
        args: &Value,
        cfg: &Config,
        agent: &config::Agent,
    ) -> std::result::Result<String, String> {
        match name {
            "todo_write" => {
                let todos = parse_todos(args)?;
                check_order(&todos)?;
                live.session.lock().unwrap().todos = todos.clone();
                let _ = self.save(live);
                let list = Value::Arr(
                    todos
                        .iter()
                        .map(|t| {
                            json::obj(vec![
                                ("content", json::s(&t.content)),
                                ("status", json::s(&t.status)),
                            ])
                        })
                        .collect(),
                );
                self.publish(
                    id,
                    json::obj(vec![("type", json::s("todos")), ("todos", list)]),
                );
                Ok(render_todos(&todos))
            }
            "write_plan" => {
                // Sections merge into the session draft so writing the plan in
                // pieces keeps every earlier section.
                let existing = live
                    .session
                    .lock()
                    .unwrap()
                    .draft
                    .clone()
                    .unwrap_or_default();
                let plan = merge_plan(existing, args);
                let plan_json = plan.to_json();
                live.session.lock().unwrap().draft = Some(plan);
                let _ = self.save(live);
                self.publish(
                    id,
                    json::obj(vec![("type", json::s("plan_draft")), ("plan", plan_json)]),
                );
                Ok(format!(
                    "{} written to the plan",
                    args.str_or("title", "Plan")
                ))
            }
            "exit_plan_mode" => {
                let (title, text, exec) = {
                    let mut sess = live.session.lock().unwrap();
                    let draft = sess.draft.clone().unwrap_or_default();
                    let pv = prompts::PlanVars {
                        title: draft.title.clone(),
                        goal: draft.goal.clone(),
                        code: draft.code.clone(),
                        tests: draft.tests.clone(),
                        validation: draft.validation.clone(),
                        migration: draft.migration.clone(),
                        risks: draft.risks.clone(),
                        steps: draft.steps.clone(),
                        execution: draft
                            .execution
                            .iter()
                            .map(|(a, l, g)| format!("Agent {}: {}: {}", a, l, g))
                            .collect(),
                        open: draft.open.clone(),
                        preview: draft.preview.clone(),
                    };
                    let rendered = prompts::plan(&pv);
                    let execution = draft.execution.len() > 1;
                    sess.plan = Some(draft.clone());
                    sess.mode = config::WORK_EXECUTE.into();
                    sess.todos = seed_todos(&draft);
                    self.sessions.save(&sess).ok();
                    (draft.title.clone(), rendered, execution)
                };
                // The approved plan starts its work with a kickoff message,
                // like ronto's takeApproval, so execute mode continues it.
                {
                    let mut sess = live.session.lock().unwrap();
                    let content = prompts::plan_approved(&title, &text, exec);
                    let __seq = next_seq(&sess);
                    let __entry = Entry {
                        seq: __seq,
                        kind: "user".into(),
                        role: "user".into(),
                        content,
                        in_context: true,
                        visible: true,
                        at: store::now_rfc3339(),
                        meta: vec![
                            ("mode".into(), json::s(config::WORK_EXECUTE)),
                            ("kickoff".into(), Value::Bool(true)),
                        ],
                        ..Default::default()
                    };
                    sess.entries.push(__entry.clone());
                    self.sessions.save_no_sync(&sess).ok();
                    self.publish(id, event::message_event(&__entry));
                }
                {
                    let list = Value::Arr(
                        live.session
                            .lock()
                            .unwrap()
                            .todos
                            .iter()
                            .map(|t| {
                                json::obj(vec![
                                    ("content", json::s(&t.content)),
                                    ("status", json::s(&t.status)),
                                ])
                            })
                            .collect(),
                    );
                    self.publish(
                        id,
                        json::obj(vec![("type", json::s("todos")), ("todos", list)]),
                    );
                }
                self.publish(
                    id,
                    json::obj(vec![
                        ("type", json::s("mode")),
                        ("mode", json::s("execute")),
                        ("kickoff", Value::Bool(true)),
                    ]),
                );
                Ok("approved".into())
            }
            "ask_user_question" => {
                let qid = perms::new_request_id();
                let q = Question {
                    id: qid.clone(),
                    session_id: id.to_string(),
                    question: args.str_or("question", ""),
                    options: json::str_list(args, "options"),
                };
                self.publish(id, event::question_event(&qid, &q.question, &q.options));
                let ans = self.questions.ask(q, &live.cancel);
                if let Some(a) = ans {
                    self.publish(id, event::question_done_event(&qid, &a));
                    Ok(a)
                } else {
                    self.publish(id, event::question_done_event(&qid, ""));
                    Err("the question was cancelled".into())
                }
            }
            "remember" => {
                let note = args.str_or("note", "");
                self.cfg.remember(&note).map_err(|e| e.to_string())?;
                Ok(format!("Saved: {}", note))
            }
            "subagent" => {
                let target = args.str_or("agent", "");
                let task = args.str_or("task", "");
                let wait = args.opt_bool("wait").unwrap_or(cfg.subagent_wait);
                let cfg_full = self.cfg.config();
                let (caller_project, caller_id) = {
                    let caller = live.session.lock().unwrap();
                    (caller.project.clone(), caller.id.clone())
                };
                let target_agent = cfg_full
                    .agents
                    .iter()
                    .find(|a| a.name == target || a.id == target)
                    .cloned();
                let Some(ta) = target_agent else {
                    return Err(format!("No agent named {}", target));
                };
                if !ta.enabled || !agent.calls.contains(&ta.id) {
                    return Err(format!(
                        "Agent {} cannot be reached from {}",
                        target, agent.name
                    ));
                }
                let child = Session {
                    id: store::new_id(),
                    project: caller_project,
                    agent: ta.id.clone(),
                    parent: caller_id,
                    model: ta.model.clone(),
                    mode: config::WORK_EXECUTE.into(),
                    toolset: config::TOOLSET_FULL.into(),
                    created: store::now_rfc3339(),
                    updated: store::now_rfc3339(),
                    ..Default::default()
                };
                self.sessions.save(&child).map_err(|e| e.to_string())?;
                let child_live = Arc::new(Live::new(child.clone()));
                self.live
                    .lock()
                    .unwrap()
                    .insert(child.id.clone(), child_live.clone());
                // Run the child turn synchronously on the caller's thread.
                self.start_child_turn(&child.id, &child_live, &ta, &task);
                if wait {
                    Ok(prompts::subagent_result(
                        &ta.name,
                        &self.child_result(&child.id),
                    ))
                } else {
                    Ok(format!("Started {} as {}", ta.name, child.id))
                }
            }
            "send_message" => {
                let to = args.str_or("to", "");
                let text = args.str_or("text", "");
                if to.is_empty() {
                    return Err("send_message needs a to".into());
                }
                let (sender_agent, sender_id) = {
                    let sender = live.session.lock().unwrap();
                    (sender.agent.clone(), sender.id.clone())
                };
                let engine = self;
                if self.live_for(&to).is_ok() {
                    let _ = engine.send(
                        &to,
                        &prompts::message(&sender_agent, &sender_id, &text),
                        &[],
                    );
                    Ok(format!("Sent to {}", to))
                } else {
                    Err(format!("No session with handle {}", to))
                }
            }
            "processes" => {
                let procs = live.procs.lock().unwrap().clone();
                if procs.is_empty() {
                    Ok("No commands are running in the background.".into())
                } else {
                    let now = now_ms();
                    let mut out = String::new();
                    for p in &procs {
                        let status = p.status.lock().unwrap().clone();
                        let secs = (now - p.started_at).max(0) / 1000;
                        out.push_str(&format!(
                            "{} [{}] {}s {} (pid {})\n",
                            p.id, status, secs, p.command, p.pid
                        ));
                        for line in p.tail.lock().unwrap().iter().rev().take(3).rev() {
                            out.push_str(&format!("  {}\n", line));
                        }
                    }
                    Ok(out)
                }
            }
            _ => Err(format!("No tool named {}", name)),
        }
    }

    /// Sends a turn that ended short of its approved plan back to the next step.
    fn carry_on(
        &self,
        id: &str,
        live: &Live,
        rounds: &mut i32,
        stalled: &mut i32,
        done_prev: &mut i32,
    ) -> bool {
        const MAX_CARRY_ROUNDS: i32 = 20;
        const MAX_STALLED: i32 = 2;
        let mut sess = live.session.lock().unwrap();
        if sess.mode != config::WORK_EXECUTE || !sess.parent.is_empty() || sess.plan.is_none() {
            return false;
        }
        if sess.todos.is_empty() {
            return false;
        }
        let total = sess.todos.len() as i32;
        let done = sess
            .todos
            .iter()
            .filter(|t| t.status == "completed" || t.status == "done")
            .count() as i32;
        if done == total {
            return false;
        }
        // Only a turn answering the approved plan's kickoff keeps carrying on.
        let kickoff = sess
            .entries
            .iter()
            .rev()
            .find(|e| {
                e.kind == "user"
                    && !e
                        .meta
                        .iter()
                        .any(|(k, v)| k == "continue" && *v == Value::Bool(true))
            })
            .map(|e| {
                e.meta
                    .iter()
                    .any(|(k, v)| k == "kickoff" && *v == Value::Bool(true))
            })
            .unwrap_or(false);
        if !kickoff {
            return false;
        }
        if done > *done_prev {
            *stalled = 0;
        } else {
            *stalled += 1;
        }
        *done_prev = done;
        if *stalled >= MAX_STALLED || *rounds >= MAX_CARRY_ROUNDS {
            return false;
        }
        *rounds += 1;
        let next = sess
            .todos
            .iter()
            .find(|t| t.status == "in_progress" || t.status == "running")
            .or_else(|| {
                sess.todos
                    .iter()
                    .find(|t| t.status != "completed" && t.status != "done")
            })
            .map(|t| t.content.clone())
            .unwrap_or_default();
        let left = total - done;
        let content = prompts::plan_continue(left as i64, total as i64, &next);
        let msg_seq = next_seq(&sess);
        let msg = Entry {
            seq: msg_seq,
            kind: "user".into(),
            role: "user".into(),
            content,
            in_context: true,
            visible: false,
            at: store::now_rfc3339(),
            meta: vec![
                ("mode".into(), json::s(config::WORK_EXECUTE)),
                ("continue".into(), Value::Bool(true)),
            ],
            ..Default::default()
        };
        let note_text = format!("The plan has {} of {} steps left: carrying on", left, total);
        let note = Entry {
            seq: msg_seq + 1,
            kind: "status".into(),
            role: "system".into(),
            content: note_text.clone(),
            in_context: false,
            visible: true,
            at: store::now_rfc3339(),
            ..Default::default()
        };
        sess.entries.push(msg.clone());
        sess.entries.push(note.clone());
        self.sessions.save_no_sync(&sess).ok();
        drop(sess);
        self.publish(id, event::message_event(&msg));
        self.publish(
            id,
            json::obj(vec![
                ("type", json::s("status_entry")),
                ("content", json::s(&note_text)),
            ]),
        );
        true
    }

    fn start_child_turn(&self, id: &str, live: &Arc<Live>, agent: &config::Agent, task: &str) {
        {
            let mut sess = live.session.lock().unwrap();
            let __seq = next_seq(&sess);
            let mut __entry = Entry {
                kind: "user".into(),
                role: "user".into(),
                content: task.to_string(),
                in_context: true,
                visible: true,
                at: store::now_rfc3339(),
                ..Default::default()
            };
            __entry.seq = __seq;
            sess.entries.push(__entry);
        }
        // Run a compact synchronous turn for the child session.
        let cfg = self.cfg.config();
        let client = self.pool.get(&agent.url, &agent.key, &agent.protocol);
        let back = backend::make(client);
        let runner = self.runner_for(live, &cfg);
        for _ in 0..8 {
            let (names, msgs, offered) = {
                let sess = live.session.lock().unwrap();
                let offered = self.mcp_offered(&sess, &cfg);
                let names = self.tool_names(&sess, &cfg, agent);
                (
                    names.clone(),
                    self.build_messages(&sess, &cfg, agent, &names),
                    offered,
                )
            };
            *live.mcp_tools.lock().unwrap() = offered.clone();
            let defs = self.tool_defs_for(&names, &offered);
            let req = ChatRequest {
                model: agent.model.clone(),
                messages: msgs,
                tools: defs,
                effort: agent.effort.clone(),
                preserve_reasoning: agent.preserve_reasoning,
                temperature: agent.temperature,
                top_p: agent.top_p,
                seed: agent.seed,
                top_k: agent.top_k,
                repeat_penalty: agent.repeat_penalty,
                caps: Caps::known_default(),
                max_tokens: agent.max_tokens.unwrap_or(0),
                session: id.to_string(),
                request_id: String::new(),
            };
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut on = |_ev: Event| {};
            let Ok(res) = back.chat(&req, &cancel, &mut on) else {
                break;
            };
            let mut sess = live.session.lock().unwrap();
            let __seq = next_seq(&sess);
            let mut __entry = Entry {
                kind: "assistant".into(),
                role: "assistant".into(),
                content: res.content.clone(),
                reasoning: res.reasoning.clone(),
                tool_calls: res.tool_calls.clone(),
                in_context: true,
                visible: true,
                at: store::now_rfc3339(),
                ..Default::default()
            };
            __entry.seq = __seq;
            sess.entries.push(__entry);
            if res.tool_calls.is_empty() {
                break;
            }
            drop(sess);
            for call in &res.tool_calls {
                let args = json::parse(&call.args).unwrap_or(Value::Null);
                let out = self
                    .run_session_tool(id, live, &call.name, &args, &cfg, agent)
                    .or_else(|_| runner.execute(&call.name, &args, &cancel).map(|r| r.output))
                    .unwrap_or_else(|e| format!("Error: {}", e));
                let mut sess = live.session.lock().unwrap();
                let __seq = next_seq(&sess);
                let mut __entry = Entry {
                    kind: "tool".into(),
                    role: "tool".into(),
                    content: out,
                    tool_call_id: call.id.clone(),
                    tool_name: call.name.clone(),
                    in_context: true,
                    visible: true,
                    at: store::now_rfc3339(),
                    ..Default::default()
                };
                __entry.seq = __seq;
                sess.entries.push(__entry);
            }
        }
        let _ = self.save(live);
    }

    fn child_result(&self, id: &str) -> String {
        let sess = self.get(id).unwrap_or_default();
        sess.entries
            .iter()
            .rev()
            .find(|e| e.kind == "assistant" && !e.content.is_empty())
            .map(|e| e.content.clone())
            .unwrap_or_default()
    }

    /// Stop the running turn and its subagent turns. The turn thread clears
    /// busy and publishes done; the API answers at once like ronto, so a slow
    /// model or tool never keeps the stop request waiting.
    pub fn stop(&self, id: &str) -> CrateResult<String> {
        let live = self.live_for(id)?;
        if !live.busy() {
            return Ok(STATE_IDLE.into());
        }
        live.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.broker.cancel_session(id, perms::ERR_SESSION_CANCELED);
        let lives: Vec<(String, Arc<Live>, String)> = self
            .live
            .lock()
            .unwrap()
            .iter()
            .map(|(cid, l)| {
                let parent = l.session.lock().unwrap().parent.clone();
                (cid.clone(), l.clone(), parent)
            })
            .collect();
        let mut frontier = vec![id.to_string()];
        let mut seen = vec![id.to_string()];
        while let Some(parent) = frontier.pop() {
            for (cid, clive, cparent) in &lives {
                if cparent == &parent && !seen.contains(cid) {
                    seen.push(cid.clone());
                    frontier.push(cid.clone());
                    clive
                        .cancel
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    self.broker.cancel_session(cid, perms::ERR_SESSION_CANCELED);
                }
            }
        }
        for p in live.procs.lock().unwrap().iter() {
            p.stop_silent();
        }
        Ok(STATE_STOPPED.into())
    }

    /// Remove one queued message before a turn absorbs it.
    pub fn delete_steer(&self, id: &str, steer_id: &str) -> CrateResult<()> {
        let live = self.live_for(id)?;
        let gone = live
            .delete_steer(steer_id)
            .ok_or("That queued message was already sent")?;
        for a in &gone.attachments {
            if !a.file.is_empty() {
                let _ = self.files.remove(&a.file);
            }
        }
        let steers = live.state.lock().unwrap().steers.clone();
        self.publish(id, event::queued_event(&steers));
        Ok(())
    }

    /// Move one queued message earlier or later in the queue.
    pub fn move_steer(&self, id: &str, steer_id: &str, dir: i64) -> CrateResult<()> {
        let live = self.live_for(id)?;
        if !live.move_steer(steer_id, dir) {
            return Err("That queued message was already sent".into());
        }
        let steers = live.state.lock().unwrap().steers.clone();
        self.publish(id, event::queued_event(&steers));
        Ok(())
    }

    /// Bring one queued message to the front and cut the running turn so it
    /// runs next; an idle session starts it right away.
    pub fn steer_now(&self, id: &str, steer_id: &str) -> CrateResult<()> {
        let live = self.live_for(id)?;
        if !live.front_steer(steer_id) {
            return Err("That queued message was already sent".into());
        }
        let steers = live.state.lock().unwrap().steers.clone();
        self.publish(id, event::queued_event(&steers));
        if live.busy() {
            let _ = self.stop(id);
        } else if let Some(st) = live.take_steer() {
            let left = live.state.lock().unwrap().steers.clone();
            self.publish(id, event::queued_event(&left));
            let arc = self.me.lock().unwrap().as_ref().and_then(|w| w.upgrade());
            if let Some(arc) = arc {
                arc.start_steer_turn(id, &live, st);
            }
        }
        Ok(())
    }

    /// Point one idle session at another configured agent without touching
    /// the global default used by new sessions or any other session.
    pub fn set_agent(&self, id: &str, agent_id: &str) -> CrateResult<()> {
        let cfg = self.cfg.config();
        let Some(agent) = cfg.agent_by_id(agent_id) else {
            return Err(crate::config::store::NO_SUCH_AGENT.into());
        };
        if !agent.enabled {
            return Err(format!(
                "Agent \"{}\" is disabled: enable it to select it",
                agent.name
            )
            .into());
        }
        let live = self.live_for(id)?;
        if live.busy() {
            return Err("Stop the turn before switching agents".into());
        }
        let changed = {
            let mut sess = live.session.lock().unwrap();
            if sess.agent == agent.id && sess.model == agent.model {
                None
            } else {
                sess.agent = agent.id.clone();
                sess.model = agent.model.clone();
                sess.n_ctx = 0;
                sess.n_ctx_source.clear();
                sess.caps = Caps::default();
                sess.features = Features::default();
                sess.prepared = false;
                self.sessions.save(&sess)?;
                Some(compute_fill(&sess))
            }
        };
        if let Some(fill) = changed {
            live.state.lock().unwrap().fill = fill;
            self.publish(id, json::obj(vec![("type", json::s("resync"))]));
        }
        Ok(())
    }

    /// Compact an idle session into one summary entry.
    pub fn compact(&self, id: &str) -> CrateResult<()> {
        let live = self.live_for(id)?;
        if live.busy() {
            return Err("Stop the turn before compacting".into());
        }
        let cfg = self.cfg.config();
        let chosen = {
            let sess = live.session.lock().unwrap();
            session_agent(&cfg, &sess)
        };
        let Some(agent) = chosen else {
            return Err("No agent configured".into());
        };
        let (tool_names, offered) = {
            let sess = live.session.lock().unwrap();
            if !compactable(&sess) {
                return Err(
                    "Not enough content to compact: keep working and try again later".into(),
                );
            }
            let offered = self.mcp_offered(&sess, &cfg);
            let names = self.tool_names(&sess, &cfg, &agent);
            (names, offered)
        };
        let tool_defs = self.tool_defs_for(&tool_names, &offered);
        live.cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.set_state(&live, id, STATE_COMPACTING, true);
        let client = self.pool.get(&agent.url, &agent.key, &agent.protocol);
        let back: Arc<dyn Backend> = backend::make(client);
        let res = self.compact_inner(
            id,
            &live,
            &back,
            &cfg,
            &agent,
            &tool_names,
            &tool_defs,
            true,
        );
        let fill = {
            let mut st = live.state.lock().unwrap();
            st.busy = false;
            st.status = STATE_IDLE.into();
            st.fill
        };
        self.publish(id, event::status_event(STATE_IDLE, fill));
        res.map_err(|e| compact_err_text(e).into())
    }

    #[allow(clippy::too_many_arguments)]
    fn compact_inner(
        &self,
        id: &str,
        live: &Arc<Live>,
        back: &Arc<dyn Backend>,
        cfg: &Config,
        agent: &config::Agent,
        tool_names: &[String],
        tool_defs: &[ToolDef],
        whole: bool,
    ) -> std::result::Result<(), ApiError> {
        let (before, kept, tail_seq, mut msgs, effort, caps) = {
            let sess = live.session.lock().unwrap();
            let before = compute_fill(&sess);
            let start = tail_start(&sess);
            let kept = start < sess.entries.len();
            let tail_seq = if kept { sess.entries[start].seq } else { 0 };
            let end = if whole { sess.entries.len() } else { start };
            let msgs = self.build_messages_until(&sess, cfg, agent, tool_names, end);
            let effort = if sess.effort.is_empty() {
                agent.effort.clone()
            } else {
                sess.effort.clone()
            };
            let caps = if sess.caps.known {
                sess.caps.clone()
            } else {
                Caps::known_default()
            };
            (before, kept, tail_seq, msgs, effort, caps)
        };
        // A summary of the whole conversation covers the kept tail too, so it
        // is only told that messages follow when whole is false.
        msgs.push(Message::text("user", &prompts::compact(kept && !whole)));

        let started = Instant::now();
        let req = ChatRequest {
            model: agent.model.clone(),
            messages: msgs,
            tools: tool_defs.to_vec(),
            effort,
            preserve_reasoning: agent.preserve_reasoning,
            temperature: agent.temperature,
            top_p: agent.top_p,
            seed: agent.seed,
            top_k: agent.top_k,
            repeat_penalty: agent.repeat_penalty,
            caps,
            max_tokens: agent.max_tokens.unwrap_or(0),
            session: id.to_string(),
            request_id: format!("cmp-{}", now_ms()),
        };
        let cancel = live.cancel.clone();
        let mut on = |_ev: Event| {};
        let res = back.chat(&req, &cancel, &mut on)?;
        let summary = res.content.trim().to_string();
        if llm::types::cut_off(&res.finish_reason) {
            return Err(compact_api_error(
                "The summary was cut off at the token limit: raise the agent's max tokens, or compact sooner",
            ));
        }
        if summary.is_empty() && !res.tool_calls.is_empty() {
            return Err(compact_api_error(
                "The model called a tool instead of writing a summary: try again or start a new session",
            ));
        }
        if summary.is_empty() {
            return Err(compact_api_error(
                "The model returned an empty summary: try again or start a new session",
            ));
        }

        let (after, entry_seq, n_ctx) = {
            let mut sess = live.session.lock().unwrap();
            for e in &mut sess.entries {
                if !kept || e.seq < tail_seq {
                    e.in_context = false;
                }
            }
            sess.compactions += 1;
            let mut meta: Vec<(String, Value)> = vec![
                ("before".into(), Value::Int(before)),
                ("n".into(), Value::Int(sess.compactions)),
            ];
            if kept {
                meta.push(("tail".into(), Value::Int(tail_seq)));
            }
            let mode = mode_at(&sess, tail_seq, kept);
            meta.push(("mode".into(), json::s(&mode)));
            let carry = carry_for_compaction(&sess, &mode, tail_seq, kept);
            if !carry.is_empty() {
                meta.push(("carry".into(), json::s(&carry)));
            }
            if carries_todos(&sess) {
                meta.push(("todos".into(), json::s(&render_todos(&sess.todos))));
            }
            for e in sess.entries.iter().rev() {
                if e.kind == "user" && !entry_meta_bool(e, "continue") {
                    if !kept || e.seq < tail_seq {
                        meta.push(("last_user".into(), json::s(&e.content)));
                    }
                    break;
                }
            }
            if sess.parent.is_empty() {
                if let Ok(notes) = self.cfg.memory() {
                    sess.memory = notes;
                }
            }
            let seq = next_seq(&sess);
            let entry = Entry {
                seq,
                kind: "compaction".into(),
                role: "user".into(),
                content: summary.clone(),
                usage: Some(CallUsage {
                    reported: res.usage.is_some(),
                    compaction: true,
                    prompt: res.usage.as_ref().map(|u| u.prompt_tokens).unwrap_or(0),
                    completion: res.usage.as_ref().map(|u| u.completion_tokens).unwrap_or(0),
                    cached: res.usage.as_ref().and_then(|u| u.cached_tokens),
                    total_ms: started.elapsed().as_millis() as i64,
                    ..Default::default()
                }),
                meta,
                in_context: true,
                visible: true,
                at: store::now_rfc3339(),
                ..Default::default()
            };
            sess.entries.push(entry);
            let after = compute_fill(&sess);
            if let Some(last) = sess.entries.last_mut() {
                set_entry_meta(last, "after", Value::Int(after));
            }
            let (n_ctx, _) = agent.window(sess.n_ctx, &sess.n_ctx_source);
            self.sessions
                .save(&sess)
                .map_err(|e| compact_api_error(&e.to_string()))?;
            (after, seq, n_ctx)
        };
        live.state.lock().unwrap().fill = after;
        self.publish(
            id,
            event::compacted_event(before, after, &summary, entry_seq),
        );
        self.publish(id, event::usage_fill_event(None, after, n_ctx));
        Ok(())
    }

    /// Rename a session; a typed title is never overwritten by the auto title.
    pub fn rename(&self, id: &str, title: &str) -> CrateResult<()> {
        let live = self.live_for(id)?;
        let mut sess = live.session.lock().unwrap();
        sess.title = title.trim().to_string();
        sess.named = true;
        self.sessions.save(&sess)?;
        Ok(())
    }

    pub fn delete(&self, id: &str) -> CrateResult<()> {
        let live = self.live_for(id)?;
        if live.busy() {
            return Err("Session is busy".into());
        }
        let stored: Vec<String> = live
            .session
            .lock()
            .unwrap()
            .entries
            .iter()
            .flat_map(|e| e.attachments.iter().map(|a| a.file.clone()))
            .filter(|f| !f.is_empty())
            .collect();
        self.sessions.delete(id)?;
        for f in stored {
            let _ = self.files.remove(&f);
        }
        self.live.lock().unwrap().remove(id);
        Ok(())
    }

    /// Resend an older user message, optionally with new text.
    pub fn resend(&self, id: &str, seq: i64, text: Option<String>) -> CrateResult<()> {
        let live = self.live_for(id)?;
        if live.busy() {
            return Err("A turn is running".into());
        }
        let content = {
            let mut sess = live.session.lock().unwrap();
            let Some(idx) = sess.entries.iter().position(|e| e.seq == seq) else {
                return Err("No message with that seq".into());
            };
            let new_text = text
                .clone()
                .unwrap_or_else(|| sess.entries[idx].content.clone());
            // Drop everything from this message onwards, then send it again.
            sess.entries.truncate(idx);
            restore_context(&mut sess);
            restore_todos(&mut sess);
            new_text
        };
        self.send(id, &content, &[])?;
        Ok(())
    }

    /// Undo file writes made in the last turn by restoring the saved copies.
    pub fn restore_todos_for(&self, id: &str) {
        if let Ok(live) = self.live_for(id) {
            let mut sess = live.session.lock().unwrap();
            restore_todos(&mut sess);
        }
    }

    pub fn undo(&self, id: &str) -> CrateResult<i64> {
        let live = self.live_for(id)?;
        let items = std::mem::take(&mut *live.undo.lock().unwrap());
        let mut restored = 0i64;
        for item in items.into_iter().rev() {
            if item.existed {
                if let Some(b) = item.before {
                    if std::fs::write(&item.path, b).is_ok() {
                        restored += 1;
                    }
                }
            } else {
                let _ = std::fs::remove_file(&item.path);
                restored += 1;
            }
        }
        if restored > 0 {
            self.publish(
                id,
                json::obj(vec![
                    ("type", json::s("changed")),
                    ("undo", json::Value::Int(restored)),
                ]),
            );
        }
        Ok(restored)
    }

    pub fn answer_question(
        &self,
        session_id: &str,
        question_id: &str,
        text: &str,
    ) -> CrateResult<()> {
        if self.questions.answer(question_id, text) {
            Ok(())
        } else {
            let _ = session_id;
            Err("That question is no longer pending".into())
        }
    }

    pub fn pending_questions(&self, session_id: &str) -> Vec<Question> {
        self.questions.pending(session_id)
    }

    pub fn delete_project_children(&self, id: &str) {
        for c in self.sessions.children(id) {
            let _ = self.sessions.delete(&c.id);
            self.live.lock().unwrap().remove(&c.id);
        }
    }
}

const CHARS_PER_TOKEN: usize = 4;
const COMPACT_FLOOR: usize = 4000;
const TAIL_CHARS: usize = 16_000;
const TAIL_SHARE: f64 = 0.1;
const MAX_TODOS: usize = 20;

fn compact_api_error(message: &str) -> ApiError {
    ApiError {
        kind: KIND_MALFORMED.to_string(),
        status: 0,
        message: message.to_string(),
        body: String::new(),
        op: "compact".to_string(),
        retry_after: Duration::from_secs(0),
    }
}

fn compact_err_text(e: ApiError) -> String {
    if e.kind == KIND_CANCELED {
        "stopped".to_string()
    } else {
        e.message
    }
}

fn entry_meta_str<'a>(e: &'a Entry, key: &str) -> Option<&'a str> {
    e.meta
        .iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.str())
}

fn entry_meta_int(e: &Entry, key: &str) -> Option<i64> {
    e.meta
        .iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.as_int())
}

fn entry_has_meta(e: &Entry, key: &str) -> bool {
    e.meta.iter().any(|(k, _)| k == key)
}

/// Newest entry whose call reported counts that still stand in context.
/// Stops at an active compaction because earlier calls measured replaced text.
fn last_measured(entries: &[Entry]) -> Option<(usize, &CallUsage)> {
    for (i, e) in entries.iter().enumerate().rev() {
        if e.kind == "compaction" && e.in_context {
            return None;
        }
        if let Some(u) = &e.usage {
            if u.reported && !u.compaction {
                return Some((i, u));
            }
        }
    }
    None
}

fn entry_chars(e: &Entry) -> usize {
    let mut total = e.content.len() + e.reasoning.len() + e.todo_note.len();
    if e.kind == "compaction" {
        if let Some(todos) = entry_meta_str(e, "todos") {
            total += todos.len();
        }
    }
    for c in &e.tool_calls {
        total += c.id.len() + c.name.len() + c.args.len() + 16;
    }
    total
}

fn estimate_chars(entries: &[Entry], after: Option<usize>) -> usize {
    let mut total = 0usize;
    for (i, e) in entries.iter().enumerate() {
        if after.map(|a| i <= a).unwrap_or(false) || !e.in_context {
            continue;
        }
        total += entry_chars(e);
    }
    total
}

/// Estimates tokens currently in context from the newest authoritative usage
/// report plus character-estimated entries added since.
pub fn compute_fill(sess: &Session) -> i64 {
    if let Some((idx, u)) = last_measured(&sess.entries) {
        let extra = (estimate_chars(&sess.entries, Some(idx)) / CHARS_PER_TOKEN) as i64;
        return u.prompt + u.completion + extra;
    }
    let mut fill = (estimate_chars(&sess.entries, None) / CHARS_PER_TOKEN) as i64;
    if let Some(base) = &sess.context_base {
        fill += base.system + base.rules + base.tools;
    }
    fill
}

/// Reports whether enough non-compaction text stands in context to shrink.
pub fn compactable(sess: &Session) -> bool {
    let total: usize = sess
        .entries
        .iter()
        .filter(|e| e.in_context && e.kind != "compaction")
        .map(entry_chars)
        .sum();
    total >= COMPACT_FLOOR
}

/// Token fill at which a turn auto-compacts: the configured share of the
/// window, lowered when the agent's reply cap would not fit in the remainder.
pub fn compact_limit(n_ctx: i64, share: f64, max_tokens: Option<i64>) -> f64 {
    let mut limit = share * n_ctx as f64;
    if let Some(mt) = max_tokens {
        let room = (n_ctx - mt) as f64;
        if room > 0.0 && room < limit {
            limit = room;
        }
    }
    limit
}

/// Earliest in-context assistant entry whose run to the end fits in the kept
/// tail budget. Starting on an assistant preserves tool-call pairs and puts an
/// assistant message right after the compaction user message.
fn tail_start(sess: &Session) -> usize {
    let all_chars = estimate_chars(&sess.entries, None);
    let share_cap = (TAIL_SHARE * all_chars as f64) as usize;
    let budget = TAIL_CHARS.min(share_cap);
    let mut start = sess.entries.len();
    let mut size = 0usize;
    for (i, e) in sess.entries.iter().enumerate().rev() {
        if e.kind == "compaction" && e.in_context {
            break;
        }
        if !e.in_context {
            continue;
        }
        size += entry_chars(e);
        if size > budget {
            break;
        }
        if e.kind == "assistant" {
            start = i;
        }
    }
    start
}

fn latest_summary(entries: &[Entry]) -> Option<usize> {
    let mut summary = None;
    for (i, e) in entries.iter().enumerate() {
        if e.kind == "compaction" && e.in_context {
            summary = Some(i);
        }
    }
    summary
}

fn render_compaction_entry(e: &Entry) -> String {
    let structured =
        entry_has_meta(e, "n") || entry_has_meta(e, "before") || entry_has_meta(e, "tail");
    if !structured && e.content.starts_with("This conversation was compacted.") {
        return e.content.clone();
    }
    let vars = prompts::CompactionVars {
        summary: e.content.clone(),
        todos: entry_meta_str(e, "todos").unwrap_or("").to_string(),
        carry: entry_meta_str(e, "carry").unwrap_or("").to_string(),
        last_user: entry_meta_str(e, "last_user").unwrap_or("").to_string(),
        kept: entry_has_meta(e, "tail"),
    };
    prompts::compaction(&vars)
}

fn repair_tool_results(
    entries: &[Entry],
    at: usize,
    calls: &[ToolCall],
    images: &std::collections::HashMap<String, Part>,
) -> Vec<Message> {
    let mut answered: HashMap<&str, &Entry> = HashMap::new();
    for e in &entries[at + 1..] {
        if e.kind == "assistant" {
            break;
        }
        if e.kind == "tool" && e.in_context {
            answered.insert(e.tool_call_id.as_str(), e);
        }
    }
    let mut out = Vec::with_capacity(calls.len());
    for c in calls {
        if let Some(e) = answered.get(c.id.as_str()) {
            let mut text = e.content.clone();
            if text.is_empty() {
                text = "(no output)".into();
            }
            if !e.todo_note.is_empty() {
                text.push_str("\n\n");
                text.push_str(&e.todo_note);
            }
            let mut parts: Vec<Part> = Vec::new();
            for a in &e.attachments {
                if a.kind == "image" {
                    if let Some(p) = images.get(&a.file) {
                        parts.push(p.clone());
                    }
                }
            }
            let mut m = Message::tool(&c.id, &text);
            if !parts.is_empty() {
                m.parts.push(Part::text(&text));
                m.parts.extend(parts);
            }
            out.push(m);
        } else {
            out.push(Message::tool(&c.id, &prompts::not_run()));
        }
    }
    out
}

/// Closes a turn the daemon stopped under. Calls left unanswered are answered
/// so the reply stays paired, and the text saved in the partial file is kept
/// as an interrupted assistant entry.
fn close_interrupted(sess: &mut Session, partial: Option<store::Partial>) -> bool {
    // The seq the reply was streamed after, read before closing calls adds
    // entries of its own.
    let last = sess.entries.last().map(|e| e.seq).unwrap_or(0);
    let unanswered = answer_open_calls(sess);
    // A partial whose `after` no longer matches the last entry belongs to a
    // reply that already landed, so only the text is stale, not the turn.
    let live_partial = partial.filter(|p| p.after == last);
    let running = live_partial.is_some();
    if let Some(e) = live_partial.and_then(|p| interrupted_reply(p.content, p.reasoning)) {
        let seq = next_seq(sess);
        let mut e = e;
        e.seq = seq;
        e.at = store::now_rfc3339();
        sess.entries.push(e);
    }
    if unanswered || running {
        let seq = next_seq(sess);
        let mut e = Entry {
            kind: "status".into(),
            role: "system".into(),
            content: "Interrupted: the harness stopped while this turn was running".into(),
            in_context: false,
            visible: true,
            at: store::now_rfc3339(),
            ..Default::default()
        };
        e.seq = seq;
        sess.entries.push(e);
    }
    unanswered || running
}

/// Gives an interrupted reply the shape of a normal assistant entry. Text a
/// person can read stays visible; only a reply with content enters context.
fn interrupted_reply(content: String, reasoning: String) -> Option<Entry> {
    let answered = !content.trim().is_empty();
    if !answered && reasoning.trim().is_empty() {
        return None;
    }
    Some(Entry {
        kind: "assistant".into(),
        role: "assistant".into(),
        content,
        reasoning,
        meta: vec![("interrupted".to_string(), Value::Bool(true))],
        in_context: answered,
        visible: true,
        ..Default::default()
    })
}

/// Answers every call of the last assistant entry that has no result.
fn answer_open_calls(sess: &mut Session) -> bool {
    let Some(last) = sess.entries.iter().rposition(|e| e.kind == "assistant") else {
        return false;
    };
    let calls = sess.entries[last].tool_calls.clone();
    if calls.is_empty() {
        return false;
    }
    let answered: Vec<String> = sess.entries[last + 1..]
        .iter()
        .filter(|e| e.kind == "tool")
        .map(|e| e.tool_call_id.clone())
        .collect();
    let started: Vec<String> = sess.entries[last]
        .meta
        .iter()
        .find(|(k, _)| k == "started")
        .and_then(|(_, v)| v.as_arr())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut added = false;
    for c in calls {
        if answered.contains(&c.id) {
            continue;
        }
        let content = if started.contains(&c.id) {
            prompts::outcome_unknown()
        } else {
            prompts::not_run()
        };
        let seq = next_seq(sess);
        let mut e = Entry {
            kind: "tool".into(),
            role: "tool".into(),
            tool_call_id: c.id,
            tool_name: c.name,
            content,
            in_context: true,
            visible: true,
            meta: vec![("error".to_string(), Value::Bool(true))],
            at: store::now_rfc3339(),
            ..Default::default()
        };
        e.seq = seq;
        sess.entries.push(e);
        added = true;
    }
    added
}

fn restore_context(sess: &mut store::Session) {
    let mut from = 0usize;
    sess.compactions = 0;
    for (i, e) in sess.entries.iter().enumerate() {
        if e.kind == "compaction" {
            from = i;
            sess.compactions += 1;
        }
    }
    if from > 0 {
        if let Some(tail) = entry_meta_int(&sess.entries[from], "tail") {
            for (i, e) in sess.entries[..from].iter().enumerate() {
                if e.seq == tail {
                    from = i;
                    break;
                }
            }
        }
    }
    for (i, e) in sess.entries.iter_mut().enumerate() {
        e.in_context = matches!(
            e.kind.as_str(),
            "user" | "assistant" | "tool" | "compaction"
        ) && i >= from;
    }
}

fn mode_at(sess: &Session, tail_seq: i64, kept: bool) -> String {
    let mut mode = config::WORK_EXECUTE.to_string();
    for e in &sess.entries {
        if kept && e.seq >= tail_seq {
            break;
        }
        if e.kind == "user" {
            if let Some(m) = entry_meta_str(e, "mode") {
                if m == config::WORK_PLAN {
                    mode = config::WORK_PLAN.to_string();
                } else {
                    mode = config::WORK_EXECUTE.to_string();
                }
            }
        }
    }
    mode
}

fn carry_for_compaction(sess: &Session, mode: &str, tail_seq: i64, kept: bool) -> String {
    if mode == config::WORK_PLAN {
        return String::new();
    }
    let Some(plan) = &sess.plan else {
        return String::new();
    };
    for e in &sess.entries {
        if kept && e.seq >= tail_seq && entry_meta_bool(e, "kickoff") {
            return String::new();
        }
    }
    let pv = prompts::PlanVars {
        title: plan.title.clone(),
        goal: plan.goal.clone(),
        code: plan.code.clone(),
        tests: plan.tests.clone(),
        validation: plan.validation.clone(),
        migration: plan.migration.clone(),
        risks: plan.risks.clone(),
        steps: plan.steps.clone(),
        execution: plan
            .execution
            .iter()
            .map(|(a, l, g)| format!("Agent {}: {}: {}", a, l, g))
            .collect(),
        open: plan.open.clone(),
        preview: plan.preview.clone(),
    };
    prompts::plan_carried(&prompts::plan(&pv))
}

fn parse_todos(args: &Value) -> std::result::Result<Vec<store::Todo>, String> {
    let Value::Obj(fields) = args else {
        return Err("todo_write: the arguments must be a JSON object with a todos list".into());
    };
    for (k, _) in fields {
        if k != "todos" {
            return Err(format!("todo_write: unknown field {}: send todos only", k));
        }
    }
    let Some(list) = args.get("todos").and_then(|t| t.as_arr()) else {
        return Err(
            "todo_write: todos is missing: send the whole list, or an empty one to clear it".into(),
        );
    };
    if list.len() > MAX_TODOS {
        return Err(format!(
            "todo_write: {} steps, keep the plan under {}",
            list.len(),
            MAX_TODOS
        ));
    }
    let mut seen: Vec<String> = Vec::with_capacity(list.len());
    let mut out: Vec<store::Todo> = Vec::with_capacity(list.len());
    for (i, item) in list.iter().enumerate() {
        let Value::Obj(item_fields) = item else {
            return Err(format!(
                "todo_write: item {} must be an object with content and status",
                i + 1
            ));
        };
        for (k, _) in item_fields {
            if k != "content" && k != "status" {
                return Err(format!(
                    "todo_write: item {} has unknown field {}: use content and status only",
                    i + 1,
                    k
                ));
            }
        }
        let content = item.str_or("content", "").trim().to_string();
        if content.is_empty() {
            return Err(format!("todo_write: item {} has no content", i + 1));
        }
        let status = item.str_or("status", "");
        if !matches!(status.as_str(), "pending" | "in_progress" | "completed") {
            return Err(format!(
                "todo_write: item {} has status {:?}: use pending, in_progress or completed",
                i + 1,
                status
            ));
        }
        if seen.contains(&content) {
            return Err(format!(
                "todo_write: {:?} is listed twice: each step appears once",
                content
            ));
        }
        seen.push(content.clone());
        out.push(store::Todo { content, status });
    }
    Ok(out)
}

fn check_order(todos: &[store::Todo]) -> std::result::Result<(), String> {
    let rank = |s: &str| match s {
        "completed" | "done" => 0,
        "in_progress" | "running" => 1,
        _ => 2,
    };
    let mut doing: Option<&str> = None;
    for (i, t) in todos.iter().enumerate() {
        if t.status == "in_progress" {
            if let Some(prev) = doing {
                return Err(format!(
                    "todo_write: {:?} and {:?} are both in_progress: keep one step in progress at a time",
                    prev, t.content
                ));
            }
            doing = Some(&t.content);
        }
        if i > 0 && rank(&t.status) < rank(&todos[i - 1].status) {
            return Err(format!(
                "todo_write: {:?} is {} but comes after {:?}, which is {}: list completed steps first, then the one in progress, then the pending ones, moving a step you take out of order to its place",
                t.content,
                t.status,
                todos[i - 1].content,
                todos[i - 1].status
            ));
        }
    }
    Ok(())
}

fn tally_todos(todos: &[store::Todo]) -> (usize, usize) {
    let mut done = 0usize;
    let mut doing = 0usize;
    for t in todos {
        match t.status.as_str() {
            "completed" | "done" => done += 1,
            "in_progress" | "running" => doing += 1,
            _ => {}
        }
    }
    (done, doing)
}

fn count_todos(todos: &[store::Todo]) -> String {
    let (done, doing) = tally_todos(todos);
    if doing > 0 {
        format!("{} of {} done, {} in hand", done, todos.len(), doing)
    } else {
        format!("{} of {} done", done, todos.len())
    }
}

fn render_todos(todos: &[store::Todo]) -> String {
    if todos.is_empty() {
        return "the plan is empty".into();
    }
    let mut out = format!("{}\n", count_todos(todos));
    for t in todos {
        let mark = match t.status.as_str() {
            "completed" | "done" => "x",
            "in_progress" | "running" => ">",
            _ => " ",
        };
        out.push_str(&format!("- [{}] {}\n", mark, t.content));
    }
    out
}

fn next_todo(todos: &[store::Todo]) -> Option<&str> {
    todos
        .iter()
        .find(|t| matches!(t.status.as_str(), "in_progress" | "running"))
        .or_else(|| {
            todos
                .iter()
                .find(|t| !matches!(t.status.as_str(), "completed" | "done"))
        })
        .map(|t| t.content.as_str())
}

/// Reports whether the active turn carries an unfinished todo list set by
/// todo_write or an approved plan kickoff since the current user request began.
fn carries_todos(sess: &Session) -> bool {
    let (done, _) = tally_todos(&sess.todos);
    if sess.todos.is_empty() || done == sess.todos.len() {
        return false;
    }
    for e in sess.entries.iter().rev() {
        if entry_meta_bool(e, "kickoff") {
            return sess.plan.is_some();
        }
        if e.kind == "user" && !entry_meta_bool(e, "steer") && !entry_meta_bool(e, "continue") {
            return false;
        }
        if e.kind == "tool" && e.tool_name == "todo_write" && !e.content.starts_with("Error:") {
            return true;
        }
    }
    false
}

/// Text a finished background process sends back to the conversation: how it
/// ended and the last lines it printed, so the next turn can act without
/// asking for the tail again.
fn proc_exit_notice(p: &crate::agent::procs::Proc) -> String {
    let status = p.status.lock().map(|s| s.clone()).unwrap_or_default();
    let mut out = if status == "stopped" {
        format!("Background process {} ({}) was stopped.", p.id, p.command)
    } else {
        let code = p
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(0);
        format!(
            "Background process {} ({}) exited with code {}.",
            p.id, p.command, code
        )
    };
    let tail = p.tail.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if !tail.is_empty() {
        out.push_str("\nLast lines of its output:");
        for line in tail.iter().rev().take(20).rev() {
            out.push('\n');
            out.push_str("  ");
            out.push_str(line);
        }
    }
    out
}

/// What an assistant entry keeps about the request behind it: how the model
/// stopped and how many frames could not be read. Neither survives the stream.
fn outcome_meta(res: &ResultData) -> Vec<(String, Value)> {
    let mut meta = Vec::new();
    if !res.finish_reason.is_empty() {
        meta.push(("finish_reason".to_string(), json::s(&res.finish_reason)));
    }
    if res.dropped > 0 {
        meta.push(("dropped".to_string(), Value::Int(res.dropped as i64)));
    }
    meta
}

/// Answer for a call whose arguments did not parse as a JSON object, with a
/// clipped copy of what the model wrote so it can fix the call.
fn bad_args_text(tool: &str, why: &str, raw: &str) -> String {
    let snippet: String = raw.chars().take(200).collect();
    if snippet.is_empty() {
        format!(
            "Error: {}: {}. The call was not run: call the tool again with a JSON object of arguments.",
            tool, why
        )
    } else {
        format!(
            "Error: {}: {}. The call was not run: call the tool again with a JSON object of arguments. Received: {}",
            tool, why, snippet
        )
    }
}

/// Reminder appended to non-todo tool results while the current turn has
/// unfinished steps in its todo list.
fn todo_note_for(sess: &Session, tool_name: &str, offered_tools: &[String]) -> String {
    if tool_name == "todo_write" || !offered_tools.iter().any(|t| t == "todo_write") {
        return String::new();
    }
    if !carries_todos(sess) {
        return String::new();
    }
    match next_todo(&sess.todos) {
        Some(next) if !next.is_empty() => prompts::todo_note(next),
        _ => String::new(),
    }
}

// restore_todos rewinds the todo list to the newest valid todo_write call
// among the surviving entries, falling back to the approved plan's steps.
fn restore_todos(sess: &mut store::Session) {
    for i in (0..sess.entries.len()).rev() {
        let e = &sess.entries[i];
        if e.kind == "tool" && e.tool_name == "exit_plan_mode" {
            if let Some(plan) = &sess.plan {
                sess.todos = seed_todos(plan);
                return;
            }
            continue;
        }
        if e.kind != "tool" || e.tool_name != "todo_write" {
            continue;
        }
        let call_id = &e.tool_call_id;
        let mut args: Option<String> = None;
        for a in sess.entries[..i].iter().rev() {
            if a.kind != "assistant" {
                continue;
            }
            if let Some(c) = a.tool_calls.iter().find(|c| c.id == *call_id) {
                args = Some(c.args.clone());
                break;
            }
        }
        let Some(raw) = args else {
            continue;
        };
        let Ok(v) = json::parse(&raw) else {
            continue;
        };
        let Ok(todos) = parse_todos(&v) else {
            continue;
        };
        if check_order(&todos).is_err() {
            continue;
        }
        sess.todos = todos;
        return;
    }
    sess.todos.clear();
}

fn seed_todos(plan: &store::Plan) -> Vec<store::Todo> {
    plan.steps
        .iter()
        .enumerate()
        .map(|(i, s)| store::Todo {
            content: s.clone(),
            status: if i == 0 { "in_progress" } else { "pending" }.into(),
        })
        .collect()
}

fn clear_stale_execute_todos(sess: &mut store::Session) -> bool {
    if sess.plan.is_none() && !sess.todos.is_empty() {
        sess.todos.clear();
        true
    } else {
        false
    }
}

fn clear_finished_todos(sess: &mut store::Session) -> bool {
    let todos = &sess.todos;
    let finished = !todos.is_empty()
        && todos
            .iter()
            .all(|t| t.status == "done" || t.status == "completed");
    if finished {
        sess.todos.clear();
    }
    finished
}

fn merge_plan(existing: store::Plan, args: &Value) -> store::Plan {
    let mut plan = existing;
    if let Some(v) = args.get("title").and_then(|v| v.str()) {
        plan.title = v.to_string();
    }
    if let Some(v) = args.get("goal").and_then(|v| v.str()) {
        plan.goal = v.to_string();
    }
    if args.get("code").is_some() {
        plan.code = json::str_list(args, "code");
    }
    if args.get("tests").is_some() {
        plan.tests = json::str_list(args, "tests");
    }
    if args.get("validation").is_some() {
        plan.validation = json::str_list(args, "validation");
    }
    if let Some(v) = args.get("migration").and_then(|v| v.str()) {
        plan.migration = v.to_string();
    }
    if args.get("risks").is_some() {
        plan.risks = json::str_list(args, "risks");
    }
    if args.get("steps").is_some() {
        plan.steps = json::str_list(args, "steps");
    }
    if args.get("execution").is_some() {
        plan.execution = args
            .get("execution")
            .and_then(|e| e.as_arr())
            .map(|a| {
                a.iter()
                    .map(|x| {
                        (
                            x.opt_int("agent").unwrap_or(0),
                            x.str_or("label", ""),
                            x.str_or("goal", ""),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    if args.get("open").is_some() {
        plan.open = json::str_list(args, "open");
    }
    if let Some(v) = args.get("preview").and_then(|v| v.str()) {
        plan.preview = v.to_string();
    }
    plan
}

trait RequestExt {
    fn outside_hint(&mut self, outside: bool, runner: &Runner);
}

impl RequestExt for PermRequest {
    fn outside_hint(&mut self, outside: bool, runner: &Runner) {
        if outside && self.description.is_empty() {
            self.description = format!("path is outside the project {}", runner.root);
        }
    }
}

fn default_prefix(tool: &str, command: &str) -> String {
    match tool {
        "bash" => command
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn next_seq(sess: &Session) -> i64 {
    sess.entries.iter().map(|e| e.seq).max().unwrap_or(0) + 1
}

fn today() -> String {
    local_day(&store::now_rfc3339())
        .unwrap_or_else(|| store::now_rfc3339().chars().take(10).collect())
}

fn sig_bytes(bytes: &[u8]) -> String {
    let mut h = 0xcbf29ce484222325u64;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", h)
}

/// Calendar day in the host timezone for one stored RFC3339 timestamp.
fn local_day(at: &str) -> Option<String> {
    let secs = parse_at_epoch(at)?;
    #[cfg(unix)]
    {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let p = unsafe { libc::localtime_r(&t, &mut tm) };
        if p.is_null() {
            return None;
        }
        Some(format!(
            "{:04}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        ))
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct WinTm {
            tm_sec: i32,
            tm_min: i32,
            tm_hour: i32,
            tm_mday: i32,
            tm_mon: i32,
            tm_year: i32,
            tm_wday: i32,
            tm_yday: i32,
            tm_isdst: i32,
        }
        extern "C" {
            fn _localtime64_s(tm: *mut WinTm, timer: *const i64) -> i32;
        }
        let mut tm: WinTm = unsafe { std::mem::zeroed() };
        if unsafe { _localtime64_s(&mut tm, &secs) } != 0 {
            return None;
        }
        Some(format!(
            "{:04}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        ))
    }
}

fn parse_at_epoch(s: &str) -> Option<i64> {
    if s.len() < 19 {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let mo: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    let hh: i64 = s.get(11..13)?.parse().ok()?;
    let mm: i64 = s.get(14..16)?.parse().ok()?;
    let ss: i64 = s.get(17..19)?.parse().ok()?;
    let days = days_from_civil(y, mo, d);
    let mut epoch = days * 86400 + hh * 3600 + mm * 60 + ss;
    let tail = &s[19..];
    let plus = tail.strip_prefix('+').map(|r| (true, r));
    let minus = tail.strip_prefix('-').map(|r| (false, r));
    if let Some((positive, off)) = plus.or(minus) {
        if let Some((oh, om)) = off.split_once(':') {
            if let (Ok(oh), Ok(om)) = (oh.parse::<i64>(), om.parse::<i64>()) {
                let delta = oh.abs() * 3600 + om.abs() * 60;
                if positive {
                    epoch -= delta;
                } else {
                    epoch += delta;
                }
            }
        }
    }
    Some(epoch)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The day pinned at the head of the system prompt: the active compaction's
/// day, else the session creation day, else today.
fn prompt_date(sess: &Session, fallback: &str) -> String {
    prompt_date_at(sess, latest_summary(&sess.entries), fallback)
}

fn prompt_date_at(sess: &Session, summary_idx: Option<usize>, fallback: &str) -> String {
    if let Some(idx) = summary_idx {
        if let Some(e) = sess.entries.get(idx) {
            if let Some(day) = local_day(&e.at) {
                return day;
            }
        }
    }
    if let Some(day) = local_day(&sess.created) {
        return day;
    }
    fallback.to_string()
}

/// Returns the date-change note when a message lands on a new calendar day,
/// updating the running date so only the transition carries the note.
fn date_change_note(cur_date: &mut String, at: &str) -> Option<String> {
    let day = local_day(at)?;
    if cur_date.is_empty() || day == *cur_date {
        if cur_date.is_empty() {
            *cur_date = day;
        }
        return None;
    }
    *cur_date = day.clone();
    Some(prompts::date_change(&day))
}

fn mime_of(data: &[u8], name: &str) -> String {
    if let Some((mime, _)) = crate::tools::image::detect_image(&data[..data.len().min(512)]) {
        return mime.into();
    }
    if name.ends_with(".json") {
        return "application/json".into();
    }
    if name.ends_with(".md") {
        return "text/markdown".into();
    }
    if std::str::from_utf8(data).is_ok() {
        "text/plain".into()
    } else {
        "application/octet-stream".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_date_is_pinned_and_day_changes_become_notes() {
        let day1_at = "2026-12-20T12:00:00Z";
        let day2_at = "2026-12-21T12:00:00Z";
        let day3_at = "2026-12-23T12:00:00Z";
        let day1 = local_day(day1_at).unwrap();
        let day2 = local_day(day2_at).unwrap();
        let day3 = local_day(day3_at).unwrap();
        assert_ne!(day1, day2);
        assert_ne!(day2, day3);

        let mut sess = store::Session {
            created: day1_at.into(),
            entries: vec![
                Entry {
                    kind: "user".into(),
                    in_context: true,
                    at: day2_at.into(),
                    ..Default::default()
                },
                Entry {
                    kind: "compaction".into(),
                    in_context: false,
                    at: day3_at.into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(prompt_date(&sess, "fallback"), day1);
        // A compaction becomes the new head, pinning its own day.
        sess.entries[1].in_context = true;
        assert_eq!(prompt_date(&sess, "fallback"), day3);

        let mut cur = day1.clone();
        assert!(date_change_note(&mut cur, day1_at).is_none());
        let note = date_change_note(&mut cur, day2_at).expect("new day note");
        assert_eq!(note, prompts::date_change(&day2));
        assert!(note.contains(&day2));
        assert_eq!(cur, day2);
        assert!(date_change_note(&mut cur, day2_at).is_none());

        // Dates with an offset convert to the same instant as UTC.
        assert_eq!(
            parse_at_epoch("2026-12-21T03:00:00-03:00"),
            parse_at_epoch("2026-12-21T06:00:00Z")
        );
    }

    struct RecEvents(std::sync::Arc<Mutex<Vec<Value>>>);
    impl Publisher for RecEvents {
        fn publish(&self, _sid: &str, ev: Value) {
            self.0.lock().unwrap().push(ev);
        }
    }

    fn fake_model_server(
        paths: std::sync::Arc<Mutex<Vec<String>>>,
        bodies: std::sync::Arc<Mutex<Vec<String>>>,
    ) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break 0;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let target = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                paths.lock().unwrap().push(target.clone());
                let content_len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.eq_ignore_ascii_case("content-length") {
                            v.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + content_len {
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body = String::from_utf8_lossy(&buf[head_end..])
                    .chars()
                    .take(content_len)
                    .collect::<String>();
                if target.starts_with("/v1/chat/completions") {
                    bodies.lock().unwrap().push(body);
                    let sse = concat!(
                        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":1}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}",
                        sse
                    );
                } else {
                    let props = r#"{"model_alias":"TestModel","default_generation_settings":{"n_ctx":4096},"chat_template_caps":{"supports_tool_calls":true,"supports_parallel_tool_calls":true,"supports_reasoning_effort":false,"supports_system_role":true,"supports_preserve_reasoning":true}}"#;
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
                        props
                    );
                }
                let _ = s.flush();
            }
        });
        format!("http://{}", addr)
    }

    #[test]
    fn first_turn_prepares_model_before_chat_and_applies_ready() {
        let paths_seen = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let bodies_seen = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = fake_model_server(paths_seen.clone(), bodies_seen.clone());
        let root = std::env::temp_dir().join(format!("st-prepare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = crate::config::paths::discover_paths_in(&root);
        paths.ensure_dirs().unwrap();
        let store = crate::config::store::open(paths.clone()).unwrap();
        store
            .update(|c| {
                c.agent_id = "agt_test".into();
                c.agents = vec![config::Agent {
                    id: "agt_test".into(),
                    name: "Test".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "llamacpp".into(),
                    model: "TestModel".into(),
                    effort: "medium".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
        let store = std::sync::Arc::new(store);
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store.clone(), sessions.clone(), files, pool, broker);
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(root.to_str().unwrap()).unwrap();
        let day1_at = "2026-12-20T12:00:00Z";
        let day2_at = "2026-12-21T12:00:00Z";
        let day1_label = local_day(day1_at).unwrap();
        let day2_label = local_day(day2_at).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            let mut s = live.session.lock().unwrap();
            s.created = day1_at.into();
            s.updated = day1_at.into();
            let seq = next_seq(&s);
            s.entries.push(Entry {
                seq,
                kind: "user".into(),
                role: "user".into(),
                content: "earlier".into(),
                in_context: true,
                visible: true,
                at: day2_at.into(),
                ..Default::default()
            });
        }
        engine.send(&sess.id, "hello", &[]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.str_or("type", "") == "done")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let evs = events.lock().unwrap().clone();
        assert!(evs.iter().any(|e| e.str_or("type", "") == "done"));
        let statuses: Vec<String> = evs
            .iter()
            .filter(|e| e.str_or("type", "") == "status")
            .map(|e| e.str_or("status", ""))
            .collect();
        assert!(
            statuses.first().map(|s| s.as_str()) == Some(STATE_LOADING),
            "first status = {:?}",
            statuses
        );
        let p = paths_seen.lock().unwrap().clone();
        assert_eq!(p.len(), 2, "paths = {:?}", p);
        assert_eq!(p[0], "/props", "prepare reads props before chat");
        assert!(p[1].starts_with("/v1/chat/completions"));
        let b = bodies_seen.lock().unwrap().clone();
        assert!(
            b[0].contains("\"reasoning_budget\":8192"),
            "body = {}",
            b[0]
        );
        assert!(!b[0].contains("\"reasoning_effort\""));
        assert!(
            b[0].contains(&format!("Today's date is {}.", day1_label)),
            "system prompt keeps the creation day pinned: {}",
            b[0]
        );
        assert!(
            b[0].contains(&prompts::date_change(&day2_label)),
            "a later calendar day lands as a note: {}",
            b[0]
        );
        let got = engine.get(&sess.id).unwrap();
        assert_eq!(got.n_ctx, 4096);
        assert_eq!(got.n_ctx_source, "props");
        assert!(got.prepared);
        assert!(got.caps.known && got.caps.preserve_reasoning && !got.caps.reasoning_effort);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_todos_without_a_plan_are_cleared() {
        let mut sess = store::Session {
            todos: vec![store::Todo {
                content: "old".into(),
                status: "in_progress".into(),
            }],
            ..Default::default()
        };
        assert!(clear_stale_execute_todos(&mut sess));
        assert!(sess.todos.is_empty());
        sess.plan = Some(store::Plan {
            steps: vec!["a".into()],
            ..Default::default()
        });
        sess.todos = vec![store::Todo {
            content: "a".into(),
            status: "pending".into(),
        }];
        assert!(!clear_stale_execute_todos(&mut sess));
        assert_eq!(sess.todos.len(), 1);
    }

    #[test]
    fn build_messages_keeps_system_identical_across_projects() {
        let root = std::env::temp_dir().join(format!("st-sys-prefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj_a = root.join("proj-a");
        let proj_b = root.join("proj-b");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        std::fs::write(proj_a.join("AGENTS.md"), "Rule A").unwrap();
        std::fs::write(proj_b.join("AGENTS.md"), "Rule B").unwrap();

        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store.clone(), sessions, files, pool, broker);

        let cfg = store.config();
        let agent = config::Agent {
            id: "agt_1".into(),
            name: "Test".into(),
            enabled: true,
            ..Default::default()
        };
        let tools = vec!["read".to_string(), "edit".to_string()];
        let make_sess = |proj: &std::path::Path| store::Session {
            project: proj.to_string_lossy().to_string(),
            created: "2026-12-22T10:00:00Z".into(),
            entries: vec![Entry {
                seq: 1,
                kind: "user".into(),
                role: "user".into(),
                content: "Reply with OK.".into(),
                in_context: true,
                visible: true,
                at: "2026-12-22T10:00:00Z".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let ma = engine.build_messages(&make_sess(&proj_a), &cfg, &agent, &tools);
        let mb = engine.build_messages(&make_sess(&proj_b), &cfg, &agent, &tools);

        assert_eq!(ma[0].role, "system");
        assert_eq!(ma[0].content, mb[0].content);
        assert!(!ma[0].content.contains("proj-a"));
        assert!(!mb[0].content.contains("proj-b"));
        assert!(ma[1].content.contains("proj-a"));
        assert!(ma[1].content.contains("Rule A"));
        assert!(ma[1].content.contains("Reply with OK."));
        assert!(mb[1].content.contains("proj-b"));
        assert!(mb[1].content.contains("Rule B"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finished_todo_list_is_cleared_before_the_next_turn() {
        let mut sess = store::Session {
            todos: vec![
                store::Todo {
                    content: "a".into(),
                    status: "completed".into(),
                },
                store::Todo {
                    content: "b".into(),
                    status: "done".into(),
                },
            ],
            ..Default::default()
        };
        assert!(clear_finished_todos(&mut sess));
        assert!(sess.todos.is_empty());
        sess.todos = vec![store::Todo {
            content: "a".into(),
            status: "in_progress".into(),
        }];
        assert!(!clear_finished_todos(&mut sess));
        assert_eq!(sess.todos.len(), 1);
    }

    #[test]
    fn plan_sections_merge_and_seed_first_step_in_progress() {
        let draft = store::Plan {
            title: "Ship".into(),
            goal: "port".into(),
            ..Default::default()
        };
        let args = json::parse(r#"{"tests":["cargo test"],"steps":["edit","test"]}"#).unwrap();
        let merged = merge_plan(draft, &args);
        assert_eq!(merged.title, "Ship");
        assert_eq!(merged.goal, "port");
        assert_eq!(merged.tests, vec!["cargo test"]);
        let todos = seed_todos(&merged);
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[0].status, "in_progress");
        assert_eq!(todos[1].status, "pending");
    }

    #[test]
    fn restore_todos_rewinds_to_last_todo_write_or_plan() {
        use crate::llm::types::ToolCall;
        let mut sess = store::Session {
            entries: vec![
                store::Entry {
                    seq: 2,
                    kind: "assistant".into(),
                    tool_calls: vec![ToolCall {
                        id: "c1".into(),
                        name: "todo_write".into(),
                        args: r#"{"todos":[{"content":"one","status":"in_progress"},{"content":"two","status":"pending"}]}"#.into(),
                    }],
                    ..Default::default()
                },
                store::Entry {
                    seq: 3,
                    kind: "tool".into(),
                    tool_name: "todo_write".into(),
                    tool_call_id: "c1".into(),
                    ..Default::default()
                },
            ],
            todos: vec![store::Todo {
                content: "stale".into(),
                status: "done".into(),
            }],
            ..Default::default()
        };
        restore_todos(&mut sess);
        assert_eq!(sess.todos.len(), 2);
        assert_eq!(sess.todos[0].content, "one");
        assert_eq!(sess.todos[0].status, "in_progress");
        sess.entries.clear();
        restore_todos(&mut sess);
        assert!(sess.todos.is_empty());
    }

    fn scripted_chat_server(
        responses: Vec<(u16, &'static str, String)>,
        bodies: std::sync::Arc<Mutex<Vec<String>>>,
    ) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut chat_idx = 0usize;
            while chat_idx < responses.len() {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break 0;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let target = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let content_len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.eq_ignore_ascii_case("content-length") {
                            v.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + content_len {
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body =
                    String::from_utf8_lossy(&buf[head_end..head_end + content_len]).to_string();
                if target.starts_with("/v1/chat/completions") {
                    bodies.lock().unwrap().push(body);
                    let (status, ctype, ref payload) = responses[chat_idx];
                    chat_idx += 1;
                    let reason = if status == 200 { "OK" } else { "Bad Request" };
                    let _ = write!(
                        s,
                        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nConnection: close\r\n\r\n{}",
                        status, reason, ctype, payload
                    );
                } else {
                    let models = r#"{"data":[{"id":"TestModel"}]}"#;
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
                        models
                    );
                }
                let _ = s.flush();
            }
        });
        format!("http://{}", addr)
    }

    fn sse_text(content: &str, prompt_tokens: i64, completion_tokens: i64) -> String {
        format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}}}}]}}\n\n\
             data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":{},\"completion_tokens\":{}}}}}\n\n\
             data: [DONE]\n\n",
            json::write_compact(&json::s(content)),
            prompt_tokens,
            completion_tokens
        )
    }

    fn sse_tool(call_id: &str, name: &str, args: &str, prompt_tokens: i64) -> String {
        format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":{},\"type\":\"function\",\"function\":{{\"name\":{},\"arguments\":{}}}}}]}}}}]}}\n\n\
             data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}],\"usage\":{{\"prompt_tokens\":{},\"completion_tokens\":20}}}}\n\n\
             data: [DONE]\n\n",
            json::write_compact(&json::s(call_id)),
            json::write_compact(&json::s(name)),
            json::write_compact(&json::s(args)),
            prompt_tokens
        )
    }

    fn sse_tools(calls: &[(&str, &str, &str)]) -> String {
        let mut out = String::new();
        for (i, (id, name, args)) in calls.iter().enumerate() {
            out.push_str(&format!(
                "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":{},\"id\":{},\"type\":\"function\",\"function\":{{\"name\":{},\"arguments\":{}}}}}]}}}}]}}\n\n",
                i,
                json::write_compact(&json::s(*id)),
                json::write_compact(&json::s(*name)),
                json::write_compact(&json::s(*args)),
            ));
        }
        out.push_str("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20}}\n\n");
        out.push_str("data: [DONE]\n\n");
        out
    }

    fn wait_done(events: &std::sync::Arc<Mutex<Vec<Value>>>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.str_or("type", "") == "done")
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("turn did not finish before timeout");
    }

    #[test]
    fn auto_compacts_before_chat_when_fill_reaches_compact_at() {
        let bodies = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = scripted_chat_server(
            vec![
                (
                    200,
                    "text/event-stream",
                    sse_text(
                        "Request: build it\nDone: piece 1\nNext step: piece 2",
                        8500,
                        80,
                    ),
                ),
                (
                    200,
                    "text/event-stream",
                    sse_text("Continuing with piece 2.", 420, 15),
                ),
            ],
            bodies.clone(),
        );
        let root = std::env::temp_dir().join(format!("st-autocompact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = crate::config::paths::discover_paths_in(&root);
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.compact_at = 0.8;
                c.mode = config::MODE_FULL.into();
                c.agent_id = "agt_test".into();
                c.agents = vec![config::Agent {
                    id: "agt_test".into(),
                    name: "Test".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "chat".into(),
                    model: "TestModel".into(),
                    max_context: Some(10_000),
                    ..Default::default()
                }];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(root.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            let mut s = live.session.lock().unwrap();
            s.prepared = true;
            s.entries.push(Entry {
                seq: 1,
                kind: "user".into(),
                role: "user".into(),
                content: "a".repeat(3000),
                in_context: true,
                visible: true,
                ..Default::default()
            });
            s.entries.push(Entry {
                seq: 2,
                kind: "assistant".into(),
                role: "assistant".into(),
                content: "b".repeat(3000),
                usage: Some(CallUsage {
                    reported: true,
                    prompt: 8200,
                    completion: 300,
                    ..Default::default()
                }),
                in_context: true,
                visible: true,
                ..Default::default()
            });
        }

        engine.send(&sess.id, "continue", &[]).unwrap();
        wait_done(&events);

        let evs = events.lock().unwrap().clone();
        let compacted = evs
            .iter()
            .find(|e| e.str_or("type", "") == "compacted")
            .expect("compacted event");
        assert!(compacted.opt_int("before").unwrap_or(0) >= 8500);
        let after = compacted.opt_int("after").unwrap_or(0);
        assert!(after > 0 && after < 2000, "after = {}", after);

        let seen = bodies.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "expected compaction call then reply call");
        assert!(seen[0].contains("Write a summary of the conversation above"));
        assert!(
            seen[0].contains("\"tools\""),
            "compaction keeps tools for prefix cache"
        );
        assert!(seen[1].contains("This conversation was compacted."));
        assert!(seen[1].contains("Next step: piece 2"));
        assert!(!seen[1].contains(&"a".repeat(100)));

        let got = engine.get(&sess.id).unwrap();
        assert_eq!(got.compactions, 1);
        assert!(!got.entries[0].in_context);
        assert!(got
            .entries
            .iter()
            .any(|e| e.kind == "compaction" && e.in_context));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn overflow_triggers_compaction_and_retries_once() {
        let bodies = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = scripted_chat_server(
            vec![
                (
                    400,
                    "application/json",
                    r#"{"error":{"message":"This model's maximum context length is exceeded"}}"#
                        .into(),
                ),
                (
                    200,
                    "text/event-stream",
                    sse_text("Request: recover\nDone: earlier work", 5000, 50),
                ),
                (
                    200,
                    "text/event-stream",
                    sse_text("Recovered after compaction.", 350, 12),
                ),
            ],
            bodies.clone(),
        );
        let root = std::env::temp_dir().join(format!("st-overflow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = crate::config::paths::discover_paths_in(&root);
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.mode = config::MODE_FULL.into();
                c.agent_id = "agt_test".into();
                c.agents = vec![config::Agent {
                    id: "agt_test".into(),
                    name: "Test".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "chat".into(),
                    model: "TestModel".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(root.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            let mut s = live.session.lock().unwrap();
            s.prepared = true;
            s.entries.push(Entry {
                seq: 1,
                kind: "user".into(),
                role: "user".into(),
                content: "x".repeat(5000),
                in_context: true,
                visible: true,
                ..Default::default()
            });
            s.entries.push(Entry {
                seq: 2,
                kind: "assistant".into(),
                role: "assistant".into(),
                content: "short tail".into(),
                in_context: true,
                visible: true,
                ..Default::default()
            });
        }

        engine.send(&sess.id, "go", &[]).unwrap();
        wait_done(&events);

        let evs = events.lock().unwrap().clone();
        assert!(!evs.iter().any(|e| e.str_or("type", "") == "error"));
        assert!(evs.iter().any(|e| e.str_or("type", "") == "compacted"));
        let seen = bodies.lock().unwrap().clone();
        assert_eq!(seen.len(), 3);
        let got = engine.get(&sess.id).unwrap();
        assert_eq!(got.compactions, 1);
        assert_eq!(
            got.entries.last().unwrap().content,
            "Recovered after compaction."
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn todo_write_validates_renders_and_attaches_todo_note() {
        // Validation rejects bad status, unknown fields, duplicate steps and bad order.
        assert!(parse_todos(&json::parse(r#"{"todos":[],"extra":1}"#).unwrap()).is_err());
        assert!(parse_todos(
            &json::parse(r#"{"todos":[{"content":"a","status":"done"}]}"#).unwrap()
        )
        .is_err());
        let dup = json::parse(
            r#"{"todos":[{"content":"a","status":"pending"},{"content":"a","status":"pending"}]}"#,
        )
        .unwrap();
        assert!(parse_todos(&dup).is_err());
        let bad_order = parse_todos(
            &json::parse(
                r#"{"todos":[{"content":"a","status":"pending"},{"content":"b","status":"completed"}]}"#,
            )
            .unwrap(),
        )
        .unwrap();
        assert!(check_order(&bad_order).is_err());

        let bodies = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = scripted_chat_server(
            vec![
                (
                    200,
                    "text/event-stream",
                    sse_tool(
                        "c1",
                        "todo_write",
                        r#"{"todos":[{"content":"P01","status":"in_progress"},{"content":"P02","status":"pending"}]}"#,
                        100,
                    ),
                ),
                (
                    200,
                    "text/event-stream",
                    sse_tool("c2", "read", r#"{"path":"note.txt"}"#, 200),
                ),
                (
                    200,
                    "text/event-stream",
                    sse_tool(
                        "c3",
                        "todo_write",
                        r#"{"todos":[{"content":"P01","status":"completed"},{"content":"P02","status":"in_progress"}]}"#,
                        300,
                    ),
                ),
                (
                    200,
                    "text/event-stream",
                    sse_tool("c4", "read", r#"{"path":"note.txt"}"#, 400),
                ),
                (
                    200,
                    "text/event-stream",
                    sse_tool(
                        "c5",
                        "todo_write",
                        r#"{"todos":[{"content":"P01","status":"completed"},{"content":"P02","status":"completed"}]}"#,
                        500,
                    ),
                ),
                (
                    200,
                    "text/event-stream",
                    sse_tool("c6", "read", r#"{"path":"note.txt"}"#, 600),
                ),
                (200, "text/event-stream", sse_text("All finished.", 700, 10)),
            ],
            bodies.clone(),
        );
        let root = std::env::temp_dir().join(format!("st-todonote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("note.txt"), "hello").unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.mode = config::MODE_FULL.into();
                c.agent_id = "agt_test".into();
                c.agents = vec![config::Agent {
                    id: "agt_test".into(),
                    name: "Test".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "chat".into(),
                    model: "TestModel".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(proj.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            live.session.lock().unwrap().prepared = true;
        }

        engine.send(&sess.id, "do P01 and P02", &[]).unwrap();
        wait_done(&events);

        let got = engine.get(&sess.id).unwrap();
        let tools: Vec<&Entry> = got.entries.iter().filter(|e| e.kind == "tool").collect();
        assert_eq!(tools.len(), 6);
        assert!(tools[0].content.contains("0 of 2 done, 1 in hand"));
        assert!(tools[0].todo_note.is_empty());
        assert_eq!(tools[1].todo_note, prompts::todo_note("P01"));
        assert!(tools[2].content.contains("1 of 2 done, 1 in hand"));
        assert!(tools[2].todo_note.is_empty());
        assert_eq!(tools[3].todo_note, prompts::todo_note("P02"));
        assert!(tools[4].content.contains("2 of 2 done"));
        assert!(tools[5].todo_note.is_empty());

        // The reminder must actually reach the model in the subsequent request.
        let seen = bodies.lock().unwrap().clone();
        assert!(seen[2].contains(&prompts::todo_note("P01")));
        assert!(seen[4].contains(&prompts::todo_note("P02")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_tool_arguments_are_reported_and_the_tool_is_not_run() {
        let bodies = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = scripted_chat_server(
            vec![
                (
                    200,
                    "text/event-stream",
                    // Truncated JSON: the old engine turned this into no args
                    // and grep listed every file as if the search had run.
                    sse_tool("c1", "grep", r#"{"text":"needle","name":"#, 100),
                ),
                (200, "text/event-stream", sse_text("fixed the call", 200, 5)),
            ],
            bodies.clone(),
        );
        let root = std::env::temp_dir().join(format!("st-badargs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("alpha.txt"), "needle here\n").unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.mode = config::MODE_FULL.into();
                c.agent_id = "agt_test".into();
                c.agents = vec![config::Agent {
                    id: "agt_test".into(),
                    name: "Test".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "chat".into(),
                    model: "TestModel".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(proj.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            live.session.lock().unwrap().prepared = true;
        }

        engine.send(&sess.id, "find the needle", &[]).unwrap();
        wait_done(&events);

        let got = engine.get(&sess.id).unwrap();
        let tool = got
            .entries
            .iter()
            .find(|e| e.kind == "tool")
            .expect("tool result entry");
        assert!(tool.content.contains("not valid JSON"), "{}", tool.content);
        assert!(tool.content.contains("grep"), "{}", tool.content);
        assert!(!tool.content.contains("alpha.txt"), "{}", tool.content);
        let seen = bodies.lock().unwrap().clone();
        assert!(seen[1].contains("not valid JSON"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn bash_running_past_background_after_moves_to_the_background_and_its_end_is_delivered() {
        let bodies = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = scripted_chat_server(
            vec![
                (
                    200,
                    "text/event-stream",
                    sse_tool(
                        "c1",
                        "bash",
                        r#"{"command":"echo early; sleep 2; echo late"}"#,
                        100,
                    ),
                ),
                (200, "text/event-stream", sse_text("started it", 200, 5)),
                (200, "text/event-stream", sse_text("saw the notice", 300, 5)),
            ],
            bodies.clone(),
        );
        let root = std::env::temp_dir().join(format!("st-bashbg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.mode = config::MODE_FULL.into();
                c.agent_id = "agt_test".into();
                c.shell = "/bin/sh".into();
                c.background_after = Duration::from_secs(1);
                c.command_timeout = Duration::from_secs(20);
                c.agents = vec![config::Agent {
                    id: "agt_test".into(),
                    name: "Test".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "chat".into(),
                    model: "TestModel".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(proj.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            live.session.lock().unwrap().prepared = true;
        }

        engine.send(&sess.id, "run the slow command", &[]).unwrap();
        wait_done(&events);

        let got = engine.get(&sess.id).unwrap();
        let tool = got
            .entries
            .iter()
            .find(|e| e.kind == "tool")
            .expect("tool result entry");
        assert!(
            tool.content.contains("moved to the background"),
            "{}",
            tool.content
        );
        assert!(tool.content.contains("early"), "{}", tool.content);
        assert!(got.entries.iter().any(|e| e.content.contains("started it")));
        let live = engine.live_for(&sess.id).unwrap();
        assert_eq!(live.procs.lock().unwrap().len(), 1);

        // The command ends on its own and its exit notice arrives as a new
        // message, which starts a turn that answers to it.
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let got = engine.get(&sess.id).unwrap();
            if got
                .entries
                .iter()
                .any(|e| e.kind == "user" && e.content.contains("exited with code 0"))
            {
                let notice = got
                    .entries
                    .iter()
                    .find(|e| e.kind == "user" && e.content.contains("exited with code 0"))
                    .unwrap();
                assert!(notice.content.contains("late"), "{}", notice.content);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "background exit notice never arrived"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn proc_exit_notice_states_how_it_ended_with_the_tail() {
        let p = crate::agent::procs::Proc {
            id: "p-1".into(),
            command: "make".into(),
            pid: 42,
            started_at: 0,
            status: Arc::new(Mutex::new("done".into())),
            exit: Arc::new(Mutex::new(Some(2))),
            tail: Arc::new(Mutex::new(vec!["line one".into(), "line two".into()])),
            done: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            silent: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            notified: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let text = proc_exit_notice(&p);
        assert!(text.starts_with("Background process p-1 (make) exited with code 2."));
        assert!(
            text.contains("  line one") && text.contains("  line two"),
            "{}",
            text
        );
        *p.status.lock().unwrap() = "stopped".into();
        let stopped = proc_exit_notice(&p);
        assert!(stopped.starts_with("Background process p-1 (make) was stopped."));
    }

    fn model_echo_server(bodies: std::sync::Arc<Mutex<Vec<String>>>, delay: Duration) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break 0;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let target = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let content_len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.eq_ignore_ascii_case("content-length") {
                            v.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + content_len {
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body =
                    String::from_utf8_lossy(&buf[head_end..head_end + content_len]).to_string();
                if target.starts_with("/v1/chat/completions") {
                    bodies.lock().unwrap().push(body.clone());
                    if !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                    let model = json::parse(&body)
                        .ok()
                        .and_then(|v| v.opt_str("model"))
                        .unwrap_or_default();
                    let payload = sse_text(&format!("answer {}", model), 10, 2);
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}",
                        payload
                    );
                } else {
                    let models = r#"{"data":[{"id":"ModelA"},{"id":"ModelB"}]}"#;
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
                        models
                    );
                }
                let _ = s.flush();
            }
        });
        format!("http://{}", addr)
    }

    #[test]
    fn session_agents_run_independently_in_parallel() {
        let bodies = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = model_echo_server(bodies.clone(), Duration::ZERO);
        let root = std::env::temp_dir().join(format!("st-parallel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.mode = config::MODE_FULL.into();
                c.agent_id = "agt_a".into();
                c.agents = vec![
                    config::Agent {
                        id: "agt_a".into(),
                        name: "Alpha".into(),
                        enabled: true,
                        url: base.clone(),
                        protocol: "chat".into(),
                        model: "ModelA".into(),
                        ..Default::default()
                    },
                    config::Agent {
                        id: "agt_b".into(),
                        name: "Beta".into(),
                        enabled: true,
                        url: base.clone(),
                        protocol: "chat".into(),
                        model: "ModelB".into(),
                        ..Default::default()
                    },
                ];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store.clone(), sessions.clone(), files, pool, broker);
        let sess_a = engine.create(proj.to_str().unwrap()).unwrap();
        let sess_b = engine.create(proj.to_str().unwrap()).unwrap();
        engine.set_agent(&sess_b.id, "agt_b").unwrap();

        // Creating a session with a preferred agent applies it at creation
        // time and leaves the global default untouched.
        let sess_pref = engine
            .create_with_agent(proj.to_str().unwrap(), "agt_b")
            .unwrap();
        assert_eq!(sess_pref.agent, "agt_b");
        assert_eq!(sess_pref.model, "ModelB");
        assert!(engine
            .create_with_agent(proj.to_str().unwrap(), "agt_missing")
            .is_err());

        // Selecting an agent for one session leaves the global default, the
        // other session and its persisted record untouched.
        assert_eq!(store.config().agent_id, "agt_a");
        assert_eq!(engine.get(&sess_a.id).unwrap().agent, "agt_a");
        let got_b = engine.get(&sess_b.id).unwrap();
        assert_eq!(got_b.agent, "agt_b");
        assert_eq!(got_b.model, "ModelB");

        engine.send(&sess_a.id, "hello A", &[]).unwrap();
        engine.send(&sess_b.id, "hello B", &[]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let a = engine.get(&sess_a.id).unwrap();
            let b = engine.get(&sess_b.id).unwrap();
            let a_done = a
                .entries
                .iter()
                .any(|e| e.content.contains("answer ModelA"));
            let b_done = b
                .entries
                .iter()
                .any(|e| e.content.contains("answer ModelB"));
            if a_done && b_done {
                break;
            }
            assert!(Instant::now() < deadline, "parallel turns did not finish");
            std::thread::sleep(Duration::from_millis(20));
        }
        let seen = bodies.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "expected one chat request per session");
        let a_body = seen
            .iter()
            .find(|b| b.contains("hello A"))
            .expect("request from session A");
        let b_body = seen
            .iter()
            .find(|b| b.contains("hello B"))
            .expect("request from session B");
        assert!(a_body.contains("\"model\":\"ModelA\""), "body = {}", a_body);
        assert!(b_body.contains("\"model\":\"ModelB\""), "body = {}", b_body);
        let saved_b = sessions.load(&sess_b.id).unwrap();
        assert_eq!(saved_b.agent, "agt_b");
        assert_eq!(saved_b.model, "ModelB");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn queued_message_waits_outside_entries_then_runs_as_a_steered_turn() {
        let bodies = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = model_echo_server(bodies.clone(), Duration::from_millis(120));
        let root = std::env::temp_dir().join(format!("st-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.mode = config::MODE_FULL.into();
                c.agent_id = "agt_q".into();
                c.agents = vec![config::Agent {
                    id: "agt_q".into(),
                    name: "Queue".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "chat".into(),
                    model: "ModelA".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        let sess = engine.create(proj.to_str().unwrap()).unwrap();
        engine.send(&sess.id, "first", &[]).unwrap();
        engine.send(&sess.id, "second later", &[]).unwrap();
        let live = engine.live_for(&sess.id).unwrap();
        let steers = live.state.lock().unwrap().steers.clone();
        assert_eq!(steers.len(), 1);
        assert_eq!(steers[0].text, "second later");
        let doc = engine.get(&sess.id).unwrap();
        assert!(
            !doc.entries.iter().any(|e| e.content == "second later"),
            "a queued message must not enter the transcript until taken"
        );
        assert!(!doc.entries.iter().any(|e| e.kind == "queued"));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let doc = engine.get(&sess.id).unwrap();
            let done = doc.entries.iter().any(|e| e.kind == "assistant")
                && live.state.lock().unwrap().steers.is_empty();
            if done {
                break;
            }
            assert!(Instant::now() < deadline, "queued turn did not finish");
            std::thread::sleep(Duration::from_millis(20));
        }
        let doc = engine.get(&sess.id).unwrap();
        let steered = doc
            .entries
            .iter()
            .find(|e| e.kind == "user" && e.content == "second later")
            .expect("queued message was absorbed");
        assert!(entry_meta_bool(steered, "steer"));
        assert!(
            doc.entries.iter().any(|e| e.kind == "assistant"),
            "the absorbed queue ran through the model"
        );
        assert!(!bodies.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn chat_retry_policy_waits_from_5s_to_90s_and_covers_stalls() {
        assert_eq!(CHAT_RETRY_DELAYS[0], Duration::from_secs(5));
        assert_eq!(CHAT_RETRY_DELAYS[1], Duration::from_secs(10));
        assert_eq!(CHAT_RETRY_DELAYS[2], Duration::from_secs(15));
        assert_eq!(
            CHAT_RETRY_DELAYS.last().copied(),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            retry_delay_for(&stalled_error("chat", Duration::ZERO), 0),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            retry_delay_for(&stalled_error("chat", Duration::ZERO), 9),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            retry_delay_for(&stalled_error("chat", Duration::ZERO), 10),
            None
        );
        assert!(chat_retryable(&stalled_error(
            "chat",
            Duration::from_secs(90)
        )));
        assert!(chat_retryable(&classify(
            "chat", "http://m", "x", 500, "fail", None
        )));
        assert!(chat_retryable(&classify(
            "chat",
            "http://m",
            "x",
            429,
            "slow down",
            None
        )));
        assert!(!chat_retryable(&classify(
            "chat", "http://m", "x", 401, "bad key", None
        )));
        assert!(!chat_retryable(&classify(
            "chat", "http://m", "x", 400, "bad", None
        )));
        let mut long = stalled_error("chat", Duration::from_secs(1));
        long.retry_after = Duration::from_secs(120);
        assert_eq!(retry_delay_for(&long, 0), None);
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let started = Instant::now();
        assert!(!chat_retry_wait(Duration::from_secs(5), &cancel));
        assert!(started.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn instruction_edit_appends_updated_notice_once() {
        let root = std::env::temp_dir().join(format!("st-instr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        let home_dir = root.join("home");
        std::fs::create_dir_all(&proj).unwrap();
        let paths = crate::config::paths::discover_paths_in(&home_dir);
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(proj.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            live.session.lock().unwrap().entries.push(Entry {
                seq: 1,
                kind: "user".into(),
                role: "user".into(),
                content: "hi".into(),
                in_context: true,
                visible: true,
                ..Default::default()
            });
        }
        assert!(
            !engine.check_instruction_changes(&sess.id),
            "baseline check is silent"
        );
        std::fs::write(paths.home.join("AGENTS.md"), "Always answer short.\n").unwrap();
        assert!(engine.check_instruction_changes(&sess.id));
        let got = engine.get(&sess.id).unwrap();
        let last = got.entries.last().unwrap();
        assert_eq!(last.kind, "status");
        assert!(
            last.content
                .contains("Instructions updated: core/instructions"),
            "{}",
            last.content
        );
        assert!(
            !engine.check_instruction_changes(&sess.id),
            "repeat check is silent"
        );
        let evs = events.lock().unwrap().clone();
        assert!(evs.iter().any(|e| {
            e.str_or("type", "") == "status_entry"
                && e.str_or("content", "").contains("core/instructions")
        }));
        let loaded = crate::store::open(&paths.sessions)
            .unwrap()
            .load(&sess.id)
            .unwrap();
        assert!(!loaded.prompt_state.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn consecutive_read_only_calls_run_together_and_keep_model_order() {
        let bodies = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let base = scripted_chat_server(
            vec![
                (
                    200,
                    "text/event-stream",
                    sse_tools(&[
                        ("c1", "read", r#"{"path":"a.txt"}"#),
                        ("c2", "read", r#"{"path":"b.txt"}"#),
                    ]),
                ),
                (200, "text/event-stream", sse_text("done", 200, 5)),
            ],
            bodies.clone(),
        );
        let root = std::env::temp_dir().join(format!("st-readbatch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("a.txt"), "alpha body").unwrap();
        std::fs::write(proj.join("b.txt"), "beta body").unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.mode = config::MODE_ASK.into();
                c.agent_id = "agt_test".into();
                c.agents = vec![config::Agent {
                    id: "agt_test".into(),
                    name: "Test".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "chat".into(),
                    model: "TestModel".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        // The hook holds every read open for a while. Two reads that overlap
        // push max to 2; a sequential loop keeps it at 1.
        let state = std::sync::Arc::new(Mutex::new((0usize, 0usize)));
        {
            let state = state.clone();
            *engine.read_hook.lock().unwrap() = Some(std::sync::Arc::new(move |_p: &str| {
                {
                    let mut g = state.lock().unwrap();
                    g.0 += 1;
                    if g.0 > g.1 {
                        g.1 = g.0;
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
                state.lock().unwrap().0 -= 1;
            }));
        }
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(proj.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            live.session.lock().unwrap().prepared = true;
        }
        engine.send(&sess.id, "read both", &[]).unwrap();
        wait_done(&events);
        assert_eq!(state.lock().unwrap().1, 2, "the reads never overlapped");
        let got = engine.get(&sess.id).unwrap();
        let tools: Vec<&Entry> = got.entries.iter().filter(|e| e.kind == "tool").collect();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].tool_call_id, "c1");
        assert_eq!(tools[1].tool_call_id, "c2");
        assert!(
            tools[0].content.contains("alpha body"),
            "{}",
            tools[0].content
        );
        assert!(
            tools[1].content.contains("beta body"),
            "{}",
            tools[1].content
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_streaming_reply_is_saved_as_partial_and_cleared_when_it_lands() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let head_end = loop {
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break p + 4;
                }
                let n = s.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break 0;
                }
                buf.extend_from_slice(&tmp[..n]);
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let content_len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while buf.len() < head_end + content_len {
                let n = s.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            );
            let _ = s.write_all(
                b"data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think\"}}]}\n\n",
            );
            let _ = s.flush();
            std::thread::sleep(Duration::from_millis(900));
            let _ = s.write_all(
                b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello world\"}}]}\n\n\
                  data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3}}\n\n\
                  data: [DONE]\n\n",
            );
            let _ = s.flush();
        });
        let base = format!("http://{}", addr);
        let root = std::env::temp_dir().join(format!("st-partial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        store
            .update(|c| {
                c.mode = config::MODE_ASK.into();
                c.agent_id = "agt_test".into();
                c.agents = vec![config::Agent {
                    id: "agt_test".into(),
                    name: "Test".into(),
                    enabled: true,
                    url: base.clone(),
                    protocol: "chat".into(),
                    model: "TestModel".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store.clone(), sessions.clone(), files, pool, broker);
        let events = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        engine.set_publisher(std::sync::Arc::new(RecEvents(events.clone())));
        let sess = engine.create(proj.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            live.session.lock().unwrap().prepared = true;
        }
        engine.send(&sess.id, "say hello", &[]).unwrap();
        let mut seen = None;
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline {
            if let Some(p) = sessions.partial(&sess.id) {
                if p.reasoning == "think" {
                    seen = Some(p);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let seen = seen.expect("no partial reply was written while the stream was open");
        assert_eq!(seen.content, "");
        assert_eq!(seen.reasoning, "think");
        wait_done(&events);
        assert!(
            sessions.partial(&sess.id).is_none(),
            "the partial file outlived the completed turn"
        );
        let got = engine.get(&sess.id).unwrap();
        let user_seq = got
            .entries
            .iter()
            .find(|e| e.kind == "user")
            .map(|e| e.seq)
            .unwrap();
        assert_eq!(seen.after, user_seq);
        let replies: Vec<&Entry> = got
            .entries
            .iter()
            .filter(|e| e.kind == "assistant")
            .collect();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].content, "hello world");
        assert_eq!(replies[0].reasoning, "think");
        // A fresh engine loading the stored session sees the reply once and
        // no interruption row.
        let sessions2 = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files2 = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool2 = std::sync::Arc::new(llm::Pool::new());
        let broker2 = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine2 = Engine::new(store.clone(), sessions2, files2, pool2, broker2);
        let got2 = engine2.get(&sess.id).unwrap();
        assert_eq!(got2.entries.len(), got.entries.len());
        assert!(!got2
            .entries
            .iter()
            .any(|e| e.content.contains("Interrupted")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mark_call_started_records_the_id_once() {
        let root = std::env::temp_dir().join(format!("st-started-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store, sessions, files, pool, broker);
        let sess = engine.create(root.to_str().unwrap()).unwrap();
        let live = engine.live_for(&sess.id).unwrap();
        {
            let mut s = live.session.lock().unwrap();
            s.entries.push(Entry {
                seq: 2,
                kind: "assistant".into(),
                role: "assistant".into(),
                in_context: true,
                visible: true,
                ..Default::default()
            });
        }
        engine.mark_call_started(&live, 2, "c1");
        engine.mark_call_started(&live, 2, "c1");
        engine.mark_call_started(&live, 2, "c2");
        let s = live.session.lock().unwrap();
        let ids: Vec<String> = s.entries[0]
            .meta
            .iter()
            .find(|(k, _)| k == "started")
            .and_then(|(_, v)| v.as_arr())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(ids, vec!["c1".to_string(), "c2".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_partial_left_by_a_crash_becomes_an_interrupted_reply_and_closes_open_calls() {
        let root = std::env::temp_dir().join(format!("st-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let paths = crate::config::paths::discover_paths_in(root.join("home"));
        paths.ensure_dirs().unwrap();
        let store = std::sync::Arc::new(crate::config::store::open(paths.clone()).unwrap());
        let sessions = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool = std::sync::Arc::new(llm::Pool::new());
        let broker = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine = Engine::new(store.clone(), sessions.clone(), files, pool, broker);
        let sess = engine.create(proj.to_str().unwrap()).unwrap();
        {
            let live = engine.live_for(&sess.id).unwrap();
            let mut s = live.session.lock().unwrap();
            s.entries.push(Entry {
                seq: 1,
                kind: "user".into(),
                role: "user".into(),
                content: "go".into(),
                in_context: true,
                visible: true,
                ..Default::default()
            });
            s.entries.push(Entry {
                seq: 2,
                kind: "assistant".into(),
                role: "assistant".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        args: r#"{"command":"rm x"}"#.into(),
                    },
                    ToolCall {
                        id: "c2".into(),
                        name: "read".into(),
                        args: r#"{"path":"a.txt"}"#.into(),
                    },
                ],
                meta: vec![("started".into(), Value::Arr(vec![Value::Str("c1".into())]))],
                in_context: true,
                visible: true,
                ..Default::default()
            });
            sessions.save(&s).unwrap();
        }
        sessions
            .save_partial(
                &sess.id,
                &store::Partial {
                    after: 2,
                    content: "half".into(),
                    reasoning: "why".into(),
                },
            )
            .unwrap();
        // A new process opens the same state directory after the crash.
        let sessions2 = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files2 = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool2 = std::sync::Arc::new(llm::Pool::new());
        let broker2 = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine2 = Engine::new(store.clone(), sessions2.clone(), files2, pool2, broker2);
        let got = engine2.get(&sess.id).unwrap();
        let tools: Vec<&Entry> = got.entries.iter().filter(|e| e.kind == "tool").collect();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].tool_call_id, "c1");
        assert_eq!(tools[0].content, prompts::outcome_unknown());
        assert_eq!(tools[1].tool_call_id, "c2");
        assert_eq!(tools[1].content, prompts::not_run());
        let reply = got
            .entries
            .iter()
            .find(|e| e.kind == "assistant" && e.content == "half")
            .expect("the partial reply was not kept");
        assert_eq!(reply.reasoning, "why");
        assert!(entry_meta_bool(reply, "interrupted"));
        assert!(reply.in_context);
        let status = got.entries.last().unwrap();
        assert_eq!(status.kind, "status");
        assert!(status.content.contains("Interrupted"), "{}", status.content);
        assert!(!status.in_context);
        assert!(
            sessions2.partial(&sess.id).is_none(),
            "the partial file stayed after recovery"
        );
        // Loading the same session again adds nothing.
        let again = engine2.get(&sess.id).unwrap();
        assert_eq!(again.entries.len(), got.entries.len());

        // A partial whose `after` no longer matches the last entry belongs to
        // a reply that already landed and is ignored.
        sessions2
            .save_partial(
                &sess.id,
                &store::Partial {
                    after: 0,
                    content: "stale".into(),
                    reasoning: String::new(),
                },
            )
            .unwrap();
        let sessions3 = std::sync::Arc::new(crate::store::open(&paths.sessions).unwrap());
        let files3 = std::sync::Arc::new(crate::store::open_files(&paths.files).unwrap());
        let pool3 = std::sync::Arc::new(llm::Pool::new());
        let broker3 = std::sync::Arc::new(crate::perms::Broker::new(store.clone(), None));
        let engine3 = Engine::new(store, sessions3.clone(), files3, pool3, broker3);
        let got3 = engine3.get(&sess.id).unwrap();
        assert!(
            !got3.entries.iter().any(|e| e.content == "stale"),
            "a stale partial became a reply"
        );
        assert!(sessions3.partial(&sess.id).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
