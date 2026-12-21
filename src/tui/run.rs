//! The terminal event loop: raw mode, key and SSE channels, frame drawing,
//! slash commands, overlays, @ mentions, drafts and the permission docks.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::json::{self, obj, s, Value};
use crate::tui::client::{self, Client};
use crate::tui::keys::{self, Key};
use crate::tui::mentions;
use crate::tui::model::{Model, Overlay};
use crate::tui::theme;
use crate::tui::view;

pub const EFFORT_LEVELS: &[&str] = &["auto", "off", "low", "medium", "high", "xhigh"];

pub struct Options {
    pub base: String,
    pub token: String,
    pub session: String,
    pub project: String,
    pub home_dir: String,
    pub version: String,
}

/// Restores the terminal on drop, including on panic.
struct ScreenGuard {
    raw: Option<crate::term::RawMode>,
}

impl ScreenGuard {
    fn enter() -> Result<ScreenGuard, String> {
        if !crate::term::is_terminal(0) {
            return Err("This is not a terminal: run stharness from a shell or a tmux pane".into());
        }
        let raw = crate::term::RawMode::enter(0)
            .map_err(|e| format!("Put the terminal in raw mode: {}", e))?;
        let mut out = std::io::stdout();
        let _ = out.write_all(
            b"\x1b[?1049h\x1b[?25l\x1b[?2004h\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[>4;2m\x1b[>1u",
        );
        let _ = out.flush();
        Ok(ScreenGuard { raw: Some(raw) })
    }
}

impl Drop for ScreenGuard {
    fn drop(&mut self) {
        let mut out = std::io::stdout();
        let _ = out.write_all(
            b"\x1b[<u\x1b[>4;0m\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[?2004l\x1b[0m\x1b[?25h\x1b[?1049l",
        );
        let _ = out.flush();
        self.raw.take();
    }
}

enum SlashOutcome {
    Handled,
    Quit,
    NotSlash,
}

pub fn run(opt: Options) -> Result<(), String> {
    let guard = ScreenGuard::enter()?;
    let (w, h) = crate::term::size(1, 80, 24);
    let mut m = Model::new(w, h, &opt.version, &opt.home_dir);
    if !opt.project.is_empty() {
        m.project = opt.project.clone();
    }
    let c = Client::new(&opt.base, &opt.token);

    refresh_state(&c, &mut m);
    refresh_project_files(&mut m);
    refresh_mcp(&c, &mut m);
    if !opt.session.is_empty() {
        open_session(&c, &mut m, &opt.session);
    } else {
        refresh_sessions(&c, &mut m);
        if let Some(first) = m
            .sessions
            .iter()
            .find(|x| x.str_or("project", "") == m.project || m.project.is_empty())
        {
            let id = first.str_or("id", "");
            if !id.is_empty() {
                open_session(&c, &mut m, &id);
            } else {
                m.load_draft();
            }
        } else {
            m.load_draft();
        }
    }

    let (evt_tx, mut evt_rx) = channel::<Value>();
    let mut evt_stop = client::start_events(
        opt.base.clone(),
        opt.token.clone(),
        m.session_id.clone(),
        m.session.as_ref().and_then(|s| s.opt_int("last_seq")),
        evt_tx.clone(),
    );
    m.streamed_marker = m.session_id.clone();

    let (key_tx, key_rx) = channel::<Key>();
    spawn_key_reader(key_tx);

    let mut dirty = true;
    let mut last_draw = Instant::now();
    let mut last_telemetry = Instant::now();
    let mut last_clock = Instant::now();
    let mut quit = false;

    while !quit {
        match key_rx.recv_timeout(Duration::from_millis(25)) {
            Ok(k) => {
                handle_key(&c, &mut m, k, &mut quit);
                dirty = true;
            }
            Err(_) => {}
        }
        while let Ok(k) = key_rx.try_recv() {
            handle_key(&c, &mut m, k, &mut quit);
            dirty = true;
        }
        // Messages, tool calls and tool results update rows in place from
        // their SSE frames. Only these rare events need a canonical snapshot;
        // refetching on every frame used to wipe streaming thoughts mid-turn.
        let mut refresh_session = false;
        while let Ok(ev) = evt_rx.try_recv() {
            m.apply_event(&ev);
            match ev.str_or("type", "").as_str() {
                "done" | "compacted" | "mode" | "plan_draft" | "plan" | "todos" | "title"
                | "resync" => refresh_session = true,
                _ => {}
            }
            dirty = true;
        }
        if refresh_session {
            if !m.session_id.is_empty() {
                if let Ok(doc) = c.session(&m.session_id) {
                    m.apply_session(doc);
                }
            }
            dirty = true;
        }
        if last_telemetry.elapsed() > Duration::from_secs(3) {
            last_telemetry = Instant::now();
            refresh_state(&c, &mut m);
            if matches!(m.overlay, Overlay::Mcp { .. }) {
                refresh_mcp(&c, &mut m);
                dirty = true;
            }
        }
        if last_clock.elapsed() > Duration::from_millis(50) || dirty {
            last_clock = Instant::now();
            m.tick = m.tick.wrapping_add(1);
            let (nw, nh) = crate::term::size(1, m.width, m.height);
            if apply_terminal_size(&mut m, nw, nh) {
                // A pane resize while idle must repaint right away, otherwise
                // the old-width frame lingers until some unrelated event.
                dirty = true;
            }
            if dirty || m.busy || m.overlay_changes_theme() {
                if dirty || last_draw.elapsed() > Duration::from_millis(45) {
                    let (frame, rows) = view::render_frame(&m);
                    m.row_item = rows;
                    let mut out = std::io::stdout();
                    let _ = out.write_all(frame.as_bytes());
                    let _ = out.flush();
                    last_draw = Instant::now();
                }
            }
            dirty = false;
        }
        if m.session_id != m.streamed_marker {
            m.streamed_marker = m.session_id.clone();
            evt_stop.store(true, Ordering::Relaxed);
            let (tx, rx2) = channel::<Value>();
            evt_rx = rx2;
            evt_stop = client::start_events(
                opt.base.clone(),
                opt.token.clone(),
                m.session_id.clone(),
                m.session.as_ref().and_then(|s| s.opt_int("last_seq")),
                tx,
            );
        }
    }
    m.remember_draft();
    evt_stop.store(true, Ordering::Relaxed);
    drop(guard);
    Ok(())
}

fn spawn_key_reader(tx: std::sync::mpsc::Sender<Key>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 128];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            if !crate::term::wait_readable(0, Duration::from_millis(80)) {
                // Only a lone ESC becomes a key on timeout; a partial UTF-8 rune
                // stays pending for the bytes still in flight.
                if pending == [0x1b] {
                    let esc = Key::named("esc");
                    if tx.send(esc).is_err() {
                        return;
                    }
                    pending.clear();
                }
                continue;
            }
            let n = unsafe { libc::read(0, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                continue;
            }
            pending.extend_from_slice(&buf[..n as usize]);
            let (keys, used) = keys::parse(&pending);
            if used > 0 {
                pending.drain(..used);
            }
            for k in keys {
                if tx.send(k).is_err() {
                    return;
                }
            }
        }
    });
}

impl Model {
    fn overlay_changes_theme(&self) -> bool {
        matches!(self.overlay, Overlay::Themes { .. })
    }
}

fn refresh_state(c: &Client, m: &mut Model) {
    if let Ok(v) = c.state() {
        m.apply_state(v);
    }
}

fn refresh_sessions(c: &Client, m: &mut Model) {
    if let Ok(v) = c.sessions(&m.project) {
        m.apply_sessions(v);
    }
}

fn refresh_mcp(c: &Client, m: &mut Model) {
    if let Ok(v) = c.mcp() {
        m.apply_mcp(v);
    }
}

fn refresh_project_files(m: &mut Model) {
    if m.project.is_empty() {
        m.project_files.clear();
        return;
    }
    m.project_files = mentions::list_project_files(&m.project, mentions::MAX_MENTION_FILES);
}

fn open_session(c: &Client, m: &mut Model, id: &str) {
    m.remember_draft();
    if let Ok(doc) = c.session(id) {
        m.apply_session(doc);
    }
    m.load_draft();
}

fn new_session(c: &Client, m: &mut Model) {
    m.remember_draft();
    match c.create_session(&m.project) {
        Ok(sess) => {
            m.apply_session(sess);
            refresh_sessions(c, m);
            m.load_draft();
            m.slash_index = 0;
            m.mention_index = 0;
        }
        Err(e) => m.notice = Some(e),
    }
}

fn handle_key(c: &Client, m: &mut Model, k: Key, quit: &mut bool) {
    // Global double-tap Ctrl+C quit: works over overlays and never clears the
    // input or closes open cards on the first press, like ronto.
    if k.is("ctrl-c") {
        if m.quit_armed {
            *quit = true;
        } else {
            m.quit_armed = true;
            m.notice = Some("Press Ctrl+C again to quit".into());
        }
        return;
    }
    m.quit_armed = false;
    if m.overlay != Overlay::None {
        handle_overlay_key(c, m, &k, quit);
        m.tick = m.tick.wrapping_add(1);
        return;
    }
    match k.name.as_str() {
        "esc" => {
            if m.busy {
                if m.stop_armed {
                    request_stop(c, m);
                } else {
                    m.stop_armed = true;
                    m.notice = Some("Press Esc again to stop the turn".into());
                }
            } else {
                m.notice = None;
            }
        }
        "enter" | "shift-enter" => {
            if k.name == "shift-enter" {
                m.insert("\n");
            } else if view::slash_active(m).is_some() {
                if let Some((_, cmds)) = view::slash_active(m) {
                    let idx = m.slash_index.min(cmds.len().saturating_sub(1));
                    let cmd = cmds[idx].0;
                    m.input = cmd.to_string();
                    m.cursor = cmd.chars().count();
                    if send_input(c, m) {
                        *quit = true;
                    }
                }
            } else if m.input.trim().is_empty() {
                answer_selected(c, m);
            } else if send_input(c, m) {
                *quit = true;
            }
        }
        "tab" => {
            if let Some((_, cmds)) = view::slash_active(m) {
                let idx = m.slash_index.min(cmds.len().saturating_sub(1));
                m.input = cmds[idx].0.to_string();
                m.cursor = m.input.chars().count();
                m.slash_index = 0;
            } else if let Some(hits) = view::mention_active(m) {
                let idx = m.mention_index.min(hits.len().saturating_sub(1));
                let path = hits[idx].0.clone();
                if let Some((start, end, _)) = mentions::mention_token(&m.input, m.cursor) {
                    let (out, cur) = mentions::apply_mention(&m.input, start, end, &path, true);
                    m.input = out;
                    m.cursor = cur;
                    m.mention_index = 0;
                }
            }
        }
        "backspace" => {
            m.backspace();
            m.slash_index = 0;
            m.mention_index = 0;
        }
        "delete" => m.delete(),
        "ctrl-w" => m.delete_word_back(),
        "ctrl-u" => {
            m.input.clear();
            m.cursor = 0;
            m.slash_index = 0;
            m.mention_index = 0;
        }
        "ctrl-n" => new_session(c, m),
        "ctrl-s" => {
            refresh_sessions(c, m);
            let idx = m
                .sessions
                .iter()
                .position(|x| x.str_or("id", "") == m.session_id)
                .unwrap_or(0);
            m.overlay = Overlay::Sessions { index: idx };
        }
        "ctrl-x" => {
            refresh_state(c, m);
            m.overlay = Overlay::Commands {
                filter: String::new(),
                index: 0,
            };
        }
        "ctrl-g" => open_git_viewer(c, m),
        "ctrl-t" => m.overlay = Overlay::Drawer { tab: 0 },
        "ctrl-e" => {
            let cur = m.effort();
            let idx = EFFORT_LEVELS
                .iter()
                .position(|l| *l == cur || (cur.is_empty() && *l == "auto"))
                .unwrap_or(0);
            m.overlay = Overlay::Effort { index: idx };
        }
        "shift-tab" => toggle_plan(c, m),
        "up" => {
            if let Some((_, cmds)) = view::slash_active(m) {
                let n = cmds.len();
                m.slash_index = if m.slash_index == 0 {
                    n - 1
                } else {
                    m.slash_index - 1
                };
            } else if let Some(hits) = view::mention_active(m) {
                let n = hits.len();
                m.mention_index = if m.mention_index == 0 {
                    n - 1
                } else {
                    m.mention_index - 1
                };
            } else {
                m.scroll = m.scroll.saturating_add(1);
            }
        }
        "down" => {
            if let Some((_, cmds)) = view::slash_active(m) {
                m.slash_index = (m.slash_index + 1) % cmds.len();
            } else if let Some(hits) = view::mention_active(m) {
                m.mention_index = (m.mention_index + 1) % hits.len();
            } else {
                m.scroll = m.scroll.saturating_sub(1);
            }
        }
        "pageup" => m.scroll = m.scroll.saturating_add(12),
        "pagedown" => m.scroll = m.scroll.saturating_sub(12),
        "left" => m.move_cursor(-1),
        "right" => m.move_cursor(1),
        "home" => m.cursor = 0,
        "end" => m.cursor = m.input.chars().count(),
        "wheel" => {
            if k.button == 64 {
                m.scroll = m.scroll.saturating_add(3);
            } else {
                m.scroll = m.scroll.saturating_sub(3);
            }
        }
        "mouse" => {
            // A left-button release is a single click; SGR sends press then
            // release, so toggling on press would immediately fold back.
            if !k.down && (k.button & 3) == 0 {
                let _ = expand_at(m, k.y);
            }
        }
        "paste" => m.insert(&k.paste),
        _ => {
            if let Some(ch) = k.rune {
                if ch == '\n' {
                    m.insert("\n");
                } else if !ch.is_control() {
                    if m.input.is_empty() {
                        if m.permission.is_some() {
                            match ch {
                                'y' => {
                                    decide_permission(c, m, "once");
                                    return;
                                }
                                'a' => {
                                    decide_permission(c, m, "always");
                                    return;
                                }
                                'd' => {
                                    decide_permission(c, m, "deny");
                                    return;
                                }
                                _ => {}
                            }
                        }
                        if m.question.is_some() && ('1'..='9').contains(&ch) {
                            let idx = (ch as u8 - b'1') as usize;
                            answer_question_index(c, m, idx);
                            return;
                        }
                    }
                    m.insert(&ch.to_string());
                    m.slash_index = 0;
                    m.mention_index = 0;
                }
            }
        }
    }
}

fn output_line_count(s: &str) -> usize {
    s.replace("\r\n", "\n")
        .replace('\r', "")
        .trim_end_matches('\n')
        .split('\n')
        .count()
}

/// Folds or unfolds the card drawn on terminal row y (1-based). Only long tool
/// or proc output and multi-row reasoning thoughts are expandable.
pub fn expand_at(m: &mut Model, y: usize) -> Option<usize> {
    if y < 1 || y > m.row_item.len() {
        return None;
    }
    let idx = m.row_item[y - 1];
    if idx < 0 || idx as usize >= m.items.len() {
        return None;
    }
    let item = &mut m.items[idx as usize];
    match item.kind.as_str() {
        "tool" | "proc" => {
            if output_line_count(&item.output) <= 8 {
                return None;
            }
        }
        "reasoning" => {
            if view::wrapped_line_count(&item.content, 60) <= 1 {
                return None;
            }
        }
        _ => return None,
    }
    item.expanded = !item.expanded;
    Some(idx as usize)
}

/// Applies terminal dimensions to the model; true when anything changed so the
/// caller marks the frame dirty and repaints immediately (tmux pane resize bug).
fn apply_terminal_size(m: &mut Model, width: usize, height: usize) -> bool {
    let width = width.max(24);
    let height = height.max(10);
    if width == m.width && height == m.height {
        return false;
    }
    m.width = width;
    m.height = height;
    true
}

fn toggle_plan(c: &Client, m: &mut Model) {
    let next = if m.mode() == "PLAN" {
        "execute"
    } else {
        "plan"
    };
    if !m.session_id.is_empty() {
        if let Err(e) = c.set_mode(&m.session_id, next) {
            m.notice = Some(e);
        } else if let Ok(doc) = c.session(&m.session_id) {
            m.apply_session(doc);
        }
    } else {
        m.notice = Some("Send a message first to start a session".into());
    }
}

fn decide_permission(c: &Client, m: &mut Model, decision: &str) {
    let Some(p) = m.permission.clone() else {
        return;
    };
    let id = p.str_or("id", "");
    if id.is_empty() {
        return;
    }
    let prefix = if decision == "always" {
        p.str_or("prefix", "")
    } else {
        String::new()
    };
    let b = obj(vec![
        ("decision", s(decision)),
        ("prefix", s(&prefix)),
        ("reason", s("")),
    ]);
    match c.decide(&id, &b) {
        Ok(_) => m.permission = None,
        Err(e) => m.notice = Some(e),
    }
}

fn answer_question_index(c: &Client, m: &mut Model, idx: usize) {
    let Some(q) = m.question.clone() else {
        return;
    };
    let id = q.str_or("id", "");
    let opts = q.get("options").and_then(|o| o.as_arr()).unwrap_or(&[]);
    let Some(opt) = opts.get(idx).and_then(|x| x.str()) else {
        return;
    };
    if id.is_empty() {
        return;
    }
    if let Err(e) = c.answer_question(&id, opt) {
        m.notice = Some(e);
    } else {
        m.question = None;
    }
}

fn answer_selected(c: &Client, m: &mut Model) {
    if m.permission.is_some() {
        decide_permission(c, m, "once");
        return;
    }
    if m.question.is_some() {
        answer_question_index(c, m, 0);
        return;
    }
    if let Some(n) = &m.notice {
        let _ = n;
        m.notice = None;
    }
}

/// Sends the composer text. Returns true when the TUI should quit.
fn send_input(c: &Client, m: &mut Model) -> bool {
    let text = m.input.trim().to_string();
    if text.is_empty() {
        return false;
    }
    if text.starts_with('/') {
        // Clear the composer before running the command so keys typed while a
        // stop request is in flight cannot append into the command and resend
        // it as chat text.
        m.input.clear();
        m.cursor = 0;
        m.slash_index = 0;
        match run_slash(c, m, &text) {
            SlashOutcome::Handled => return false,
            SlashOutcome::Quit => return true,
            SlashOutcome::NotSlash => {
                m.input = text.clone();
                m.cursor = m.input.chars().count();
            }
        }
    }
    let files = mention_files(m, &text);
    m.input.clear();
    m.cursor = 0;
    m.slash_index = 0;
    m.mention_index = 0;
    m.stop_armed = false;
    if m.session_id.is_empty() {
        match c.create_session(&m.project) {
            Ok(sess) => {
                m.apply_session(sess);
                refresh_sessions(c, m);
            }
            Err(e) => {
                m.notice = Some(e);
                return false;
            }
        }
    }
    match c.send(&m.session_id, &text, &files) {
        Ok(_) => {
            m.scroll = 0;
            m.streaming.clear();
            m.reasoning.clear();
            m.busy = true;
            m.notice = None;
        }
        Err(e) => m.notice = Some(e),
    }
    false
}

/// Requests that the daemon stop the running turn without blocking the TUI
/// main loop; the done event clears the notice and busy state when it lands.
fn request_stop(c: &Client, m: &mut Model) {
    m.stop_armed = false;
    if m.session_id.is_empty() {
        return;
    }
    if !m.busy {
        m.notice = Some("No turn is running".into());
        return;
    }
    let client = c.clone();
    let id = m.session_id.clone();
    std::thread::spawn(move || {
        let _ = client.stop(&id);
    });
    m.notice = Some("Stopping turn...".into());
}

fn mention_files(m: &Model, text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tok in text.split_whitespace() {
        let t = tok.trim_start_matches(['(', '[', '"', '\'']);
        let Some(rest) = t.strip_prefix('@') else {
            continue;
        };
        let p = rest.trim_end_matches([')', ']', '"', '\'', ',', '.', ';', ':']);
        if p.is_empty() {
            continue;
        }
        let full = std::path::Path::new(&m.project).join(p);
        if full.is_file() && !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
    }
    out
}

fn slash_text() -> &'static str {
    "slash"
}

fn run_slash(c: &Client, m: &mut Model, text: &str) -> SlashOutcome {
    let (cmd, rest) = match text.split_once(char::is_whitespace) {
        Some((a, b)) => (a, b.trim()),
        None => (text, ""),
    };
    match cmd {
        "/help" => m.overlay = Overlay::Help,
        "/quit" => return SlashOutcome::Quit,
        "/new" => new_session(c, m),
        "/sessions" => {
            refresh_sessions(c, m);
            let idx = m
                .sessions
                .iter()
                .position(|x| x.str_or("id", "") == m.session_id)
                .unwrap_or(0);
            m.overlay = Overlay::Sessions { index: idx };
        }
        "/rename" => {
            if !m.session_id.is_empty() {
                match c.rename(&m.session_id, rest) {
                    Ok(doc) => m.apply_session(doc),
                    Err(e) => m.notice = Some(e),
                }
            } else {
                m.notice = Some("No session to rename".into());
            }
        }
        "/mode" => {
            let next = match rest {
                "plan" => "plan",
                "execute" => "execute",
                _ => {
                    if m.mode() == "PLAN" {
                        "execute"
                    } else {
                        "plan"
                    }
                }
            };
            if !m.session_id.is_empty() {
                if let Err(e) = c.set_mode(&m.session_id, next) {
                    m.notice = Some(e);
                } else if let Ok(doc) = c.session(&m.session_id) {
                    m.apply_session(doc);
                    m.notice = Some(format!("Mode: {}", next));
                }
            } else {
                m.notice = Some("Send a message first to start a session".into());
            }
        }
        "/effort" => {
            if rest.is_empty() {
                let cur = m.effort();
                let idx = EFFORT_LEVELS
                    .iter()
                    .position(|l| *l == cur || (cur.is_empty() && *l == "auto"))
                    .unwrap_or(0);
                m.overlay = Overlay::Effort { index: idx };
            } else if EFFORT_LEVELS.contains(&rest) {
                let v = if rest == "auto" { "" } else { rest };
                if m.session_id.is_empty() {
                    m.notice = Some("Send a message first to start a session".into());
                } else {
                    match c.set_effort(&m.session_id, v) {
                        Ok(_) => {
                            if let Ok(doc) = c.session(&m.session_id) {
                                m.apply_session(doc);
                            }
                            m.notice = Some(format!("Reasoning effort: {}", rest));
                        }
                        Err(e) => m.notice = Some(e),
                    }
                }
            } else {
                m.notice = Some(format!("Effort is one of {}", EFFORT_LEVELS.join(", ")));
            }
        }
        "/perm" => {
            let mode = if rest.is_empty() {
                match m.permissions().as_str() {
                    "ask" => "allowlist".to_string(),
                    "allowlist" => "full".to_string(),
                    _ => "ask".to_string(),
                }
            } else {
                rest.to_string()
            };
            if !matches!(mode.as_str(), "ask" | "allowlist" | "full") {
                m.notice = Some("Permissions is ask, allowlist or full".into());
            } else {
                let body = obj(vec![("permissions", s(&mode))]);
                match c.set_config(&body) {
                    Ok(_) => {
                        refresh_state(c, m);
                        m.notice = Some(format!("Permissions: {}", mode));
                    }
                    Err(e) => m.notice = Some(e),
                }
            }
        }
        "/stop" => request_stop(c, m),
        "/compact" => {
            if !m.session_id.is_empty() {
                if let Err(e) = c.compact(&m.session_id) {
                    m.notice = Some(e);
                }
            }
        }
        "/undo" => {
            if !m.session_id.is_empty() {
                match c.undo(&m.session_id) {
                    Ok(v) => {
                        m.notice = Some(format!(
                            "Undid {} file changes",
                            v.opt_int("undone").unwrap_or(0)
                        ));
                    }
                    Err(e) => m.notice = Some(e),
                }
            }
        }
        "/resend" => {
            if !m.session_id.is_empty() {
                let seq = m
                    .items
                    .iter()
                    .rev()
                    .find(|it| it.kind == "user")
                    .map(|_| last_user_seq(m))
                    .unwrap_or(0);
                match c.resend(&m.session_id, seq) {
                    Ok(_) => m.notice = Some("Resent the last message".into()),
                    Err(e) => m.notice = Some(e),
                }
            }
        }
        "/context" => open_context(m),
        "/diff" => open_git_viewer(c, m),
        "/git" => run_git_slash(c, m, rest),
        "/log" => open_git_log(c, m),
        "/branches" => open_git_branches(c, m),
        "/mcp" => {
            refresh_mcp(c, m);
            m.overlay = Overlay::Mcp { index: 0 };
        }
        "/memory" => match c.memory() {
            Ok(v) => {
                let notes: Vec<String> = v
                    .get("notes")
                    .and_then(|x| x.as_arr())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.str().map(|t| t.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut text = notes
                    .iter()
                    .map(|n| format!("- {}", n))
                    .collect::<Vec<_>>()
                    .join("\n");
                if let Some(p) = v.opt_str("problem") {
                    if !p.is_empty() {
                        text = format!("{}\n\n(problem: {})", text, p);
                    }
                }
                open_text_viewer(m, "Memory", "Notes remembered for new conversations", &text);
            }
            Err(e) => m.notice = Some(e),
        },
        "/allowlist" => match c.allowlist(&m.project) {
            Ok(v) => {
                let prefixes: Vec<String> = v
                    .get("prefixes")
                    .and_then(|x| x.as_arr())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.str().map(|t| t.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let text = if prefixes.is_empty() {
                    "(no allowed prefixes yet)".to_string()
                } else {
                    prefixes.join("\n")
                };
                open_text_viewer(m, "Allowlist", &m.project.clone(), &text);
            }
            Err(e) => m.notice = Some(e),
        },
        "/theme" => {
            if rest.is_empty() {
                m.pending_theme_original = Some(m.theme.name.clone());
                m.overlay = Overlay::Themes {
                    index: m.theme_index,
                };
            } else if m.select_theme(rest) {
                m.save_theme();
                m.notice = Some(format!("Theme: {}", m.theme.name));
            } else {
                m.notice = Some(format!("No theme named {}", rest));
            }
        }
        "/theme-export" => {
            if m.themes_dir.is_empty() {
                m.notice = Some("No state directory to export into".into());
            } else {
                match theme::export_theme_template(&m.themes_dir, &m.theme) {
                    Ok(path) => m.notice = Some(format!("Exported {}", path)),
                    Err(e) => m.notice = Some(e),
                }
            }
        }
        "/project" => {
            if rest.is_empty() {
                refresh_state(c, m);
                m.overlay = Overlay::Projects { index: 0 };
            } else {
                match c.add_project(rest) {
                    Ok(_) => {
                        m.remember_draft();
                        refresh_state(c, m);
                        m.project = std::fs::canonicalize(rest)
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_else(|_| rest.to_string());
                        m.session = None;
                        m.session_id.clear();
                        m.items.clear();
                        refresh_project_files(m);
                        refresh_sessions(c, m);
                        m.load_draft();
                        m.notice = Some(format!("Project: {}", m.project_name()));
                    }
                    Err(e) => m.notice = Some(e),
                }
            }
        }
        "/agent" => {
            refresh_state(c, m);
            m.overlay = Overlay::Agents { index: 0 };
        }
        "/status" => open_context(m),
        "/todos" => m.overlay = Overlay::Drawer { tab: 0 },
        "/ps" => m.overlay = Overlay::Drawer { tab: 2 },
        "/queue" => {
            m.notice = Some("No queued prompts".into());
        }
        "/model" => {
            let model = m.model_name();
            if model.is_empty() {
                m.notice = Some("No model configured (/agent)".into());
            } else {
                m.notice = Some(format!("Model: {} · /agent switches it", model));
            }
        }
        "/settings" => open_context(m),
        "/tools" => {
            let toolset = m
                .state
                .get("config")
                .and_then(|x| x.opt_str("toolset"))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "full".to_string());
            m.notice = Some(format!("Toolset: {}", toolset));
        }
        "/verbosity" => {
            if rest.is_empty() {
                m.notice = Some(format!("Verbosity: {} (low, medium, high)", m.verbosity));
            } else if ["low", "medium", "high"].contains(&rest) {
                m.verbosity = rest.to_string();
                if !m.home_dir.is_empty() {
                    let _ = std::fs::create_dir_all(&m.home_dir);
                    let _ = std::fs::write(
                        format!("{}/tui-verbosity", m.home_dir),
                        format!("{}\n", rest),
                    );
                }
                m.notice = Some(format!("Verbosity: {}", rest));
            } else {
                m.notice = Some("Verbosity is one of low, medium, high".into());
            }
        }
        "/attach" | "/paste" => {
            m.notice = Some(format!("{}: attach files with @path in the composer", cmd));
        }
        "/execute" => {
            if !m.session_id.is_empty() {
                if let Err(e) = c.set_mode(&m.session_id, "execute") {
                    m.notice = Some(e);
                } else if let Ok(doc) = c.session(&m.session_id) {
                    m.apply_session(doc);
                }
            } else {
                m.notice = Some("Send a message first to start a session".into());
            }
        }
        "/plan" => {
            if !m.session_id.is_empty() {
                if let Err(e) = c.set_mode(&m.session_id, "plan") {
                    m.notice = Some(e);
                } else if let Ok(doc) = c.session(&m.session_id) {
                    m.apply_session(doc);
                }
            } else {
                m.notice = Some("Send a message first to start a session".into());
            }
        }
        "/update" => {
            let client = crate::update::Client::new(&m.home_dir);
            match client.check(crate::VERSION) {
                Ok(info) => {
                    if info.available {
                        m.notice = Some(format!(
                            "Update available {} -> {}: run `stharness update`",
                            info.current, info.latest
                        ));
                    } else {
                        m.notice = Some(format!("stharness is up to date ({})", info.current));
                    }
                }
                Err(e) => m.notice = Some(format!("Update check failed: {}", e)),
            }
        }
        _ => return SlashOutcome::NotSlash,
    }
    let _ = slash_text();
    SlashOutcome::Handled
}

fn last_user_seq(m: &Model) -> i64 {
    let Some(sess) = &m.session else {
        return 0;
    };
    let entries = sess.get("entries").and_then(|x| x.as_arr()).unwrap_or(&[]);
    let mut seq = 0;
    for e in entries {
        if e.str_or("kind", "") == "user" {
            seq = e.opt_int("seq").unwrap_or(seq);
        }
    }
    seq
}

fn open_text_viewer(m: &mut Model, title: &str, subtitle: &str, text: &str) {
    let lines: Vec<String> = if text.trim().is_empty() {
        vec!["(empty)".to_string()]
    } else {
        text.split('\n').map(|l| l.to_string()).collect()
    };
    m.overlay = Overlay::Viewer {
        kind: "text".into(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        lines,
        scroll: 0,
    };
}

fn open_context(m: &mut Model) {
    let mut lines = Vec::new();
    lines.push(format!("Session   {}", m.session_id));
    lines.push(format!("Project   {}", m.project));
    lines.push(format!("Mode      {}", m.mode()));
    lines.push(format!("Agent     {}", m.agent_name()));
    lines.push(format!("Model     {}", m.model_name()));
    let effort = m.effort();
    lines.push(format!(
        "Effort    {}",
        if effort.is_empty() {
            "auto".to_string()
        } else {
            effort
        }
    ));
    lines.push(format!("Policy    {}", m.permissions()));
    lines.push(format!("Status    {}", m.status));
    if m.n_ctx > 0 {
        let pct = (m.fill * 100 / m.n_ctx.max(1)).clamp(0, 100);
        lines.push(format!("Context   {}% ({}/{})", pct, m.fill, m.n_ctx));
    } else {
        lines.push(format!("Context   {} tokens", m.fill));
    }
    if !m.mcp_servers.is_empty() {
        lines.push(format!(
            "MCP       {} servers configured",
            m.mcp_servers.len()
        ));
    }
    m.overlay = Overlay::Viewer {
        kind: "context".into(),
        title: "Context".into(),
        subtitle: "Session, model, fill and policy".into(),
        lines,
        scroll: 0,
    };
}

fn panel(m: &mut Model, kind: &str, title: &str, subtitle: &str, lines: Vec<String>) {
    m.overlay = Overlay::Viewer {
        kind: kind.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        lines,
        scroll: 0,
    };
}

fn open_git_viewer(c: &Client, m: &mut Model) {
    if m.project.is_empty() {
        m.notice = Some("Choose a project first with /project".into());
        return;
    }
    let v = match c.git_status(&m.project) {
        Ok(v) => v,
        Err(e) => {
            m.notice = Some(e);
            return;
        }
    };
    let mut lines: Vec<String> = Vec::new();
    let mut sub = m.project_name();
    let available = v.opt_bool("available").unwrap_or(false);
    let repo = v.opt_bool("repo").unwrap_or(false);
    if !available {
        lines.push("Git is not available on this machine.".into());
    } else if !repo {
        lines.push("This project folder is not a git repository.".into());
        lines.push("Press i to initialize one, or run /git init.".into());
    } else {
        let st = v.get("status").cloned().unwrap_or(Value::Null);
        let branch =
            if st.str_or("branch", "").is_empty() && st.opt_bool("detached").unwrap_or(false) {
                format!("HEAD@{}", st.str_or("head", ""))
            } else {
                st.str_or("branch", "")
            };
        let staged = st.get("staged").and_then(|x| x.as_arr()).unwrap_or(&[]);
        let unstaged = st.get("unstaged").and_then(|x| x.as_arr()).unwrap_or(&[]);
        sub = format!(
            "Branch {} · {} staged · {} unstaged",
            if branch.is_empty() {
                "(none)"
            } else {
                branch.as_str()
            },
            staged.len(),
            unstaged.len()
        );
        if !staged.is_empty() {
            lines.push("Staged changes".into());
            for f in staged {
                lines.push(format!(
                    "  {:<10} {} +{} -{}",
                    f.str_or("state", ""),
                    f.str_or("path", ""),
                    f.opt_int("added").unwrap_or(0),
                    f.opt_int("removed").unwrap_or(0)
                ));
            }
            lines.push(String::new());
        }
        if !unstaged.is_empty() {
            lines.push("Unstaged changes".into());
            for f in unstaged {
                lines.push(format!(
                    "  {:<10} {} +{} -{}",
                    f.str_or("state", ""),
                    f.str_or("path", ""),
                    f.opt_int("added").unwrap_or(0),
                    f.opt_int("removed").unwrap_or(0)
                ));
            }
            lines.push(String::new());
        }
        match c.git_patch(&m.project) {
            Ok(p) => {
                let patch = p.str_or("patch", "");
                if !patch.trim().is_empty() {
                    lines.push("Unified diff".into());
                    for l in patch.trim_end_matches('\n').split('\n') {
                        lines.push(l.to_string());
                    }
                } else if staged.is_empty() && unstaged.is_empty() {
                    lines.push("Working tree clean.".into());
                }
            }
            Err(e) => lines.push(format!("Diff failed: {}", e)),
        }
        if let Ok(lg) = c.git_log(&m.project) {
            let commits = lg.get("commits").and_then(|x| x.as_arr()).unwrap_or(&[]);
            if !commits.is_empty() {
                lines.push(String::new());
                lines.push("Recent commits".into());
                for cc in commits.iter().take(12) {
                    let short = {
                        let sh = cc.str_or("short", "");
                        if sh.is_empty() {
                            cc.str_or("hash", "").chars().take(7).collect::<String>()
                        } else {
                            sh
                        }
                    };
                    lines.push(format!(
                        "  {} {} — {}",
                        short,
                        cc.str_or("subject", ""),
                        cc.str_or("author", "")
                    ));
                }
            }
        }
    }
    panel(m, "diff", "Git diff", &sub, lines);
}

fn open_git_log(c: &Client, m: &mut Model) {
    if m.project.is_empty() {
        m.notice = Some("Choose a project first with /project".into());
        return;
    }
    match c.git_log(&m.project) {
        Ok(lg) => {
            let commits = lg.get("commits").and_then(|x| x.as_arr()).unwrap_or(&[]);
            let mut lines: Vec<String> = Vec::new();
            if commits.is_empty() {
                lines.push("No commits yet.".into());
            }
            for cc in commits {
                lines.push(format!(
                    "{} {} — {} ({}){}",
                    cc.str_or("short", ""),
                    cc.str_or("subject", ""),
                    cc.str_or("author", ""),
                    cc.opt_int("when").unwrap_or(0),
                    if cc.opt_bool("pushed").unwrap_or(false) {
                        ""
                    } else {
                        " unpushed"
                    }
                ));
                let body = cc.str_or("body", "");
                if !body.is_empty() {
                    for l in body.split('\n') {
                        lines.push(format!("    {}", l));
                    }
                }
            }
            panel(m, "log", "Git log", &m.project_name(), lines);
        }
        Err(e) => m.notice = Some(e),
    }
}

fn open_git_branches(c: &Client, m: &mut Model) {
    if m.project.is_empty() {
        m.notice = Some("Choose a project first with /project".into());
        return;
    }
    match c.git_branches(&m.project) {
        Ok(v) => {
            let mut lines = Vec::new();
            let local = v.get("local").and_then(|x| x.as_arr()).unwrap_or(&[]);
            if local.is_empty() {
                lines.push("No branches yet.".into());
            }
            for b in local {
                lines.push(format!(
                    "{}{} {}{}{}",
                    if b.opt_bool("current").unwrap_or(false) {
                        "* "
                    } else {
                        "  "
                    },
                    b.str_or("name", ""),
                    b.str_or("upstream", ""),
                    if b.opt_int("ahead").unwrap_or(0) != 0 || b.opt_int("behind").unwrap_or(0) != 0
                    {
                        format!(
                            " ahead {} behind {}",
                            b.opt_int("ahead").unwrap_or(0),
                            b.opt_int("behind").unwrap_or(0)
                        )
                    } else {
                        String::new()
                    },
                    ""
                ));
            }
            let remote = v.get("remote").and_then(|x| x.as_arr()).unwrap_or(&[]);
            if !remote.is_empty() {
                lines.push(String::new());
                lines.push("Remote branches".into());
                for r in remote {
                    if let Some(name) = r.str() {
                        lines.push(format!("  {}", name));
                    }
                }
            }
            panel(m, "branches", "Git branches", &m.project_name(), lines);
        }
        Err(e) => m.notice = Some(e),
    }
}

fn run_git_slash(c: &Client, m: &mut Model, rest: &str) {
    if m.project.is_empty() {
        m.notice = Some("Choose a project first with /project".into());
        return;
    }
    let (op, arg) = match rest.split_once(char::is_whitespace) {
        Some((a, b)) => (a, b.trim()),
        None => (rest, ""),
    };
    let project = m.project.clone();
    if op.is_empty() {
        open_git_viewer(c, m);
        return;
    }
    let mut body_fields: Vec<(&str, Value)> = vec![("project", s(&project))];
    match op {
        "stage" | "unstage" | "discard" => {
            let paths: Vec<Value> = if arg.is_empty() {
                Vec::new()
            } else {
                arg.split_whitespace().map(|x| s(x)).collect()
            };
            body_fields.push(("paths", Value::Arr(paths)));
        }
        "commit" => {
            if arg.is_empty() {
                m.notice = Some("Usage: /git commit <message>".into());
                return;
            }
            body_fields.push(("message", s(arg)));
        }
        "init" | "undo" | "fetch" | "pull" | "push" | "stash" => {}
        "checkout" => {
            body_fields.push(("branch", s(arg)));
        }
        other => {
            m.notice = Some(format!("Unknown git action {}", other));
            return;
        }
    }
    let body = obj(body_fields);
    match c.git_action(op, &body) {
        Ok(_) => {
            m.notice = Some(format!("Git {}", op));
            open_git_viewer(c, m);
        }
        Err(e) => m.notice = Some(e),
    }
}

fn toggle_mcp(c: &Client, m: &mut Model, index: usize) {
    let Some(Value::Obj(fields)) = m.mcp_servers.get(index).cloned() else {
        return;
    };
    let mut next: Vec<(String, Value)> = Vec::new();
    let mut found = false;
    for (k, v) in fields {
        if k == "enabled" {
            let cur = v.bool().unwrap_or(true);
            next.push((k, Value::Bool(!cur)));
            found = true;
        } else {
            next.push((k, v));
        }
    }
    if !found {
        next.push(("enabled".into(), Value::Bool(false)));
    }
    let mut servers: Vec<Value> = m.mcp_servers.clone();
    servers[index] = Value::Obj(next);
    match c.put_mcp(&Value::Arr(servers)) {
        Ok(v) => {
            m.apply_mcp(v);
            m.notice = Some("Saved MCP servers".into());
        }
        Err(e) => m.notice = Some(e),
    }
}

fn probe_mcp(c: &Client, m: &mut Model, index: usize) {
    let Some(srv) = m.mcp_servers.get(index).cloned() else {
        return;
    };
    match c.probe_mcp(&srv) {
        Ok(v) => {
            if v.opt_bool("ok").unwrap_or(false) {
                let tools = v
                    .get("tools")
                    .and_then(|x| x.as_arr())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let si = v.get("server").cloned().unwrap_or(Value::Null);
                m.notice = Some(format!(
                    "MCP ok: {} {} ({} tools)",
                    si.str_or("name", ""),
                    si.str_or("version", ""),
                    tools
                ));
            } else {
                m.notice = Some(format!("MCP test: {}", v.str_or("error", "failed")));
            }
        }
        Err(e) => m.notice = Some(e),
    }
    refresh_mcp(c, m);
}

fn handle_overlay_key(c: &Client, m: &mut Model, k: &Key, quit: &mut bool) {
    match m.overlay.clone() {
        Overlay::Help => {
            if matches!(k.name.as_str(), "esc" | "enter" | "q") || k.is("q") {
                m.overlay = Overlay::None;
            }
        }
        Overlay::Themes { index } => match k.name.as_str() {
            "up" => {
                let i = if index == 0 {
                    m.themes.len() - 1
                } else {
                    index - 1
                };
                m.overlay = Overlay::Themes { index: i };
                m.theme_index = i;
                m.theme = m.themes[i].clone();
            }
            "down" => {
                let i = (index + 1) % m.themes.len();
                m.overlay = Overlay::Themes { index: i };
                m.theme_index = i;
                m.theme = m.themes[i].clone();
            }
            "enter" => {
                m.save_theme();
                m.overlay = Overlay::None;
            }
            "esc" => {
                if let Some(orig) = m.pending_theme_original.clone() {
                    m.select_theme(&orig);
                }
                m.overlay = Overlay::None;
            }
            _ => {}
        },
        Overlay::Sessions { index } => match k.name.as_str() {
            "up" => {
                m.overlay = Overlay::Sessions {
                    index: index.saturating_sub(1),
                };
            }
            "down" => {
                let i = (index + 1).min(m.sessions.len().saturating_sub(1));
                m.overlay = Overlay::Sessions { index: i };
            }
            "enter" => {
                if let Some(s) = m.sessions.get(index) {
                    let id = s.str_or("id", "");
                    if !id.is_empty() {
                        open_session(c, m, &id);
                    }
                }
                m.overlay = Overlay::None;
            }
            "esc" => m.overlay = Overlay::None,
            _ => {}
        },
        Overlay::Projects { index } => match k.name.as_str() {
            "up" => {
                m.overlay = Overlay::Projects {
                    index: index.saturating_sub(1),
                }
            }
            "down" => {
                let n = m
                    .state
                    .get("projects")
                    .and_then(|p| p.as_arr())
                    .map(|a| a.len())
                    .unwrap_or(0);
                m.overlay = Overlay::Projects {
                    index: (index + 1).min(n.saturating_sub(1)),
                };
            }
            "enter" => {
                let target: Option<String> = m
                    .state
                    .get("projects")
                    .and_then(|x| x.as_arr())
                    .and_then(|a| a.get(index))
                    .and_then(|x| x.str())
                    .map(|x| x.to_string());
                if let Some(p) = target {
                    m.remember_draft();
                    m.project = p;
                    m.session = None;
                    m.session_id.clear();
                    m.items.clear();
                    refresh_project_files(m);
                    refresh_sessions(c, m);
                    m.load_draft();
                }
                m.overlay = Overlay::None;
            }
            "esc" => m.overlay = Overlay::None,
            _ => {}
        },
        Overlay::Agents { index } => match k.name.as_str() {
            "up" => {
                m.overlay = Overlay::Agents {
                    index: index.saturating_sub(1),
                };
            }
            "down" => {
                let n = m
                    .state
                    .get("agents")
                    .and_then(|p| p.as_arr())
                    .map(|a| a.len())
                    .unwrap_or(0);
                m.overlay = Overlay::Agents {
                    index: (index + 1).min(n.saturating_sub(1)),
                };
            }
            "enter" => {
                if let Some(a) = m
                    .state
                    .get("agents")
                    .and_then(|x| x.as_arr())
                    .and_then(|a| a.get(index))
                {
                    let id = a.str_or("id", "");
                    if !id.is_empty() {
                        match c.select_agent(&id) {
                            Ok(_) => refresh_state(c, m),
                            Err(e) => m.notice = Some(e),
                        }
                    }
                }
                m.overlay = Overlay::None;
            }
            "esc" => m.overlay = Overlay::None,
            _ => {}
        },
        Overlay::Commands { filter, index } => {
            let cmds = view::palette_filtered(m, &filter);
            match k.name.as_str() {
                "esc" => m.overlay = Overlay::None,
                "up" => {
                    let i = index.saturating_sub(1);
                    m.overlay = Overlay::Commands { filter, index: i };
                }
                "down" => {
                    let i = (index + 1).min(cmds.len().saturating_sub(1));
                    m.overlay = Overlay::Commands { filter, index: i };
                }
                "enter" => {
                    let cmd = cmds
                        .get(index.min(cmds.len().saturating_sub(1)))
                        .map(|c| c.slash.clone())
                        .unwrap_or_default();
                    m.overlay = Overlay::None;
                    if !cmd.is_empty() {
                        match run_slash(c, m, &cmd) {
                            SlashOutcome::Quit => *quit = true,
                            _ => {}
                        }
                    }
                }
                _ => {
                    if let Some(ch) = k.rune {
                        let mut f = filter;
                        if !ch.is_control() {
                            if ch == '/' && f.is_empty() {
                                f.push(ch);
                            } else if ch != '/' {
                                f.push(ch);
                            }
                            m.overlay = Overlay::Commands {
                                filter: f,
                                index: 0,
                            };
                        }
                    }
                }
            }
        }
        Overlay::Viewer {
            kind,
            title,
            subtitle,
            lines,
            scroll,
        } => match k.name.as_str() {
            "esc" => m.overlay = Overlay::None,
            "up" => {
                m.overlay = Overlay::Viewer {
                    kind,
                    title,
                    subtitle,
                    lines,
                    scroll: scroll.saturating_sub(1),
                };
            }
            "down" => {
                m.overlay = Overlay::Viewer {
                    kind,
                    title,
                    subtitle,
                    lines,
                    scroll: (scroll + 1).min(lines_len(&m.overlay, 0)),
                };
            }
            "pageup" => {
                m.overlay = Overlay::Viewer {
                    kind,
                    title,
                    subtitle,
                    lines,
                    scroll: scroll.saturating_sub(12),
                };
            }
            "pagedown" => {
                let max = lines.len().saturating_sub(4).max(1);
                m.overlay = Overlay::Viewer {
                    kind,
                    title,
                    subtitle,
                    lines,
                    scroll: (scroll + 12).min(max),
                };
            }
            _ if k.is("r") && kind == "diff" => open_git_viewer(c, m),
            _ if k.is("i") && kind == "diff" => {
                let body = obj(vec![("project", s(&m.project))]);
                match c.git_action("init", &body) {
                    Ok(_) => {
                        m.notice = Some("Initialized repository".into());
                        open_git_viewer(c, m);
                    }
                    Err(e) => m.notice = Some(e),
                }
            }
            _ => {}
        },
        Overlay::Mcp { index } => match k.name.as_str() {
            "esc" => m.overlay = Overlay::None,
            "up" => {
                m.overlay = Overlay::Mcp {
                    index: index.saturating_sub(1),
                };
            }
            "down" => {
                let n = m.mcp_servers.len();
                m.overlay = Overlay::Mcp {
                    index: (index + 1).min(n.saturating_sub(1)),
                };
            }
            "enter" | " " => {
                toggle_mcp(c, m, index);
            }
            _ if k.is(" ") => toggle_mcp(c, m, index),
            _ if k.is("t") => probe_mcp(c, m, index),
            _ if k.is("r") => refresh_mcp(c, m),
            _ => {}
        },
        Overlay::Drawer { tab } => match k.name.as_str() {
            "esc" => m.overlay = Overlay::None,
            "tab" | "right" => m.overlay = Overlay::Drawer { tab: (tab + 1) % 3 },
            "shift-tab" | "left" => m.overlay = Overlay::Drawer { tab: (tab + 2) % 3 },
            _ if k.is("q") => m.overlay = Overlay::None,
            _ => {}
        },
        Overlay::Effort { index } => match k.name.as_str() {
            "esc" => m.overlay = Overlay::None,
            "up" => {
                m.overlay = Overlay::Effort {
                    index: index.saturating_sub(1),
                };
            }
            "down" => {
                m.overlay = Overlay::Effort {
                    index: (index + 1).min(EFFORT_LEVELS.len() - 1),
                };
            }
            "enter" => {
                let level = EFFORT_LEVELS[index.min(EFFORT_LEVELS.len() - 1)];
                let v = if level == "auto" { "" } else { level };
                let target = m.session_id.clone();
                if target.is_empty() {
                    m.notice = Some("Send a message first to start a session".into());
                } else {
                    match c.set_effort(&target, v) {
                        Ok(_) => {
                            if let Ok(doc) = c.session(&target) {
                                m.apply_session(doc);
                            }
                            m.notice = Some(format!("Reasoning effort: {}", level));
                        }
                        Err(e) => m.notice = Some(e),
                    }
                }
                m.overlay = Overlay::None;
            }
            _ => {}
        },
        Overlay::None => {}
    }
}

fn lines_len(over: &Overlay, fallback: usize) -> usize {
    match over {
        Overlay::Viewer { lines, .. } => lines.len().saturating_sub(4).max(1),
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_resize_marks_frame_changed() {
        let mut m = Model::new(60, 20, "0.6.0", "");
        assert!(!apply_terminal_size(&mut m, 60, 20));
        assert!(apply_terminal_size(&mut m, 100, 30));
        assert_eq!((m.width, m.height), (100, 30));
        assert!(!apply_terminal_size(&mut m, 100, 30));
        let (frame, _) = view::render_frame(&m);
        for row in 1..=30 {
            assert!(
                frame.contains(&format!("\x1b[{};1H\x1b[48;2;18;16;18m", row)),
                "row {} was not repainted at the new size",
                row
            );
        }
    }

    #[test]
    fn slash_recognises_commands() {
        let cmds = view::slash_commands();
        assert!(cmds.iter().any(|(c, _)| *c == "/theme"));
        assert!(cmds.iter().any(|(c, _)| *c == "/diff"));
        assert!(cmds.iter().any(|(c, _)| *c == "/mcp"));
    }

    #[test]
    fn double_ctrl_c_arms_notice_then_quits_even_over_overlay() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.overlay = Overlay::Help;
        let mut quit = false;
        let kitty = |raw: &[u8]| keys::parse(raw).0.remove(0);
        handle_key(&c, &mut m, kitty(b"\x1b[99;5u"), &mut quit);
        assert!(!quit);
        assert!(m.quit_armed);
        assert_eq!(m.notice.as_deref(), Some("Press Ctrl+C again to quit"));
        handle_key(&c, &mut m, kitty(b"\x1b[99;5u"), &mut quit);
        assert!(quit);
    }

    #[test]
    fn click_expands_a_tool_card_through_row_ownership() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.items.push(crate::tui::model::Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: r#"{"command":"seq 1 10"}"#.into(),
            output: (1..=10)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            ..Default::default()
        });
        let (_, rows) = view::render_frame(&m);
        m.row_item = rows;
        let click_row = m
            .row_item
            .iter()
            .position(|owner| *owner == 0)
            .expect("tool card has owned rows")
            + 1;
        assert_eq!(expand_at(&mut m, click_row), Some(0));
        assert!(m.items[0].expanded);
        let (_, rows) = view::render_frame(&m);
        m.row_item = rows;
        assert_eq!(expand_at(&mut m, click_row), Some(0));
        assert!(!m.items[0].expanded);
    }

    #[test]
    fn click_ignores_short_cards_and_chrome() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.items.push(crate::tui::model::Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            output: "1".into(),
            ..Default::default()
        });
        let (_, rows) = view::render_frame(&m);
        m.row_item = rows;
        let click_row = m.row_item.iter().position(|o| *o == 0).unwrap() + 1;
        assert_eq!(expand_at(&mut m, click_row), None);
        assert!(!m.items[0].expanded);
        assert_eq!(expand_at(&mut m, 1), None);
    }

    #[test]
    fn mouse_release_click_toggles_expandable_card() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.items.push(crate::tui::model::Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            output: (1..=12)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            ..Default::default()
        });
        let (_, rows) = view::render_frame(&m);
        m.row_item = rows;
        let y = m.row_item.iter().position(|o| *o == 0).unwrap() + 1;
        let mut click = Key::named("mouse");
        click.y = y;
        click.button = 0;
        click.down = false;
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut quit = false;
        handle_key(&c, &mut m, click, &mut quit);
        assert!(m.items[0].expanded);
    }

    #[test]
    fn mention_files_collects_existing_paths() {
        let dir = std::env::temp_dir().join(format!("st-tui-mention-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hi").unwrap();
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.project = dir.to_string_lossy().to_string();
        let files = mention_files(&m, "read @a.txt and a@b.com");
        assert_eq!(files, vec!["a.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_command_is_async_and_clears_the_composer() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.session_id = "s1".into();
        m.busy = true;
        m.input = "/stop".into();
        m.cursor = 5;
        let key = keys::parse(b"\r").0.remove(0);
        let mut quit = false;
        let started = Instant::now();
        handle_key(&c, &mut m, key, &mut quit);
        assert!(started.elapsed() < Duration::from_millis(250));
        assert!(!quit);
        assert!(m.input.is_empty());
        assert_eq!(m.notice.as_deref(), Some("Stopping turn..."));
        assert!(!m.stop_armed);
    }
}
