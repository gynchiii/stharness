//! Sessions persist metadata in one JSON file at 0600 and entries in an
//! append-only JSONL journal beside it, with a sidecar folder for attachments.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config;
use crate::json::{self, obj, s, Value};
use crate::llm::types::{Caps, Features, ToolCall};
use crate::Result as CrateResult;

pub const ERR_NOT_FOUND: &str = "No session with that id";

#[derive(Debug, Clone, Default)]
pub struct Attachment {
    pub path: String,
    pub kind: String,
    pub mime: String,
    pub bytes: i64,
    pub file: String,
    pub content: String,
    pub refused: String,
}

#[derive(Debug, Clone, Default)]
pub struct PermissionRecord {
    pub id: String,
    pub tool: String,
    pub command: String,
    pub path: String,
    pub decision: String,
    pub prefix: String,
    pub reason: String,
}

/// Reply text saved while a stream is still running. `after` is the last
/// entry seq when it was written, so a copy that outlives its turn can be told
/// apart from one that belongs to a reply that never landed.
#[derive(Debug, Clone, Default)]
pub struct Partial {
    pub after: i64,
    pub content: String,
    pub reasoning: String,
}

#[derive(Debug, Clone, Default)]
pub struct CallUsage {
    pub reported: bool,
    pub stopped: bool,
    pub compaction: bool,
    pub prompt: i64,
    pub completion: i64,
    pub cached: Option<i64>,
    pub tool_tokens: i64,
    pub first_ms: i64,
    pub gen_ms: i64,
    pub total_ms: i64,
    pub per_second: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Todo {
    pub content: String,
    pub status: String,
}

#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub seq: i64,
    pub kind: String,
    pub role: String,
    pub content: String,
    pub reasoning: String,
    pub replay: Option<Value>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: String,
    pub tool_name: String,
    pub exit_code: Option<i64>,
    pub truncated: bool,
    pub todo_note: String,
    pub permission: Option<PermissionRecord>,
    pub attachments: Vec<Attachment>,
    pub usage: Option<CallUsage>,
    pub edited: bool,
    pub from: String,
    pub from_session: String,
    pub in_context: bool,
    pub visible: bool,
    pub at: String,
    pub meta: Vec<(String, Value)>,
}

impl Entry {
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = Vec::new();
        f.push(("seq", Value::Int(self.seq)));
        f.push(("kind", s(&self.kind)));
        f.push(("role", s(&self.role)));
        if !self.content.is_empty() {
            f.push(("content", s(&self.content)));
        }
        if !self.reasoning.is_empty() {
            f.push(("reasoning", s(&self.reasoning)));
        }
        if let Some(r) = &self.replay {
            f.push(("replay", r.clone()));
        }
        if !self.tool_calls.is_empty() {
            f.push((
                "tool_calls",
                Value::Arr(self.tool_calls.iter().map(|c| c.to_json()).collect()),
            ));
        }
        if !self.tool_call_id.is_empty() {
            f.push(("tool_call_id", s(&self.tool_call_id)));
        }
        if !self.tool_name.is_empty() {
            f.push(("tool_name", s(&self.tool_name)));
        }
        if let Some(c) = self.exit_code {
            f.push(("exit_code", Value::Int(c)));
        }
        if self.truncated {
            f.push(("truncated", Value::Bool(true)));
        }
        if !self.todo_note.is_empty() {
            f.push(("todo_note", s(&self.todo_note)));
        }
        if let Some(p) = &self.permission {
            f.push(("permission", permission_json(p)));
        }
        if !self.attachments.is_empty() {
            f.push((
                "attachments",
                Value::Arr(self.attachments.iter().map(attachment_json).collect()),
            ));
        }
        if let Some(u) = &self.usage {
            f.push(("usage", usage_json(u)));
        }
        if self.edited {
            f.push(("edited", Value::Bool(true)));
        }
        if !self.from.is_empty() {
            f.push(("from", s(&self.from)));
        }
        if !self.from_session.is_empty() {
            f.push(("from_session", s(&self.from_session)));
        }
        f.push(("in_context", Value::Bool(self.in_context)));
        f.push(("visible", Value::Bool(self.visible)));
        f.push(("at", s(&self.at)));
        if !self.meta.is_empty() {
            f.push((
                "meta",
                Value::Obj(
                    self.meta
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                ),
            ));
        }
        obj(f)
    }

    pub fn from_json(v: &Value) -> Entry {
        Entry {
            seq: v.opt_int("seq").unwrap_or(0),
            kind: v.str_or("kind", ""),
            role: v.str_or("role", ""),
            content: v.str_or("content", ""),
            reasoning: v.str_or("reasoning", ""),
            replay: v.get("replay").cloned(),
            tool_calls: v
                .get("tool_calls")
                .and_then(|t| t.as_arr())
                .map(|a| a.iter().map(ToolCall::from_json).collect())
                .unwrap_or_default(),
            tool_call_id: v.str_or("tool_call_id", ""),
            tool_name: v.str_or("tool_name", ""),
            exit_code: v.opt_int("exit_code"),
            truncated: v.opt_bool("truncated").unwrap_or(false),
            todo_note: v.str_or("todo_note", ""),
            permission: v.get("permission").map(permission_from_json),
            attachments: v
                .get("attachments")
                .and_then(|a| a.as_arr())
                .map(|a| a.iter().map(attachment_from_json).collect())
                .unwrap_or_default(),
            usage: v.get("usage").map(usage_from_json),
            edited: v.opt_bool("edited").unwrap_or(false),
            from: v.str_or("from", ""),
            from_session: v.str_or("from_session", ""),
            in_context: v.opt_bool("in_context").unwrap_or(false),
            visible: v.opt_bool("visible").unwrap_or(true),
            at: v.str_or("at", ""),
            meta: v
                .get("meta")
                .and_then(|m| m.as_obj())
                .map(|o| o.to_vec())
                .unwrap_or_default(),
        }
    }
}

fn permission_json(p: &PermissionRecord) -> Value {
    let mut f = Vec::new();
    f.push(("id", s(&p.id)));
    f.push(("tool", s(&p.tool)));
    if !p.command.is_empty() {
        f.push(("command", s(&p.command)));
    }
    if !p.path.is_empty() {
        f.push(("path", s(&p.path)));
    }
    f.push(("decision", s(&p.decision)));
    if !p.prefix.is_empty() {
        f.push(("prefix", s(&p.prefix)));
    }
    if !p.reason.is_empty() {
        f.push(("reason", s(&p.reason)));
    }
    obj(f)
}

fn permission_from_json(v: &Value) -> PermissionRecord {
    PermissionRecord {
        id: v.str_or("id", ""),
        tool: v.str_or("tool", ""),
        command: v.str_or("command", ""),
        path: v.str_or("path", ""),
        decision: v.str_or("decision", ""),
        prefix: v.str_or("prefix", ""),
        reason: v.str_or("reason", ""),
    }
}

pub fn attachment_json(a: &Attachment) -> Value {
    let mut f = Vec::new();
    f.push(("path", s(&a.path)));
    f.push(("kind", s(&a.kind)));
    if !a.mime.is_empty() {
        f.push(("mime", s(&a.mime)));
    }
    f.push(("bytes", Value::Int(a.bytes)));
    if !a.file.is_empty() {
        f.push(("file", s(&a.file)));
    }
    if !a.content.is_empty() {
        f.push(("content", s(&a.content)));
    }
    if !a.refused.is_empty() {
        f.push(("refused", s(&a.refused)));
    }
    obj(f)
}

fn attachment_from_json(v: &Value) -> Attachment {
    Attachment {
        path: v.str_or("path", ""),
        kind: v.str_or("kind", ""),
        mime: v.str_or("mime", ""),
        bytes: v.opt_int("bytes").unwrap_or(0),
        file: v.str_or("file", ""),
        content: v.str_or("content", ""),
        refused: v.str_or("refused", ""),
    }
}

fn usage_json(u: &CallUsage) -> Value {
    let mut f = Vec::new();
    f.push(("reported", Value::Bool(u.reported)));
    if u.stopped {
        f.push(("stopped", Value::Bool(true)));
    }
    if u.compaction {
        f.push(("compaction", Value::Bool(true)));
    }
    if u.prompt != 0 {
        f.push(("prompt", Value::Int(u.prompt)));
    }
    if u.completion != 0 {
        f.push(("completion", Value::Int(u.completion)));
    }
    if let Some(c) = u.cached {
        f.push(("cached", Value::Int(c)));
    }
    if u.tool_tokens != 0 {
        f.push(("tool_tokens", Value::Int(u.tool_tokens)));
    }
    if u.first_ms != 0 {
        f.push(("first_ms", Value::Int(u.first_ms)));
    }
    if u.gen_ms != 0 {
        f.push(("gen_ms", Value::Int(u.gen_ms)));
    }
    if u.total_ms != 0 {
        f.push(("total_ms", Value::Int(u.total_ms)));
    }
    if u.per_second != 0.0 {
        f.push(("per_second", Value::Float(u.per_second)));
    }
    obj(f)
}

fn usage_from_json(v: &Value) -> CallUsage {
    CallUsage {
        reported: v.opt_bool("reported").unwrap_or(false),
        stopped: v.opt_bool("stopped").unwrap_or(false),
        compaction: v.opt_bool("compaction").unwrap_or(false),
        prompt: v.opt_int("prompt").unwrap_or(0),
        completion: v.opt_int("completion").unwrap_or(0),
        cached: v.opt_int("cached"),
        tool_tokens: v.opt_int("tool_tokens").unwrap_or(0),
        first_ms: v.opt_int("first_ms").unwrap_or(0),
        gen_ms: v.opt_int("gen_ms").unwrap_or(0),
        total_ms: v.opt_int("total_ms").unwrap_or(0),
        per_second: v.opt_float("per_second").unwrap_or(0.0),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub title: String,
    pub goal: String,
    pub code: Vec<String>,
    pub tests: Vec<String>,
    pub validation: Vec<String>,
    pub migration: String,
    pub risks: Vec<String>,
    pub steps: Vec<String>,
    pub execution: Vec<(i64, String, String)>,
    pub open: Vec<String>,
    pub preview: String,
}

impl Plan {
    pub fn to_json(&self) -> Value {
        obj(vec![
            ("title", s(&self.title)),
            ("goal", s(&self.goal)),
            ("code", Value::Arr(self.code.iter().map(|x| s(x)).collect())),
            (
                "tests",
                Value::Arr(self.tests.iter().map(|x| s(x)).collect()),
            ),
            (
                "validation",
                Value::Arr(self.validation.iter().map(|x| s(x)).collect()),
            ),
            ("migration", s(&self.migration)),
            (
                "risks",
                Value::Arr(self.risks.iter().map(|x| s(x)).collect()),
            ),
            (
                "steps",
                Value::Arr(self.steps.iter().map(|x| s(x)).collect()),
            ),
            (
                "execution",
                Value::Arr(
                    self.execution
                        .iter()
                        .map(|(a, l, g)| {
                            obj(vec![
                                ("agent", Value::Int(*a)),
                                ("label", s(l)),
                                ("goal", s(g)),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("open", Value::Arr(self.open.iter().map(|x| s(x)).collect())),
            ("preview", s(&self.preview)),
        ])
    }

    pub fn from_json(v: &Value) -> Plan {
        let list = |k: &str| json::str_list(v, k);
        let mut execution = Vec::new();
        for item in v.get("execution").and_then(|e| e.as_arr()).unwrap_or(&[]) {
            execution.push((
                item.opt_int("agent").unwrap_or(0),
                item.str_or("label", ""),
                item.str_or("goal", ""),
            ));
        }
        Plan {
            title: v.str_or("title", ""),
            goal: v.str_or("goal", ""),
            code: list("code"),
            tests: list("tests"),
            validation: list("validation"),
            migration: v.str_or("migration", ""),
            risks: list("risks"),
            steps: list("steps"),
            execution,
            open: list("open"),
            preview: v.str_or("preview", ""),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ContextBase {
    pub system: i64,
    pub rules: i64,
    pub tools: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Session {
    pub id: String,
    pub project: String,
    pub agent: String,
    pub parent: String,
    pub model: String,
    pub mode: String,
    pub permissions: String,
    pub effort: String,
    pub toolset: String,
    pub plan: Option<Plan>,
    pub draft: Option<Plan>,
    pub title: String,
    pub named: bool,
    pub created: String,
    pub updated: String,
    pub n_ctx: i64,
    pub n_ctx_source: String,
    pub compactions: i64,
    pub context_base: Option<ContextBase>,
    pub todos: Vec<Todo>,
    pub tools: Vec<String>,
    pub routine_mode: String,
    pub memory: Vec<String>,
    /// Last prompt-component signatures seen for this session; changes show
    /// an instructions-updated notice in the transcript.
    pub prompt_state: Vec<(String, String)>,
    pub entries: Vec<Entry>,
    /// Runtime preparation state, read once per session from the model server.
    /// Not serialized: a restart reads the model again before its next turn.
    pub caps: Caps,
    pub features: Features,
    pub prepared: bool,
}

impl Session {
    pub fn to_json(&self) -> Value {
        self.to_json_entries(true)
    }

    /// Metadata only: entries travel in the append-only journal beside the file.
    pub fn to_meta_json(&self) -> Value {
        self.to_json_entries(false)
    }

    fn to_json_entries(&self, with_entries: bool) -> Value {
        let mut f: Vec<(&str, Value)> = Vec::new();
        f.push(("id", s(&self.id)));
        f.push(("project", s(&self.project)));
        f.push(("agent", s(&self.agent)));
        if !self.parent.is_empty() {
            f.push(("parent", s(&self.parent)));
        }
        f.push(("model", s(&self.model)));
        f.push((
            "mode",
            s(if self.mode.is_empty() {
                "execute"
            } else {
                &self.mode
            }),
        ));
        if !self.permissions.is_empty() {
            f.push(("permissions", s(&self.permissions)));
        }
        if !self.effort.is_empty() {
            f.push(("effort", s(&self.effort)));
        }
        f.push((
            "toolset",
            s(if self.toolset.is_empty() {
                "full"
            } else {
                &self.toolset
            }),
        ));
        if let Some(p) = &self.plan {
            f.push(("plan", p.to_json()));
        }
        if let Some(d) = &self.draft {
            f.push(("draft", d.to_json()));
        }
        f.push(("title", s(&self.title)));
        f.push(("named", Value::Bool(self.named)));
        f.push(("created", s(&self.created)));
        f.push(("updated", s(&self.updated)));
        f.push(("n_ctx", Value::Int(self.n_ctx)));
        f.push(("n_ctx_source", s(&self.n_ctx_source)));
        f.push(("compactions", Value::Int(self.compactions)));
        if let Some(cb) = &self.context_base {
            f.push((
                "context_base",
                obj(vec![
                    ("system", Value::Int(cb.system)),
                    ("rules", Value::Int(cb.rules)),
                    ("tools", Value::Int(cb.tools)),
                ]),
            ));
        }
        if !self.todos.is_empty() {
            f.push((
                "todos",
                Value::Arr(
                    self.todos
                        .iter()
                        .map(|t| obj(vec![("content", s(&t.content)), ("status", s(&t.status))]))
                        .collect(),
                ),
            ));
        }
        if !self.tools.is_empty() {
            f.push((
                "tools",
                Value::Arr(self.tools.iter().map(|t| s(t)).collect()),
            ));
        }
        if !self.routine_mode.is_empty() {
            f.push(("routine_mode", s(&self.routine_mode)));
        }
        if !self.memory.is_empty() {
            f.push((
                "memory",
                Value::Arr(self.memory.iter().map(|m| s(m)).collect()),
            ));
        }
        if !self.prompt_state.is_empty() {
            f.push((
                "prompt_state",
                Value::Obj(
                    self.prompt_state
                        .iter()
                        .map(|(k, v)| (k.clone(), s(v)))
                        .collect(),
                ),
            ));
        }
        if with_entries {
            f.push((
                "entries",
                Value::Arr(self.entries.iter().map(|e| e.to_json()).collect()),
            ));
        }
        obj(f)
    }

    pub fn from_json(v: &Value) -> Session {
        Session {
            id: v.str_or("id", ""),
            project: v.str_or("project", ""),
            agent: v.str_or("agent", ""),
            parent: v.str_or("parent", ""),
            model: v.str_or("model", ""),
            mode: v.str_or("mode", "execute"),
            permissions: v.str_or("permissions", ""),
            effort: v.str_or("effort", ""),
            toolset: v.str_or("toolset", "full"),
            plan: v.get("plan").map(Plan::from_json),
            draft: v.get("draft").map(Plan::from_json),
            title: v.str_or("title", ""),
            named: v.opt_bool("named").unwrap_or(false),
            created: v.str_or("created", ""),
            updated: v.str_or("updated", ""),
            n_ctx: v.opt_int("n_ctx").unwrap_or(0),
            n_ctx_source: v.str_or("n_ctx_source", ""),
            compactions: v.opt_int("compactions").unwrap_or(0),
            context_base: v.get("context_base").map(|c| ContextBase {
                system: c.opt_int("system").unwrap_or(0),
                rules: c.opt_int("rules").unwrap_or(0),
                tools: c.opt_int("tools").unwrap_or(0),
            }),
            todos: v
                .get("todos")
                .and_then(|t| t.as_arr())
                .map(|a| {
                    a.iter()
                        .map(|t| Todo {
                            content: t.str_or("content", ""),
                            status: t.str_or("status", ""),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            tools: json::str_list(v, "tools"),
            routine_mode: v.str_or("routine_mode", ""),
            memory: json::str_list(v, "memory"),
            prompt_state: v
                .get("prompt_state")
                .and_then(|m| m.as_obj())
                .map(|o| {
                    o.iter()
                        .filter_map(|(k, v)| v.str().map(|x| (k.clone(), x.to_string())))
                        .collect()
                })
                .unwrap_or_default(),
            entries: v
                .get("entries")
                .and_then(|e| e.as_arr())
                .map(|a| a.iter().map(Entry::from_json).collect())
                .unwrap_or_default(),
            caps: Caps::default(),
            features: Features::default(),
            prepared: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub id: String,
    pub project: String,
    pub agent: String,
    pub parent: String,
    pub model: String,
    pub title: String,
    pub created: String,
    pub updated: String,
    pub messages: i64,
    pub bytes: i64,
    pub fill: i64,
}

impl Summary {
    pub fn to_json(&self) -> Value {
        obj(vec![
            ("id", s(&self.id)),
            ("project", s(&self.project)),
            ("agent", s(&self.agent)),
            ("parent", s(&self.parent)),
            ("model", s(&self.model)),
            ("title", s(&self.title)),
            ("created", s(&self.created)),
            ("updated", s(&self.updated)),
            ("messages", Value::Int(self.messages)),
            ("bytes", Value::Int(self.bytes)),
            ("fill", Value::Int(self.fill)),
        ])
    }
}

#[derive(Clone)]
struct SavedState {
    entries: usize,
    seqs: Vec<i64>,
    sigs: Vec<u64>,
    compactions: i64,
    legacy: bool,
    journal_bytes: i64,
}

struct Index {
    index: HashMap<String, Summary>,
    locks: HashMap<String, std::sync::Arc<Mutex<()>>>,
    saved: HashMap<String, SavedState>,
}

fn hash_bytes(h: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *h ^= *b as u64;
        *h = h.wrapping_mul(0x100000001b3);
    }
}

fn hash_str(h: &mut u64, s: &str) {
    hash_bytes(h, s.as_bytes());
    *h ^= 0xff;
    *h = h.wrapping_mul(0x100000001b3);
}

/// Cheap change detector for journal appends: covers metadata and lengths so
/// unchanged large entries are never serialized again just to compare them.
fn entry_sig(e: &Entry) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    hash_str(&mut h, &e.kind);
    hash_str(&mut h, &e.role);
    h ^= e.content.len() as u64;
    h = h.wrapping_mul(0x100000001b3);
    h ^= e.reasoning.len() as u64;
    h = h.wrapping_mul(0x100000001b3);
    hash_str(&mut h, &e.tool_call_id);
    hash_str(&mut h, &e.tool_name);
    h ^= e.tool_calls.len() as u64;
    h = h.wrapping_mul(0x100000001b3);
    for c in &e.tool_calls {
        hash_str(&mut h, &c.id);
        hash_str(&mut h, &c.name);
        h ^= c.args.len() as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    if let Some(c) = e.exit_code {
        hash_str(&mut h, &format!("x{}", c));
    }
    hash_str(&mut h, &e.todo_note);
    h ^= u64::from(e.truncated)
        | (u64::from(e.edited) << 1)
        | (u64::from(e.in_context) << 2)
        | (u64::from(e.visible) << 3);
    h = h.wrapping_mul(0x100000001b3);
    hash_str(&mut h, &e.from);
    hash_str(&mut h, &e.from_session);
    hash_str(&mut h, &e.at);
    hash_str(&mut h, &format!("{:?}", e.usage));
    hash_str(&mut h, &format!("{:?}", e.permission));
    h ^= e.attachments.len() as u64;
    h = h.wrapping_mul(0x100000001b3);
    for a in &e.attachments {
        hash_str(&mut h, &a.path);
        hash_str(&mut h, &a.kind);
        h ^= a.bytes as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= e.meta.len() as u64;
    h = h.wrapping_mul(0x100000001b3);
    for (k, v) in &e.meta {
        hash_str(&mut h, k);
        if let Value::Obj(fields) = v {
            h ^= fields.len() as u64;
            h = h.wrapping_mul(0x100000001b3);
            for (fk, fv) in fields {
                hash_str(&mut h, fk);
                match fv {
                    Value::Int(n) => {
                        h ^= *n as u64;
                        h = h.wrapping_mul(0x100000001b3);
                    }
                    Value::Str(s) => hash_str(&mut h, s),
                    _ => hash_str(&mut h, &json::write_compact(fv)),
                }
            }
        } else {
            hash_str(&mut h, &json::write_compact(v));
        }
    }
    h
}

fn replay_journal(path: &std::path::Path, entries: &mut Vec<Entry>) -> CrateResult<()> {
    use std::io::BufRead;
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("Read {}: {}", path.display(), e).into()),
    };
    let mut by_seq: HashMap<i64, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.seq, i))
        .collect();
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = json::parse(&line) else {
            // A torn tail line from a crash is ignored; the entries before it
            // stay readable.
            continue;
        };
        if let Some(ctl) = v.opt_str("__ctl") {
            if ctl == "context" {
                let keep = v.opt_int("keep_from");
                for e in entries.iter_mut() {
                    if keep.map(|k| e.seq < k).unwrap_or(true) {
                        e.in_context = false;
                    }
                }
            }
            continue;
        }
        let entry = Entry::from_json(&v);
        if let Some(&idx) = by_seq.get(&entry.seq) {
            entries[idx] = entry;
        } else {
            by_seq.insert(entry.seq, entries.len());
            entries.push(entry);
        }
    }
    Ok(())
}

pub struct Sessions {
    dir: PathBuf,
    inner: Mutex<Index>,
}

pub fn new_id() -> String {
    let mut buf = [0u8; 8];
    if crate::fill_random(&mut buf).is_err() {
        buf = now_nanos().to_le_bytes()[..8].try_into().unwrap_or([0; 8]);
    }
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::from("s_");
    let mut bits = 0u32;
    let mut acc = 0u32;
    for b in buf {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    out
}

pub fn now_rfc3339() -> String {
    let secs = now_nanos() / 1_000_000_000;
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn now_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

pub fn open(dir: &std::path::Path) -> CrateResult<Sessions> {
    let mut index = HashMap::new();
    let mut saved = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            let Ok(raw) = std::fs::read_to_string(e.path()) else {
                continue;
            };
            let Ok(v) = json::parse(&raw) else {
                eprintln!("Skipping corrupt session file {}", e.path().display());
                continue;
            };
            let mut sess = Session::from_json(&v);
            let meta_len = e.metadata().map(|m| m.len() as i64).unwrap_or(0);
            let legacy = v
                .get("entries")
                .and_then(|x| x.as_arr())
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            let journal = dir.join(format!("{}.jsonl", id));
            let journal_bytes = std::fs::metadata(&journal)
                .map(|m| m.len() as i64)
                .unwrap_or(0);
            if journal_bytes > 0 {
                let _ = replay_journal(&journal, &mut sess.entries);
            }
            if sess.entries.is_empty() {
                continue;
            }
            let size = meta_len + journal_bytes;
            let mut summary = summarise(&sess, size, &e.path(), "");
            if summary.id.is_empty() {
                summary.id = id.to_string();
            }
            let state = SavedState {
                entries: sess.entries.len(),
                seqs: sess.entries.iter().map(|x| x.seq).collect(),
                sigs: sess.entries.iter().map(entry_sig).collect(),
                compactions: sess.compactions,
                legacy,
                journal_bytes,
            };
            saved.insert(summary.id.clone(), state);
            index.insert(summary.id.clone(), summary);
        }
    }
    Ok(Sessions {
        dir: dir.to_path_buf(),
        inner: Mutex::new(Index {
            index,
            locks: HashMap::new(),
            saved,
        }),
    })
}

fn append_lines(path: &std::path::Path, text: &str, sync: bool) -> CrateResult<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .map_err(|e| format!("Write {}: {}", path.display(), e))?;
    f.write_all(text.as_bytes())
        .map_err(|e| format!("Write {}: {}", path.display(), e))?;
    if sync {
        f.sync_all()
            .map_err(|e| format!("Sync {}: {}", path.display(), e))?;
    }
    Ok(())
}

impl Sessions {
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{}.json", id))
    }

    pub fn journal_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{}.jsonl", id))
    }

    pub fn files_dir(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{}.files", id))
    }

    pub fn spill_dir(&self, id: &str) -> PathBuf {
        self.files_dir(id).join("spill")
    }

    pub fn undo_dir(&self, id: &str) -> PathBuf {
        self.files_dir(id).join("undo")
    }

    pub fn partial_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{}.partial", id))
    }

    /// Writes the reply streamed so far. Cheap enough to call a few times a
    /// second: the file is replaced atomically and never synced.
    pub fn save_partial(&self, id: &str, p: &Partial) -> CrateResult<()> {
        let v = obj(vec![
            ("after", Value::Int(p.after)),
            ("content", s(&p.content)),
            ("reasoning", s(&p.reasoning)),
        ]);
        let data = json::write_compact(&v) + "\n";
        config::write_atomic_nosync(&self.partial_path(id), data.as_bytes(), 0o600)
            .map_err(|e| format!("Save the partial reply: {}", e))?;
        Ok(())
    }

    pub fn partial(&self, id: &str) -> Option<Partial> {
        let raw = std::fs::read_to_string(self.partial_path(id)).ok()?;
        let v = json::parse(&raw).ok()?;
        Some(Partial {
            after: v.opt_int("after").unwrap_or(0),
            content: v.str_or("content", ""),
            reasoning: v.str_or("reasoning", ""),
        })
    }

    pub fn drop_partial(&self, id: &str) {
        let _ = std::fs::remove_file(self.partial_path(id));
    }

    pub fn has(&self, id: &str) -> bool {
        self.inner.lock().unwrap().index.contains_key(id)
    }

    /// Sessions for one project, newest first. An empty project lists all.
    pub fn list(&self, project: &str) -> Vec<Summary> {
        let held = self.inner.lock().unwrap();
        let mut out: Vec<Summary> = held
            .index
            .values()
            .filter(|s| project.is_empty() || s.project == project)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.updated.cmp(&a.updated).then(a.id.cmp(&b.id)));
        out
    }

    pub fn children(&self, parent: &str) -> Vec<Summary> {
        let held = self.inner.lock().unwrap();
        let mut out: Vec<Summary> = held
            .index
            .values()
            .filter(|s| s.parent == parent)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.updated.cmp(&a.updated));
        out
    }

    fn lock_for(&self, id: &str) -> std::sync::Arc<Mutex<()>> {
        let mut held = self.inner.lock().unwrap();
        held.locks
            .entry(id.to_string())
            .or_insert_with(|| std::sync::Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn load(&self, id: &str) -> CrateResult<Session> {
        let path = self.path(id);
        let raw = std::fs::read_to_string(&path).map_err(|_| ERR_NOT_FOUND.to_string())?;
        let v = json::parse(&raw)?;
        let mut sess = Session::from_json(&v);
        replay_journal(&self.journal_path(id), &mut sess.entries)?;
        Ok(sess)
    }

    pub fn save(&self, sess: &Session) -> CrateResult<()> {
        self.save_inner(sess, true)
    }

    pub fn save_no_sync(&self, sess: &Session) -> CrateResult<()> {
        self.save_inner(sess, false)
    }

    fn save_inner(&self, sess: &Session, sync: bool) -> CrateResult<()> {
        if sess.entries.is_empty() {
            return Ok(());
        }
        let _lock = self.lock_for(&sess.id);
        let path = self.path(&sess.id);
        let journal = self.journal_path(&sess.id);
        let updated_now = if sess.updated.is_empty() {
            now_rfc3339()
        } else {
            sess.updated.clone()
        };
        let mut meta = sess.to_meta_json();
        if sess.updated.is_empty() {
            if let Value::Obj(fields) = &mut meta {
                if let Some(slot) = fields.iter_mut().find(|(k, _)| k == "updated") {
                    slot.1 = s(&updated_now);
                }
            }
        }
        let meta_text = json::write_indent(&meta) + "\n";
        let state = self.inner.lock().unwrap().saved.get(&sess.id).cloned();
        let new_seqs: Vec<i64> = sess.entries.iter().map(|e| e.seq).collect();
        let new_sigs: Vec<u64> = sess.entries.iter().map(entry_sig).collect();
        let new_len = sess.entries.len();
        let old_entries = state.as_ref().map(|x| x.entries).unwrap_or(0);
        let old_sigs: &[u64] = state.as_ref().map(|x| x.sigs.as_slice()).unwrap_or(&[]);
        let prefix_ok = old_entries <= new_len
            && state
                .as_ref()
                .map(|x| x.seqs.as_slice() == &new_seqs[..old_entries])
                .unwrap_or(false);
        let legacy = state.as_ref().map(|x| x.legacy).unwrap_or(false);
        let rewrite = legacy || !prefix_ok || old_entries == 0;
        let mut rewritten_bytes = 0i64;
        let mut appended_bytes = 0i64;
        if rewrite {
            let mut out = String::new();
            for e in &sess.entries {
                out.push_str(&json::write_compact(&e.to_json()));
                out.push('\n');
            }
            if sync {
                config::write_atomic(&journal, out.as_bytes(), 0o600)
            } else {
                config::write_atomic_nosync(&journal, out.as_bytes(), 0o600)
            }
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            rewritten_bytes = out.len() as i64;
        } else {
            let mut out = String::new();
            let compaction_changed =
                sess.compactions != state.as_ref().map(|x| x.compactions).unwrap_or(0);
            if compaction_changed {
                let mut keep_from: Option<i64> = None;
                for e in sess.entries.iter().rev() {
                    if e.kind == "compaction" {
                        keep_from = e
                            .meta
                            .iter()
                            .find(|(k, _)| k == "tail")
                            .and_then(|(_, v)| v.as_int());
                        break;
                    }
                }
                let ctl = obj(vec![
                    ("__ctl", s("context")),
                    (
                        "keep_from",
                        keep_from.map(Value::Int).unwrap_or(Value::Null),
                    ),
                ]);
                out.push_str(&json::write_compact(&ctl));
                out.push('\n');
            } else {
                for i in 0..old_entries {
                    if new_sigs[i] != old_sigs[i] {
                        out.push_str(&json::write_compact(&sess.entries[i].to_json()));
                        out.push('\n');
                    }
                }
            }
            for e in &sess.entries[old_entries..] {
                out.push_str(&json::write_compact(&e.to_json()));
                out.push('\n');
            }
            if !out.is_empty() {
                append_lines(&journal, &out, sync)?;
                appended_bytes = out.len() as i64;
            }
        }
        if sync {
            config::write_atomic(&path, meta_text.as_bytes(), 0o600)
        } else {
            config::write_atomic_nosync(&path, meta_text.as_bytes(), 0o600)
        }
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
        let old_journal = state.as_ref().map(|x| x.journal_bytes).unwrap_or(0);
        let journal_bytes = if rewrite {
            rewritten_bytes
        } else {
            old_journal + appended_bytes
        };
        let size = meta_text.len() as i64 + journal_bytes;
        let summary = summarise(sess, size, &path, &updated_now);
        let mut held = self.inner.lock().unwrap();
        held.index.insert(sess.id.clone(), summary);
        held.saved.insert(
            sess.id.clone(),
            SavedState {
                entries: new_len,
                seqs: new_seqs,
                sigs: new_sigs,
                compactions: sess.compactions,
                legacy: false,
                journal_bytes,
            },
        );
        Ok(())
    }

    pub fn delete(&self, id: &str) -> CrateResult<()> {
        let _lock = self.lock_for(id);
        match std::fs::remove_file(self.path(id)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ERR_NOT_FOUND.into()),
            Err(e) => return Err(format!("Delete {}: {}", self.path(id).display(), e).into()),
        }
        let _ = std::fs::remove_file(self.journal_path(id));
        self.drop_partial(id);
        let _ = std::fs::remove_dir_all(self.files_dir(id));
        let mut held = self.inner.lock().unwrap();
        held.index.remove(id);
        held.locks.remove(id);
        held.saved.remove(id);
        Ok(())
    }
}

fn summarise(sess: &Session, size: i64, path: &std::path::Path, updated_now: &str) -> Summary {
    let mut fill = 0i64;
    let mut messages = 0i64;
    for e in &sess.entries {
        if e.in_context {
            messages += 1;
        }
    }
    for e in sess.entries.iter().rev() {
        if e.kind == "compaction" && e.in_context {
            fill = e
                .meta
                .iter()
                .find(|(k, _)| k == "after")
                .and_then(|(_, v)| v.as_int())
                .unwrap_or(0);
            break;
        }
        if let Some(u) = &e.usage {
            if u.reported && !u.compaction {
                fill = u.prompt + u.completion;
                break;
            }
        }
    }
    let updated = if !updated_now.is_empty() {
        updated_now.to_string()
    } else if sess.updated.is_empty() {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .map(|secs| format!("{}", secs))
            .unwrap_or_default()
    } else {
        sess.updated.clone()
    };
    Summary {
        id: sess.id.clone(),
        project: sess.project.clone(),
        agent: sess.agent.clone(),
        parent: sess.parent.clone(),
        model: sess.model.clone(),
        title: if sess.title.is_empty() {
            "New session".into()
        } else {
            sess.title.clone()
        },
        created: sess.created.clone(),
        updated,
        messages,
        bytes: size,
        fill,
    }
}

/// First line of a message, bounded, as a default title.
pub fn title_from(text: &str) -> String {
    let line = text.trim().split('\n').next().unwrap_or("").trim();
    let chars: Vec<char> = line.chars().collect();
    if chars.len() > 60 {
        chars[..60].iter().collect::<String>().trim().to_string()
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "st-sessions-{}-{}-{}",
            tag,
            std::process::id(),
            now_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn round_trips_every_entry_kind_and_skips_corrupt() {
        let dir = temp_dir("rt");
        let mut s = Session {
            id: new_id(),
            project: "/tmp/proj".into(),
            title: "T".into(),
            ..Default::default()
        };
        let mut e = Entry {
            seq: 1,
            kind: "user".into(),
            role: "user".into(),
            content: "hello".into(),
            in_context: true,
            visible: true,
            ..Default::default()
        };
        e.usage = Some(CallUsage {
            reported: true,
            prompt: 10,
            completion: 2,
            cached: Some(4),
            ..Default::default()
        });
        s.entries.push(e);
        s.entries.push(Entry {
            seq: 2,
            kind: "assistant".into(),
            role: "assistant".into(),
            content: "hi".into(),
            reasoning: "thought".into(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "read".into(),
                args: "{\"path\":\"a\"}".into(),
            }],
            in_context: true,
            visible: true,
            ..Default::default()
        });
        let set = open(&dir).unwrap();
        set.save(&s).unwrap();
        std::fs::write(dir.join("corrupt.json"), "{nope").unwrap();
        let set2 = open(&dir).unwrap();
        let back = set2.load(&s.id).unwrap();
        assert_eq!(back.entries.len(), 2);
        assert_eq!(back.entries[1].reasoning, "thought");
        assert_eq!(back.entries[0].usage.clone().unwrap().cached, Some(4));
        assert!(set2.has(&s.id));
        assert!(set2.list("/tmp/proj").len() == 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_splits_metadata_and_appends_changes() {
        let dir = temp_dir("journal");
        let set = open(&dir).unwrap();
        let mut s = Session {
            id: new_id(),
            project: "/p".into(),
            title: "T".into(),
            ..Default::default()
        };
        s.entries.push(Entry {
            seq: 1,
            kind: "user".into(),
            content: "hello".into(),
            in_context: true,
            visible: true,
            ..Default::default()
        });
        set.save(&s).unwrap();
        let meta = std::fs::read_to_string(set.path(&s.id)).unwrap();
        assert!(!meta.contains("hello"), "entries stay out of metadata json");
        let j1 = std::fs::read_to_string(set.journal_path(&s.id)).unwrap();
        assert_eq!(j1.lines().count(), 1);
        s.entries.push(Entry {
            seq: 2,
            kind: "assistant".into(),
            content: "hi".into(),
            in_context: true,
            visible: true,
            ..Default::default()
        });
        set.save(&s).unwrap();
        let j2 = std::fs::read_to_string(set.journal_path(&s.id)).unwrap();
        assert!(j2.starts_with(&j1), "append keeps earlier journal bytes");
        assert_eq!(j2.lines().count(), 2);
        s.entries[1].meta.push(("ms".into(), Value::Int(42)));
        set.save(&s).unwrap();
        let back = open(&dir).unwrap().load(&s.id).unwrap();
        assert_eq!(back.entries.len(), 2);
        assert_eq!(back.entries[1].meta.last().unwrap().0, "ms");
        let empty = Session {
            id: new_id(),
            project: "/p".into(),
            ..Default::default()
        };
        set.save(&empty).unwrap();
        assert!(!set.path(&empty.id).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_migrates_legacy_files_and_replays_compaction() {
        let dir = temp_dir("legacy");
        let id = new_id();
        let legacy = Session {
            id: id.clone(),
            project: "/p".into(),
            title: "T".into(),
            entries: vec![Entry {
                seq: 1,
                kind: "user".into(),
                content: "one".into(),
                in_context: true,
                visible: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        std::fs::write(
            dir.join(format!("{}.json", id)),
            json::write_indent(&legacy.to_json()),
        )
        .unwrap();
        let set = open(&dir).unwrap();
        let mut s = set.load(&id).unwrap();
        assert_eq!(s.entries.len(), 1);
        set.save(&s).unwrap();
        let meta = std::fs::read_to_string(set.path(&id)).unwrap();
        assert!(!meta.contains("\"entries\""));
        s.compactions = 1;
        s.entries[0].in_context = false;
        s.entries.push(Entry {
            seq: 2,
            kind: "compaction".into(),
            role: "user".into(),
            content: "sum".into(),
            in_context: true,
            visible: true,
            meta: vec![("tail".into(), Value::Int(9))],
            ..Default::default()
        });
        set.save(&s).unwrap();
        let back = open(&dir).unwrap().load(&id).unwrap();
        assert_eq!(back.entries.len(), 2);
        assert!(!back.entries[0].in_context);
        assert_eq!(back.compactions, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_saves_are_safe() {
        let dir = temp_dir("race");
        let set = std::sync::Arc::new(open(&dir).unwrap());
        let sess = std::sync::Arc::new(Session {
            id: new_id(),
            project: "/p".into(),
            ..Default::default()
        });
        let mut hs = Vec::new();
        for i in 0..6 {
            let s2 = set.clone();
            let c2 = sess.clone();
            hs.push(std::thread::spawn(move || {
                let mut s = (*c2).clone();
                s.entries.push(Entry {
                    seq: i,
                    kind: "user".into(),
                    ..Default::default()
                });
                s2.save(&s).unwrap();
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let back = set.load(&sess.id).unwrap();
        assert!(back.entries.len() >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
