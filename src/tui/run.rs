//! The terminal event loop: raw mode, key and SSE channels, frame drawing,
//! slash commands, overlays, @ mentions, drafts and the permission docks.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::json::{self, obj, s, Value};
use crate::tui::attach;
use crate::tui::client::{self, Client};
use crate::tui::keys::{self, Key};
use crate::tui::mentions;
use crate::tui::model::{verbosity_label, Model, Overlay};
use crate::tui::selection;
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
    // tmux already wraps client redraws in DEC 2026 on terminals that support
    // it; nested per-frame sync updates make tmux repaint whole lines and
    // flash when switching panes or sessions.
    m.sync_updates = std::env::var_os("TMUX").is_none();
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

    let (mut evt_rx, mut evt_stop) = if !m.session_id.is_empty() {
        let (tx, rx) = channel::<Value>();
        let stop = client::start_events(
            opt.base.clone(),
            opt.token.clone(),
            m.session_id.clone(),
            m.session.as_ref().and_then(|s| s.opt_int("last_seq")),
            tx,
        );
        (rx, stop)
    } else {
        let (_tx, rx) = channel::<Value>();
        (
            rx,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
    };
    m.streamed_marker = m.session_id.clone();

    let (bg_tx, bg_rx) = channel::<Value>();
    m.bg_tx = Some(bg_tx);

    let (key_tx, key_rx) = channel::<Key>();
    spawn_key_reader(key_tx);

    const FRAME_INTERVAL: Duration = Duration::from_millis(50);
    let state_inflight = Arc::new(AtomicBool::new(false));
    let mut dirty = true;
    let mut immediate_dirty = true;
    let mut last_draw = Instant::now();
    let mut last_telemetry = Instant::now();
    let mut last_clock = Instant::now();
    let mut last_rows: Vec<String> = Vec::new();
    let mut last_size: Option<(usize, usize)> = None;
    let mut quit = false;

    while !quit {
        // User input and terminal transitions paint immediately; streaming SSE
        // bursts coalesce into at most one paint per FRAME_INTERVAL (~20 FPS).
        let wait = if immediate_dirty {
            None
        } else if dirty {
            let elapsed = last_draw.elapsed();
            if elapsed >= FRAME_INTERVAL {
                None
            } else {
                Some((FRAME_INTERVAL - elapsed).min(Duration::from_millis(25)))
            }
        } else {
            Some(Duration::from_millis(25))
        };
        let first_key = match wait {
            None => key_rx.try_recv().ok(),
            Some(d) => key_rx.recv_timeout(d).ok(),
        };
        if let Some(first) = first_key {
            let mut batch = vec![first];
            while batch.len() < 256 {
                match key_rx.try_recv() {
                    Ok(k) => batch.push(k),
                    Err(_) => break,
                }
            }
            if process_keys(&c, &mut m, &batch, &mut quit) {
                dirty = true;
                immediate_dirty = true;
            }
        }
        // Switch the SSE stream before draining pending events so creating or
        // switching sessions never applies stale events from the prior channel
        // (or the global "*" channel) onto the new session's transcript.
        if m.session_id != m.streamed_marker {
            m.streamed_marker = m.session_id.clone();
            evt_stop.store(true, Ordering::Relaxed);
            if m.session_id.is_empty() {
                let (_tx, rx2) = channel::<Value>();
                evt_rx = rx2;
                evt_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            } else {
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
        // Messages, tool calls and tool results update rows in place from
        // their SSE frames. Only these rare events need a canonical snapshot;
        // refetching on every frame used to wipe streaming thoughts mid-turn.
        let mut refresh_session = false;
        let mut full_refresh = false;
        while let Ok(ev) = bg_rx.try_recv() {
            match ev.str_or("type", "").as_str() {
                "_state" => {
                    if let Some(v) = ev.get("value") {
                        m.apply_state(v.clone());
                    }
                }
                "update_done" => apply_update_event(&mut m, &ev),
                _ => m.apply_event(&ev),
            }
            dirty = true;
        }
        while let Ok(ev) = evt_rx.try_recv() {
            m.apply_event(&ev);
            match ev.str_or("type", "").as_str() {
                "done" | "compacted" | "mode" | "plan_draft" | "plan" | "todos" | "title" => {
                    refresh_session = true;
                    immediate_dirty = true;
                }
                "resync" => {
                    refresh_session = true;
                    full_refresh = true;
                    immediate_dirty = true;
                }
                "permission" | "question" | "error" | "stopped" => {
                    immediate_dirty = true;
                }
                _ => {}
            }
            dirty = true;
        }
        if refresh_session {
            if !m.session_id.is_empty() {
                if full_refresh || m.session.is_none() {
                    if let Ok(doc) = c.session(&m.session_id) {
                        m.apply_session(doc);
                    }
                } else {
                    let since = m.last_entry_seq();
                    match c.session_since(&m.session_id, since) {
                        Ok(doc) if doc.get("partial").and_then(|x| x.bool()).unwrap_or(false) => {
                            m.apply_session_tail(doc);
                        }
                        Ok(doc) => m.apply_session(doc),
                        Err(_) => {
                            if let Ok(doc) = c.session(&m.session_id) {
                                m.apply_session(doc);
                            }
                        }
                    }
                }
            }
            dirty = true;
            immediate_dirty = true;
        }
        if last_telemetry.elapsed() > Duration::from_secs(3) {
            last_telemetry = Instant::now();
            if !state_inflight.swap(true, Ordering::Relaxed) {
                let client = c.clone();
                let flag = state_inflight.clone();
                let tx = m.bg_tx.clone();
                std::thread::spawn(move || {
                    if let Ok(v) = client.state() {
                        if let Some(tx) = tx {
                            let _ = tx.send(obj(vec![("type", s("_state")), ("value", v)]));
                        }
                    }
                    flag.store(false, Ordering::Relaxed);
                });
            }
            if matches!(m.overlay, Overlay::Mcp { .. }) {
                refresh_mcp(&c, &mut m);
                dirty = true;
                immediate_dirty = true;
            }
        }
        let tick_due = last_clock.elapsed() >= FRAME_INTERVAL;
        if tick_due {
            last_clock = Instant::now();
            m.tick = m.tick.wrapping_add(1);
        }
        if tick_due || dirty || immediate_dirty {
            if m.sync_notice_expiry() {
                dirty = true;
                immediate_dirty = true;
            }
            let (nw, nh) = crate::term::size(1, m.width, m.height);
            if apply_terminal_size(&mut m, nw, nh) {
                // A pane resize while idle must repaint right away, otherwise
                // the old-width frame lingers until some unrelated event.
                dirty = true;
                immediate_dirty = true;
            }
            let animate = m.busy || m.overlay_changes_theme();
            let frame_due = last_draw.elapsed() >= FRAME_INTERVAL;
            if immediate_dirty || ((dirty || animate) && frame_due) {
                let parts = view::render_frame_parts(&m);
                m.row_item = parts.row_map;
                m.header_rows = parts.meta.header_rows;
                m.view_rows = parts.meta.view_rows;
                m.total_rows = parts.meta.total_rows;
                m.scroll = parts.meta.scroll;
                m.queue_hits = parts.meta.queue_hits.clone();
                m.box_top = parts.meta.box_top;
                m.box_rows = parts.meta.box_rows;
                // Only changed rows are emitted; unchanged card rows keep
                // their background cells untouched during border animation.
                let size = (m.width, m.height);
                let full = last_size != Some(size) || last_rows.len() != parts.rows.len();
                let mut frame = String::new();
                if m.sync_updates {
                    frame.push_str("\x1b[?2026h\x1b[?25l\x1b[H");
                } else {
                    frame.push_str("\x1b[?25l\x1b[H");
                }
                for (i, line) in parts.rows.iter().enumerate() {
                    if full || last_rows.get(i) != Some(line) {
                        frame.push_str(&format!("\x1b[{};1H{}", i + 1, line));
                    }
                }
                frame.push_str(&parts.tail);
                last_rows = parts.rows;
                last_size = Some(size);
                let mut out = std::io::stdout();
                let _ = out.write_all(frame.as_bytes());
                let _ = out.flush();
                last_draw = Instant::now();
                dirty = false;
                immediate_dirty = false;
            }
        }
    }
    m.remember_draft();
    evt_stop.store(true, Ordering::Relaxed);
    let restarting = m.restart_daemon;
    if restarting {
        // Closing the window is not enough: the daemon keeps the old binary
        // image in memory, so stop it and let the next start load the new one.
        let _ = c.shutdown();
    }
    let restart_version = m.update_installed.clone().unwrap_or_default();
    drop(guard);
    if restarting {
        if restart_version.is_empty() {
            println!("Stharness update installed. Start stharness again to use it.");
        } else {
            println!(
                "Stharness {} installed. Start stharness again to use it.",
                restart_version
            );
        }
    }
    Ok(())
}

/// Apply the result of the background update task to the window.
fn apply_update_event(m: &mut Model, ev: &Value) {
    match ev.str_or("kind", "").as_str() {
        "installing" => {
            m.notice = Some(format!(
                "Installing stharness {} -> {}...",
                ev.str_or("current", ""),
                ev.str_or("latest", "")
            ));
            m.notice_err = false;
        }
        "uptodate" => {
            m.update_installing = false;
            m.notice = Some(format!(
                "stharness is up to date ({})",
                ev.str_or("current", "")
            ));
            m.notice_err = false;
        }
        "installed" => {
            m.update_installing = false;
            let current = ev.str_or("current", "").to_string();
            let latest = ev.str_or("latest", "").to_string();
            m.update_installed = Some(latest.clone());
            m.notice = None;
            m.overlay = Overlay::Update {
                current,
                latest,
                index: 0,
            };
        }
        _ => {
            m.update_installing = false;
            m.notice = Some(format!(
                "Update failed: {}",
                ev.str_or("message", "unknown error")
            ));
            m.notice_err = true;
        }
    }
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
            let n = crate::term::read_stdin(&mut buf);
            if n <= 0 {
                continue;
            }
            pending.extend_from_slice(&buf[..n as usize]);
            for k in parse_pending(&mut pending) {
                if tx.send(k).is_err() {
                    return;
                }
            }
        }
    });
}

/// Parses every complete key in the pending buffer, repeating when the key
/// parser stops at its batch cap so a long typed path does not strand the
/// trailing keys (including Enter) until another read arrives.
fn parse_pending(pending: &mut Vec<u8>) -> Vec<Key> {
    let mut out = Vec::new();
    loop {
        let (keys, used) = keys::parse(pending);
        if used == 0 {
            break;
        }
        pending.drain(..used);
        out.extend(keys);
        if out.len() > 4096 {
            break;
        }
    }
    out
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
    m.clear_input_selection();
    m.clear_chat_selection();
    m.hist_idx = -1;
    if let Ok(doc) = c.session(id) {
        m.seed_history_from_session(&doc);
        m.apply_session(doc);
    }
    m.load_draft();
}

fn new_session(c: &Client, m: &mut Model) {
    m.remember_draft();
    match c.create_session(&m.project, &m.agent_id()) {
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
    if k.is("copy-sel") {
        copy_active_selection(m);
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
            if m.input_sel().is_some() {
                m.clear_input_selection();
            } else if m.chat_sel().is_some() {
                m.clear_chat_selection();
            } else if m.busy {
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
                    m.input_follow.set(true);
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
                m.input_follow.set(true);
                m.slash_index = 0;
            } else if let Some(hits) = view::mention_active(m) {
                let idx = m.mention_index.min(hits.len().saturating_sub(1));
                let path = hits[idx].0.clone();
                if let Some((start, end, _)) = mentions::mention_token(&m.input, m.cursor) {
                    let (out, cur) = mentions::apply_mention(&m.input, start, end, &path, true);
                    m.input = out;
                    m.cursor = cur;
                    m.input_follow.set(true);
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
        "ctrl-u" => m.clear_input(),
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
        "ctrl-t" => open_default_drawer(m),
        "ctrl-l" => cycle_verbosity(m),
        "ctrl-e" => {
            let cur = m.effort();
            let idx = EFFORT_LEVELS
                .iter()
                .position(|l| *l == cur || (cur.is_empty() && *l == "auto"))
                .unwrap_or(0);
            m.overlay = Overlay::Effort { index: idx };
        }
        "shift-tab" => toggle_plan(c, m),
        "shift-left" => extend_input_horizontal(m, -1),
        "shift-right" => extend_input_horizontal(m, 1),
        "shift-up" => {
            let _ = extend_input_vertical(m, -1);
        }
        "shift-down" => {
            let _ = extend_input_vertical(m, 1);
        }
        "word-left" => move_word(m, -1),
        "word-right" => move_word(m, 1),
        "up" => {
            if !m.question_options().is_empty() {
                move_question_option(m, -1);
            } else if let Some((_, cmds)) = view::slash_active(m) {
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
                match input_move_vertical(m, -1) {
                    InputMove::Moved => {}
                    InputMove::AtTop => {
                        if m.hist_idx >= 0 || m.input.is_empty() || input_cursor_row(m) == 0 {
                            if !m.recall_history(-1) {
                                scroll_by(m, 1);
                            }
                        } else {
                            scroll_by(m, 1);
                        }
                    }
                    InputMove::AtBottom => {}
                }
            }
        }
        "down" => {
            if !m.question_options().is_empty() {
                move_question_option(m, 1);
            } else if let Some((_, cmds)) = view::slash_active(m) {
                m.slash_index = (m.slash_index + 1) % cmds.len();
            } else if let Some(hits) = view::mention_active(m) {
                m.mention_index = (m.mention_index + 1) % hits.len();
            } else {
                let mut handled = false;
                match input_move_vertical(m, 1) {
                    InputMove::Moved => handled = true,
                    InputMove::AtBottom => {
                        if m.hist_idx >= 0 && m.recall_history(1) {
                            handled = true;
                        }
                    }
                    InputMove::AtTop => {}
                }
                if !handled {
                    if m.scroll > 0 {
                        scroll_by(m, -1);
                    } else if m.question.is_none() {
                        open_default_drawer(m);
                    }
                }
            }
        }
        "pageup" => scroll_by(m, 12),
        "pagedown" => scroll_by(m, -12),
        "left" => {
            m.hist_idx = -1;
            if let Some((lo, _)) = m.input_sel() {
                m.cursor = lo;
                m.input_follow.set(true);
                m.clear_input_selection();
            } else {
                m.move_cursor(-1);
            }
        }
        "right" => {
            m.hist_idx = -1;
            if let Some((_, hi)) = m.input_sel() {
                m.cursor = hi;
                m.input_follow.set(true);
                m.clear_input_selection();
            } else {
                m.move_cursor(1);
            }
        }
        "home" => {
            m.cursor = 0;
            m.input_follow.set(true);
            m.hist_idx = -1;
        }
        "end" => {
            m.cursor = m.input.chars().count();
            m.input_follow.set(true);
            m.hist_idx = -1;
        }
        "wheel" => {
            let delta = if k.button == 64 { 2 } else { -2 };
            if poll_y_in_composer(m, k.y) {
                scroll_input_by(m, -delta);
            } else {
                scroll_by(m, delta);
            }
        }
        "mouse" => handle_mouse(c, m, &k),
        "ctrl-v" | "empty-paste" => {
            if m.question.is_none() {
                paste_from_clipboard(c, m);
            }
        }
        "paste" => {
            if m.question.is_none() {
                if let Some(paths) = attach::extract_dropped_paths(&k.paste) {
                    for p in paths {
                        let name = std::path::Path::new(&p)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        m.attach_local_path(&p, &name);
                    }
                } else {
                    m.insert(&attach::normalize_pasted_text(&k.paste));
                }
            }
        }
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

/// Folds or unfolds the card drawn on terminal row y (1-based). Tool and proc
/// cards with folded output or a clipped call head, and long thoughts, expand.
pub fn expand_at(m: &mut Model, y: usize) -> Option<usize> {
    if y < 1 || y > m.row_item.len() {
        return None;
    }
    let idx = m.row_item[y - 1];
    if idx < 0 || idx as usize >= m.items.len() {
        return None;
    }
    let verb = if m.verbosity.is_empty() {
        "medium"
    } else {
        m.verbosity.as_str()
    };
    let width = m.width;
    let item = &m.items[idx as usize];
    let expandable = match item.kind.as_str() {
        "tool" | "proc" => view::tool_expandable(item, width, verb),
        "reasoning" => view::reasoning_expandable(item, width, verb),
        _ => false,
    };
    if !expandable {
        return None;
    }
    let item = &mut m.items[idx as usize];
    item.expanded = !item.expanded;
    m.touch_item(idx as usize);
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

fn open_verbosity(m: &mut Model) {
    let cur = if m.verbosity.is_empty() {
        "medium"
    } else {
        m.verbosity.as_str()
    };
    let index = ["low", "medium", "high"]
        .iter()
        .position(|l| *l == cur)
        .unwrap_or(1);
    m.overlay = Overlay::Verbosity { index };
}

/// Accepts the stored levels and the visible labels from /verbosity text.
fn parse_verbosity(level: &str) -> Option<&'static str> {
    match level.trim().to_lowercase().as_str() {
        "low" | "few text" | "few-text" => Some("low"),
        "medium" | "abit-more text" | "abit more text" | "a bit more text" => Some("medium"),
        "high" | "verbose" => Some("high"),
        _ => None,
    }
}

fn set_verbosity(m: &mut Model, level: &str) {
    let Some(level) = parse_verbosity(level) else {
        m.notice = Some(format!(
            "Verbosity must be {}, {} or {}",
            verbosity_label("low"),
            verbosity_label("medium"),
            verbosity_label("high")
        ));
        return;
    };
    m.verbosity = level.to_string();
    if !m.home_dir.is_empty() {
        let _ = std::fs::create_dir_all(&m.home_dir);
        let _ = std::fs::write(
            format!("{}/tui-verbosity", m.home_dir),
            format!("{}\n", level),
        );
    }
    m.notice = Some(format!("Verbosity set to {}", verbosity_label(level)));
}

fn cycle_verbosity(m: &mut Model) {
    let cur = if m.verbosity.is_empty() {
        "medium"
    } else {
        m.verbosity.as_str()
    };
    let next = match cur {
        "low" => "medium",
        "medium" => "high",
        _ => "low",
    };
    set_verbosity(m, next);
}

fn open_default_drawer(m: &mut Model) {
    let has_todos = !m.todos().is_empty();
    let has_kids = !m.children().is_empty();
    let tab = if !has_todos && has_kids { 1 } else { 0 };
    open_drawer(m, tab);
}

fn open_drawer(m: &mut Model, tab: usize) {
    m.overlay = Overlay::Drawer {
        tab,
        cursor: 0,
        show_inactive: false,
    };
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

/// Moves the highlighted option in the active question card, wrapping at the
/// ends so one arrow always changes the selection.
fn move_question_option(m: &mut Model, delta: isize) {
    let n = m.question_options().len();
    if n == 0 {
        return;
    }
    let cur = m.selected_option_index();
    m.question_index = if delta < 0 {
        (cur + n - 1) % n
    } else {
        (cur + 1) % n
    };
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
        m.set_question(None);
    }
}

fn answer_selected(c: &Client, m: &mut Model) {
    if m.permission.is_some() {
        decide_permission(c, m, "once");
        return;
    }
    if m.question.is_some() {
        let idx = m.selected_option_index();
        answer_question_index(c, m, idx);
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
    if text.is_empty() && m.attachments.is_empty() {
        return false;
    }
    if m.attachments.is_empty() && text.starts_with('/') {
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
    m.push_history(&text);
    let mut files = mention_files(m, &text);
    for att in &m.attachments {
        files.push(att.path.clone());
    }
    m.input.clear();
    m.cursor = 0;
    m.input_scroll.set(0);
    m.input_follow.set(true);
    m.clear_input_selection();
    m.slash_index = 0;
    m.mention_index = 0;
    m.attachments.clear();
    m.attach_seq = 0;
    m.hist_idx = -1;
    m.remember_draft();
    m.stop_armed = false;
    if m.session_id.is_empty() {
        match c.create_session(&m.project, &m.agent_id()) {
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

/// Requests that the daemon compact the session without blocking the TUI main
/// loop; SSE events carry the live status/compacted result, and early HTTP
/// failures are fed back over `m.bg_tx`.
fn request_compact(c: &Client, m: &mut Model) {
    if m.session_id.is_empty() {
        return;
    }
    if m.busy {
        m.notice = Some("Stop the turn before compacting".into());
        return;
    }
    m.busy = true;
    m.status = "compacting".into();
    m.turn_live = false;
    m.phase_at = Some(Instant::now());
    m.notice = Some("Compacting context...".into());
    m.notice_err = false;
    let client = c.clone();
    let id = m.session_id.clone();
    let bg = m.bg_tx.clone();
    std::thread::spawn(move || {
        if let Err(e) = client.compact(&id) {
            if let Some(tx) = bg {
                let _ = tx.send(crate::json::obj(vec![
                    ("type", crate::json::s("status")),
                    ("status", crate::json::s("idle")),
                ]));
                let _ = tx.send(crate::json::obj(vec![
                    ("type", crate::json::s("error")),
                    ("message", crate::json::s(&e)),
                ]));
            }
        }
    });
}

fn paste_from_clipboard(c: &Client, m: &mut Model) {
    if let Some((name, data)) = attach::read_clipboard_image() {
        match c.paste_upload(&name, &data) {
            Ok(saved) => m.attach_local_path(&saved, &name),
            Err(e) => {
                m.notice = Some(e);
                m.notice_err = true;
            }
        }
        return;
    }
    if let Some(file) = attach::read_clipboard_file() {
        let name = std::path::Path::new(&file)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        m.attach_local_path(&file, &name);
        return;
    }
    if let Some(txt) = attach::read_clipboard_text() {
        if let Some(paths) = attach::extract_dropped_paths(&txt) {
            for p in paths {
                let name = std::path::Path::new(&p)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                m.attach_local_path(&p, &name);
            }
            return;
        }
        m.insert(&attach::normalize_pasted_text(&txt));
        return;
    }
    m.notice = Some("Clipboard is empty".into());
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

fn open_queue(m: &mut Model) {
    if m.steers.is_empty() {
        m.notice = Some("No queued prompts".into());
        m.notice_err = false;
        return;
    }
    if m.steers.len() == 1 {
        m.overlay = Overlay::QueueActions {
            steer: m.steers[0].id.clone(),
            index: 0,
        };
    } else {
        m.overlay = Overlay::Queue { index: 0 };
    }
}

fn apply_queue_action(c: &Client, m: &mut Model, steer_id: &str, action: &str) {
    if m.session_id.is_empty() {
        return;
    }
    match action {
        "Force send now" => match c.steer_now(&m.session_id, steer_id) {
            Ok(_) => {
                m.overlay = Overlay::None;
                m.notice = Some("Sending queued message now".into());
                m.notice_err = false;
            }
            Err(e) => {
                m.notice = Some(e);
                m.notice_err = true;
            }
        },
        "Edit message" => {
            let Some(idx) = m.steers.iter().position(|s| s.id == steer_id) else {
                m.overlay = Overlay::None;
                m.notice = Some("That message was already sent".into());
                m.notice_err = true;
                return;
            };
            let st = m.steers[idx].clone();
            match c.delete_steer(&m.session_id, steer_id) {
                Ok(_) => {
                    m.steers.remove(idx);
                    m.overlay = Overlay::None;
                    m.input = st.text.clone();
                    m.cursor = m.input.chars().count();
                    m.input_scroll.set(0);
                    m.input_follow.set(true);
                    m.hist_idx = -1;
                    m.slash_index = 0;
                    m.mention_index = 0;
                    m.clear_input_selection();
                    m.attachments.clear();
                    m.attach_seq = 0;
                    for att in &st.attachments {
                        if att.path.is_empty() || std::fs::metadata(&att.path).is_err() {
                            continue;
                        }
                        let is_image =
                            att.kind == "image" || crate::tui::attach::is_image_path(&att.path);
                        m.attach_seq += 1;
                        let kind = if is_image { "Image" } else { "File" };
                        let tag = format!("[{} {}]", kind, m.attach_seq);
                        let name = std::path::Path::new(&att.path)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| att.path.clone());
                        m.attachments.push(crate::tui::model::PendingAttachment {
                            tag,
                            name,
                            path: att.path.clone(),
                            is_image,
                        });
                    }
                    m.notice = Some("Removed from queue for editing: press Enter to send".into());
                    m.notice_err = false;
                }
                Err(e) => {
                    m.notice = Some(e);
                    m.notice_err = true;
                }
            }
        }
        "Move up in queue" | "Move down in queue" => {
            let dir = if action == "Move up in queue" { -1 } else { 1 };
            match c.move_steer(&m.session_id, steer_id, dir) {
                Ok(_) => {
                    if let Some(idx) = m.steers.iter().position(|s| s.id == steer_id) {
                        let target = idx as i64 + dir;
                        if target >= 0 && (target as usize) < m.steers.len() {
                            m.steers.swap(idx, target as usize);
                        }
                    }
                }
                Err(e) => {
                    m.notice = Some(e);
                    m.notice_err = true;
                }
            }
        }
        "Delete from queue" => match c.delete_steer(&m.session_id, steer_id) {
            Ok(_) => {
                m.steers.retain(|s| s.id != steer_id);
                m.overlay = Overlay::None;
                m.notice = Some("Deleted queued message".into());
                m.notice_err = false;
            }
            Err(e) => {
                m.notice = Some(e);
                m.notice_err = true;
            }
        },
        _ => {}
    }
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
            } else if !m.session_id.is_empty() {
                match c.set_permissions(&m.session_id, &mode) {
                    Ok(_) => {
                        if let Ok(doc) = c.session(&m.session_id) {
                            m.apply_session(doc);
                        }
                        m.notice = Some(format!("Permissions: {}", mode));
                    }
                    Err(e) => m.notice = Some(e),
                }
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
        "/compact" => request_compact(c, m),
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
                        m.steers.clear();
                        refresh_project_files(m);
                        refresh_sessions(c, m);
                        m.load_draft();
                        m.notice = Some(format!("Project: {}", m.project_name()));
                    }
                    Err(e) => m.notice = Some(e),
                }
            }
        }
        "/model" => {
            refresh_state(c, m);
            let cur = m.agent_id();
            let idx = m
                .state
                .get("agents")
                .and_then(|a| a.as_arr())
                .and_then(|a| a.iter().position(|x| x.str_or("id", "") == cur))
                .unwrap_or(0);
            m.overlay = Overlay::Agents { index: idx };
        }
        "/status" => open_context(m),
        "/todos" | "/tasks" => open_drawer(m, 0),
        "/subagents" => open_drawer(m, 1),
        "/ps" | "/proc" | "/processes" => open_drawer(m, 2),
        "/queue" => open_queue(m),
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
        "/verbosity" | "/verbose" => {
            if rest.is_empty() {
                open_verbosity(m);
            } else {
                set_verbosity(m, rest);
            }
        }
        "/attach" => {
            if rest.is_empty() {
                m.notice = Some("Type a local path after /attach, or use /paste".into());
            } else if let Some(paths) = attach::extract_dropped_paths(rest) {
                for p in paths {
                    let name = std::path::Path::new(&p)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    m.attach_local_path(&p, &name);
                }
            } else {
                m.notice = Some(format!("File not found: {}", rest.trim()));
                m.notice_err = true;
            }
        }
        "/paste" => paste_from_clipboard(c, m),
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
            if m.update_installing {
                m.notice = Some("An update check is already running".into());
                m.notice_err = false;
            } else if let Some(tx) = m.bg_tx.clone() {
                m.update_installing = true;
                m.notice = Some("Checking for the latest release...".into());
                m.notice_err = false;
                let home = m.home_dir.clone();
                std::thread::spawn(move || {
                    let client = crate::update::Client::new(&home);
                    let send = |kind: &str, current: &str, latest: &str, message: &str| {
                        let _ = tx.send(obj(vec![
                            ("type", s("update_done")),
                            ("kind", s(kind)),
                            ("current", s(current)),
                            ("latest", s(latest)),
                            ("message", s(message)),
                        ]));
                    };
                    match client.check(crate::VERSION) {
                        Ok(info) if !info.available => {
                            send("uptodate", &info.current, &info.latest, "");
                        }
                        Ok(info) => {
                            send("installing", &info.current, &info.latest, "");
                            match std::env::current_exe() {
                                Ok(exe) => {
                                    match client.apply(crate::VERSION, &exe.to_string_lossy()) {
                                        Ok(done) => {
                                            send("installed", &done.current, &done.latest, "")
                                        }
                                        Err(e) => send("error", &info.current, &info.latest, &e),
                                    }
                                }
                                Err(e) => send(
                                    "error",
                                    &info.current,
                                    &info.latest,
                                    &format!("locate the running binary: {}", e),
                                ),
                            }
                        }
                        Err(e) => send("error", crate::VERSION, "", &e),
                    }
                });
            } else {
                m.notice = Some("The update check needs a running stharness window".into());
                m.notice_err = true;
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
                    m.steers.clear();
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
                        if m.session_id.is_empty() {
                            m.pending_agent = Some(id.clone());
                        } else {
                            match c.set_session_agent(&m.session_id, &id) {
                                Ok(doc) => {
                                    m.apply_session(doc);
                                    refresh_state(c, m);
                                }
                                Err(e) => m.notice = Some(e),
                            }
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
                "backspace" | "delete" => {
                    let mut f = filter;
                    f.pop();
                    m.overlay = Overlay::Commands {
                        filter: f,
                        index: 0,
                    };
                }
                "ctrl-u" => {
                    m.overlay = Overlay::Commands {
                        filter: String::new(),
                        index: 0,
                    };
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
        Overlay::Drawer {
            tab,
            cursor,
            show_inactive,
        } => match k.name.as_str() {
            "esc" => m.overlay = Overlay::None,
            "tab" | "right" => open_drawer(m, (tab + 1) % 3),
            "shift-tab" | "left" => open_drawer(m, (tab + 2) % 3),
            "ctrl-a" => {
                m.overlay = Overlay::Drawer {
                    tab,
                    cursor: 0,
                    show_inactive: !show_inactive,
                };
            }
            "up" => {
                if cursor == 0 {
                    m.overlay = Overlay::None;
                } else {
                    m.overlay = Overlay::Drawer {
                        tab,
                        cursor: cursor - 1,
                        show_inactive,
                    };
                }
            }
            "down" => {
                let n = drawer_count(m, tab, show_inactive);
                m.overlay = Overlay::Drawer {
                    tab,
                    cursor: (cursor + 1).min(n.saturating_sub(1)),
                    show_inactive,
                };
            }
            "enter" if tab == 1 => {
                let kids = drawer_children(m, show_inactive);
                if let Some(kid) = kids.get(cursor) {
                    let id = kid.str_or("id", "");
                    m.overlay = Overlay::None;
                    if !id.is_empty() {
                        open_session(c, m, &id);
                    }
                }
            }
            _ if k.is("q") => m.overlay = Overlay::None,
            _ => {
                let n = drawer_count(m, tab, show_inactive);
                if n > 0 && cursor >= n {
                    m.overlay = Overlay::Drawer {
                        tab,
                        cursor: n - 1,
                        show_inactive,
                    };
                }
            }
        },
        Overlay::Queue { index } => match k.name.as_str() {
            "esc" => m.overlay = Overlay::None,
            "up" => {
                m.overlay = Overlay::Queue {
                    index: index.saturating_sub(1),
                };
            }
            "down" => {
                let n = m.steers.len();
                m.overlay = Overlay::Queue {
                    index: (index + 1).min(n.saturating_sub(1)),
                };
            }
            "enter" => {
                if let Some(st) = m.steers.get(index) {
                    let id = st.id.clone();
                    m.overlay = Overlay::QueueActions {
                        steer: id,
                        index: 0,
                    };
                } else {
                    m.overlay = Overlay::None;
                }
            }
            _ if k.is("d") => {
                if let Some(st) = m.steers.get(index) {
                    let id = st.id.clone();
                    apply_queue_action(c, m, &id, "Delete from queue");
                }
            }
            _ => {}
        },
        Overlay::QueueActions { steer, index } => match k.name.as_str() {
            "esc" => m.overlay = Overlay::None,
            "up" => {
                m.overlay = Overlay::QueueActions {
                    steer,
                    index: index.saturating_sub(1),
                };
            }
            "down" => {
                let n = m.queue_actions(&steer).len();
                m.overlay = Overlay::QueueActions {
                    steer,
                    index: (index + 1).min(n.saturating_sub(1)),
                };
            }
            "enter" => {
                let actions = m.queue_actions(&steer);
                if let Some((name, _)) = actions.get(index) {
                    let name = *name;
                    apply_queue_action(c, m, &steer, name);
                } else {
                    m.overlay = Overlay::None;
                }
            }
            _ => {}
        },
        Overlay::Update {
            current,
            latest,
            index,
        } => match k.name.as_str() {
            "esc" | "l" | "L" => {
                m.overlay = Overlay::None;
                m.notice = Some(format!(
                    "Update {} installed. Start stharness again when it suits you to use it.",
                    latest
                ));
                m.notice_err = false;
            }
            "up" | "left" => {
                m.overlay = Overlay::Update {
                    current: current.clone(),
                    latest: latest.clone(),
                    index: 0,
                };
            }
            "down" | "right" | "tab" => {
                m.overlay = Overlay::Update {
                    current: current.clone(),
                    latest: latest.clone(),
                    index: 1,
                };
            }
            "enter" => {
                if index.min(1) == 0 {
                    m.overlay = Overlay::None;
                    m.restart_daemon = true;
                    *quit = true;
                } else {
                    m.overlay = Overlay::None;
                    m.notice = Some(format!(
                        "Update {} installed. Start stharness again when it suits you to use it.",
                        latest
                    ));
                    m.notice_err = false;
                }
            }
            "r" | "R" => {
                m.overlay = Overlay::None;
                m.restart_daemon = true;
                *quit = true;
            }
            _ => {}
        },
        Overlay::Verbosity { index } => match k.name.as_str() {
            "esc" => m.overlay = Overlay::None,
            "up" => {
                m.overlay = Overlay::Verbosity {
                    index: index.saturating_sub(1),
                };
            }
            "down" => {
                m.overlay = Overlay::Verbosity {
                    index: (index + 1).min(2),
                };
            }
            "enter" => {
                let level = ["low", "medium", "high"][index.min(2)];
                set_verbosity(m, level);
                m.overlay = Overlay::None;
            }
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

fn is_wheel(k: &Key) -> bool {
    k.name == "wheel" && k.down && (k.button == 64 || k.button == 65)
}

fn wheel_step(k: &Key) -> i32 {
    if k.button == 64 {
        1
    } else {
        -1
    }
}

fn scroll_max(m: &Model) -> Option<usize> {
    if m.view_rows == 0 {
        None
    } else {
        Some(m.total_rows.saturating_sub(m.view_rows))
    }
}

fn scroll_by(m: &mut Model, delta: i32) {
    if let Some(max) = scroll_max(m) {
        let cur = m.scroll.min(max) as i32;
        m.scroll = (cur + delta).clamp(0, max as i32) as usize;
    } else if delta >= 0 {
        m.scroll = m.scroll.saturating_add(delta as usize);
    } else {
        m.scroll = m.scroll.saturating_sub((-delta) as usize);
    }
}

/// Applies a batch of terminal keys, coalescing trackpad wheel bursts so one
/// frame moves a bounded number of rows and never overshoots the scroll ends.
fn process_keys(c: &Client, m: &mut Model, batch: &[Key], quit: &mut bool) -> bool {
    let mut changed = false;
    let mut i = 0usize;
    while i < batch.len() {
        if is_wheel(&batch[i]) && matches!(m.overlay, Overlay::None) {
            let in_input = poll_y_in_composer(m, batch[i].y);
            let mut delta = 0i32;
            let mut ticks = 0i32;
            while i < batch.len()
                && is_wheel(&batch[i])
                && poll_y_in_composer(m, batch[i].y) == in_input
            {
                delta += wheel_step(&batch[i]);
                ticks += 1;
                i += 1;
            }
            if delta == 0 {
                continue;
            }
            let step = if ticks == 1 { delta * 2 } else { delta };
            let step = step.clamp(-10, 10);
            if in_input {
                if scroll_input_by(m, -step) {
                    changed = true;
                }
            } else {
                let before = m.scroll;
                scroll_by(m, step);
                if m.scroll != before {
                    changed = true;
                }
            }
            continue;
        }
        handle_key(c, m, batch[i].clone(), quit);
        changed = true;
        i += 1;
        if *quit {
            break;
        }
    }
    changed
}

fn drawer_is_active(v: &Value) -> bool {
    let st = v.str_or("state", "");
    st != "" && st != "idle" && st != "stopped" && st != "failed"
}

fn drawer_children(m: &Model, show_inactive: bool) -> Vec<Value> {
    m.children()
        .into_iter()
        .filter(|k| show_inactive || drawer_is_active(k))
        .collect()
}

fn drawer_count(m: &Model, tab: usize, show_inactive: bool) -> usize {
    match tab {
        0 => m.todos().len(),
        1 => drawer_children(m, show_inactive).len(),
        _ => 0,
    }
}

enum InputMove {
    Moved,
    AtTop,
    AtBottom,
}

fn input_layout(m: &Model) -> (Vec<view::InputLine>, usize, usize, usize, usize, usize) {
    let inner = view::composer_inner(m);
    let layout = view::layout_input(&m.input, inner);
    let (row, col) = view::cursor_in_layout(&layout, m.cursor);
    let max_vis = view::composer_max_vis(m.height.max(10));
    let (sc, vis) = view::settle_input_scroll(m, layout.len(), row, max_vis);
    let left = view::composer_left(m);
    (layout, left, sc, vis, row, col)
}

/// True when the wheel event at terminal row y should scroll the composer:
/// the pointer sits inside the input box and its text overflows the viewport.
fn poll_y_in_composer(m: &Model, y: usize) -> bool {
    if m.box_rows == 0 || y < m.box_top || y >= m.box_top + m.box_rows {
        return false;
    }
    if m.input.is_empty() {
        return false;
    }
    let inner = view::composer_inner(m);
    let layout = view::layout_input(&m.input, inner);
    let max_vis = view::composer_max_vis(m.height.max(10));
    layout.len() > max_vis
}

fn scroll_input_by(m: &mut Model, delta: i32) -> bool {
    let (layout, _, sc, vis, _, _) = input_layout(m);
    let max_scroll = layout.len().saturating_sub(vis) as i32;
    let next = (sc as i32 + delta).clamp(0, max_scroll.max(0)) as usize;
    m.input_follow.set(false);
    m.input_scroll.set(next);
    next != sc
}

fn input_cursor_row(m: &Model) -> usize {
    let (_, _, _, _, row, _) = input_layout(m);
    row
}

fn input_move_vertical(m: &mut Model, dir: i32) -> InputMove {
    if m.input.is_empty() {
        return if dir < 0 {
            InputMove::AtTop
        } else {
            InputMove::AtBottom
        };
    }
    let (layout, _, _, _, row, col) = input_layout(m);
    if dir < 0 {
        if row > 0 {
            m.cursor = view::rune_at_layout(&layout, row - 1, col);
            m.input_follow.set(true);
            m.clear_input_selection();
            return InputMove::Moved;
        }
        InputMove::AtTop
    } else {
        if row + 1 < layout.len() {
            m.cursor = view::rune_at_layout(&layout, row + 1, col);
            m.input_follow.set(true);
            m.clear_input_selection();
            return InputMove::Moved;
        }
        InputMove::AtBottom
    }
}

fn composer_rune_at(m: &Model, x: usize, y: usize) -> usize {
    if m.box_top == 0 {
        return m.cursor;
    }
    let (layout, left, sc, vis, _, _) = input_layout(m);
    let text_start_x = left + 3;
    let local = y as isize - (m.box_top as isize + 1);
    if local < 0 || local >= vis as isize {
        return m.cursor;
    }
    let row = sc + local as usize;
    let col = x.saturating_sub(text_start_x);
    view::rune_at_layout(&layout, row, col)
}

fn extend_input_horizontal(m: &mut Model, dir: isize) {
    let n = m.input.chars().count() as isize;
    if m.sel_anchor.is_none() {
        m.sel_anchor = Some(m.cursor);
    }
    m.cursor = ((m.cursor as isize) + dir).clamp(0, n) as usize;
    m.input_follow.set(true);
    if Some(m.cursor) == m.sel_anchor {
        m.sel_anchor = None;
    }
    m.hist_idx = -1;
}

fn extend_input_vertical(m: &mut Model, dir: i32) -> bool {
    if m.input.is_empty() {
        return false;
    }
    if m.sel_anchor.is_none() {
        m.sel_anchor = Some(m.cursor);
    }
    let (layout, _, _, _, row, col) = input_layout(m);
    if dir < 0 && row > 0 {
        m.cursor = view::rune_at_layout(&layout, row - 1, col);
        m.input_follow.set(true);
    } else if dir > 0 && row + 1 < layout.len() {
        m.cursor = view::rune_at_layout(&layout, row + 1, col);
        m.input_follow.set(true);
    }
    if Some(m.cursor) == m.sel_anchor {
        m.sel_anchor = None;
    }
    m.hist_idx = -1;
    true
}

fn move_word(m: &mut Model, dir: isize) {
    let chars: Vec<char> = m.input.chars().collect();
    let mut pos = m.cursor.min(chars.len());
    if dir < 0 {
        while pos > 0 && chars[pos - 1].is_whitespace() {
            pos -= 1;
        }
        while pos > 0 && !chars[pos - 1].is_whitespace() {
            pos -= 1;
        }
    } else {
        while pos < chars.len() && !chars[pos].is_whitespace() {
            pos += 1;
        }
        while pos < chars.len() && chars[pos].is_whitespace() {
            pos += 1;
        }
    }
    m.cursor = pos;
    m.input_follow.set(true);
    m.clear_input_selection();
    m.hist_idx = -1;
}

fn chat_start_row(m: &Model) -> usize {
    let max_start = m.total_rows.saturating_sub(m.view_rows);
    max_start.saturating_sub(m.scroll).min(max_start)
}

fn chat_coords(m: &Model, x: usize, y: usize) -> Option<(usize, usize)> {
    if m.total_rows == 0 || m.view_rows == 0 || y == 0 {
        return None;
    }
    let rel = (y as isize - 1) - m.header_rows as isize;
    if rel < 0 || rel >= m.view_rows as isize {
        return None;
    }
    let row = chat_start_row(m) + rel as usize;
    let line_w = m.transcript_plain_len(row)?;
    let col = x.saturating_sub(1).min(line_w);
    Some((row, col))
}

fn copy_input_selection(m: &mut Model) {
    let Some((lo, hi)) = m.input_sel() else {
        return;
    };
    let chars: Vec<char> = m.input.chars().collect();
    let txt: String = chars[lo..hi].iter().collect();
    if selection::write_clipboard_text(&txt) {
        m.notice = Some(format!("Copied {} chars", txt.chars().count()));
        m.notice_err = false;
    }
}

fn copy_chat_selection(m: &mut Model) {
    let txt = m.chat_selection_text();
    if txt.is_empty() {
        return;
    }
    if selection::write_clipboard_text(&txt) {
        m.notice = Some(format!("Copied {} chars", txt.chars().count()));
        m.notice_err = false;
    }
}

fn copy_active_selection(m: &mut Model) {
    if m.chat_sel().is_some() {
        copy_chat_selection(m);
    } else {
        copy_input_selection(m);
    }
}

fn handle_mouse(_c: &Client, m: &mut Model, k: &Key) {
    let btn = k.button & !(4 | 8 | 16);
    if !k.down {
        let was_input = m.input_selecting;
        let was_chat = m.chat_selecting;
        m.input_selecting = false;
        m.chat_selecting = false;
        if was_input {
            if m.input_sel().is_some() {
                copy_input_selection(m);
            } else {
                m.clear_input_selection();
            }
            return;
        }
        if was_chat {
            if m.chat_sel().is_some() {
                copy_chat_selection(m);
            } else {
                m.clear_chat_selection();
                let _ = expand_at(m, k.y);
            }
            return;
        }
        if (k.button & 3) == 0 && k.name == "mouse" {
            let _ = expand_at(m, k.y);
        }
        return;
    }
    if btn == 32 {
        if m.input_selecting && !m.input.is_empty() {
            m.cursor = composer_rune_at(m, k.x, k.y);
            m.input_follow.set(true);
        } else if m.chat_selecting {
            if let Some((row, col)) = chat_coords(m, k.x, k.y) {
                m.chat_head = Some((row, col));
            }
        }
        return;
    }
    if btn != 0 {}
    if btn != 0 {
        return;
    }
    if let Some((_, _, idx)) = m
        .queue_hits
        .iter()
        .find(|(top, bot, _)| k.y >= *top && k.y <= *bot)
        .copied()
    {
        if let Some(st) = m.steers.get(idx) {
            m.overlay = Overlay::QueueActions {
                steer: st.id.clone(),
                index: 0,
            };
        }
        return;
    }
    let in_box = m.box_rows > 0 && k.y >= m.box_top && k.y < m.box_top + m.box_rows;
    if in_box {
        m.clear_chat_selection();
        if !m.input.is_empty() {
            let left = view::composer_left(m);
            let (_, _, sc, vis, _, _) = input_layout(m);
            let local = k.y as isize - (m.box_top as isize + 1);
            if local >= 0 && (local as usize) < vis && k.x >= left + 3 {
                let _ = sc;
                let pos = composer_rune_at(m, k.x, k.y);
                m.cursor = pos;
                m.input_follow.set(true);
                m.sel_anchor = Some(pos);
                m.input_selecting = true;
                m.hist_idx = -1;
            }
        } else {
            m.clear_input_selection();
        }
        return;
    }
    if let Some((row, col)) = chat_coords(m, k.x, k.y) {
        m.clear_input_selection();
        m.chat_anchor = Some((row, col));
        m.chat_head = Some((row, col));
        m.chat_selecting = true;
    } else {
        m.clear_chat_selection();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sync_view(m: &mut Model) {
        let (_, rows, meta) = view::render_frame_meta(m);
        m.row_item = rows;
        m.header_rows = meta.header_rows;
        m.view_rows = meta.view_rows;
        m.total_rows = meta.total_rows;
        m.scroll = meta.scroll;
        m.queue_hits = meta.queue_hits;
        m.box_top = meta.box_top;
        m.box_rows = meta.box_rows;
    }

    #[test]
    fn verbosity_slash_opens_picker_and_applies_level() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let dir = std::env::temp_dir().join(format!("st-verb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mut m = Model::new(80, 24, "0.6.9", &dir.to_string_lossy());
        run_slash(&c, &mut m, "/verbosity");
        assert_eq!(m.overlay, Overlay::Verbosity { index: 1 });
        let frame = view::frame_text(&m);
        assert!(frame.contains("Verbosity"));
        assert!(frame.contains("Few text"));
        assert!(frame.contains("A bit more text"));
        assert!(frame.contains("VERBOSE"));
        let down = Key::named("down");
        handle_overlay_key(&c, &mut m, &down, &mut false);
        assert_eq!(m.overlay, Overlay::Verbosity { index: 2 });
        let enter = Key::named("enter");
        handle_overlay_key(&c, &mut m, &enter, &mut false);
        assert_eq!(m.overlay, Overlay::None);
        assert_eq!(m.verbosity, "high");
        let saved = std::fs::read_to_string(dir.join("tui-verbosity")).unwrap_or_default();
        assert_eq!(saved.trim(), "high");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_installed_event_opens_a_restart_dialog_that_controls_the_exit() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(90, 30, "0.6.23", "");
        m.update_installing = true;
        let ev = json::parse(
            r#"{"type":"update_done","kind":"installed","current":"0.6.23","latest":"0.6.24","message":""}"#,
        )
        .unwrap();
        apply_update_event(&mut m, &ev);
        assert!(!m.update_installing);
        assert_eq!(m.update_installed.as_deref(), Some("0.6.24"));
        assert_eq!(
            m.overlay,
            Overlay::Update {
                current: "0.6.23".into(),
                latest: "0.6.24".into(),
                index: 0
            }
        );
        let frame = view::frame_text(&m);
        assert!(frame.contains("Update installed"), "{}", frame);
        assert!(frame.contains("Restart now"), "{}", frame);
        assert!(frame.contains("Later"), "{}", frame);
        assert!(frame.contains("0.6.24"), "{}", frame);
        // Later closes the dialog and keeps the window running.
        let mut quit = false;
        handle_overlay_key(&c, &mut m, &Key::named("down"), &mut quit);
        assert_eq!(
            m.overlay,
            Overlay::Update {
                current: "0.6.23".into(),
                latest: "0.6.24".into(),
                index: 1
            }
        );
        handle_overlay_key(&c, &mut m, &Key::named("enter"), &mut quit);
        assert!(!quit);
        assert!(!m.restart_daemon);
        assert_eq!(m.overlay, Overlay::None);
        // Restart quits the window and asks the loop to stop the daemon.
        apply_update_event(&mut m, &ev);
        let mut quit = false;
        handle_overlay_key(&c, &mut m, &Key::named("enter"), &mut quit);
        assert!(quit);
        assert!(m.restart_daemon);
        assert_eq!(m.overlay, Overlay::None);
    }

    #[test]
    fn update_events_report_uptodate_and_failure_without_a_dialog() {
        let mut m = Model::new(80, 24, "0.6.24", "");
        m.update_installing = true;
        let uptodate = json::parse(
            r#"{"type":"update_done","kind":"uptodate","current":"0.6.24","latest":"0.6.24","message":""}"#,
        )
        .unwrap();
        apply_update_event(&mut m, &uptodate);
        assert!(!m.update_installing);
        assert_eq!(m.overlay, Overlay::None);
        assert!(
            m.notice
                .as_deref()
                .unwrap_or("")
                .contains("up to date (0.6.24)"),
            "{:?}",
            m.notice
        );
        m.update_installing = true;
        let failed = json::parse(
            r#"{"type":"update_done","kind":"error","current":"0.6.24","latest":"","message":"the download answered 500"}"#,
        )
        .unwrap();
        apply_update_event(&mut m, &failed);
        assert!(!m.update_installing);
        assert_eq!(m.overlay, Overlay::None);
        assert!(m.notice_err);
        assert!(
            m.notice
                .as_deref()
                .unwrap_or("")
                .contains("the download answered 500"),
            "{:?}",
            m.notice
        );
    }

    #[test]
    fn command_palette_filter_handles_backspace_and_clear() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.19", "");
        m.overlay = Overlay::Commands {
            filter: "asdas".into(),
            index: 0,
        };
        let mut quit = false;
        handle_overlay_key(&c, &mut m, &Key::named("backspace"), &mut quit);
        assert_eq!(
            m.overlay,
            Overlay::Commands {
                filter: "asda".into(),
                index: 0,
            }
        );
        handle_overlay_key(&c, &mut m, &Key::named("delete"), &mut quit);
        assert_eq!(
            m.overlay,
            Overlay::Commands {
                filter: "asd".into(),
                index: 0,
            }
        );
        handle_overlay_key(&c, &mut m, &Key::ch('x'), &mut quit);
        assert_eq!(
            m.overlay,
            Overlay::Commands {
                filter: "asdx".into(),
                index: 0,
            }
        );
        handle_overlay_key(&c, &mut m, &Key::named("ctrl-u"), &mut quit);
        assert_eq!(
            m.overlay,
            Overlay::Commands {
                filter: String::new(),
                index: 0,
            }
        );
    }

    #[test]
    fn ctrl_l_cycles_verbosity_and_drawer_opens_on_down_at_bottom() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        let ctrl_l = Key::named("ctrl-l");
        let mut quit = false;
        handle_key(&c, &mut m, ctrl_l.clone(), &mut quit);
        assert_eq!(m.verbosity, "high");
        handle_key(&c, &mut m, ctrl_l, &mut quit);
        assert_eq!(m.verbosity, "low");
        m.session = Some(
            json::parse(
                r#"{"id":"s1","mode":"execute","todos":[{"content":"Lint project","status":"completed"},{"content":"Run tests","status":"in_progress"}],"children":[{"id":"sub_1","agent":"Reviewer","title":"Audit PR","state":"idle"}]}"#,
            )
            .unwrap(),
        );
        m.session_id = "s1".into();
        let down = Key::named("down");
        handle_key(&c, &mut m, down.clone(), &mut quit);
        assert!(matches!(
            m.overlay,
            Overlay::Drawer {
                tab: 0,
                cursor: 0,
                show_inactive: false
            }
        ));
        let frame = view::frame_text(&m);
        for want in [
            "Todos 1/2",
            "Subagents",
            "Shells",
            "[✓] Lint project",
            "[▸] Run tests",
            "tabs ←/→",
        ] {
            assert!(frame.contains(want), "drawer missing {}", want);
        }
        let right = Key::named("right");
        handle_overlay_key(&c, &mut m, &right, &mut quit);
        assert!(matches!(
            m.overlay,
            Overlay::Drawer {
                tab: 1,
                cursor: 0,
                show_inactive: false
            }
        ));
        let frame = view::frame_text(&m);
        assert!(frame.contains("No active subagents"));
        let ctrl_a = Key::named("ctrl-a");
        handle_overlay_key(&c, &mut m, &ctrl_a, &mut quit);
        let frame = view::frame_text(&m);
        assert!(frame.contains("Audit PR"));
        let up = Key::named("up");
        handle_overlay_key(&c, &mut m, &up, &mut quit);
        assert_eq!(m.overlay, Overlay::None);
    }

    #[test]
    fn down_while_scrolled_up_scrolls_instead_of_opening_drawer() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.scroll = 5;
        let mut quit = false;
        handle_key(&c, &mut m, Key::named("down"), &mut quit);
        assert_eq!(m.overlay, Overlay::None);
        assert_eq!(m.scroll, 4);
    }

    #[test]
    fn up_down_recall_input_history_then_open_drawer() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.push_history("first");
        m.push_history("second");
        let mut quit = false;
        let up = Key::named("up");
        let down = Key::named("down");
        handle_key(&c, &mut m, up.clone(), &mut quit);
        assert_eq!(m.input, "second");
        handle_key(&c, &mut m, up.clone(), &mut quit);
        assert_eq!(m.input, "first");
        handle_key(&c, &mut m, down.clone(), &mut quit);
        assert_eq!(m.input, "second");
        handle_key(&c, &mut m, down.clone(), &mut quit);
        assert_eq!(m.input, "");
        assert_eq!(m.hist_idx, -1);
        handle_key(&c, &mut m, down, &mut quit);
        assert!(matches!(m.overlay, Overlay::Drawer { tab: 0, .. }));
    }

    #[test]
    fn arrows_choose_question_options_before_input_history() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.21", "");
        m.push_history("old");
        m.set_question(Some(
            json::parse(r#"{"id":"q1","question":"pick one","options":["one","two","three"]}"#)
                .unwrap(),
        ));
        let mut quit = false;
        handle_key(&c, &mut m, Key::named("down"), &mut quit);
        assert_eq!(m.selected_option_index(), 1);
        handle_key(&c, &mut m, Key::named("down"), &mut quit);
        assert_eq!(m.selected_option_index(), 2);
        handle_key(&c, &mut m, Key::named("down"), &mut quit);
        assert_eq!(m.selected_option_index(), 0);
        handle_key(&c, &mut m, Key::named("up"), &mut quit);
        assert_eq!(m.selected_option_index(), 2);
        assert_eq!(m.input, "");
        assert_eq!(m.hist_idx, -1);
        m.set_question(None);
        assert_eq!(m.question_index, 0);
        handle_key(&c, &mut m, Key::named("up"), &mut quit);
        assert_eq!(m.input, "old");
    }

    #[test]
    fn multiline_composer_up_moves_cursor_without_touching_history() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.push_history("old");
        m.input = "row one\nrow two".into();
        m.cursor = m.input.chars().count();
        let mut quit = false;
        handle_key(&c, &mut m, Key::named("up"), &mut quit);
        assert_eq!(m.input, "row one\nrow two");
        assert!(m.cursor < m.input.chars().count());
        assert_eq!(m.scroll, 0);
    }

    #[test]
    fn shift_arrows_select_input_and_typing_replaces_selection() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.session_id = "s1".into();
        m.input = "abcdef".into();
        m.cursor = 1;
        let mut quit = false;
        let right = Key::named("shift-right");
        for _ in 0..3 {
            handle_key(&c, &mut m, right.clone(), &mut quit);
        }
        assert_eq!(m.input_sel(), Some((1, 4)));
        let frame = view::frame_text(&m);
        assert!(!frame.contains("\x1b[7m"));
        assert!(frame.contains(&format!("{}bcd", m.theme.edge)));
        handle_key(&c, &mut m, Key::named("backspace"), &mut quit);
        assert_eq!(m.input, "aef");
        assert_eq!(m.cursor, 1);
        m.cursor = 0;
        handle_key(&c, &mut m, right.clone(), &mut quit);
        handle_key(&c, &mut m, right, &mut quit);
        let ch = Key::ch('X');
        handle_key(&c, &mut m, ch, &mut quit);
        assert_eq!(m.input, "Xf");
    }

    #[test]
    fn mouse_drag_selects_composer_text_and_highlights_it() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.session_id = "s1".into();
        m.items.push(crate::tui::model::Item {
            kind: "assistant".into(),
            role: "assistant".into(),
            content: "hi".into(),
            ..Default::default()
        });
        m.input = "hello world today".into();
        m.cursor = m.input.chars().count();
        sync_view(&mut m);
        let left = view::composer_left(&m);
        let text_x = left + 3;
        let text_y = m.box_top + 1;
        let mut press = Key::named("mouse");
        press.x = text_x + 6;
        press.y = text_y;
        press.down = true;
        handle_key(&c, &mut m, press, &mut false);
        let mut drag = Key::named("mouse");
        drag.button = 32;
        drag.x = text_x + 11;
        drag.y = text_y;
        drag.down = true;
        handle_key(&c, &mut m, drag, &mut false);
        assert_eq!(m.input_sel(), Some((6, 11)));
        let frame = view::frame_text(&m);
        assert!(!frame.contains("\x1b[7m"));
        assert!(frame.contains(&format!("{}world", m.theme.edge)));
        let mut release = Key::named("mouse");
        release.x = text_x + 11;
        release.y = text_y;
        handle_key(&c, &mut m, release, &mut false);
        m.insert("ronto");
        assert_eq!(m.input, "hello ronto today");
    }

    #[test]
    fn mouse_drag_selects_chat_text_and_esc_clears() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.session_id = "s1".into();
        m.items.push(crate::tui::model::Item {
            kind: "assistant".into(),
            role: "assistant".into(),
            content: "First line alpha beta\nSecond line gamma delta".into(),
            ..Default::default()
        });
        sync_view(&mut m);
        let (row, col) = m
            .transcript_plain_lines()
            .iter()
            .enumerate()
            .find_map(|(i, l)| {
                l.find("alpha beta")
                    .map(|byte| (i, l[..byte].chars().count()))
            })
            .expect("assistant row with alpha beta");
        let max_start = m.total_rows.saturating_sub(m.view_rows);
        let start = max_start.saturating_sub(m.scroll).min(max_start);
        let screen_y = m.header_rows + (row - start) + 1;
        let mut press = Key::named("mouse");
        press.x = col + 1;
        press.y = screen_y;
        press.down = true;
        handle_key(&c, &mut m, press, &mut false);
        let mut drag = Key::named("mouse");
        drag.button = 32;
        drag.x = col + 11;
        drag.y = screen_y;
        drag.down = true;
        handle_key(&c, &mut m, drag, &mut false);
        assert_eq!(m.chat_selection_text(), "alpha beta");
        let frame = view::frame_text(&m);
        assert!(frame.contains("\x1b[7m"));
        let mut release = Key::named("mouse");
        release.x = col + 11;
        release.y = screen_y;
        handle_key(&c, &mut m, release, &mut false);
        assert_eq!(m.chat_selection_text(), "alpha beta");
        handle_key(&c, &mut m, Key::named("esc"), &mut false);
        assert!(m.chat_sel().is_none());
    }

    #[test]
    fn copy_sel_key_parses_from_kitty_cmd_c() {
        let keys = keys::parse(b"\x1b[99;9u\x1b[1;2C").0;
        assert_eq!(keys[0].name, "copy-sel");
        assert_eq!(keys[1].name, "shift-right");
    }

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
    fn model_slash_opens_the_picker_and_agent_command_is_gone() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.21", "");
        m.session_id = "s1".into();
        m.state = json::parse(
            r#"{"agent":"a2","agents":[{"id":"a1","name":"local","model":"m1"},{"id":"a2","name":"paid","model":"m2"}]}"#,
        )
        .unwrap();
        m.session =
            Some(json::parse(r#"{"id":"s1","agent":"a2","model":"m2","entries":[]}"#).unwrap());
        let out = run_slash(&c, &mut m, "/model");
        assert!(matches!(out, SlashOutcome::Handled));
        assert_eq!(m.overlay, Overlay::Agents { index: 1 });
        assert_eq!(m.notice, None);
        let cmds = view::slash_commands();
        assert!(cmds.iter().any(|(c, _)| *c == "/model"));
        assert!(!cmds.iter().any(|(c, _)| *c == "/agent"));
        let out = run_slash(&c, &mut m, "/agent");
        assert!(matches!(out, SlashOutcome::NotSlash));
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
    fn queued_messages_render_as_cards_and_click_opens_actions() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.21", "");
        m.session_id = "s1".into();
        m.busy = true;
        m.status = "streaming".into();
        m.items.push(crate::tui::model::Item {
            kind: "user".into(),
            role: "user".into(),
            content: "hi".into(),
            ..Default::default()
        });
        m.apply_event(&json::obj(vec![
            ("type", s("queued")),
            (
                "steers",
                Value::Arr(vec![
                    json::obj(vec![("id", s("q1")), ("text", s("queued prompt"))]),
                    json::obj(vec![("id", s("q2")), ("text", s("second prompt"))]),
                ]),
            ),
        ]));
        assert_eq!(m.steers.len(), 2);
        let (_, _, meta) = view::render_frame_meta(&m);
        m.queue_hits = meta.queue_hits.clone();
        assert_eq!(m.queue_hits.len(), 2, "queued cards own screen rows");
        let plain = view::strip_ansi(&view::frame_text(&m));
        assert!(plain.contains("QUEUED #1/2"), "{:?}", plain);
        assert!(plain.contains("queued prompt"), "{:?}", plain);
        let (top, _, _) = m.queue_hits[0];
        let mut press = Key::named("mouse");
        press.x = 10;
        press.y = top;
        press.down = true;
        let mut quit = false;
        handle_key(&c, &mut m, press, &mut quit);
        assert!(
            matches!(m.overlay, Overlay::QueueActions { ref steer, .. } if steer == "q1"),
            "{:?}",
            m.overlay
        );
        let overlay = view::strip_ansi(&view::frame_text(&m));
        assert!(overlay.contains("Force send now"), "{:?}", overlay);
        assert!(overlay.contains("Delete from queue"), "{:?}", overlay);
        assert!(overlay.contains("Queued #1 of 2"), "{:?}", overlay);
    }

    #[test]
    fn queue_slash_opens_the_list_and_single_queue_opens_actions() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.21", "");
        m.session_id = "s1".into();
        run_slash(&c, &mut m, "/queue");
        assert_eq!(m.notice.as_deref(), Some("No queued prompts"));
        m.apply_event(&json::obj(vec![
            ("type", s("queued")),
            (
                "steers",
                Value::Arr(vec![json::obj(vec![
                    ("id", s("q1")),
                    ("text", s("only one")),
                ])]),
            ),
        ]));
        run_slash(&c, &mut m, "/queue");
        assert!(matches!(m.overlay, Overlay::QueueActions { ref steer, .. } if steer == "q1"));
        m.overlay = Overlay::None;
        m.apply_event(&json::obj(vec![
            ("type", s("queued")),
            (
                "steers",
                Value::Arr(vec![
                    json::obj(vec![("id", s("q1")), ("text", s("one"))]),
                    json::obj(vec![("id", s("q2")), ("text", s("two"))]),
                ]),
            ),
        ]));
        run_slash(&c, &mut m, "/queue");
        assert_eq!(m.overlay, Overlay::Queue { index: 0 });
        let mut quit = false;
        handle_overlay_key(&c, &mut m, &Key::named("down"), &mut quit);
        assert_eq!(m.overlay, Overlay::Queue { index: 1 });
        handle_overlay_key(&c, &mut m, &Key::named("enter"), &mut quit);
        assert!(matches!(m.overlay, Overlay::QueueActions { ref steer, .. } if steer == "q2"));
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
    fn every_folded_tool_card_expands_at_medium_verbosity() {
        let mut m = Model::new(80, 24, "0.6.21", "");
        m.items.push(crate::tui::model::Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: r#"{"command":"seq 1 6"}"#.into(),
            output: (1..=6)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            exit: Some(0),
            ..Default::default()
        });
        let (_, rows) = view::render_frame(&m);
        m.row_item = rows;
        let row = m.row_item.iter().position(|o| *o == 0).unwrap() + 1;
        let before = view::strip_ansi(&view::frame_text(&m));
        assert!(before.contains("… 2 more lines"), "{:?}", before);
        assert_eq!(expand_at(&mut m, row), Some(0));
        assert!(m.items[0].expanded);
        let after = view::strip_ansi(&view::frame_text(&m));
        assert!(after.contains("6"), "expanded card reveals hidden lines");
        assert!(!after.contains("more lines"));
    }

    #[test]
    fn clipped_tool_head_expands_to_the_full_call() {
        let mut m = Model::new(60, 24, "0.6.21", "");
        let command = "echo this command is far too long to fit on one tool row in the card";
        m.items.push(crate::tui::model::Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: json::write_compact(&json::obj(vec![
                ("command", json::s(command)),
                ("description", json::s("long command")),
            ])),
            output: "ok".into(),
            exit: Some(0),
            ..Default::default()
        });
        let (_, rows) = view::render_frame(&m);
        m.row_item = rows;
        let row = m.row_item.iter().position(|o| *o == 0).unwrap() + 1;
        assert_eq!(expand_at(&mut m, row), Some(0));
        assert!(m.items[0].expanded);
        let plain = view::strip_ansi(&view::frame_text(&m));
        assert!(plain.contains("far too long to fit on"), "{:?}", plain);
        assert!(plain.contains("one tool row in the card"), "{:?}", plain);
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

    fn wheel(button: i32) -> Key {
        Key {
            name: "wheel".into(),
            button,
            down: true,
            ..Key::named("wheel")
        }
    }

    #[test]
    fn wheel_bursts_are_coalesced_and_clamped_at_ends() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.total_rows = 100;
        m.view_rows = 10;
        m.scroll = 1;
        let mut quit = false;
        let burst: Vec<Key> = (0..20).map(|_| wheel(64)).collect();
        assert!(process_keys(&c, &mut m, &burst, &mut quit));
        assert_eq!(m.scroll, 11, "burst capped at ten rows per tick");
        assert!(process_keys(&c, &mut m, &[wheel(65)], &mut quit));
        assert_eq!(m.scroll, 9, "single notch moves two rows");
        m.scroll = 90;
        assert!(
            !process_keys(&c, &mut m, &[wheel(64)], &mut quit),
            "top clamp"
        );
        assert_eq!(m.scroll, 90);
        handle_key(&c, &mut m, Key::named("pagedown"), &mut quit);
        handle_key(&c, &mut m, Key::named("pagedown"), &mut quit);
        assert_eq!(m.scroll, 66);
        m.scroll = 0;
        handle_key(&c, &mut m, Key::named("pagedown"), &mut quit);
        assert_eq!(m.scroll, 0);
    }

    #[test]
    fn pending_buffer_parses_past_the_key_batch_cap() {
        let mut pending = Vec::new();
        let line = format!("/attach /tmp/a very long file path with words and spaces\r");
        pending.extend_from_slice(line.as_bytes());
        let parsed = parse_pending(&mut pending);
        assert_eq!(parsed.len(), line.chars().count());
        assert_eq!(parsed.last().unwrap().name, "enter");
        assert!(pending.is_empty());
        let mut partial = "é".as_bytes()[..1].to_vec();
        assert!(parse_pending(&mut partial).is_empty());
        assert_eq!(partial.len(), 1, "incomplete rune stays pending");
    }

    #[test]
    fn bracketed_paste_crlf_is_normalized_and_files_become_badges() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let dir = std::env::temp_dir().join(format!("st-paste-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("demo.png");
        std::fs::write(&img, b"png").unwrap();
        let mut m = Model::new(80, 24, "0.6.9", "");
        let mut quit = false;
        let mut paste = Key::named("paste");
        paste.paste = "one\r\ntwo\rthree\r\n".into();
        handle_key(&c, &mut m, paste.clone(), &mut quit);
        assert_eq!(m.input, "one\ntwo\nthree\n");
        for _ in 0..12 {
            handle_key(&c, &mut m, paste.clone(), &mut quit);
        }
        let layout = view::layout_input(&m.input, 30);
        assert!(layout.len() > 10, "multiline paste wraps into rows");
        assert!(!m.input.contains('\r'));

        // Dropped file path arrives as a bracketed paste and queues a badge.
        let mut drop = Key::named("paste");
        drop.paste = img.to_string_lossy().replace(' ', "\\ ");
        handle_key(&c, &mut m, drop.clone(), &mut quit);
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].tag, "[Image 1]");
        assert!(m.attachments[0].is_image);
        assert!(m.input.contains("[Image 1] "));
        handle_key(&c, &mut m, Key::named("ctrl-u"), &mut quit);
        assert!(m.input.is_empty());
        assert!(m.attachments.is_empty());
        assert_eq!(m.attach_seq, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn attachment_badge_deletes_atomically_and_cursor_steps_over_it() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let dir = std::env::temp_dir().join(format!("st-badge-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("shot.png");
        std::fs::write(&img, b"png").unwrap();
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.insert("see ");
        m.attach_local_path(img.to_str().unwrap(), "shot.png");
        assert_eq!(m.input, "see [Image 1] ");
        let mut quit = false;
        handle_key(&c, &mut m, Key::named("left"), &mut quit);
        handle_key(&c, &mut m, Key::named("backspace"), &mut quit);
        assert_eq!(m.input, "see  ", "one backspace removes the whole token");
        assert!(m.attachments.is_empty());

        m.attach_local_path(img.to_str().unwrap(), "shot.png");
        handle_key(&c, &mut m, Key::named("left"), &mut quit);
        handle_key(&c, &mut m, Key::named("left"), &mut quit);
        assert_eq!(m.cursor, 4, "left arrow jumps cleanly over the badge");
        handle_key(&c, &mut m, Key::named("delete"), &mut quit);
        assert_eq!(m.input, "see   ", "one delete removes the whole token");
        assert!(m.attachments.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn draft_persists_attachments_and_drops_removed_files() {
        let dir = std::env::temp_dir().join(format!("st-draft-att-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("shot.png");
        std::fs::write(&img, b"png").unwrap();
        let home = dir.to_string_lossy().to_string();
        let mut m = Model::new(80, 24, "0.6.9", &home);
        m.session_id = "sess_A".into();
        m.insert("check ");
        m.attach_local_path(img.to_str().unwrap(), "shot.png");
        m.remember_draft();

        let mut b = Model::new(80, 24, "0.6.9", &home);
        b.session_id = "sess_A".into();
        b.load_draft();
        assert_eq!(b.input, m.input);
        assert_eq!(b.attachments.len(), 1);
        assert_eq!(b.attachments[0].tag, "[Image 1]");
        assert_eq!(b.attach_seq, 1);

        std::fs::remove_file(&img).unwrap();
        b.load_draft();
        assert_eq!(b.attachments.len(), 0, "missing local file is dropped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wheel_over_composer_scrolls_composer_not_transcript() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 32, "0.6.17", "");
        m.input = (0..20)
            .map(|i| format!("line {}", i))
            .collect::<Vec<_>>()
            .join("\n");
        m.cursor = m.input.chars().count();
        sync_view(&mut m);
        m.total_rows = 100;
        m.view_rows = 10;
        let input_bottom = m.input_scroll.get();
        assert!(input_bottom > 0, "composer should start scrolled to cursor");
        let mut inside = wheel(64);
        inside.x = 20;
        inside.y = m.box_top + 1;
        let mut quit = false;
        assert!(process_keys(&c, &mut m, &[inside.clone()], &mut quit));
        assert!(m.input_scroll.get() < input_bottom);
        assert_eq!(m.scroll, 0, "wheel over composer touched transcript");
        let mut outside = wheel(64);
        outside.x = 20;
        outside.y = 2;
        let before_input = m.input_scroll.get();
        assert!(process_keys(&c, &mut m, &[outside], &mut quit));
        assert_eq!(m.scroll, 2);
        assert_eq!(m.input_scroll.get(), before_input);
    }

    #[test]
    fn single_wheel_notch_moves_two_rows() {
        let c = Client::new("http://127.0.0.1:1", "t");
        let mut m = Model::new(80, 24, "0.6.9", "");
        m.total_rows = 100;
        m.view_rows = 10;
        let mut quit = false;
        assert!(process_keys(&c, &mut m, &[wheel(64)], &mut quit));
        assert_eq!(m.scroll, 2);
        assert!(process_keys(&c, &mut m, &[wheel(65)], &mut quit));
        assert_eq!(m.scroll, 0);
        assert!(!process_keys(&c, &mut m, &[wheel(65)], &mut quit));
    }
}
