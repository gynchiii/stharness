//! The TUI's view state, folded from /api/state, session snapshots and SSE
//! events.

use std::collections::{BTreeMap, HashMap};

use crate::json::{self, obj, s, Value};
use crate::tui::attach;
use crate::tui::theme::{self, Theme};

/// The label a person sees for a stored verbosity level.
pub fn verbosity_label(level: &str) -> &'static str {
    match level {
        "low" => "Few text",
        "high" => "VERBOSE",
        _ => "A bit more text",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    None,
    Help,
    Themes {
        index: usize,
    },
    Sessions {
        index: usize,
    },
    Projects {
        index: usize,
    },
    Agents {
        index: usize,
    },
    Commands {
        filter: String,
        index: usize,
    },
    Viewer {
        kind: String,
        title: String,
        subtitle: String,
        lines: Vec<String>,
        scroll: usize,
    },
    Mcp {
        index: usize,
    },
    Drawer {
        tab: usize,
        cursor: usize,
        show_inactive: bool,
    },
    Effort {
        index: usize,
    },
    Verbosity {
        index: usize,
    },
    Queue {
        index: usize,
    },
    QueueActions {
        steer: String,
        index: usize,
    },
    Update {
        current: String,
        latest: String,
        index: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttachmentView {
    pub path: String,
    pub kind: String,
    pub refused: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SteerView {
    pub id: String,
    pub text: String,
    pub attachments: Vec<AttachmentView>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingAttachment {
    pub tag: String,
    pub name: String,
    pub path: String,
    pub is_image: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnFooter {
    pub mode: String,
    pub model: String,
    pub ms: i64,
    pub tok_per_s: f64,
    pub at: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub kind: String,
    pub role: String,
    pub content: String,
    pub tool_name: String,
    pub tool_calls: Vec<(String, String)>,
    pub reasoning: String,
    pub id: String,
    pub seq: i64,
    /// Stream index of the tool call while arguments are arriving; lets
    /// successive fragments land on one row even before an id is present.
    pub tool_index: Option<usize>,
    pub args: String,
    pub output: String,
    pub exit: Option<i64>,
    pub truncated: bool,
    pub running: bool,
    pub outcome: String,
    pub agent: String,
    pub steer: bool,
    pub expanded: bool,
    pub repeat: i64,
    pub attachments: Vec<AttachmentView>,
    pub footer: Option<TurnFooter>,
    /// Bumped whenever the item changes, so the render cache can skip
    /// hashing unchanged (possibly very large) transcript text each frame.
    pub rev: u64,
}

pub struct Model {
    pub state: Value,
    pub sessions: Vec<Value>,
    pub session: Option<Value>,
    pub items: Vec<Item>,
    /// Messages waiting behind the running turn, drawn as queued cards.
    pub steers: Vec<SteerView>,
    /// Screen row ranges of queued cards: (top y, bottom y, steer index).
    pub queue_hits: Vec<(usize, usize, usize)>,
    /// Background shell processes reported by the daemon.
    pub procs: Vec<Value>,
    pub streaming: String,
    pub reasoning: String,
    pub busy: bool,
    pub status: String,
    pub fill: i64,
    pub n_ctx: i64,
    pub permission: Option<Value>,
    pub question: Option<Value>,
    /// Index of the highlighted option in the active question card.
    pub question_index: usize,
    pub input: String,
    pub cursor: usize,
    /// Independent scroll offset of the composer viewport, in wrapped rows.
    /// Follow keeps the cursor row visible until a wheel scroll detaches it.
    pub input_scroll: std::cell::Cell<usize>,
    pub input_follow: std::cell::Cell<bool>,
    pub rev_seq: u64,
    pub notice: Option<String>,
    pub notice_err: bool,
    pub notice_shown: Option<String>,
    pub notice_expires_at: Option<std::time::Instant>,
    pub answer_now: bool,
    pub verbosity: String,
    pub compact_at: f64,
    pub overlay: Overlay,
    pub themes: Vec<Theme>,
    pub theme: Theme,
    pub theme_index: usize,
    pub theme_file: String,
    pub themes_dir: String,
    pub scroll: usize,
    pub width: usize,
    pub height: usize,
    pub version: String,
    pub project: String,
    pub session_id: String,
    pub tick: u64,
    pub quit_armed: bool,
    pub stop_armed: bool,
    pub pending_theme_original: Option<String>,
    /// Agent chosen in a sessionless pane; it seeds the next session without
    /// changing the global default used by other panes.
    pub pending_agent: Option<String>,
    pub streamed_marker: String,
    pub bg_tx: Option<std::sync::mpsc::Sender<Value>>,
    pub row_item: Vec<i64>,
    pub slash_index: usize,
    pub mention_index: usize,
    pub project_files: Vec<String>,
    pub mcp_servers: Vec<Value>,
    pub home_dir: String,
    pub drafts: BTreeMap<String, Value>,
    pub history: Vec<String>,
    pub hist_idx: i64,
    /// Composer text and cursor saved when Up leaves the live draft for history.
    pub hist_draft: Option<(String, usize)>,
    pub sel_anchor: Option<usize>,
    pub chat_anchor: Option<(usize, usize)>,
    pub chat_head: Option<(usize, usize)>,
    pub chat_selecting: bool,
    pub input_selecting: bool,
    pub transcript_cache: std::cell::RefCell<crate::tui::view::TranscriptCache>,
    pub header_rows: usize,
    pub view_rows: usize,
    pub total_rows: usize,
    pub box_top: usize,
    pub box_rows: usize,
    pub sync_updates: bool,
    pub attachments: Vec<PendingAttachment>,
    pub attach_seq: usize,
    pub turn_live: bool,
    pub phase_at: Option<std::time::Instant>,
    /// An update check or download is running on a background thread.
    pub update_installing: bool,
    /// Version installed on disk by /update and not yet running in this window.
    pub update_installed: Option<String>,
    /// Set by the update dialog: quit and stop the daemon so the next start
    /// loads the new binary.
    pub restart_daemon: bool,
}

impl Model {
    pub fn new(width: usize, height: usize, version: &str, home_dir: &str) -> Model {
        let themes_dir = if home_dir.is_empty() {
            String::new()
        } else {
            format!("{}/themes", home_dir)
        };
        let theme_file = if home_dir.is_empty() {
            String::new()
        } else {
            format!("{}/tui-theme", home_dir)
        };
        let themes = theme::load_themes(&themes_dir);
        let mut active = themes[0].name.clone();
        if !theme_file.is_empty() {
            if let Ok(saved) = std::fs::read_to_string(&theme_file) {
                let name = saved.trim().to_string();
                if themes.iter().any(|t| t.name == name) {
                    active = name;
                }
            }
        }
        let theme = theme::theme_by_name(&themes, &active);
        let mut drafts: BTreeMap<String, Value> = BTreeMap::new();
        if !home_dir.is_empty() {
            if let Ok(raw) = std::fs::read_to_string(format!("{}/tui-drafts.json", home_dir)) {
                if let Ok(Value::Obj(fields)) = json::parse(&raw) {
                    for (k, v) in fields {
                        let input = v.str_or("input", "");
                        let has_att = v
                            .get("attachments")
                            .and_then(|a| a.as_arr())
                            .map(|a| !a.is_empty())
                            .unwrap_or(false);
                        if !input.is_empty() || has_att {
                            drafts.insert(k, v);
                        }
                    }
                }
            }
        }
        let mut history: Vec<String> = Vec::new();
        if !home_dir.is_empty() {
            if let Ok(raw) = std::fs::read_to_string(format!("{}/tui-history.json", home_dir)) {
                if let Ok(Value::Arr(items)) = json::parse(&raw) {
                    for it in items {
                        if let Some(t) = it.str() {
                            if !t.is_empty() {
                                history.push(t.to_string());
                            }
                        }
                    }
                }
            }
        }
        if history.len() > 100 {
            history.drain(..history.len() - 100);
        }
        let verbosity = if home_dir.is_empty() {
            "medium".to_string()
        } else {
            let raw = std::fs::read_to_string(format!("{}/tui-verbosity", home_dir))
                .unwrap_or_default()
                .trim()
                .to_string();
            match raw.as_str() {
                "low" | "medium" | "high" => raw,
                _ => "medium".to_string(),
            }
        };
        Model {
            state: Value::Null,
            sessions: Vec::new(),
            session: None,
            items: Vec::new(),
            steers: Vec::new(),
            queue_hits: Vec::new(),
            procs: Vec::new(),
            streaming: String::new(),
            reasoning: String::new(),
            busy: false,
            status: "idle".into(),
            fill: 0,
            n_ctx: 0,
            permission: None,
            question: None,
            question_index: 0,
            input: String::new(),
            cursor: 0,
            input_scroll: std::cell::Cell::new(0),
            input_follow: std::cell::Cell::new(true),
            rev_seq: 0,
            notice: None,
            notice_err: false,
            notice_shown: None,
            notice_expires_at: None,
            answer_now: false,
            verbosity,
            compact_at: 0.8,
            overlay: Overlay::None,
            themes,
            theme,
            theme_index: 0,
            theme_file,
            themes_dir,
            scroll: 0,
            width,
            height,
            version: version.to_string(),
            project: String::new(),
            session_id: String::new(),
            tick: 0,
            quit_armed: false,
            stop_armed: false,
            pending_theme_original: None,
            pending_agent: None,
            streamed_marker: String::new(),
            bg_tx: None,
            row_item: Vec::new(),
            slash_index: 0,
            mention_index: 0,
            project_files: Vec::new(),
            mcp_servers: Vec::new(),
            home_dir: home_dir.to_string(),
            drafts,
            history,
            hist_idx: -1,
            hist_draft: None,
            sel_anchor: None,
            chat_anchor: None,
            chat_head: None,
            chat_selecting: false,
            input_selecting: false,
            transcript_cache: std::cell::RefCell::new(crate::tui::view::TranscriptCache::default()),
            header_rows: 0,
            view_rows: 0,
            total_rows: 0,
            box_top: 0,
            box_rows: 0,
            sync_updates: true,
            attachments: Vec::new(),
            attach_seq: 0,
            turn_live: false,
            phase_at: None,
            update_installing: false,
            update_installed: None,
            restart_daemon: false,
        }
    }

    pub fn next_rev(&mut self) -> u64 {
        self.rev_seq += 1;
        self.rev_seq
    }

    pub fn touch_item(&mut self, idx: usize) {
        let rev = self.next_rev();
        if let Some(it) = self.items.get_mut(idx) {
            it.rev = rev;
        }
    }

    pub fn push_item(&mut self, item: Item) {
        self.items.push(item);
        let rev = self.next_rev();
        if let Some(it) = self.items.last_mut() {
            it.rev = rev;
        }
    }

    /// Stamps an expiry deadline whenever a new temporary notice appears and
    /// clears expired notices (disarming quit/stop confirmations too). Returns
    /// true when a notice expired so the caller can repaint immediately.
    pub fn sync_notice_expiry(&mut self) -> bool {
        let Some(current) = self.notice.as_deref() else {
            self.notice_shown = None;
            self.notice_expires_at = None;
            return false;
        };
        if self.notice_shown.as_deref() != Some(current) {
            self.notice_shown = Some(current.to_string());
            if current == "Stopping turn..." && self.busy {
                self.notice_expires_at = None;
            } else {
                let ttl = if self.notice_err {
                    std::time::Duration::from_secs(6)
                } else {
                    std::time::Duration::from_millis(3500)
                };
                self.notice_expires_at = Some(std::time::Instant::now() + ttl);
            }
            return false;
        }
        if let Some(exp) = self.notice_expires_at {
            if std::time::Instant::now() >= exp {
                self.notice = None;
                self.notice_err = false;
                self.notice_shown = None;
                self.notice_expires_at = None;
                self.quit_armed = false;
                self.stop_armed = false;
                return true;
            }
        }
        false
    }

    pub fn draft_key(&self) -> String {
        if !self.session_id.is_empty() {
            self.session_id.clone()
        } else {
            format!("new:{}", self.project)
        }
    }

    /// Stores the composer text and pending attachments for the current
    /// session and persists the map.
    pub fn remember_draft(&mut self) {
        let key = self.draft_key();
        if self.input.is_empty() && self.attachments.is_empty() {
            self.drafts.remove(&key);
        } else {
            let mut fields = vec![
                ("input".to_string(), s(&self.input)),
                ("cursor".to_string(), Value::Int(self.cursor as i64)),
            ];
            if !self.attachments.is_empty() {
                let arr = self
                    .attachments
                    .iter()
                    .map(|a| {
                        obj(vec![
                            ("Tag", s(&a.tag)),
                            ("Name", s(&a.name)),
                            ("Path", s(&a.path)),
                            ("IsImage", Value::Bool(a.is_image)),
                        ])
                    })
                    .collect();
                fields.push(("attachments".to_string(), Value::Arr(arr)));
            }
            if self.attach_seq > 0 {
                fields.push(("attach_seq".to_string(), Value::Int(self.attach_seq as i64)));
            }
            self.drafts.insert(key, Value::Obj(fields));
        }
        self.save_drafts();
    }

    pub fn load_draft(&mut self) {
        let key = self.draft_key();
        self.input_scroll.set(0);
        self.input_follow.set(true);
        let Some(v) = self.drafts.get(&key) else {
            self.input.clear();
            self.cursor = 0;
            self.attachments.clear();
            self.attach_seq = 0;
            self.hist_idx = -1;
            self.slash_index = 0;
            self.mention_index = 0;
            self.clear_input_selection();
            return;
        };
        let input = v.str_or("input", "");
        let cursor = v.opt_int("cursor").unwrap_or(0).max(0) as usize;
        let mut attachments = Vec::new();
        if let Some(list) = v.get("attachments").and_then(|a| a.as_arr()) {
            for item in list {
                let tag = item
                    .opt_str("Tag")
                    .or_else(|| item.opt_str("tag"))
                    .unwrap_or_default();
                let name = item
                    .opt_str("Name")
                    .or_else(|| item.opt_str("name"))
                    .unwrap_or_default();
                let path = item
                    .opt_str("Path")
                    .or_else(|| item.opt_str("path"))
                    .unwrap_or_default();
                let is_image = item
                    .get("IsImage")
                    .and_then(|x| x.bool())
                    .or_else(|| item.get("is_image").and_then(|x| x.bool()))
                    .unwrap_or(false);
                if path.is_empty() || std::fs::metadata(&path).is_err() {
                    continue;
                }
                attachments.push(PendingAttachment {
                    tag,
                    name,
                    path,
                    is_image,
                });
            }
        }
        let mut seq = v.opt_int("attach_seq").unwrap_or(0).max(0) as usize;
        if seq < attachments.len() {
            seq = attachments.len();
        }
        self.cursor = cursor.min(input.chars().count());
        self.input = input;
        self.attachments = attachments;
        self.attach_seq = seq;
        self.clear_input_selection();
        self.hist_idx = -1;
        self.slash_index = 0;
        self.mention_index = 0;
    }

    fn save_drafts(&self) {
        if self.home_dir.is_empty() {
            return;
        }
        let mut fields: Vec<(String, Value)> = Vec::new();
        for (k, v) in &self.drafts {
            fields.push((k.clone(), v.clone()));
        }
        let text = json::write_indent(&Value::Obj(fields)) + "\n";
        let path = format!("{}/tui-drafts.json", self.home_dir);
        let _ = std::fs::create_dir_all(&self.home_dir);
        let tmp = format!("{}.tmp", path);
        if std::fs::write(&tmp, text.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    pub fn apply_mcp(&mut self, v: Value) {
        self.mcp_servers = v
            .get("servers")
            .and_then(|x| x.as_arr())
            .map(|a| a.to_vec())
            .unwrap_or_default();
    }

    /// The agent id shown for this pane: the session's own selection, or the
    /// global default before a session exists.
    pub fn agent_id(&self) -> String {
        if let Some(s) = &self.session {
            let id = s.str_or("agent", "");
            if !id.is_empty() {
                return id;
            }
        }
        if self.session_id.is_empty() {
            if let Some(id) = &self.pending_agent {
                if !id.is_empty() {
                    return id.clone();
                }
            }
        }
        self.state.str_or("agent", "").to_string()
    }

    pub fn effort(&self) -> String {
        let inline = self
            .session
            .as_ref()
            .map(|x| x.str_or("effort", ""))
            .unwrap_or_default();
        if !inline.is_empty() {
            return inline;
        }
        let id = self.agent_id();
        for a in self
            .state
            .get("agents")
            .and_then(|x| x.as_arr())
            .unwrap_or(&[])
        {
            if a.str_or("id", "") == id {
                return a.str_or("effort", "");
            }
        }
        String::new()
    }

    pub fn todos(&self) -> Vec<(String, String)> {
        self.session
            .as_ref()
            .and_then(|x| x.get("todos"))
            .and_then(|t| t.as_arr())
            .map(|a| {
                a.iter()
                    .map(|t| (t.str_or("content", ""), t.str_or("status", "pending")))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn children(&self) -> Vec<Value> {
        self.session
            .as_ref()
            .and_then(|x| x.get("children"))
            .and_then(|t| t.as_arr())
            .map(|a| a.to_vec())
            .unwrap_or_default()
    }

    pub fn select_theme(&mut self, name: &str) -> bool {
        if let Some(idx) = self.themes.iter().position(|t| t.name == name) {
            self.theme_index = idx;
            self.theme = self.themes[idx].clone();
            true
        } else {
            false
        }
    }

    pub fn save_theme(&self) {
        if !self.theme_file.is_empty() {
            let _ = std::fs::write(&self.theme_file, format!("{}\n", self.theme.name));
        }
    }

    pub fn apply_state(&mut self, v: Value) {
        let cfg = v.get("config").cloned().unwrap_or(Value::Null);
        let projects: Vec<String> = v
            .get("projects")
            .and_then(|p| p.as_arr())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(notes) = v.get("config_notes").and_then(|n| n.as_arr()) {
            if let Some(first) = notes.first().and_then(|n| n.str()) {
                let _ = first;
            }
        }
        if self.project.is_empty() {
            if let Some(first) = projects.first() {
                self.project = first.clone();
            }
        }
        let compact_at = cfg
            .get("compact_at")
            .and_then(|x| x.as_float())
            .unwrap_or(0.8)
            .clamp(0.05, 0.95);
        self.compact_at = compact_at;
        self.state = v;
    }

    pub fn mcp_count(&self) -> usize {
        self.mcp_servers.len()
    }

    pub fn mcp_running(&self) -> usize {
        self.mcp_servers
            .iter()
            .filter(|s| s.str_or("state", "") == "running")
            .count()
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn apply_sessions(&mut self, v: Value) {
        self.sessions = v
            .get("sessions")
            .and_then(|s| s.as_arr())
            .map(|a| a.to_vec())
            .unwrap_or_default();
    }

    pub fn input_sel(&self) -> Option<(usize, usize)> {
        let anchor = self.sel_anchor?;
        let n = self.input.chars().count();
        let lo = anchor.min(self.cursor).min(n);
        let hi = anchor.max(self.cursor).min(n);
        if lo >= hi {
            None
        } else {
            Some((lo, hi))
        }
    }

    pub fn chat_sel(&self) -> Option<crate::tui::selection::ChatSel> {
        let (ar, ac) = self.chat_anchor?;
        let (hr, hc) = self.chat_head?;
        crate::tui::selection::normalize_chat_sel(ar as i64, ac, hr as i64, hc)
    }

    pub fn clear_input_selection(&mut self) {
        self.sel_anchor = None;
        self.input_selecting = false;
    }

    pub fn clear_chat_selection(&mut self) {
        self.chat_anchor = None;
        self.chat_head = None;
        self.chat_selecting = false;
    }

    pub fn transcript_plain_len(&self, row: usize) -> Option<usize> {
        self.transcript_cache.borrow_mut().row_plain_char_len(row)
    }

    pub fn transcript_plain_lines(&self) -> Vec<String> {
        self.transcript_cache.borrow_mut().all_plain_lines()
    }

    pub fn chat_selection_text(&self) -> String {
        let Some(sel) = self.chat_sel() else {
            return String::new();
        };
        let mut cache = self.transcript_cache.borrow_mut();
        let total = cache.total_rows();
        if total == 0 {
            return String::new();
        }
        let start = sel.start_row.min(total - 1);
        let end = sel.end_row.min(total - 1);
        if start > end {
            return String::new();
        }
        let slice = cache.plain_range(start, end);
        let shifted = crate::tui::selection::ChatSel {
            start_row: sel.start_row.saturating_sub(start),
            start_col: sel.start_col,
            end_row: sel.end_row.saturating_sub(start),
            end_col: sel.end_col,
        };
        crate::tui::selection::extract_chat_selection(&slice, Some(shifted))
    }

    pub fn apply_session(&mut self, v: Value) {
        self.steers = parse_steers(&v);
        self.procs = parse_procs(&v);
        self.queue_hits.clear();
        let old_footers: HashMap<String, TurnFooter> = self
            .items
            .iter()
            .filter_map(|it| it.footer.clone().map(|f| (format!("a{}", it.seq), f)))
            .collect();
        self.session_id = v.str_or("id", "");
        if !self.session_id.is_empty() {
            self.pending_agent = None;
        }
        let raw_state = v.str_or("state", "idle");
        self.status = turn_status(&raw_state);
        let was_busy = self.busy;
        self.busy = !matches!(self.status.as_str(), "idle" | "stopped" | "failed");
        self.turn_live = !self.streaming.is_empty() || !self.reasoning.is_empty();
        if matches!(self.status.as_str(), "loading" | "preflight" | "compacting")
            || (self.status == "streaming" && !self.turn_live)
        {
            if self.phase_at.is_none() {
                self.phase_at = Some(std::time::Instant::now());
            }
        } else {
            self.phase_at = None;
        }
        self.fill = v.opt_int("fill").unwrap_or(0);
        self.n_ctx = v.opt_int("n_ctx").unwrap_or(0);
        self.permission = v
            .get("pending")
            .and_then(|p| p.as_arr())
            .and_then(|a| a.last())
            .cloned();
        let pending_question = v
            .get("question")
            .cloned()
            .filter(|q| !matches!(q, Value::Null));
        self.set_question(pending_question);
        let fallback_mode = v.str_or("mode", "execute");
        let fallback_model = self.model_name_for(&v);
        let entries: Vec<Value> = v
            .get("entries")
            .and_then(|e| e.as_arr())
            .map(|a| a.to_vec())
            .unwrap_or_default();
        let old_items = std::mem::take(&mut self.items);
        let mut expanded: HashMap<String, bool> = HashMap::new();
        for it in &old_items {
            if !it.id.is_empty() && it.expanded {
                expanded.insert(it.id.clone(), true);
            }
        }
        let mut items: Vec<Item> = Vec::new();
        for e in &entries {
            push_entry_items(&mut items, e, &fallback_mode, &fallback_model);
        }
        let explicit_modes: HashMap<i64, bool> = entries
            .iter()
            .filter_map(|e| {
                let seq = e.opt_int("seq").unwrap_or(0);
                let has = e
                    .get("meta")
                    .and_then(|m| m.opt_str("mode"))
                    .filter(|m| !m.is_empty())
                    .is_some();
                if has {
                    Some((seq, true))
                } else {
                    None
                }
            })
            .collect();
        for it in items.iter_mut() {
            if it.kind != "assistant" || it.footer.is_none() {
                continue;
            }
            if explicit_modes.get(&it.seq).copied().unwrap_or(false) {
                continue;
            }
            let key = format!("a{}", it.seq);
            if let Some(old) = old_footers.get(&key) {
                if let Some(f) = it.footer.as_mut() {
                    f.mode = old.mode.clone();
                }
            }
        }
        for it in items.iter_mut() {
            if !it.id.is_empty() && expanded.get(&it.id).copied().unwrap_or(false) {
                it.expanded = true;
            }
        }
        // A snapshot taken mid-turn does not know about streamed reasoning,
        // assistant text or a tool call that has not been persisted yet.
        // Keep those transient rows so refreshing never makes them blink out.
        if self.busy || was_busy {
            for old in &old_items {
                if old.seq != 0 {
                    continue;
                }
                match old.kind.as_str() {
                    "reasoning" | "assistant" => {
                        let present = items
                            .iter()
                            .any(|it| it.kind == old.kind && it.content == old.content);
                        if !present {
                            items.push(old.clone());
                        }
                    }
                    "tool" => {
                        let present = items
                            .iter()
                            .any(|it| it.kind == "tool" && it.id == old.id && !old.id.is_empty());
                        if !present {
                            items.push(old.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
        for i in 0..items.len() {
            match old_items.get(i) {
                Some(old) => {
                    items[i].rev = old.rev;
                    if items[i] != *old {
                        items[i].rev = self.next_rev();
                    }
                }
                None => items[i].rev = self.next_rev(),
            }
        }
        self.items = items;
        if !self.busy {
            self.streaming.clear();
            self.reasoning.clear();
            self.settle_running_tools();
        }
        self.session = Some(v);
    }

    pub fn last_entry_seq(&self) -> i64 {
        self.session
            .as_ref()
            .and_then(|s| s.get("entries"))
            .and_then(|e| e.as_arr())
            .map(|a| a.iter().map(entry_seq).max().unwrap_or(0))
            .unwrap_or(0)
    }

    /// Folds a tail response (root fields plus entries newer than the loaded
    /// snapshot) into the current session without reparsing the whole history.
    pub fn apply_session_tail(&mut self, v: Value) {
        let Some(old_doc) = self.session.clone() else {
            self.apply_session(v);
            return;
        };
        let old_id = old_doc.str_or("id", "");
        let new_id = v.str_or("id", "");
        if old_id.is_empty() || old_id != new_id {
            self.apply_session(v);
            return;
        }
        let new_entries: Vec<Value> = v
            .get("entries")
            .and_then(|e| e.as_arr())
            .map(|a| a.to_vec())
            .unwrap_or_default();
        let mut merged_fields: Vec<(String, Value)> = Vec::new();
        if let Value::Obj(fields) = &old_doc {
            for (k, val) in fields {
                if k != "entries" && k != "partial" {
                    merged_fields.push((k.clone(), val.clone()));
                }
            }
        }
        if let Value::Obj(fields) = &v {
            for (k, val) in fields {
                if k == "entries" || k == "partial" {
                    continue;
                }
                if let Some(slot) = merged_fields.iter_mut().find(|(ek, _)| ek == k) {
                    slot.1 = val.clone();
                } else {
                    merged_fields.push((k.clone(), val.clone()));
                }
            }
        }
        let mut all_entries: Vec<Value> = old_doc
            .get("entries")
            .and_then(|e| e.as_arr())
            .map(|a| a.to_vec())
            .unwrap_or_default();
        all_entries.extend(new_entries.iter().cloned());
        merged_fields.retain(|(k, _)| k != "entries");
        merged_fields.push(("entries".to_string(), Value::Arr(all_entries)));
        let merged = Value::Obj(merged_fields);
        self.steers = parse_steers(&merged);
        self.procs = parse_procs(&merged);
        self.session_id = new_id;
        let raw_state = v.str_or("state", "idle");
        self.status = turn_status(&raw_state);
        let was_busy = self.busy;
        self.busy = !matches!(self.status.as_str(), "idle" | "stopped" | "failed");
        self.turn_live = !self.streaming.is_empty() || !self.reasoning.is_empty();
        if matches!(self.status.as_str(), "loading" | "preflight" | "compacting")
            || (self.status == "streaming" && !self.turn_live)
        {
            if self.phase_at.is_none() {
                self.phase_at = Some(std::time::Instant::now());
            }
        } else {
            self.phase_at = None;
        }
        self.fill = v.opt_int("fill").unwrap_or(0);
        self.n_ctx = v.opt_int("n_ctx").unwrap_or(0);
        self.permission = v
            .get("pending")
            .and_then(|p| p.as_arr())
            .and_then(|a| a.last())
            .cloned();
        let pending_question = v
            .get("question")
            .cloned()
            .filter(|q| !matches!(q, Value::Null));
        self.set_question(pending_question);
        let fallback_mode = v.str_or("mode", "execute");
        let fallback_model = self.model_name_for(&v);
        for e in &new_entries {
            let kind = e.str_or("kind", "");
            if kind == "status" || kind == "error" {
                let text = e.str_or("content", "");
                let outcome = if kind == "error" { "error" } else { "" };
                let already = self.items.iter().rev().take(32).any(|it| {
                    it.kind == "status" && it.content == text.trim() && it.outcome == outcome
                });
                if !already {
                    append_status(&mut self.items, &text, outcome);
                    let rev = self.next_rev();
                    if let Some(last) = self.items.last_mut() {
                        last.rev = rev;
                    }
                }
                continue;
            }
            if kind == "compaction" {
                while self
                    .items
                    .last()
                    .map(|it| it.kind == "compaction" && it.seq == 0)
                    .unwrap_or(false)
                {
                    self.items.pop();
                }
            }
            let mut generated = Vec::new();
            push_entry_items(&mut generated, e, &fallback_mode, &fallback_model);
            for new in generated {
                self.merge_item(new, None);
            }
        }
        self.session = Some(merged);
        let _ = was_busy;
        if !self.busy {
            self.streaming.clear();
            self.reasoning.clear();
            self.settle_running_tools();
        }
    }

    fn settle_running_tools(&mut self) {
        let mut touched = Vec::new();
        for (idx, it) in self.items.iter_mut().enumerate() {
            if it.kind == "tool" && it.running {
                it.running = false;
                if it.output.is_empty() && it.content.is_empty() {
                    let msg = "not run: interrupted".to_string();
                    it.output = msg.clone();
                    it.content = msg;
                }
                touched.push(idx);
            }
        }
        for idx in touched {
            self.touch_item(idx);
        }
    }

    /// Fold one stored message entry that arrived over the event stream. The
    /// streamed rows with seq 0 become the persisted rows in place, instead of
    /// being wiped and rebuilt from a session snapshot.
    fn apply_message_entry(&mut self, v: &Value) {
        let kind = v.str_or("kind", "");
        let fallback_mode = self
            .session
            .as_ref()
            .map(|s| s.str_or("mode", "execute"))
            .unwrap_or_else(|| "execute".into());
        let fallback_model = self.model_name();
        match kind.as_str() {
            "user" | "queued" => {
                let text = v.str_or("content", "");
                let atts = parse_attachments(v);
                let seq = entry_seq(v);
                let steer = meta_bool(v, "steer");
                if seq > 0 {
                    if let Some(idx) = self
                        .items
                        .iter()
                        .rposition(|it| it.kind == "user" && it.seq == seq)
                    {
                        let it = &mut self.items[idx];
                        it.content = text;
                        it.steer = steer;
                        it.attachments = atts;
                        it.agent = v.str_or("from", "");
                        self.touch_item(idx);
                        return;
                    }
                }
                if let Some(idx) = self
                    .items
                    .iter()
                    .rposition(|it| it.kind == "user" && it.seq == 0 && it.content == text)
                {
                    let it = &mut self.items[idx];
                    it.seq = seq;
                    it.id = format!("u{}", seq);
                    it.steer = steer;
                    it.attachments = atts;
                    it.agent = v.str_or("from", "");
                    self.touch_item(idx);
                } else if !text.is_empty() || !atts.is_empty() {
                    self.items.push(Item {
                        kind: "user".into(),
                        role: "user".into(),
                        content: text,
                        id: format!("u{}", seq),
                        seq,
                        agent: v.str_or("from", ""),
                        steer,
                        attachments: atts,
                        rev: 0,
                        ..Default::default()
                    });
                    let rev = self.next_rev();
                    if let Some(it) = self.items.last_mut() {
                        it.rev = rev;
                    }
                }
            }
            "assistant" => {
                let mut generated = Vec::new();
                push_entry_items(&mut generated, v, &fallback_mode, &fallback_model);
                self.streaming.clear();
                self.reasoning.clear();
                for new in generated {
                    self.merge_item(new, None);
                }
            }
            "tool" => {
                let call_id = v.str_or("tool_call_id", "");
                let mut generated = Vec::new();
                push_entry_items(&mut generated, v, &fallback_mode, &fallback_model);
                for new in generated {
                    self.merge_item(new, Some(&call_id));
                }
            }
            _ => {
                let mut generated = Vec::new();
                push_entry_items(&mut generated, v, &fallback_mode, &fallback_model);
                for new in generated {
                    self.merge_item(new, None);
                }
            }
        }
    }

    fn merge_item(&mut self, new: Item, before_tool: Option<&str>) {
        match new.kind.as_str() {
            "reasoning" | "assistant" => {
                let idx = self
                    .items
                    .iter()
                    .rposition(|it| it.kind == new.kind && it.id == new.id && !new.id.is_empty())
                    .or_else(|| {
                        self.items
                            .iter()
                            .rposition(|it| it.kind == new.kind && it.seq == 0)
                    });
                if let Some(i) = idx {
                    let mut merged = new;
                    merged.expanded = self.items[i].expanded;
                    merged.rev = self.items[i].rev;
                    let old = std::mem::replace(&mut self.items[i], merged);
                    if self.items[i] != old {
                        self.touch_item(i);
                    }
                } else {
                    self.items.push(new);
                    let rev = self.next_rev();
                    if let Some(it) = self.items.last_mut() {
                        it.rev = rev;
                    }
                }
            }
            "tool" => {
                if let Some(i) = self
                    .items
                    .iter()
                    .rposition(|it| it.kind == "tool" && it.id == new.id && !new.id.is_empty())
                {
                    let old = self.items[i].clone();
                    let mut merged = new;
                    if merged.args.is_empty() && !old.args.is_empty() {
                        merged.args = old.args.clone();
                    }
                    if merged.tool_name.is_empty() && !old.tool_name.is_empty() {
                        merged.tool_name = old.tool_name.clone();
                    }
                    if merged.running && !old.running {
                        merged.running = false;
                        merged.output = old.output.clone();
                        merged.content = old.content.clone();
                        merged.exit = old.exit;
                        merged.truncated = old.truncated;
                        merged.attachments = old.attachments.clone();
                    }
                    merged.expanded = old.expanded;
                    merged.rev = old.rev;
                    let changed = merged != old;
                    self.items[i] = merged;
                    if changed {
                        self.touch_item(i);
                    }
                } else {
                    self.items.push(new);
                    let rev = self.next_rev();
                    if let Some(it) = self.items.last_mut() {
                        it.rev = rev;
                    }
                }
            }
            "permission" => {
                if self
                    .items
                    .iter()
                    .any(|it| it.kind == "permission" && it.id == new.id && !new.id.is_empty())
                {
                    return;
                }
                if let Some(cid) = before_tool.filter(|c| !c.is_empty()) {
                    if let Some(pos) = self
                        .items
                        .iter()
                        .position(|it| it.kind == "tool" && it.id == cid)
                    {
                        self.items.insert(pos, new);
                        let rev = self.next_rev();
                        self.items[pos].rev = rev;
                        return;
                    }
                }
                self.items.push(new);
                let rev = self.next_rev();
                if let Some(it) = self.items.last_mut() {
                    it.rev = rev;
                }
            }
            _ => {
                if !new.id.is_empty()
                    && self
                        .items
                        .iter()
                        .any(|it| it.kind == new.kind && it.id == new.id)
                {
                    return;
                }
                self.items.push(new);
                let rev = self.next_rev();
                if let Some(it) = self.items.last_mut() {
                    it.rev = rev;
                }
            }
        }
    }

    /// Fold one SSE event into the model.
    pub fn apply_event(&mut self, v: &Value) {
        match v.str_or("type", "").as_str() {
            "delta" => {
                let text = v.str_or("text", "");
                self.notice_err = false;
                if !text.is_empty() {
                    self.turn_live = true;
                }
                self.streaming.push_str(&text);
                if let Some(idx) = self.items.iter().rposition(|it| it.kind == "assistant") {
                    if idx + 1 == self.items.len() {
                        self.items[idx].content.push_str(&text);
                        self.touch_item(idx);
                    } else {
                        self.push_item(Item {
                            kind: "assistant".into(),
                            role: "assistant".into(),
                            content: text,
                            ..Default::default()
                        });
                    }
                } else {
                    self.push_item(Item {
                        kind: "assistant".into(),
                        role: "assistant".into(),
                        content: text,
                        ..Default::default()
                    });
                }
            }
            "reasoning" => {
                let text = v.str_or("text", "");
                self.notice_err = false;
                if !text.is_empty() {
                    self.turn_live = true;
                }
                self.reasoning.push_str(&text);
                if let Some(last) = self.items.last_mut().filter(|it| it.kind == "reasoning") {
                    last.content.push_str(&text);
                    let idx = self.items.len() - 1;
                    self.touch_item(idx);
                } else {
                    self.push_item(Item {
                        kind: "reasoning".into(),
                        role: "assistant".into(),
                        content: text,
                        ..Default::default()
                    });
                }
            }
            "tool_call" => {
                self.turn_live = true;
                let id = v.str_or("id", "");
                let name = v.str_or("name", "");
                let args = v.str_or("arguments", "");
                let index = v.opt_int("index").map(|n| n.max(0) as usize);
                let found = self
                    .items
                    .iter()
                    .rposition(|it| {
                        it.kind == "tool"
                            && it.seq == 0
                            && it.running
                            && index.is_some()
                            && it.tool_index == index
                            && (id.is_empty() || it.id.is_empty() || it.id == id)
                    })
                    .or_else(|| {
                        if id.is_empty() {
                            None
                        } else {
                            self.items
                                .iter()
                                .rposition(|it| it.kind == "tool" && it.id == id)
                        }
                    });
                if let Some(pos) = found {
                    let it = &mut self.items[pos];
                    it.args.push_str(&args);
                    if !id.is_empty() {
                        it.id = id;
                    }
                    if !name.is_empty() {
                        it.tool_name = name;
                    }
                    self.touch_item(pos);
                } else {
                    self.push_item(Item {
                        kind: "tool".into(),
                        role: "tool".into(),
                        id,
                        tool_index: index,
                        tool_name: name,
                        args,
                        running: true,
                        ..Default::default()
                    });
                }
            }
            "tool_start" => {
                let id = v.str_or("id", "");
                let name = v.str_or("name", "");
                if let Some(pos) = self
                    .items
                    .iter()
                    .rposition(|it| it.kind == "tool" && it.id == id && !id.is_empty())
                {
                    let it = &mut self.items[pos];
                    it.running = true;
                    if !name.is_empty() {
                        it.tool_name = name;
                    }
                    self.touch_item(pos);
                }
            }
            "tool_output" => {
                let id = v.str_or("id", "");
                let output = v.str_or("output", "");
                if let Some(pos) = self
                    .items
                    .iter()
                    .rposition(|it| it.kind == "tool" && it.id == id && !id.is_empty())
                {
                    let it = &mut self.items[pos];
                    it.output = output.clone();
                    it.content = output;
                    it.exit = v.opt_int("exit_code");
                    it.truncated = v.opt_bool("truncated").unwrap_or(false);
                    it.running = false;
                    self.touch_item(pos);
                }
            }
            "queued" => {
                self.steers = parse_steers(v);
            }
            "procs" => {
                self.procs = parse_procs(v);
            }
            "retry" => {
                self.streaming.clear();
                self.reasoning.clear();
                self.turn_live = false;
                while self
                    .items
                    .last()
                    .map(|it| {
                        it.seq == 0
                            && match it.kind.as_str() {
                                "assistant" | "reasoning" => true,
                                "tool" => it.running,
                                _ => false,
                            }
                    })
                    .unwrap_or(false)
                {
                    self.items.pop();
                }
                let msg = v.str_or("message", "");
                let wait_ms = v.opt_int("wait_ms").unwrap_or(0);
                let attempt = v.opt_int("attempt").unwrap_or(0);
                let total = v.opt_int("total").unwrap_or(0);
                let secs = wait_ms as f64 / 1000.0;
                let label = format!(
                    "Retrying in {:.1}s (attempt {} of {}): {}",
                    secs, attempt, total, msg
                );
                append_status(&mut self.items, &label, "");
                let rev = self.next_rev();
                if let Some(last) = self.items.last_mut() {
                    last.rev = rev;
                }
                self.notice = Some(label);
                self.notice_err = false;
            }
            "message" => {
                self.apply_message_entry(v);
            }
            "status" => {
                let raw = if v.opt_str("status").is_some() {
                    v.str_or("status", "idle")
                } else {
                    v.str_or("state", "idle")
                };
                let prev = self.status.clone();
                self.status = turn_status(&raw);
                self.busy = !matches!(self.status.as_str(), "idle" | "stopped" | "failed");
                match self.status.as_str() {
                    "loading" | "preflight" | "compacting" => {
                        self.turn_live = false;
                        if prev != self.status || self.phase_at.is_none() {
                            self.phase_at = Some(std::time::Instant::now());
                        }
                    }
                    "streaming" => {
                        if !self.turn_live && self.phase_at.is_none() {
                            self.phase_at = Some(std::time::Instant::now());
                        }
                    }
                    _ => {
                        self.turn_live = false;
                        self.phase_at = None;
                    }
                }
                if let Some(f) = v.opt_int("fill") {
                    self.fill = f;
                }
                if !self.busy {
                    self.streaming.clear();
                    self.reasoning.clear();
                    self.settle_running_tools();
                }
            }
            "permission" => {
                self.permission = Some(v.clone());
            }
            "permission_done" => {
                let id = v.str_or("id", "");
                let mine = self
                    .permission
                    .as_ref()
                    .and_then(|p| p.opt_str("id"))
                    .unwrap_or_default();
                if mine == id || id.is_empty() {
                    self.permission = None;
                }
                let outcome = v.str_or("outcome", &v.str_or("decision", ""));
                if let Some(pos) = self.items.iter().rposition(|it| it.kind == "permission") {
                    self.items[pos].outcome = outcome;
                    self.touch_item(pos);
                }
            }
            "question" => {
                self.set_question(Some(v.clone()));
            }
            "question_done" => {
                let id = v.str_or("id", "");
                let mine = self
                    .question
                    .as_ref()
                    .and_then(|q| q.opt_str("id"))
                    .unwrap_or_default();
                if mine == id || id.is_empty() {
                    self.set_question(None);
                }
            }
            "usage" => {
                if let Some(fill) = v.opt_int("fill") {
                    self.fill = fill;
                } else if let Some(p) = v.opt_int("prompt") {
                    let c = v.opt_int("completion").unwrap_or(0);
                    self.fill = p + c;
                }
                if let Some(n) = v.opt_int("n_ctx") {
                    self.n_ctx = n;
                }
            }
            "todos" => {
                if let Some(list) = v.get("todos").and_then(|t| t.as_arr()) {
                    if let Some(Value::Obj(fields)) = self.session.as_mut() {
                        let newv = Value::Arr(list.to_vec());
                        if let Some(slot) = fields.iter_mut().find(|(k, _)| k == "todos") {
                            slot.1 = newv;
                        } else {
                            fields.push(("todos".into(), newv));
                        }
                    }
                }
            }
            "mode" => {
                let mode = v.str_or("mode", "");
                if !mode.is_empty() {
                    if let Some(Value::Obj(fields)) = self.session.as_mut() {
                        if let Some(slot) = fields.iter_mut().find(|(k, _)| k == "mode") {
                            slot.1 = s(&mode);
                        } else {
                            fields.push(("mode".into(), s(&mode)));
                        }
                    }
                }
            }
            "done" => {
                self.busy = false;
                self.status = "idle".into();
                self.answer_now = false;
                self.stop_armed = false;
                self.turn_live = false;
                self.phase_at = None;
                self.set_question(None);
                self.permission = None;
                self.settle_running_tools();
                if self.notice_err
                    || matches!(
                        self.notice.as_deref(),
                        Some("Stopping turn...") | Some("Compacting context...")
                    )
                {
                    self.notice = None;
                    self.notice_err = false;
                }
                if let Some(f) = v.opt_int("fill") {
                    self.fill = f;
                }
                let mode_lc = self.mode().to_lowercase();
                let model = if v.opt_str("model").is_some() {
                    v.str_or("model", "")
                } else {
                    self.model_name()
                };
                let ms = v.opt_int("ms").unwrap_or(0);
                let rate = v.opt_float("tok_per_s").unwrap_or(0.0);
                if let Some(pos) = self
                    .items
                    .iter()
                    .rev()
                    .enumerate()
                    .take_while(|(_, it)| it.kind != "user")
                    .find(|(_, it)| it.kind == "assistant")
                    .map(|(back, _)| self.items.len() - 1 - back)
                {
                    self.items[pos].footer = Some(TurnFooter {
                        mode: mode_lc.clone(),
                        model,
                        ms,
                        tok_per_s: rate,
                        at: "now".into(),
                    });
                    self.touch_item(pos);
                }
                self.streaming.clear();
                self.reasoning.clear();
            }
            "compacted" => {
                if self.notice.as_deref() == Some("Compacting context...") {
                    self.notice = None;
                    self.notice_err = false;
                }
                let before = v.opt_int("before").unwrap_or(0);
                let after = v.opt_int("after").unwrap_or(0);
                if after > 0 {
                    self.fill = after;
                }
                let mut label = "Compacted conversation".to_string();
                if before > 0 && after > 0 {
                    label = format!(
                        "Compacted {} -> {} tokens",
                        fmt_tokens(before),
                        fmt_tokens(after)
                    );
                }
                let summary = one_line(&v.str_or("summary", ""));
                if !summary.is_empty() {
                    label = format!("{} · {}", label, summary);
                }
                self.push_item(Item {
                    kind: "compaction".into(),
                    role: "system".into(),
                    content: label,
                    ..Default::default()
                });
            }
            "status_entry" => {
                let text = if v.opt_str("content").is_some() {
                    v.str_or("content", "")
                } else {
                    v.str_or("text", "")
                };
                append_status(&mut self.items, &text, "");
                let rev = self.next_rev();
                if let Some(last) = self.items.last_mut() {
                    last.rev = rev;
                }
            }
            "error" => {
                self.notice = Some(v.str_or("message", ""));
                self.notice_err = true;
            }
            _ => {}
        }
    }

    pub fn insert(&mut self, text: &str) {
        self.input_follow.set(true);
        self.delete_input_selection();
        let byte_pos = self.byte_pos();
        self.input.insert_str(byte_pos, text);
        self.cursor += text.chars().count();
        self.hist_idx = -1;
        self.slash_index = 0;
        self.mention_index = 0;
        self.prune_removed_attachments();
    }

    pub fn prune_removed_attachments(&mut self) {
        attach::prune_removed(&mut self.attachments, &self.input);
        if self.attachments.is_empty() {
            self.attach_seq = 0;
        }
    }

    pub fn clear_input(&mut self) {
        self.input.clear();
        self.cursor = 0;
        self.input_scroll.set(0);
        self.input_follow.set(true);
        self.hist_idx = -1;
        self.clear_input_selection();
        self.slash_index = 0;
        self.mention_index = 0;
        self.prune_removed_attachments();
    }

    /// Queues a local path or pasted image on the composer draft as an atomic
    /// `[Image N]` / `[File N]` badge.
    pub fn attach_local_path(&mut self, path: &str, display_name: &str) {
        let img = attach::is_image_path(path);
        self.attach_seq += 1;
        let kind = if img { "Image" } else { "File" };
        let tag = format!("[{} {}]", kind, self.attach_seq);
        let name = if display_name.is_empty() {
            std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string())
        } else {
            display_name.to_string()
        };
        self.attachments.push(PendingAttachment {
            tag: tag.clone(),
            name,
            path: path.to_string(),
            is_image: img,
        });
        let mut ins = format!("{} ", tag);
        if self.cursor > 0 {
            let chars: Vec<char> = self.input.chars().collect();
            if self.cursor <= chars.len() && !chars[self.cursor - 1].is_whitespace() {
                ins = format!(" {}", ins);
            }
        }
        self.insert(&ins);
    }

    pub fn delete_input_selection(&mut self) -> bool {
        let Some((lo, hi)) = self.input_sel() else {
            return false;
        };
        let chars: Vec<char> = self.input.chars().collect();
        let start: usize = chars[..lo].iter().map(|c| c.len_utf8()).sum();
        let end: usize = chars[..hi].iter().map(|c| c.len_utf8()).sum();
        self.input.replace_range(start..end, "");
        self.cursor = lo;
        self.input_follow.set(true);
        self.clear_input_selection();
        self.hist_idx = -1;
        true
    }

    pub fn recall_history(&mut self, dir: i64) -> bool {
        if self.history.is_empty() {
            return false;
        }
        if dir < 0 {
            if self.hist_idx < 0 {
                self.hist_draft = Some((self.input.clone(), self.cursor));
                self.hist_idx = self.history.len() as i64 - 1;
            } else if self.hist_idx > 0 {
                self.hist_idx -= 1;
            } else {
                return false;
            }
        } else {
            if self.hist_idx < 0 {
                return false;
            }
            self.hist_idx += 1;
            if self.hist_idx >= self.history.len() as i64 {
                self.hist_idx = -1;
            }
        }
        if self.hist_idx < 0 {
            let (input, cursor) = self.hist_draft.take().unwrap_or_default();
            self.input = input;
            self.cursor = cursor.min(self.input.chars().count());
        } else {
            self.input = self.history[self.hist_idx as usize].clone();
            self.cursor = self.input.chars().count();
        }
        self.input_scroll.set(0);
        self.input_follow.set(true);
        self.clear_input_selection();
        self.slash_index = 0;
        self.mention_index = 0;
        true
    }

    pub fn push_history(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.history.push(text.to_string());
        if self.history.len() > 100 {
            let drop = self.history.len() - 100;
            self.history.drain(..drop);
        }
        self.hist_idx = -1;
        self.save_history();
    }

    fn save_history(&self) {
        if self.home_dir.is_empty() {
            return;
        }
        let arr = Value::Arr(self.history.iter().map(|t| Value::Str(t.clone())).collect());
        let text = json::write_indent(&arr) + "\n";
        let path = format!("{}/tui-history.json", self.home_dir);
        let _ = std::fs::create_dir_all(&self.home_dir);
        let tmp = format!("{}.tmp", path);
        if std::fs::write(&tmp, text.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    /// Seeds input history from a session's stored user messages so Up recalls
    /// prompts sent before this TUI process started.
    pub fn seed_history_from_session(&mut self, session: &Value) {
        let entries = session
            .get("entries")
            .and_then(|e| e.as_arr())
            .map(|a| a.to_vec())
            .unwrap_or_default();
        let mut changed = false;
        for e in entries {
            if e.str_or("kind", "") != "user" {
                continue;
            }
            let continue_note = e
                .get("meta")
                .and_then(|m| m.get("continue"))
                .and_then(|v| v.bool())
                .unwrap_or(false);
            if continue_note {
                continue;
            }
            let text = e.str_or("content", "").trim().to_string();
            if text.is_empty() {
                continue;
            }
            if !self.history.iter().any(|x| x == &text) {
                self.history.push(text);
                changed = true;
            }
        }
        if self.history.len() > 100 {
            let drop = self.history.len() - 100;
            self.history.drain(..drop);
        }
        if changed {
            self.save_history();
        }
    }

    fn byte_pos(&self) -> usize {
        self.input
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.input.len())
    }

    fn remove_rune_range(&mut self, lo: usize, hi: usize) {
        let chars: Vec<char> = self.input.chars().collect();
        let lo = lo.min(chars.len());
        let hi = hi.min(chars.len());
        let from = self.char_byte(&chars, lo);
        let to = self.char_byte(&chars, hi);
        self.input.replace_range(from..to, "");
    }

    pub fn backspace(&mut self) {
        self.input_follow.set(true);
        if self.delete_input_selection() {
            self.prune_removed_attachments();
            return;
        }
        self.hist_idx = -1;
        if let Some((lo, hi)) = attach::attach_span_touching_back(&self.input, self.cursor) {
            self.remove_rune_range(lo, hi);
            self.cursor = lo;
            self.prune_removed_attachments();
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let end = self.byte_pos();
        let prev = self.input[..end]
            .char_indices()
            .last()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.input.replace_range(prev..end, "");
        self.cursor -= 1;
        self.prune_removed_attachments();
    }

    pub fn delete(&mut self) {
        self.input_follow.set(true);
        if self.delete_input_selection() {
            self.prune_removed_attachments();
            return;
        }
        self.hist_idx = -1;
        if let Some((lo, hi)) = attach::attach_span_touching_forward(&self.input, self.cursor) {
            self.remove_rune_range(lo, hi);
            self.cursor = lo;
            self.prune_removed_attachments();
            return;
        }
        let start = self.byte_pos();
        if start >= self.input.len() {
            return;
        }
        let ch = self.input[start..].chars().next().unwrap();
        let end = start + ch.len_utf8();
        self.input.replace_range(start..end, "");
        self.prune_removed_attachments();
    }

    pub fn move_cursor(&mut self, delta: isize) {
        self.input_follow.set(true);
        if delta.abs() == 1 {
            self.cursor = attach::step_over_attach(&self.input, self.cursor, delta);
            return;
        }
        let n = self.input.chars().count() as isize;
        let next = (self.cursor as isize + delta).clamp(0, n);
        self.cursor = next as usize;
    }

    pub fn delete_word_back(&mut self) {
        self.input_follow.set(true);
        let chars: Vec<char> = self.input.chars().collect();
        let mut i = self.cursor;
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        let from = self.char_byte(&chars, i);
        let to = self.char_byte(&chars, self.cursor);
        self.input.replace_range(from..to, "");
        self.cursor = i;
        self.prune_removed_attachments();
    }

    fn char_byte(&self, chars: &[char], idx: usize) -> usize {
        chars.iter().take(idx).map(|c| c.len_utf8()).sum()
    }

    pub fn title(&self) -> String {
        if let Some(t) = self
            .session
            .as_ref()
            .map(|s| s.str_or("title", ""))
            .filter(|t| !t.is_empty())
        {
            return t;
        }
        if let Some(u) = self.items.iter().find(|it| it.kind == "user") {
            let text = one_line(&u.content);
            if !text.is_empty() {
                return text;
            }
        }
        "New session".to_string()
    }

    fn model_name_for(&self, session: &Value) -> String {
        let sm = session.str_or("model", "");
        if !sm.is_empty() {
            return sm;
        }
        let own = session.str_or("agent", "");
        let id = if !own.is_empty() {
            own.to_string()
        } else if session.str_or("id", "").is_empty() {
            self.agent_id()
        } else {
            self.state.str_or("agent", "").to_string()
        };
        if let Some(a) = self
            .state
            .get("agents")
            .and_then(|a| a.as_arr())
            .and_then(|a| a.iter().find(|a| a.str_or("id", "") == id))
        {
            let m = a.str_or("model", "");
            if !m.is_empty() {
                return m;
            }
        }
        self.state
            .get("build")
            .and_then(|m| m.str())
            .unwrap_or("")
            .to_string()
    }

    /// Replaces the active question, resetting the highlighted option when a
    /// different question arrives and preserving it during unchanged snapshots.
    pub fn set_question(&mut self, q: Option<Value>) {
        let old_id = self
            .question
            .as_ref()
            .and_then(|x| x.opt_str("id"))
            .unwrap_or_default()
            .to_string();
        let new_id = q
            .as_ref()
            .and_then(|x| x.opt_str("id"))
            .unwrap_or_default()
            .to_string();
        if old_id != new_id {
            self.question_index = 0;
        }
        self.question = q;
    }

    pub fn question_options(&self) -> Vec<String> {
        self.question
            .as_ref()
            .and_then(|q| q.get("options"))
            .and_then(|o| o.as_arr())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn selected_option_index(&self) -> usize {
        let n = self.question_options().len();
        if n == 0 {
            0
        } else {
            self.question_index.min(n - 1)
        }
    }

    pub fn mode(&self) -> String {
        let m = self
            .session
            .as_ref()
            .map(|s| s.str_or("mode", "execute"))
            .unwrap_or_else(|| "execute".into());
        if m == "plan" {
            "PLAN".into()
        } else {
            "EXECUTE".into()
        }
    }

    pub fn permissions(&self) -> String {
        if let Some(s) = &self.session {
            let own = s.str_or("permissions", "");
            if !own.is_empty() {
                return own;
            }
        }
        let c = self
            .state
            .get("config")
            .cloned()
            .unwrap_or(json::Value::Null);
        const DEFAULT_MODE: &str = "ask";
        c.str_or("permissions", DEFAULT_MODE)
    }

    pub fn agent_name(&self) -> String {
        let id = self.agent_id();
        let agents = self
            .state
            .get("agents")
            .and_then(|a| a.as_arr())
            .unwrap_or(&[]);
        for a in agents {
            if a.str_or("id", "") == id {
                return a.str_or("name", "");
            }
        }
        String::new()
    }

    pub fn model_name(&self) -> String {
        if let Some(s) = &self.session {
            return self.model_name_for(s);
        }
        self.model_name_for(&Value::Null)
    }

    pub fn running_procs(&self) -> usize {
        self.procs
            .iter()
            .filter(|p| p.str_or("status", "") == "running")
            .count()
    }

    /// The action rows for one queued message, matching its live position.
    pub fn queue_actions(&self, steer_id: &str) -> Vec<(&'static str, &'static str)> {
        let Some(idx) = self.steers.iter().position(|s| s.id == steer_id) else {
            return Vec::new();
        };
        let total = self.steers.len();
        let mut out: Vec<(&'static str, &'static str)> = vec![
            (
                "Force send now",
                "Cut the active reply and run this prompt immediately",
            ),
            (
                "Edit message",
                "Pull out of queue into the composer so it cannot send while editing",
            ),
        ];
        if idx > 0 {
            out.push((
                "Move up in queue",
                "Raise priority ahead of the previous queued prompt",
            ));
        }
        if idx + 1 < total {
            out.push((
                "Move down in queue",
                "Lower priority behind the next queued prompt",
            ));
        }
        out.push((
            "Delete from queue",
            "Discard this queued message permanently",
        ));
        out
    }

    pub fn project_name(&self) -> String {
        if self.project.is_empty() {
            return String::new();
        }
        std::path::Path::new(&self.project)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.project.clone())
    }
}

fn entry_seq(e: &Value) -> i64 {
    e.opt_int("entry_seq")
        .or_else(|| e.opt_int("seq"))
        .unwrap_or(0)
}

fn push_entry_items(out: &mut Vec<Item>, e: &Value, fallback_mode: &str, fallback_model: &str) {
    match e.str_or("kind", "").as_str() {
        "user" | "queued" => {
            let text = e.str_or("content", "");
            let atts = parse_attachments(e);
            let seq = entry_seq(e);
            if !text.is_empty() || !atts.is_empty() {
                out.push(Item {
                    kind: "user".into(),
                    role: "user".into(),
                    content: text,
                    id: format!("u{}", seq),
                    seq,
                    agent: e.str_or("from", ""),
                    steer: meta_bool(e, "steer"),
                    attachments: atts,
                    ..Default::default()
                });
            }
        }
        "assistant" => {
            let reasoning = e.str_or("reasoning", "");
            let content = e.str_or("content", "");
            let seq = entry_seq(e);
            if !reasoning.is_empty() {
                out.push(Item {
                    kind: "reasoning".into(),
                    role: "assistant".into(),
                    content: reasoning,
                    id: format!("r{}", seq),
                    seq,
                    ..Default::default()
                });
            }
            if !content.is_empty() {
                out.push(Item {
                    kind: "assistant".into(),
                    role: "assistant".into(),
                    content,
                    id: format!("a{}", seq),
                    seq,
                    footer: turn_footer(e, fallback_mode, fallback_model),
                    ..Default::default()
                });
            }
            if let Some(calls) = e.get("tool_calls").and_then(|c| c.as_arr()) {
                for (i, c) in calls.iter().enumerate() {
                    let f = c.get("function").cloned().unwrap_or(Value::Null);
                    let mut id = c.str_or("id", "");
                    if id.is_empty() {
                        id = format!("call_{}_{}", seq, i);
                    }
                    out.push(Item {
                        kind: "tool".into(),
                        role: "tool".into(),
                        id,
                        seq,
                        tool_name: f.str_or("name", ""),
                        args: f.str_or("arguments", ""),
                        running: true,
                        ..Default::default()
                    });
                }
            }
        }
        "tool" => {
            let seq = entry_seq(e);
            if let Some(p) = e.get("permission").filter(|p| !matches!(p, Value::Null)) {
                let decision = p.str_or("decision", "");
                if !decision.is_empty() && decision != "auto" && decision != "full" {
                    out.push(Item {
                        kind: "permission".into(),
                        role: "system".into(),
                        id: format!("perm_{}_{}", seq, p.str_or("id", "")),
                        seq,
                        content: p.str_or("command", ""),
                        tool_name: p.str_or("tool", ""),
                        outcome: decision,
                        ..Default::default()
                    });
                }
            }
            let call_id = e.str_or("tool_call_id", "");
            let content = e.str_or("content", "");
            let exit = e.opt_int("exit_code");
            let truncated = e.opt_bool("truncated").unwrap_or(false);
            let atts = parse_attachments(e);
            if let Some(idx) = out
                .iter()
                .rposition(|it| it.kind == "tool" && it.id == call_id && !call_id.is_empty())
            {
                let it = &mut out[idx];
                it.output = content.clone();
                it.content = content;
                it.exit = exit;
                it.truncated = truncated;
                it.running = false;
                it.attachments = atts;
                if !e.str_or("tool_name", "").is_empty() {
                    it.tool_name = e.str_or("tool_name", "");
                }
            } else {
                out.push(Item {
                    kind: "tool".into(),
                    role: "tool".into(),
                    id: call_id,
                    seq,
                    tool_name: e.str_or("tool_name", ""),
                    content: content.clone(),
                    output: content,
                    exit,
                    truncated,
                    attachments: atts,
                    ..Default::default()
                });
            }
        }
        "compaction" => {
            let seq = entry_seq(e);
            let before = e.get("meta").and_then(|m| m.opt_int("before")).unwrap_or(0);
            let after = e.get("meta").and_then(|m| m.opt_int("after")).unwrap_or(0);
            let mut label = "Compacted conversation".to_string();
            if before > 0 && after > 0 {
                label = format!(
                    "Compacted {} -> {} tokens",
                    fmt_tokens(before),
                    fmt_tokens(after)
                );
            }
            let summary = one_line(&e.str_or("content", ""));
            if !summary.is_empty() {
                label = format!("{} · {}", label, summary);
            }
            out.push(Item {
                kind: "compaction".into(),
                role: "system".into(),
                id: format!("c{}", seq),
                seq,
                content: label,
                ..Default::default()
            });
        }
        "status" | "error" => {
            let outcome = if e.str_or("kind", "") == "error" {
                "error"
            } else {
                ""
            };
            append_status(out, &e.str_or("content", ""), outcome);
        }
        _ => {}
    }
}

fn turn_status(s: &str) -> String {
    match s {
        "preflight" => "thinking".into(),
        "deciding" => "waiting".into(),
        "executing" => "running".into(),
        "final" => "streaming".into(),
        "stopped" | "failed" | "" => "idle".into(),
        other => other.to_string(),
    }
}

fn parse_procs(e: &Value) -> Vec<Value> {
    e.get("procs")
        .and_then(|a| a.as_arr())
        .map(|a| a.to_vec())
        .unwrap_or_default()
}

fn parse_steers(e: &Value) -> Vec<SteerView> {
    e.get("steers")
        .and_then(|a| a.as_arr())
        .map(|a| {
            a.iter()
                .map(|x| SteerView {
                    id: x.str_or("id", ""),
                    text: x.str_or("text", ""),
                    attachments: parse_attachments(x),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_attachments(e: &Value) -> Vec<AttachmentView> {
    e.get("attachments")
        .and_then(|a| a.as_arr())
        .map(|a| {
            a.iter()
                .map(|x| AttachmentView {
                    path: x.str_or("path", ""),
                    kind: x.str_or("kind", ""),
                    refused: x.str_or("refused", ""),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn meta_bool(e: &Value, key: &str) -> bool {
    e.get("meta")
        .and_then(|m| m.get(key))
        .and_then(|v| v.bool())
        .unwrap_or(false)
}

fn turn_footer(e: &Value, mode: &str, fallback_model: &str) -> Option<TurnFooter> {
    let at = e.str_or("at", "");
    if let Some(m) = e.get("meta").filter(|m| !matches!(m, Value::Null)) {
        let ms = m.opt_int("ms").unwrap_or(0);
        let rate = m.opt_float("tok_per_s").unwrap_or(0.0);
        let mut model = m.str_or("model", "");
        let requests = m.opt_int("requests").unwrap_or(0);
        if ms != 0 || rate != 0.0 || !model.is_empty() || requests != 0 {
            if model.is_empty() {
                model = fallback_model.to_string();
            }
            let meta_mode = m.str_or("mode", "");
            return Some(TurnFooter {
                mode: if !meta_mode.is_empty() {
                    meta_mode
                } else if mode.is_empty() {
                    "execute".into()
                } else {
                    mode.to_string()
                },
                model,
                ms,
                tok_per_s: rate,
                at,
            });
        }
    }
    // Older sessions carry only the per-call usage record on the entry.
    let u = e.get("usage")?;
    let ms = u.opt_int("total_ms").unwrap_or(0);
    let completion = u.opt_int("completion").unwrap_or(0);
    let gen_ms = u.opt_int("gen_ms").unwrap_or(0);
    let per_second = u.opt_float("per_second").unwrap_or(0.0);
    let rate = if gen_ms > 0 && completion > 0 {
        completion as f64 / (gen_ms as f64 / 1000.0)
    } else if per_second > 0.0 {
        per_second
    } else if completion > 0 && ms > 0 {
        completion as f64 / (ms as f64 / 1000.0)
    } else {
        0.0
    };
    if ms == 0 && rate == 0.0 {
        return None;
    }
    let mut model = u.str_or("model", "");
    if model.is_empty() {
        model = fallback_model.to_string();
    }
    Some(TurnFooter {
        mode: if mode.is_empty() {
            "execute".into()
        } else {
            mode.to_string()
        },
        model,
        ms,
        tok_per_s: rate,
        at,
    })
}

fn append_status(items: &mut Vec<Item>, text: &str, outcome: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if let Some(last) = items
        .last_mut()
        .filter(|it| it.kind == "status" && it.content == text && it.outcome == outcome)
    {
        if last.repeat < 2 {
            last.repeat = 2;
        } else {
            last.repeat += 1;
        }
        return;
    }
    items.push(Item {
        kind: "status".into(),
        role: "system".into(),
        content: text.to_string(),
        outcome: outcome.to_string(),
        repeat: 1,
        ..Default::default()
    });
}

fn fmt_tokens(n: i64) -> String {
    if n >= 1000 {
        format!("{:.1}K", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_snapshot_into_rich_items() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.state = json::parse(
            r#"{"agent":"a1","agents":[{"id":"a1","name":"local","model":"m1"}],"config":{"permissions":"full","compact_at":0.8}}"#,
        )
        .unwrap();
        let snap = json::parse(
            r#"{
              "id":"s1","project":"/tmp/p","title":"Faaala mestre","state":"final",
              "fill":36800,"n_ctx":460000,
              "entries":[
                {"seq":1,"kind":"user","content":"Fala mestre","attachments":[{"path":"/tmp/image.png","kind":"image"}]},
                {"seq":2,"kind":"assistant","content":"","tool_calls":[{"id":"c1","function":{"name":"bash","arguments":"{\"command\":\"ls\"}"}}]},
                {"seq":3,"kind":"tool","content":"a.txt","tool_call_id":"c1","tool_name":"bash","exit_code":0,"permission":{"id":"p1","tool":"bash","command":"ls","decision":"once"}},
                {"seq":4,"kind":"assistant","content":"Pronto","reasoning":"pensando","usage":{"total_ms":5000,"per_second":12.5},"at":"2026-12-20T20:00:00Z"}
              ]
            }"#,
        )
        .unwrap();
        m.apply_session(snap);
        assert_eq!(m.title(), "Faaala mestre");
        assert_eq!(m.status, "streaming");
        assert!(m.busy);
        assert_eq!(m.agent_name(), "local");
        assert_eq!(m.model_name(), "m1");
        let kinds: Vec<&str> = m.items.iter().map(|i| i.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec!["user", "tool", "permission", "reasoning", "assistant"]
        );
        assert_eq!(m.items[1].tool_name, "bash");
        assert_eq!(m.items[1].output, "a.txt");
        assert!(!m.items[1].running);
        assert_eq!(m.items[2].outcome, "once");
        let footer = m.items[4].footer.as_ref().unwrap();
        assert_eq!(footer.model, "m1");
        assert_eq!(footer.ms, 5000);
        assert!((footer.tok_per_s - 12.5).abs() < 1e-9);
    }

    #[test]
    fn session_agent_and_policy_override_global_state() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.state = json::parse(
            r#"{"agent":"a1","agents":[{"id":"a1","name":"local","model":"m1","effort":"low"},{"id":"a2","name":"other","model":"m2","effort":"high"}],"config":{"permissions":"full","compact_at":0.8}}"#,
        )
        .unwrap();
        let snap = json::parse(
            r#"{"id":"s1","project":"/tmp/p","state":"idle","agent":"a2","model":"m2","permissions":"ask","entries":[]}"#,
        )
        .unwrap();
        m.pending_agent = Some("a2".into());
        assert_eq!(m.agent_name(), "other");
        assert_eq!(m.model_name(), "m2");
        assert_eq!(m.state.str_or("agent", ""), "a1");
        m.apply_session(snap);
        assert_eq!(m.pending_agent, None);
        assert_eq!(m.agent_name(), "other");
        assert_eq!(m.model_name(), "m2");
        assert_eq!(m.effort(), "high");
        assert_eq!(m.permissions(), "ask");
        // A session snapshot without its own agent falls back to the default.
        let legacy =
            json::parse(r#"{"id":"s2","project":"/tmp/p","state":"idle","entries":[]}"#).unwrap();
        m.apply_session(legacy);
        assert_eq!(m.agent_name(), "local");
        assert_eq!(m.permissions(), "full");
    }

    #[test]
    fn footer_reads_turn_card_and_falls_back_to_timing() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        let snap = json::parse(
            r#"{
              "id":"s2","project":"/tmp/p","state":"idle",
              "entries":[
                {"seq":1,"kind":"user","content":"hi"},
                {"seq":2,"kind":"assistant","content":"hello","meta":{"ms":7200,"tok_per_s":78.5,"model":"local","requests":2},"at":"2026-12-21T10:00:00Z"},
                {"seq":3,"kind":"user","content":"again"},
                {"seq":4,"kind":"assistant","content":"done","usage":{"reported":true,"prompt":100,"completion":200,"first_ms":350,"gen_ms":4000,"total_ms":4400},"at":"2026-12-21T10:01:00Z"}
              ]
            }"#,
        )
        .unwrap();
        m.apply_session(snap);
        let f1 = m.items[1].footer.as_ref().unwrap();
        assert_eq!(f1.ms, 7200);
        assert!((f1.tok_per_s - 78.5).abs() < 1e-9);
        let f2 = m.items[3].footer.as_ref().unwrap();
        assert_eq!(f2.ms, 4400);
        assert!((f2.tok_per_s - 50.0).abs() < 1e-9);
    }

    #[test]
    fn input_history_persists_and_seeds_from_session_entries() {
        let dir = std::env::temp_dir().join(format!("st-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let home = dir.to_string_lossy().to_string();
        let mut m = Model::new(80, 24, "0.6.9", &home);
        m.push_history("first prompt");
        m.push_history("second prompt");
        let mut again = Model::new(80, 24, "0.6.9", &home);
        assert_eq!(again.history.len(), 2);
        assert!(again.recall_history(-1));
        assert_eq!(again.input, "second prompt");
        let snap = json::parse(
            r#"{"id":"s1","entries":[{"seq":1,"kind":"user","content":"older prompt"},{"seq":2,"kind":"user","content":"continue","meta":{"continue":true}}]}"#,
        )
        .unwrap();
        again.seed_history_from_session(&snap);
        assert!(again.history.iter().any(|x| x == "older prompt"));
        assert!(!again.history.iter().any(|x| x == "continue"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_recall_restores_the_draft_text_after_coming_back_down() {
        let mut m = Model::new(80, 24, "0.6.21", "");
        m.push_history("first prompt");
        m.push_history("second prompt");
        m.input = "work in progress".into();
        m.cursor = 4;
        assert!(m.recall_history(-1));
        assert_eq!(m.input, "second prompt");
        assert!(m.recall_history(-1));
        assert_eq!(m.input, "first prompt");
        assert!(m.recall_history(1));
        assert_eq!(m.input, "second prompt");
        assert!(m.recall_history(1));
        assert_eq!(m.input, "work in progress");
        assert_eq!(m.cursor, 4);
        assert_eq!(m.hist_idx, -1);
        assert!(!m.recall_history(1));
    }

    #[test]
    fn switching_mode_keeps_historical_completion_labels() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        let snap = |mode: &str, meta: &str| {
            json::parse(&format!(
                r#"{{"id":"s3","project":"/tmp/p","mode":"{}","state":"idle","entries":[{{"seq":1,"kind":"user","content":"hi"}},{{"seq":2,"kind":"assistant","content":"hello","meta":{}}}]}}"#,
                mode, meta
            ))
            .unwrap()
        };
        m.apply_session(snap("execute", r#"{"ms":1000,"tok_per_s":12,"model":"m"}"#));
        assert_eq!(m.items[1].footer.as_ref().unwrap().mode, "execute");
        // A refresh after switching to plan must not relabel the old reply.
        m.apply_session(snap("plan", r#"{"ms":1000,"tok_per_s":12,"model":"m"}"#));
        assert_eq!(m.items[1].footer.as_ref().unwrap().mode, "execute");
        // An explicit mode stored on the entry wins over the session mode.
        m.apply_session(snap(
            "execute",
            r#"{"ms":1000,"tok_per_s":12,"model":"m","mode":"plan"}"#,
        ));
        assert_eq!(m.items[1].footer.as_ref().unwrap().mode, "plan");
    }

    #[test]
    fn todos_event_updates_session_todos() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.session = Some(
            json::parse(r#"{"id":"s1","todos":[{"content":"old","status":"done"}]}"#).unwrap(),
        );
        m.apply_event(
            &json::parse(r#"{"type":"todos","todos":[{"content":"new","status":"in_progress"}]}"#)
                .unwrap(),
        );
        assert_eq!(
            m.todos(),
            vec![("new".to_string(), "in_progress".to_string())]
        );
        m.apply_event(&json::parse(r#"{"type":"todos","todos":[]}"#).unwrap());
        assert!(m.todos().is_empty());
    }

    #[test]
    fn compacted_event_updates_fill_and_adds_divider() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.fill = 480_000;
        m.apply_event(
            &json::parse(
                r#"{"type":"compacted","before":480000,"after":12000,"summary":"Request: ship it"}"#,
            )
            .unwrap(),
        );
        assert_eq!(m.fill, 12_000);
        let last = m.items.last().unwrap();
        assert_eq!(last.kind, "compaction");
        assert!(last.content.contains("480.0K -> 12.0K"));
    }

    #[test]
    fn done_event_attaches_duration_and_rate() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.apply_event(&json::parse(r#"{"type":"delta","text":"hi"}"#).unwrap());
        m.apply_event(
            &json::parse(
                r#"{"type":"done","model":"local","ms":7200,"tok_per_s":78.5,"finish_reason":"stop"}"#,
            )
            .unwrap(),
        );
        let f = m.items.last().unwrap().footer.as_ref().unwrap();
        assert_eq!(f.model, "local");
        assert_eq!(f.ms, 7200);
        assert!((f.tok_per_s - 78.5).abs() < 1e-9);
    }

    #[test]
    fn folds_stream_events_like_ronto() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.apply_event(&json::parse(r#"{"type":"reasoning","text":"hmm"}"#).unwrap());
        m.apply_event(&json::parse(r#"{"type":"delta","text":"ola"}"#).unwrap());
        assert_eq!(m.items.len(), 2);
        assert_eq!(m.items[0].kind, "reasoning");
        assert_eq!(m.items[1].kind, "assistant");
        assert_eq!(m.items[1].content, "ola");
        m.apply_event(&json::parse(r#"{"type":"delta","text":" mundo"}"#).unwrap());
        assert_eq!(m.items[1].content, "ola mundo");
        m.apply_event(
            &json::parse(
                r#"{"type":"tool_call","id":"c1","name":"read","arguments":"{\"path\":"}"#,
            )
            .unwrap(),
        );
        assert_eq!(m.items.len(), 3);
        assert!(m.items[2].running);
        m.apply_event(
            &json::parse(r#"{"type":"tool_call","id":"c1","arguments":"\"a.txt\"}"}"#).unwrap(),
        );
        assert_eq!(m.items[2].args, "{\"path\":\"a.txt\"}");
        m.apply_event(&json::parse(r#"{"type":"done","status":"idle","fill":100}"#).unwrap());
        assert!(!m.busy);
        assert_eq!(m.status, "idle");
        assert_eq!(m.fill, 100);
    }

    #[test]
    fn message_events_update_streamed_rows_in_place() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.busy = true;
        m.apply_event(&json::parse(r#"{"type":"reasoning","text":"hmm"}"#).unwrap());
        m.apply_event(&json::parse(r#"{"type":"delta","text":"ola"}"#).unwrap());
        m.apply_event(
            &json::parse(
                r#"{"type":"tool_call","id":"c1","name":"read_image","arguments":"{\"path\":\"shot.png\"}"}"#,
            )
            .unwrap(),
        );
        assert_eq!(m.items.len(), 3);
        m.apply_event(
            &json::parse(
                r#"{"type":"message","seq":2,"kind":"assistant","role":"assistant","content":"ola","reasoning":"hmm","tool_calls":[{"id":"c1","type":"function","function":{"name":"read_image","arguments":"{\"path\":\"shot.png\"}"}}]}"#,
            )
            .unwrap(),
        );
        assert_eq!(m.items.len(), 3);
        assert_eq!(m.items[0].seq, 2);
        assert_eq!(m.items[0].id, "r2");
        assert_eq!(m.items[1].seq, 2);
        assert_eq!(m.items[1].id, "a2");
        assert_eq!(m.items[2].id, "c1");
        assert!(m.items[2].running);
        m.apply_event(
            &json::parse(
                r#"{"type":"message","seq":3,"kind":"tool","role":"tool","tool_call_id":"c1","tool_name":"read_image","content":"shot.png, PNG, 1 KB.","attachments":[{"path":"shot.png","kind":"image","mime":"image/png","bytes":33,"file":"f1"}],"meta":{"image":"f1","images":["f1"]}}"#,
            )
            .unwrap(),
        );
        assert_eq!(m.items.len(), 3);
        let tool = m.items.last().unwrap();
        assert!(!tool.running);
        assert_eq!(tool.args, r#"{"path":"shot.png"}"#);
        assert_eq!(tool.output, "shot.png, PNG, 1 KB.");
        assert_eq!(tool.attachments.len(), 1);
        assert_eq!(tool.attachments[0].path, "shot.png");
    }

    #[test]
    fn tool_result_preserves_bash_command_args_and_isolates_next_turn_index() {
        let mut m = Model::new(80, 24, "0.6.14", "");
        m.busy = true;
        m.apply_event(
            &json::parse(
                r#"{"type":"tool_call","index":0,"id":"c1","name":"bash","arguments":"{\"command\":\"cargo test\"}"}"#,
            )
            .unwrap(),
        );
        m.apply_event(
            &json::parse(
                r#"{"type":"message","seq":4,"entry_seq":2,"kind":"assistant","role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"bash","arguments":"{\"command\":\"cargo test\"}"}}]}"#,
            )
            .unwrap(),
        );
        m.apply_event(
            &json::parse(
                r#"{"type":"tool_output","id":"c1","output":"ok","exit_code":0,"truncated":false}"#,
            )
            .unwrap(),
        );
        // Stored tool result carries no arguments field; merging must keep the
        // command args so the row does not collapse to a bare "$".
        m.apply_event(
            &json::parse(
                r#"{"type":"message","seq":6,"entry_seq":3,"kind":"tool","role":"tool","tool_call_id":"c1","tool_name":"bash","content":"ok","exit_code":0}"#,
            )
            .unwrap(),
        );
        assert_eq!(m.items.len(), 1);
        assert_eq!(m.items[0].tool_name, "bash");
        assert_eq!(m.items[0].args, r#"{"command":"cargo test"}"#);
        assert!(!m.items[0].running);
        assert_eq!(m.items[0].exit, Some(0));

        // A second turn's tool call at index 0 must open a fresh row instead of
        // appending into the completed tool call from the previous turn.
        m.apply_event(
            &json::parse(
                r#"{"type":"tool_call","index":0,"id":"c2","name":"bash","arguments":"{\"command\":\"ls\"}"}"#,
            )
            .unwrap(),
        );
        assert_eq!(m.items.len(), 2);
        assert_eq!(m.items[0].args, r#"{"command":"cargo test"}"#);
        assert_eq!(m.items[1].args, r#"{"command":"ls"}"#);
    }

    #[test]
    fn idle_snapshot_and_done_settle_orphaned_running_tools() {
        let mut m = Model::new(80, 24, "0.6.16", "");
        let snap = json::parse(
            r#"{"id":"s1","project":"/tmp/p","state":"idle","entries":[
              {"seq":1,"kind":"user","content":"go"},
              {"seq":2,"kind":"assistant","tool_calls":[
                {"id":"c1","type":"function","function":{"name":"ask_user_question","arguments":"{\"question\":\"a\"}"}},
                {"id":"c2","type":"function","function":{"name":"ask_user_question","arguments":"{\"question\":\"b\"}"}}
              ]},
              {"seq":3,"kind":"tool","tool_call_id":"c1","tool_name":"ask_user_question","content":"Error: the question was cancelled"}
            ]}"#,
        )
        .unwrap();
        m.apply_session(snap);
        assert_eq!(m.items.len(), 3);
        assert!(!m.items[1].running);
        assert!(
            !m.items[2].running,
            "orphaned tool call must not stay running when idle"
        );
        assert!(m.items[2].output.starts_with("not run:"));

        // Streaming tool call left running when `done` arrives also settles.
        m.busy = true;
        m.apply_event(
            &json::parse(r#"{"type":"tool_call","index":0,"id":"c3","name":"bash","arguments":"{\"command\":\"sleep 9\"}"}"#)
                .unwrap(),
        );
        assert!(m.items.last().unwrap().running);
        m.apply_event(&json::parse(r#"{"type":"done","status":"idle","fill":100}"#).unwrap());
        assert!(!m.items.last().unwrap().running);
        assert!(m.items.last().unwrap().output.starts_with("not run:"));
    }

    #[test]
    fn user_message_deduplicates_across_different_hub_channel_seqs() {
        let mut m = Model::new(80, 24, "0.6.14", "");
        // Global "*" channel assigns its own monotonic hub seq (47) while
        // preserving entry_seq (1); session channel replay sends hub seq 1.
        m.apply_event(
            &json::parse(
                r#"{"type":"message","seq":47,"entry_seq":1,"kind":"user","role":"user","content":"first prompt"}"#,
            )
            .unwrap(),
        );
        m.apply_event(
            &json::parse(
                r#"{"type":"message","seq":1,"entry_seq":1,"kind":"user","role":"user","content":"first prompt"}"#,
            )
            .unwrap(),
        );
        let users: Vec<_> = m.items.iter().filter(|it| it.kind == "user").collect();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].seq, 1);
        assert_eq!(users[0].content, "first prompt");
    }

    #[test]
    fn session_refresh_preserves_streaming_rows_and_expanded_cards() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        let snap = json::parse(
            r#"{"id":"s1","project":"/tmp/p","state":"idle","entries":[
              {"seq":1,"kind":"user","content":"hi"},
              {"seq":2,"kind":"assistant","tool_calls":[{"id":"c1","type":"function","function":{"name":"bash","arguments":"{}"}}]},
              {"seq":3,"kind":"tool","tool_call_id":"c1","tool_name":"bash","content":"a\nb\nc\nd\ne\nf\ng\nh\ni\nj"}
            ]}"#,
        )
        .unwrap();
        m.apply_session(snap);
        if let Some(it) = m.items.iter_mut().find(|it| it.id == "c1") {
            it.expanded = true;
        }
        // Mid-turn refresh with no assistant persisted yet keeps the live text.
        m.busy = true;
        m.apply_event(&json::parse(r#"{"type":"reasoning","text":"pensando"}"#).unwrap());
        m.apply_event(&json::parse(r#"{"type":"delta","text":"resposta"}"#).unwrap());
        m.apply_session(
            json::parse(
                r#"{"id":"s1","project":"/tmp/p","state":"executing","entries":[
                  {"seq":1,"kind":"user","content":"hi"},
                  {"seq":2,"kind":"assistant","tool_calls":[{"id":"c1","type":"function","function":{"name":"bash","arguments":"{}"}}]},
                  {"seq":3,"kind":"tool","tool_call_id":"c1","tool_name":"bash","content":"a\nb\nc\nd\ne\nf\ng\nh\ni\nj"}
                ]}"#,
            )
            .unwrap(),
        );
        assert!(m
            .items
            .iter()
            .any(|it| it.kind == "reasoning" && it.content == "pensando"));
        assert!(m
            .items
            .iter()
            .any(|it| it.kind == "assistant" && it.content == "resposta"));
        assert!(m
            .items
            .iter()
            .find(|it| it.id == "c1")
            .map(|it| it.expanded)
            .unwrap_or(false));
    }

    #[test]
    fn retry_event_clears_streamed_rows_and_shows_the_wait() {
        let mut m = Model::new(80, 24, "0.6.21", "");
        m.session_id = "s1".into();
        m.busy = true;
        m.status = "streaming".into();
        m.apply_event(&crate::json::obj(vec![
            ("type", crate::json::s("delta")),
            ("text", crate::json::s("partial answer")),
        ]));
        m.apply_event(&crate::json::obj(vec![
            ("type", crate::json::s("reasoning")),
            ("text", crate::json::s("partial thought")),
        ]));
        assert!(m.items.iter().any(|it| it.kind == "assistant"));
        m.apply_event(&crate::json::obj(vec![
            ("type", crate::json::s("retry")),
            (
                "message",
                crate::json::s("The model server stopped sending for 90 seconds"),
            ),
            ("wait_ms", crate::json::Value::Int(5000)),
            ("attempt", crate::json::Value::Int(1)),
            ("total", crate::json::Value::Int(11)),
        ]));
        assert!(!m
            .items
            .iter()
            .any(|it| it.kind == "assistant" && it.seq == 0));
        assert!(!m.items.iter().any(|it| it.kind == "reasoning"));
        assert!(m.streaming.is_empty() && m.reasoning.is_empty());
        let notice = m.notice.unwrap_or_default();
        assert!(notice.contains("Retrying in 5.0s"), "{}", notice);
        assert!(notice.contains("attempt 1 of 11"), "{}", notice);
        assert!(m
            .items
            .iter()
            .any(|it| it.kind == "status" && it.content.contains("Retrying in 5.0s")));
    }

    #[test]
    fn temporary_notices_auto_expire_and_disarm() {
        let mut m = Model::new(80, 24, "0.6.11", "");
        m.notice = Some("Verbosity set to low".into());
        m.quit_armed = true;
        assert!(!m.sync_notice_expiry());
        assert!(m.notice_expires_at.is_some());
        assert!(m.notice.is_some());

        // Simulate expiry passing.
        m.notice_expires_at = Some(std::time::Instant::now() - std::time::Duration::from_millis(1));
        assert!(m.sync_notice_expiry());
        assert!(m.notice.is_none());
        assert!(!m.quit_armed);

        // "Stopping turn..." stays alive while busy.
        m.busy = true;
        m.notice = Some("Stopping turn...".into());
        assert!(!m.sync_notice_expiry());
        assert!(m.notice_expires_at.is_none());
    }

    #[test]
    fn tool_call_fragments_land_on_one_row() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        // First fragment opens the row; later fragments carry no id on some
        // servers but share the stream index, so they append in place.
        m.apply_event(
            &json::parse(
                r#"{"type":"tool_call","index":0,"id":"call_b","name":"bash","arguments":"{\"command\":\""}"#,
            )
            .unwrap(),
        );
        for piece in ["git", " show", " 55", "f5169"] {
            m.apply_event(
                &json::parse(&format!(
                    r#"{{"type":"tool_call","index":0,"arguments":"{}"}}"#,
                    piece
                ))
                .unwrap(),
            );
        }
        assert_eq!(m.items.len(), 1);
        assert_eq!(m.items[0].kind, "tool");
        assert_eq!(m.items[0].id, "call_b");
        assert_eq!(m.items[0].tool_name, "bash");
        assert_eq!(m.items[0].args, r#"{"command":"git show 55f5169"#);
    }
}
