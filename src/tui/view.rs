//! Frame assembly in the ronto-harness terminal layout, repainted in the
//! NEKOPARA palette: centered st emblem and wordmark on an empty session,
//! compact header, shaded transcript cards, dashed composer box, command
//! palette and inline slash/@ completion.

use crate::json::{self, Value};
use crate::tui::attach;
use crate::tui::border;
use crate::tui::markdown;
use crate::tui::mentions;
use crate::tui::model::{verbosity_label as verbosity_label_for, Item, Model, Overlay, TurnFooter};
use crate::tui::theme::{self, Theme, BOLD, BOLD_OFF, RESET};

const BOX_LEFT: usize = 2;
const CARD_LEAD: usize = 4;
const CARD_RIGHT_PAD: usize = 2;
const PLACEHOLDER: &str = r#"Ask anything... "SHIP IT!!!" /commands"#;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SCRIM_PREFIX: &str = "\x1b[48;2;9;8;10m\x1b[2m\x1b[38;2;117;106;112m";
const SHADOW_BG: &str = "\x1b[48;2;2;2;4m";

/// Visible width of a styled string, ignoring ANSI escapes.
pub fn width_of(s: &str) -> usize {
    let mut w = 0usize;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                for n in it.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            continue;
        }
        w += 1;
    }
    w
}

pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                for n in it.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Background text on the same row as a modal box, split around its columns
/// so the dimmed transcript stays visible in the margins instead of being
/// replaced by a blank scrim rectangle.
fn dim_margins(base: &str, line: &str, w: usize, oleft: usize) -> (String, String) {
    let plain = strip_ansi(base);
    let mut chars: Vec<char> = plain.chars().take(w).collect();
    while chars.len() < w {
        chars.push(' ');
    }
    let left_end = oleft.min(w);
    let left: String = chars[..left_end].iter().collect();
    let right_start = (oleft + width_of(line)).min(w);
    let right: String = chars[right_start..].iter().collect();
    (left, right)
}

fn clip_plain(s: &str, w: usize) -> String {
    if w < 1 {
        return String::new();
    }
    let n = s.chars().count();
    if n <= w {
        return s.to_string();
    }
    let mut out: String = s.chars().take(w.saturating_sub(1)).collect();
    if w > 1 {
        out.push('…');
    }
    out
}

/// Visible width and a clip that keeps ANSI sequences intact.
pub fn clip_styled(s: &str, width: usize) -> String {
    if width_of(s) <= width {
        return s.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut w = 0usize;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            out.push(c);
            if it.peek() == Some(&'[') {
                if let Some(n) = it.next() {
                    out.push(n);
                    for n in it.by_ref() {
                        out.push(n);
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
            }
            continue;
        }
        if w + 1 >= width {
            out.push('…');
            break;
        }
        out.push(c);
        w += 1;
    }
    out.push_str(RESET);
    out
}

fn center(s: &str, width: usize) -> String {
    let w = width_of(s);
    let pad = width.saturating_sub(w) / 2;
    format!("{}{}", " ".repeat(pad), s)
}

fn sanitize_text(s: &str) -> String {
    let s = strip_ansi(s);
    let mut out = String::new();
    let mut col = 0usize;
    for r in s.chars() {
        if r == '\t' {
            let n = 8 - col % 8;
            out.push_str(&" ".repeat(n));
            col += n;
        } else if r >= '\x20' && r != '\x7f' {
            out.push(r);
            col += 1;
        }
    }
    out
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Single-line preview capped at max_chars without joining the whole string.
fn preview_one_line(s: &str, max_chars: usize) -> String {
    if max_chars < 1 {
        return String::new();
    }
    let mut out = String::new();
    let mut count = 0usize;
    let mut overflow = false;
    let mut first = true;
    for word in s.split_whitespace() {
        if !first {
            if count >= max_chars {
                overflow = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        first = false;
        for c in word.chars() {
            if count >= max_chars {
                overflow = true;
                break;
            }
            out.push(c);
            count += 1;
        }
        if overflow {
            break;
        }
    }
    if !overflow {
        return out;
    }
    if max_chars == 1 {
        return String::new();
    }
    out.pop();
    out.push('…');
    out
}

/// Greedy word wrap like the Go view: break on spaces, hard break long words.
fn wrap_text(s: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut out: Vec<String> = Vec::new();
    for para in s.split('\n') {
        let cleaned = sanitize_text(para);
        if cleaned.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut rest = cleaned.as_str();
        loop {
            let mut split_byte: Option<usize> = None;
            let mut count = 0usize;
            for (idx, _) in rest.char_indices() {
                if count == w {
                    split_byte = Some(idx);
                    break;
                }
                count += 1;
            }
            let Some(cut_byte) = split_byte else {
                out.push(rest.to_string());
                break;
            };
            let head = &rest[..cut_byte];
            if let Some(pos) = head.rfind(' ') {
                if pos > 0 {
                    out.push(head[..pos].trim_end().to_string());
                    rest = rest[pos..].trim_start();
                    continue;
                }
            }
            out.push(head.to_string());
            rest = rest[cut_byte..].trim_start();
        }
    }
    out
}

/// Counts wrapped rows using the same break rules as wrap_text without storing lines.
fn wrap_text_count(s: &str, w: usize) -> usize {
    let w = w.max(1);
    let mut total = 0usize;
    for para in s.split('\n') {
        let cleaned = sanitize_text(para);
        if cleaned.is_empty() {
            total += 1;
            continue;
        }
        let mut rest = cleaned.as_str();
        loop {
            let mut split_byte: Option<usize> = None;
            let mut count = 0usize;
            for (idx, _) in rest.char_indices() {
                if count == w {
                    split_byte = Some(idx);
                    break;
                }
                count += 1;
            }
            let Some(cut_byte) = split_byte else {
                total += 1;
                break;
            };
            let head = &rest[..cut_byte];
            if let Some(pos) = head.rfind(' ') {
                if pos > 0 {
                    total += 1;
                    rest = rest[pos..].trim_start();
                    continue;
                }
            }
            total += 1;
            rest = rest[cut_byte..].trim_start();
        }
    }
    total
}

/// How many wrapped rows a text occupies at the given width; used by the
/// click-to-expand threshold for reasoning cards.
pub fn wrapped_line_count(s: &str, w: usize) -> usize {
    wrap_text_count(s, w)
}

fn lines_of(s: &str) -> Vec<String> {
    s.replace("\r\n", "\n")
        .replace('\r', "")
        .trim_end_matches('\n')
        .split('\n')
        .map(|l| l.to_string())
        .collect()
}

pub fn render(m: &Model, out_writer: impl FnOnce(String)) {
    let (out, _, _) = render_frame_meta(m);
    out_writer(out);
}

#[derive(Debug, Clone, Default)]
pub struct FrameMeta {
    pub header_rows: usize,
    pub view_rows: usize,
    pub total_rows: usize,
    pub box_top: usize,
    pub box_rows: usize,
    pub scroll: usize,
    pub queue_hits: Vec<(usize, usize, usize)>,
}

/// Renders the frame and returns, for every terminal row, the transcript item
/// index that owns it (-1 for chrome or gaps).
pub fn render_frame(m: &Model) -> (String, Vec<i64>) {
    let (s, r, _) = render_frame_meta(m);
    (s, r)
}

/// Per-row frame output plus the modal shadow and cursor suffix. The event
/// loop repaints only rows that differ from the previous frame so steady rows
/// keep their background untouched while the composer border animates.
pub struct FrameParts {
    pub rows: Vec<String>,
    pub tail: String,
    pub row_map: Vec<i64>,
    pub meta: FrameMeta,
}

pub fn render_frame_meta(m: &Model) -> (String, Vec<i64>, FrameMeta) {
    let parts = render_frame_parts(m);
    let mut out = String::new();
    if m.sync_updates {
        out.push_str("\x1b[?2026h\x1b[?25l\x1b[H");
    } else {
        out.push_str("\x1b[?25l\x1b[H");
    }
    for (i, line) in parts.rows.iter().enumerate() {
        out.push_str(&format!("\x1b[{};1H{}", i + 1, line));
    }
    out.push_str(&parts.tail);
    (out, parts.row_map, parts.meta)
}

pub fn render_frame_parts(m: &Model) -> FrameParts {
    let h = m.height.max(10);
    let w = m.width.max(24);
    let th = &m.theme;
    let blank = empty(m);
    let left = if blank {
        let bw = w.saturating_sub(4).min(84);
        ((w.saturating_sub(bw)) / 2).max(1)
    } else {
        BOX_LEFT
    };

    let (dock, dock_queue_hits) = dock_lines(m, w, left, th);
    let card = m.permission.is_some() || m.question.is_some();
    let (mut box_rows, cursor_row, cursor_col, cursor_visible) =
        composer_box(m, w, h, th, left, card);
    let mut meta = FrameMeta {
        box_rows: box_rows.len(),
        ..Default::default()
    };
    let header = if blank {
        Vec::new()
    } else {
        header_bar(m, w, th)
    };
    let header_len = header.len();
    let trans_rows = h
        .saturating_sub(header.len() + dock.len() + box_rows.len() + 2)
        .max(1);

    let mut frame: Vec<String> = Vec::new();
    let mut row_items: Vec<i64> = Vec::new();
    let mut view_start = 0usize;
    let mut view_total = 0usize;
    let mut view_max_start = 0usize;
    if blank {
        m.transcript_cache.borrow_mut().clear();
        let hero = hero_block(m, w, th);
        let content_h = hero.len() + dock.len() + box_rows.len();
        let above = (h.saturating_sub(2 + content_h)) / 2;
        for _ in 0..above {
            frame.push(String::new());
        }
        frame.extend(hero);
    } else {
        frame.extend(header);
        let mut cache = m.transcript_cache.borrow_mut();
        sync_transcript_cache(&mut cache, m, w, th);
        let total = cache.total_rows();
        let max_start = total.saturating_sub(trans_rows);
        // A wheel scroll pins the top row of the view until it reaches the
        // bottom again, so streaming text below never drags the reader away.
        let pinned = m.scroll > 0 && m.total_rows > 0 && m.view_rows > 0;
        let start = if pinned {
            m.total_rows
                .saturating_sub(m.view_rows)
                .saturating_sub(m.scroll)
                .min(max_start)
        } else {
            max_start.saturating_sub(m.scroll).min(max_start)
        };
        meta.scroll = max_start.saturating_sub(start);
        view_start = start;
        view_total = total;
        view_max_start = max_start;
        meta.header_rows = header_len;
        meta.view_rows = trans_rows;
        meta.total_rows = total;
        let chat_sel = m.chat_sel();
        for i in 0..trans_rows {
            if start + i < total {
                let idx = start + i;
                let (mut line, owner) = cache.row_styled_and_owner(idx);
                if let Some(sel) = chat_sel {
                    let line_w = cache.row_plain_char_len(idx).unwrap_or(0);
                    if let Some((lo, hi)) = sel.row_cols(idx, line_w) {
                        line = crate::tui::selection::highlight_ansi_range(&line, lo, hi, th);
                    }
                }
                frame.push(line);
                row_items.push(owner);
            } else {
                frame.push(String::new());
                row_items.push(-1);
            }
        }
    }
    frame.extend(dock);
    if !blank {
        let dock_base = header_len + trans_rows;
        for (a, b, idx) in dock_queue_hits {
            meta.queue_hits
                .push((dock_base + a + 1, dock_base + b + 1, idx));
        }
    }
    if !blank && !box_rows.is_empty() && view_total > trans_rows && view_start < view_max_start {
        let below = view_total - trans_rows - view_start;
        box_rows[0] = patch_scroll_badge(&box_rows[0], below, w, left, th);
    }
    let box_top = frame.len();
    meta.box_top = box_top + 1;
    let has_box = !box_rows.is_empty();
    frame.extend(box_rows);
    if blank {
        while frame.len() < h.saturating_sub(2) {
            frame.push(String::new());
        }
    }
    frame.push(footer_line(m, w, th));
    frame.push(String::new());
    frame.truncate(h);
    while frame.len() < h {
        frame.push(String::new());
    }

    if matches!(m.overlay, Overlay::None) {
        patch_inline_popup(m, w, left, th, box_top, &mut frame);
    }

    let mut overlay_active = false;
    let mut live_preview = false;
    let mut shadow: Option<(usize, usize, usize, usize)> = None;
    if let Some((box_lines, top, oleft, lp)) = build_overlay(m, w, h, th) {
        overlay_active = true;
        live_preview = lp;
        let box_w = box_lines.first().map(|l| width_of(l)).unwrap_or(0);
        if box_w > 0 {
            shadow = Some((top, oleft, box_w, box_lines.len()));
        }
        let mut next = vec![String::new(); h];
        for row in 0..h {
            let base = frame.get(row).cloned().unwrap_or_default();
            let in_box = row >= top && row < top + box_lines.len();
            if live_preview {
                if in_box {
                    let line = &box_lines[row - top];
                    let (left, right) = dim_margins(&base, line, w, oleft);
                    next[row] = format!("\x1b[2m{}{}{}\x1b[0m", left, line, right);
                } else {
                    next[row] = format!("\x1b[2m{}\x1b[0m", base);
                }
            } else if in_box {
                let line = &box_lines[row - top];
                let (left, right) = dim_margins(&base, line, w, oleft);
                next[row] = format!(
                    "{}{}{}{}{}{}{}",
                    SCRIM_PREFIX, left, RESET, line, SCRIM_PREFIX, right, RESET
                );
            } else {
                let plain = clip_styled(&strip_ansi(&base), w);
                let pw = plain.chars().count();
                next[row] = format!(
                    "{}{}{}{}",
                    SCRIM_PREFIX,
                    plain,
                    " ".repeat(w.saturating_sub(pw)),
                    RESET
                );
            }
        }
        frame = next;
    }

    let mut rows: Vec<String> = Vec::with_capacity(h);
    let scrollbar = if !overlay_active && !blank && view_total > trans_rows {
        Some(scroll_thumb(view_start, trans_rows, view_total))
    } else {
        None
    };
    for i in 0..h {
        // Paint the transcript scrollbar inline in column w so animated redraws
        // never erase column w with a space and repaint it in a second pass.
        if let Some((thumb_top, thumb_bot)) = scrollbar {
            if i >= header_len && i < header_len + trans_rows && w > 1 {
                let row_idx = i - header_len;
                let bar = if row_idx >= thumb_top && row_idx < thumb_bot {
                    format!("{}{}{}", th.ok, "┃", RESET)
                } else {
                    format!("{}{}{}", th.muted, "│", RESET)
                };
                let body = write_line(&frame[i], w - 1, &th.page);
                rows.push(format!("{}{}{}", body, th.page, bar));
                continue;
            }
        }
        rows.push(write_line(&frame[i], w, &th.page));
    }
    let mut tail = String::new();
    if let Some((top, oleft, box_w, box_h)) = shadow {
        // Drop shadow on the right and bottom edges of the modal gives the
        // window depth over the dimmed backdrop without a full screen box.
        for i in 1..box_h {
            let row = top + i + 1;
            if row < 1 || row > h {
                continue;
            }
            if oleft + box_w + 1 <= w {
                let sw = 2usize.min(w.saturating_sub(oleft + box_w));
                tail.push_str(&format!(
                    "\x1b[{};{}H{}{}{}",
                    row,
                    oleft + box_w + 1,
                    SHADOW_BG,
                    " ".repeat(sw),
                    RESET
                ));
            }
        }
        let bot_row = top + box_h + 1;
        if bot_row >= 1 && bot_row <= h && oleft + 3 <= w {
            let sw = box_w.min(w.saturating_sub(oleft + 2));
            tail.push_str(&format!(
                "\x1b[{};{}H{}{}{}",
                bot_row,
                oleft + 3,
                SHADOW_BG,
                " ".repeat(sw),
                RESET
            ));
        }
    }
    if !overlay_active && cursor_visible && has_box {
        let y = (box_top + 2 + cursor_row).clamp(1, h);
        let x = (left + 3 + cursor_col).clamp(1, w);
        if m.sync_updates {
            tail.push_str(&format!("\x1b[{};{}H\x1b[?25h\x1b[?2026l", y, x));
        } else {
            tail.push_str(&format!("\x1b[{};{}H\x1b[?25h", y, x));
        }
    } else if m.sync_updates {
        tail.push_str("\x1b[?25l\x1b[?2026l");
    } else {
        tail.push_str("\x1b[?25l");
    }
    let mut row_map = vec![-1i64; h];
    if !blank {
        for (j, owner) in row_items.iter().enumerate().take(trans_rows) {
            let row = header_len + j;
            if row < h {
                row_map[row] = *owner;
            }
        }
    }
    FrameParts {
        rows,
        tail,
        row_map,
        meta,
    }
}

pub fn scroll_thumb(start: usize, view: usize, total: usize) -> (usize, usize) {
    if total <= view || view == 0 {
        return (0, 0);
    }
    let size = ((view * view) / total).max(1);
    let max_start = total - view;
    let top = if max_start > 0 {
        (start * (view - size)) / max_start
    } else {
        0
    };
    (top, top + size)
}

fn patch_scroll_badge(_existing: &str, below: usize, w: usize, left: usize, th: &Theme) -> String {
    let badge = format!(" ↓ {} lines · End ", below);
    let badge_w = badge.chars().count();
    let dashes = w.saturating_sub(2 * left + badge_w).max(1);
    let gap = format!("{}{}", th.page, " ".repeat(left));
    format!(
        "{}{}{}{}{}{}{}{}{}{}",
        th.page,
        " ".repeat(left),
        th.bg_user,
        th.ok,
        "╴".repeat(dashes),
        BOLD,
        badge,
        BOLD_OFF,
        RESET,
        gap
    )
}

fn write_line(s: &str, w: usize, page: &str) -> String {
    let plain = strip_ansi(s);
    let clipped = if plain.chars().count() > w {
        clip_styled(s, w)
    } else {
        s.to_string()
    };
    let replacement = format!("{}{}", RESET, page);
    let mut out = format!("{}{}", page, clipped.replace(RESET, &replacement));
    let pw = width_of(&out);
    if pw < w {
        out.push_str(page);
        out.push_str(&" ".repeat(w - pw));
        out.push_str(RESET);
    }
    out
}

fn reapply_bg(s: &str, bg: &str) -> String {
    s.replace(RESET, &format!("{}{}", RESET, bg))
}

fn empty(m: &Model) -> bool {
    m.items.is_empty() && m.permission.is_none() && m.question.is_none()
}

fn short_project(p: &str, w: usize) -> String {
    if p.is_empty() {
        return String::new();
    }
    let trimmed = p.trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    let s = if parts.len() > 3 {
        format!("…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        trimmed.to_string()
    };
    clip_plain(&s, w)
}

fn fmt_tokens(n: i64) -> String {
    if n >= 1000 {
        format!("{:.1}K", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

fn fmt_duration_ms(ms: i64) -> String {
    if ms < 1000 {
        return format!("{}ms", ms);
    }
    let secs = ms / 1000;
    if secs < 60 {
        return format!("{:.1}s", ms as f64 / 1000.0);
    }
    let mins = secs / 60;
    let rem_s = secs % 60;
    if mins < 60 {
        return format!("{}m {}s", mins, rem_s);
    }
    let hrs = mins / 60;
    let rem_m = mins % 60;
    format!("{}h {}m", hrs, rem_m)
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

fn parse_rfc3339(s: &str) -> Option<i64> {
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
    Some(days * 86400 + hh * 3600 + mm * 60 + ss)
}

fn fmt_relative_age(at: &str, now: i64) -> String {
    if at.is_empty() || at == "now" {
        return "now".to_string();
    }
    let Some(t) = parse_rfc3339(at) else {
        return String::new();
    };
    let d = (now - t).max(0);
    if d < 60 {
        "now".into()
    } else if d < 3600 {
        format!("{}m", d / 60)
    } else if d < 86400 {
        format!("{}h", d / 3600)
    } else {
        format!("{}d", d / 86400)
    }
}

fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn hero_block(m: &Model, w: usize, th: &Theme) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for row in theme::render_st_logo(th) {
        out.push(center(&row, w));
    }
    let mark = format!("{}{}{}{}", BOLD, th.text, theme::WORDMARK, RESET);
    out.push(String::new());
    out.push(center(&mark, w));
    let agent = m.agent_name();
    let model = m.model_name();
    if agent.is_empty() {
        let hint = format!(
            "{}{}No agent configured{}{} · {}{}type /model to connect a model server{}",
            th.warn, "", RESET, th.muted, th.subtle, "", RESET
        );
        out.push(String::new());
        out.push(center(&hint, w));
        out.push(String::new());
    } else {
        let mut parts: Vec<String> = Vec::new();
        parts.push(format!("{}{}{}", th.accent, agent, RESET));
        if !model.is_empty() {
            parts.push(format!("{}{}{}", th.text, model, RESET));
        }
        if !m.version.is_empty() {
            parts.push(format!(
                "{}{}{}",
                th.subtle,
                format!("v{}", m.version),
                RESET
            ));
        }
        let sep = format!("{} · {}", th.muted, RESET);
        out.push(String::new());
        out.push(center(&parts.join(&sep), w));
        out.push(String::new());
    }
    out
}

fn header_bar(m: &Model, w: usize, th: &Theme) -> Vec<String> {
    let title = clip_plain(&m.title(), (w / 2).max(12));
    let mut left = format!("  {}◆{} {}{}{}", th.edge, RESET, th.subtle, title, RESET);
    if m.session_count() > 1 {
        left.push_str(&format!(
            "{}{} ({}){}",
            th.muted,
            RESET,
            m.session_count(),
            ""
        ));
        left.push_str(RESET);
    }
    let mut pills: Vec<String> = Vec::new();
    if m.mcp_count() > 0 {
        let dot = if m.mcp_running() > 0 {
            format!("{}●{}", th.ok, RESET)
        } else {
            format!("{}○{}", th.muted, RESET)
        };
        pills.push(format!("{}{}{} MCP{}", dot, th.muted, "", RESET));
    }
    pills.push(format!("{}{}{}", th.muted, verbosity_pill_plain(m), RESET));
    let perm = m.permissions();
    let (pcol, plbl) = match perm.as_str() {
        "full" => (th.accent.as_str(), "IDGAF"),
        "allowlist" => (th.teal.as_str(), "allowlist"),
        other => (th.muted.as_str(), other),
    };
    pills.push(format!("{}{}{}", pcol, plbl, RESET));
    let sep = format!("{} · {}", th.muted, RESET);
    let right = format!("{}  ", pills.join(&sep));
    let lw = width_of(&left);
    let rw = width_of(&right);
    let gap = w.saturating_sub(lw + rw).max(1);
    let top = format!("{}{}{}", left, " ".repeat(gap), right);
    let rule = format!(
        "{}{}{}{}",
        " ".repeat(BOX_LEFT),
        th.muted,
        "─".repeat(w.saturating_sub(2 * BOX_LEFT).max(1)),
        RESET
    );
    vec![top, rule]
}

fn verbosity_pill_plain(m: &Model) -> &'static str {
    verbosity_label_for(&m.verbosity)
}

fn context_pill(m: &Model, th: &Theme) -> String {
    if m.fill <= 0 {
        return String::new();
    }
    if m.n_ctx > 0 {
        let mut limit = m.n_ctx as f64;
        if m.compact_at > 0.0 && m.compact_at < 1.0 {
            limit *= m.compact_at;
        }
        let pct = if limit > 0.0 {
            ((m.fill as f64 * 100.0 / limit) + 0.5) as i64
        } else {
            0
        }
        .clamp(0, 100);
        let col = if pct >= 90 {
            th.red.as_str()
        } else if pct >= 65 {
            th.warn.as_str()
        } else {
            th.subtle.as_str()
        };
        return format!(
            "{}{}{} · {}{}{} tok{}",
            col,
            format!("{}%", pct),
            RESET,
            th.muted,
            fmt_tokens(m.fill),
            "",
            RESET
        );
    }
    format!("{}{} tok{}", th.subtle, fmt_tokens(m.fill), RESET)
}

fn footer_line(m: &Model, w: usize, th: &Theme) -> String {
    let mut left = format!(
        "{}{}{}{}",
        " ".repeat(BOX_LEFT),
        th.muted,
        short_project(&m.project, (w / 3).max(12)),
        RESET
    );
    if empty(m) && m.mcp_count() > 0 {
        let dot = if m.mcp_running() > 0 {
            format!("{}●{}", th.ok, RESET)
        } else {
            format!("{}○{}", th.subtle, RESET)
        };
        left.push_str(&format!("  {}  {} MCP{}", dot, m.mcp_count(), th.subtle));
        left.push_str(RESET);
    }
    let mut right_parts: Vec<String> = Vec::new();
    let key = |k: &str, label: &str| format!("{}{}{}{}{}", th.text, k, RESET, th.muted, label);
    if w >= 72 {
        right_parts.push(key("shift+tab", " mode"));
        right_parts.push(key("ctrl+s", " sessions"));
        right_parts.push(key("ctrl+x", " commands"));
    } else {
        right_parts.push(key("ctrl+s", " sessions"));
        right_parts.push(key("ctrl+x", " commands"));
    }
    let sep = format!("{} │ {}", th.muted, RESET);
    let right = format!("{}{}", right_parts.join(&sep), RESET);
    let right = format!("{}{}", right, " ".repeat(BOX_LEFT));
    let lw = width_of(&left);
    let rw = width_of(&right);
    let gap = w.saturating_sub(lw + rw).max(1);
    format!("{}{}{}{}", left, " ".repeat(gap), right, RESET)
}

fn queued_cards(
    m: &Model,
    w: usize,
    left: usize,
    th: &Theme,
) -> (Vec<String>, Vec<(usize, usize, usize)>) {
    let mut out: Vec<String> = Vec::new();
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    if empty(m) || m.steers.is_empty() {
        return (out, hits);
    }
    let content_w = w.saturating_sub(2 * left + 6).max(8);
    let head = format!("{}◆{}", th.warn, RESET);
    let cont = format!("{}│{}", th.warn, RESET);
    for (i, st) in m.steers.iter().enumerate() {
        let start = out.len();
        let tag = if m.steers.len() > 1 {
            format!("QUEUED #{}/{}", i + 1, m.steers.len())
        } else {
            "QUEUED".to_string()
        };
        let mut body: Vec<String> = vec![format!(
            "{}{}{}{} · {}click to manage{}",
            BOLD, th.warn, tag, RESET, th.subtle, RESET
        )];
        let text = if st.text.trim().is_empty() {
            "(no text)"
        } else {
            st.text.trim()
        };
        let wrapped = wrap_text(text, content_w);
        for l in wrapped.iter().take(2) {
            body.push(format!("{}{}{}", th.text, l, RESET));
        }
        if wrapped.len() > 2 {
            body.push(format!("{}…{}", th.muted, RESET));
        }
        if !st.attachments.is_empty() {
            body.push(format!(
                "{}({} attachment(s)){}",
                th.subtle,
                st.attachments.len(),
                RESET
            ));
        }
        let card = frame_message_card(&body, w, left, &th.bg_card, &head, &cont, th);
        out.extend(card);
        hits.push((start, out.len().saturating_sub(1), i));
    }
    (out, hits)
}

fn dock_lines(
    m: &Model,
    w: usize,
    left: usize,
    th: &Theme,
) -> (Vec<String>, Vec<(usize, usize, usize)>) {
    let mut out: Vec<String> = Vec::new();
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    if let Some(notice) = &m.notice {
        let col = if m.notice_err {
            th.red.as_str()
        } else if notice.starts_with("Press ") {
            th.warn.as_str()
        } else {
            th.ok.as_str()
        };
        let bw = w.saturating_sub(2 * left).max(12);
        out.push(format!(
            "{}{}● {}{}",
            " ".repeat(left),
            col,
            clip_plain(&sanitize_text(notice), bw.saturating_sub(2).max(4)),
            RESET
        ));
    }
    let todos = m.todos();
    let kids = m.children();
    let cue = pending_phase_cue(m, th);
    if !cue.is_empty() || !todos.is_empty() || !kids.is_empty() {
        let mut parts: Vec<String> = Vec::new();
        if !cue.is_empty() {
            parts.push(cue);
        }
        if !todos.is_empty() {
            let done = todos
                .iter()
                .filter(|(_, s)| s == "done" || s == "completed")
                .count();
            let active = todos
                .iter()
                .find(|(_, s)| s == "in_progress" || s == "running")
                .or_else(|| todos.iter().find(|(_, s)| s != "done" && s != "completed"))
                .map(|(c, _)| c.clone())
                .unwrap_or_default();
            let mut seg = format!(
                "{}{}{}",
                th.accent,
                format!("▸ [{}/{}]", done, todos.len()),
                RESET
            );
            if !active.is_empty() {
                seg.push_str(&format!(
                    " {}{}{}",
                    th.text,
                    clip_plain(&sanitize_text(&active), (w / 2).max(12)),
                    RESET
                ));
            }
            parts.push(seg);
        }
        if !kids.is_empty() {
            parts.push(format!("{}● {} subagent{}", th.ok, kids.len(), RESET));
        }
        out.push(format!(
            "{}{}",
            " ".repeat(left),
            parts.join(&format!("{}  │  {}", th.muted, RESET))
        ));
    }
    let (qlines, qhits) = queued_cards(m, w, left, th);
    if !qlines.is_empty() {
        let base = out.len();
        for (a, b, idx) in qhits {
            hits.push((base + a, base + b, idx));
        }
        out.extend(qlines);
    }
    for block in dock_blocks(m, w.saturating_sub(2 * BOX_LEFT + 6).max(1), th) {
        let card = indent_card(&block, &th.bg_card, &th.warn);
        let spanned = card
            .iter()
            .map(|l| span_line(l, w, BOX_LEFT, BOX_LEFT, th))
            .collect::<Vec<_>>();
        out.extend(spanned);
        out.push(String::new());
    }
    (out, hits)
}

fn indent_card(lines: &[String], _bg: &str, bar: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    out.push(format!("{}┃{}", bar, RESET));
    for l in lines {
        out.push(format!("{}┃{}  {}", bar, RESET, l));
    }
    out.push(format!("{}┃{}", bar, RESET));
    out
}

fn span_line(l: &str, w: usize, left: usize, right: usize, th: &Theme) -> String {
    let inner = w.saturating_sub(left + right).max(1);
    let clipped = clip_styled(l, inner);
    let content = reapply_bg(&clipped, &th.bg_card);
    let pad = inner.saturating_sub(width_of(&content));
    format!(
        "{}{}{}{}{}{}{}{}{}{}",
        th.page,
        " ".repeat(left),
        th.bg_card,
        content,
        " ".repeat(pad),
        RESET,
        th.page,
        " ".repeat(right),
        RESET,
        ""
    )
}

fn dock_blocks(m: &Model, w: usize, th: &Theme) -> Vec<Vec<String>> {
    let mut blocks: Vec<Vec<String>> = Vec::new();
    if let Some(q) = &m.question {
        let mut b: Vec<String> = Vec::new();
        let text = q.str_or("question", "");
        let head = "⚿ Question";
        b.push(format!("{}{}{}{}", BOLD, th.warn, head, RESET));
        for l in wrap_text(&text, w.saturating_sub(2).max(8)) {
            b.push(format!("{}{}{}", BOLD, th.text, l) + RESET);
        }
        let opts = m.question_options();
        let selected = m.selected_option_index();
        for (i, o) in opts.iter().enumerate() {
            let line = format!("{}) {}", i + 1, o);
            if i == selected {
                b.push(format!(
                    "{}{}{}▌ {}{}{} {}",
                    th.bg_select, th.warn, "", BOLD, th.text, line, RESET
                ));
            } else {
                b.push(format!("  {}{}{}", th.text, line, RESET));
            }
        }
        b.push(format!(
            "{}↑↓ pick · Enter confirms · Esc x2 stops{}",
            th.subtle, RESET
        ));
        blocks.push(b);
    }
    if let Some(p) = &m.permission {
        let mut b: Vec<String> = Vec::new();
        let who = {
            let ag = p.str_or("agent", "");
            if ag.is_empty() {
                "Wants".to_string()
            } else {
                format!("{} wants", ag)
            }
        };
        b.push(format!(
            "{}{}⚿ {} to run{}{}  ({}){}",
            BOLD,
            th.warn,
            clip_plain(&who, w),
            RESET,
            th.subtle,
            p.str_or("tool", ""),
            RESET
        ));
        let desc = p.str_or("description", "");
        if !desc.is_empty() {
            b.push(format!("{}{}{}", th.subtle, clip_plain(&desc, w), RESET));
        }
        let what = {
            let c = p.str_or("command", "");
            if c.is_empty() {
                p.str_or("path", "")
            } else {
                c
            }
        };
        if !what.is_empty() {
            for l in wrap_text(&what, w.saturating_sub(2).max(8)) {
                b.push(format!("{}{}{}", BOLD, th.text, l) + RESET);
            }
        }
        let actions = if p.str_or("tool", "") == "bash" || p.str_or("tool", "").starts_with("mcp__")
        {
            vec![("once", "y"), ("always", "a"), ("deny", "d")]
        } else {
            vec![("once", "y"), ("deny", "d")]
        };
        let mut choices: Vec<String> = Vec::new();
        for (i, (name, key)) in actions.iter().enumerate() {
            if i == 0 {
                choices.push(format!(
                    "{}{}▌ {}{}{}{} [{}] {}",
                    th.bg_select, th.warn, BOLD, th.text, name, RESET, key, RESET
                ));
            } else {
                choices.push(format!("  {}{} [{}]{}", th.subtle, name, key, RESET));
            }
        }
        b.push(choices.join("  "));
        b.push(format!("{}←→ pick · Enter answers{}", th.subtle, RESET));
        blocks.push(b);
    }
    blocks
}

fn pending_phase_cue(m: &Model, th: &Theme) -> String {
    let (label, col) = match m.status.as_str() {
        "loading" => ("Loading model".to_string(), th.warn.as_str()),
        "compacting" => ("Compacting context".to_string(), th.warn.as_str()),
        "preflight" | "streaming" if !m.turn_live => {
            let lbl = if m.fill > 0 {
                format!("Processing prompt ({} tok)", fmt_tokens(m.fill))
            } else {
                "Processing prompt".to_string()
            };
            (lbl, th.accent.as_str())
        }
        _ => return String::new(),
    };
    let mut seg = format!("{}● {}{}{}{}", col, RESET, th.text, label, RESET);
    if let Some(at) = m.phase_at {
        let secs = at.elapsed().as_secs();
        if secs >= 1 {
            seg.push_str(&format!(
                "{} · {}{}{}{}",
                th.muted,
                RESET,
                th.subtle,
                fmt_duration_ms((secs as i64) * 1000),
                RESET
            ));
        }
    }
    seg
}

fn composer_title(m: &Model) -> String {
    let base = if m.status == "idle" {
        theme::BORDER_LABEL.to_string()
    } else if matches!(m.status.as_str(), "streaming" | "preflight") && !m.turn_live {
        "PROCESSING".to_string()
    } else {
        border::border_label(&m.status).to_string()
    };
    let procs = m.running_procs();
    if procs == 0 {
        return base;
    }
    let noun = if procs == 1 { "SHELL" } else { "SHELLS" };
    format!("{} · {} {}", base, procs, noun)
}

/// How many wrapped input rows the composer shows at terminal height h.
pub fn composer_max_vis(h: usize) -> usize {
    (h / 3).clamp(4, 14)
}

/// Returns the composer scroll offset and visible row count. While following
/// the cursor the offset tracks cursor_row; a wheel scroll clears follow and
/// keeps the chosen viewport until the cursor moves again.
pub fn settle_input_scroll(
    m: &Model,
    total: usize,
    cursor_row: usize,
    max_vis: usize,
) -> (usize, usize) {
    let vis = total.min(max_vis);
    let max_scroll = total.saturating_sub(vis);
    let mut sc = m.input_scroll.get().min(max_scroll);
    if m.input_follow.get() && total > 0 {
        if cursor_row < sc {
            sc = cursor_row;
        } else if cursor_row >= sc + vis {
            sc = cursor_row + 1 - vis;
        }
        sc = sc.min(max_scroll);
        m.input_scroll.set(sc);
    }
    (sc, vis)
}

fn composer_box(
    m: &Model,
    w: usize,
    h: usize,
    th: &Theme,
    left: usize,
    _card: bool,
) -> (Vec<String>, usize, usize, bool) {
    // The input area stays on the general page background, with no special
    // panel fill; only the thin border and chevron mark it out.
    let bg = &th.page;
    let inner = w.saturating_sub(2 * left + 3).max(1);
    let box_w = w.saturating_sub(2 * left).max(12);
    let max_vis = composer_max_vis(h);
    let margin = " ".repeat(left);

    let (rows, line_starts, cursor_row0, cursor_col, total): (
        Vec<String>,
        Vec<usize>,
        usize,
        usize,
        usize,
    ) = if m.input.is_empty() {
        let ph = if m.question.is_some() {
            "Type your custom answer and press Enter (Esc to go back)"
        } else {
            PLACEHOLDER
        };
        let mut wrapped = wrap_text(ph, inner.max(1));
        if wrapped.is_empty() {
            wrapped.push(String::new());
        }
        let total = wrapped.len();
        (wrapped, Vec::new(), 0, 0, total)
    } else {
        let layout = layout_input(&m.input, inner);
        let (r, c) = cursor_in_layout(&layout, m.cursor);
        let total = layout.len();
        let (sc, vis) = settle_input_scroll(m, total, r, max_vis);
        let rows: Vec<String> = layout[sc..sc + vis]
            .iter()
            .map(|l| l.text.clone())
            .collect();
        let starts: Vec<usize> = layout[sc..sc + vis].iter().map(|l| l.start).collect();
        let cr = r.saturating_sub(sc);
        (rows, starts, cr, c, total)
    };
    let empty_input = m.input.is_empty();
    let animating = m.busy;
    let title = composer_title(m);
    let title_clip = clip_plain(&title, box_w.saturating_sub(12).max(4));
    let title_w = title_clip.chars().count();
    let dash_w = box_w.saturating_sub(title_w + 4);
    let corner_fg = border::fg_rgb(border::dash_color(th, m.tick, 0.0, animating));
    let title_col = if animating {
        border::badge_color(th, m.tick, animating)
    } else {
        th.muted.clone()
    };
    let dash_top = border::dash_run(th, m.tick, dash_w, 0.0, animating);
    let top = format!(
        "{}{}{}╭{} {}{}{} {}╮{}{}{}",
        th.page,
        margin,
        corner_fg,
        dash_top,
        RESET,
        title_col,
        title_clip,
        corner_fg,
        RESET,
        th.page,
        margin
    );

    let line = |content: &str, coord: f64, chevron: bool| -> String {
        let clipped = clip_styled(content, inner);
        let styled = reapply_bg(&clipped, bg);
        let pad = inner.saturating_sub(width_of(&styled));
        let fg = border::fg_rgb(border::dash_color(th, m.tick, coord, animating));
        let lead = if chevron {
            format!("{}❯{}", th.accent, bg)
        } else {
            format!("{}│{}", fg, bg)
        };
        format!(
            "{}{}{}{} {}{}{}{}│{}{}{}",
            th.page,
            margin,
            bg,
            lead,
            styled,
            " ".repeat(pad),
            bg,
            fg,
            RESET,
            th.page,
            margin
        )
    };

    let mut out: Vec<String> = Vec::new();
    out.push(top);
    let input_sel = m.input_sel();
    for (i, r) in rows.iter().enumerate() {
        let clipped = clip_plain(r, inner);
        let content = if empty_input {
            format!("{}{}{}", th.muted, clipped, RESET)
        } else if let Some((lo, hi)) = input_sel {
            let start = line_starts.get(i).copied().unwrap_or(0);
            crate::tui::selection::style_input_selection(&clipped, start, lo, hi, th)
        } else {
            style_input_with_tags(&clipped, th)
        };
        out.push(line(&content, (i + 1) as f64, i == 0));
    }
    let chips = pending_chips(m, th);
    if !chips.is_empty() {
        let content = format!("{}{}", chips.join("  "), RESET);
        out.push(line(&content, (rows.len() + 1) as f64, false));
    }

    let (mode, mode_col) = if m.mode() == "PLAN" {
        ("plan", th.warn.as_str())
    } else {
        ("execute", th.accent.as_str())
    };
    let model = m.model_name();
    let (model_text, model_col) = if m.agent_name().is_empty() && model.is_empty() {
        ("no agent (/model)".to_string(), th.warn.as_str())
    } else if model.is_empty() {
        ("no model (/model)".to_string(), th.warn.as_str())
    } else {
        (model, th.subtle.as_str())
    };
    let effort = {
        let e = m.effort();
        if e.is_empty() {
            "auto".to_string()
        } else {
            e
        }
    };
    let mut meta = format!("{}{}{}", mode_col, mode, RESET);
    meta.push_str(&format!(
        "{} · {}{}{}",
        th.muted, model_col, model_text, RESET
    ));
    meta.push_str(&format!("{} · {}{}{}", th.muted, th.muted, effort, RESET));
    if m.answer_now {
        meta.push_str(&format!(
            "{} · {}ctrl+o answer now{}",
            th.muted, th.ok, RESET
        ));
    }
    if total > rows.len() {
        meta.push_str(&format!(
            "{} · {}{}/{}",
            th.muted,
            th.muted,
            cursor_row0 + 1,
            total
        ));
        meta.push_str(RESET);
    }
    let ctx = context_pill(m, th);
    if !ctx.is_empty() {
        let mw = width_of(&meta);
        let cw = width_of(&ctx);
        let gap_n = inner.saturating_sub(mw + cw + 1);
        if gap_n >= 1 {
            meta.push_str(&" ".repeat(gap_n));
            meta.push_str(&ctx);
            meta.push(' ');
        }
    }
    let meta = format!("{}{}", meta, RESET);
    out.push(line(&meta, (rows.len() + 2) as f64, false));
    let bottom = format!(
        "{}{}{}╰{}╯{}{}{}",
        th.page,
        margin,
        corner_fg,
        border::dash_run(th, m.tick, box_w.saturating_sub(2), 0.0, animating),
        RESET,
        th.page,
        margin
    );
    out.push(bottom);

    let cursor_visible = (empty_input || cursor_row0 < rows.len()) && input_sel.is_none();
    (out, cursor_row0, cursor_col, cursor_visible)
}

#[derive(Debug, Clone, Default)]
pub struct InputLine {
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub next: usize,
}

pub fn layout_input(input: &str, w: usize) -> Vec<InputLine> {
    let w = w.max(1);
    let mut out: Vec<InputLine> = Vec::new();
    let mut pos = 0usize;
    let paras: Vec<&str> = input.split('\n').collect();
    for (pi, para) in paras.iter().enumerate() {
        let chars: Vec<char> = para.chars().collect();
        let plen = chars.len();
        if plen == 0 {
            let next = if pi < paras.len() - 1 { pos + 1 } else { pos };
            out.push(InputLine {
                text: String::new(),
                start: pos,
                end: pos,
                next,
            });
            pos = next;
            continue;
        }
        let mut offset = 0usize;
        while offset < plen {
            let rem = plen - offset;
            let mut take = rem;
            let mut next_off = plen;
            if rem > w {
                take = w;
                next_off = offset + w;
                for k in (offset + 1..=offset + w).rev() {
                    if k > offset && chars[k - 1] == ' ' {
                        take = k - offset;
                        next_off = k;
                        break;
                    }
                }
            }
            let raw: String = chars[offset..offset + take].iter().collect();
            let seg = if next_off < plen {
                raw.trim_end_matches(' ').to_string()
            } else {
                raw
            };
            let seg_len = seg.chars().count();
            let mut next_rune = pos + next_off;
            if next_off == plen && pi < paras.len() - 1 {
                next_rune = pos + plen + 1;
            }
            out.push(InputLine {
                text: seg,
                start: pos + offset,
                end: pos + offset + seg_len,
                next: next_rune,
            });
            offset = next_off;
            if take == 0 {
                break;
            }
        }
        pos += plen;
        if pi < paras.len() - 1 {
            pos += 1;
        }
    }
    if out.is_empty() {
        out.push(InputLine::default());
    }
    out
}

pub fn cursor_in_layout(lines: &[InputLine], cursor: usize) -> (usize, usize) {
    if lines.is_empty() {
        return (0, 0);
    }
    for (i, l) in lines.iter().enumerate() {
        if cursor < l.start {
            return (i, 0);
        }
        if cursor <= l.end {
            return (i, cursor.saturating_sub(l.start));
        }
        if cursor < l.next {
            return (
                i,
                l.text
                    .chars()
                    .count()
                    .saturating_add(1)
                    .min(cursor - l.start),
            );
        }
        if i == lines.len() - 1 {
            return (i, l.text.chars().count());
        }
    }
    let last = lines.last().unwrap();
    (lines.len() - 1, last.text.chars().count())
}

pub fn rune_at_layout(lines: &[InputLine], row: usize, col: usize) -> usize {
    if lines.is_empty() {
        return 0;
    }
    let row = row.min(lines.len() - 1);
    let l = &lines[row];
    let line_len = l.end.saturating_sub(l.start);
    l.start + col.min(line_len)
}

pub fn composer_left(m: &Model) -> usize {
    let w = m.width.max(24);
    if empty(m) {
        let bw = w.saturating_sub(4).min(84);
        (w.saturating_sub(bw) / 2).max(1)
    } else {
        BOX_LEFT
    }
}

pub fn composer_inner(m: &Model) -> usize {
    let w = m.width.max(24);
    w.saturating_sub(2 * composer_left(m) + 3).max(1)
}

fn pending_chips(m: &Model, th: &Theme) -> Vec<String> {
    let mut chips: Vec<String> = Vec::new();
    for pa in &m.attachments {
        let (badge, col) = if pa.is_image {
            ("img", th.warn.as_str())
        } else {
            ("file", th.accent.as_str())
        };
        chips.push(format!(
            "{}{} {}{} {}{}{}{}",
            th.bg_select,
            BOLD,
            col,
            badge,
            BOLD_OFF,
            RESET,
            th.subtle,
            clip_plain(&pa.name, 22)
        ));
        chips.last_mut().unwrap().push_str(RESET);
    }
    chips
}

/// Highlights `[Image N]` and `[File N]` attachment badges inside a composer
/// line without changing its visible column width.
fn style_input_with_tags(s: &str, th: &Theme) -> String {
    let spans = attach::attach_rune_spans(s);
    if spans.is_empty() {
        return format!("{}{}{}", th.text, s, RESET);
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut prev = 0usize;
    for (lo, hi) in spans {
        if lo > prev {
            out.push_str(&th.text);
            out.extend(&chars[prev..lo]);
        }
        out.push_str(&th.bg_select);
        out.push_str(BOLD);
        out.push_str(&th.warn);
        out.extend(&chars[lo..hi]);
        out.push_str(BOLD_OFF);
        out.push_str(RESET);
        prev = hi;
    }
    if prev < chars.len() {
        out.push_str(&th.text);
        out.extend(&chars[prev..]);
    }
    out.push_str(RESET);
    out
}

struct FastHasher(u64);

impl FastHasher {
    fn new() -> Self {
        Self(0xcbf29ce484222325)
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517cc1b727220a95);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        self.write_u64(bytes.len() as u64);
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            let w = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
            self.write_u64(w);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= (b as u64) << (i * 8);
            }
            self.write_u64(tail);
        }
    }

    fn write_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
    }

    fn finish(self) -> u64 {
        let mut x = self.0;
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51afd7ed558ccd);
        x ^= x >> 33;
        x = x.wrapping_mul(0xc4ceb9fe1a85ec53);
        x ^ (x >> 33)
    }
}

struct CachedEntry {
    fingerprint: u64,
    styled: Vec<String>,
    owners: Vec<i64>,
    plain: Option<Vec<String>>,
}

/// Per-item rendered transcript cache. Unchanged items keep their ANSI rows
/// across frames and strip ANSI lazily only when mouse selection touches them.
#[derive(Default)]
pub struct TranscriptCache {
    width: usize,
    verbosity: String,
    theme_sig: u64,
    entries: Vec<CachedEntry>,
    /// Strictly increasing (start_row, entry_idx) index for non-empty entries.
    row_index: Vec<(usize, usize)>,
    total_rows: usize,
    #[cfg(test)]
    pub last_hits: usize,
    #[cfg(test)]
    pub last_misses: usize,
}

impl TranscriptCache {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.row_index.clear();
        self.total_rows = 0;
        #[cfg(test)]
        {
            self.last_hits = 0;
            self.last_misses = 0;
        }
    }

    pub fn total_rows(&self) -> usize {
        self.total_rows
    }

    fn locate(&self, row: usize) -> Option<(usize, usize)> {
        if row >= self.total_rows || self.row_index.is_empty() {
            return None;
        }
        let pos = self.row_index.partition_point(|&(start, _)| start <= row);
        let (start, entry_idx) = self.row_index[pos.checked_sub(1)?];
        let local = row - start;
        if local < self.entries[entry_idx].styled.len() {
            Some((entry_idx, local))
        } else {
            None
        }
    }

    fn ensure_plain(entry: &mut CachedEntry) -> &[String] {
        entry
            .plain
            .get_or_insert_with(|| entry.styled.iter().map(|s| strip_ansi(s)).collect())
    }

    pub fn row_styled_and_owner(&self, row: usize) -> (String, i64) {
        let Some((entry_idx, local)) = self.locate(row) else {
            return (String::new(), -1);
        };
        let entry = &self.entries[entry_idx];
        (
            entry.styled[local].clone(),
            entry.owners.get(local).copied().unwrap_or(-1),
        )
    }

    pub fn row_plain_char_len(&mut self, row: usize) -> Option<usize> {
        let (entry_idx, local) = self.locate(row)?;
        let plain = Self::ensure_plain(&mut self.entries[entry_idx]);
        plain.get(local).map(|s| s.chars().count())
    }

    pub fn plain_range(&mut self, start_row: usize, end_row: usize) -> Vec<String> {
        if self.total_rows == 0 || start_row > end_row {
            return Vec::new();
        }
        let last = end_row.min(self.total_rows - 1);
        if start_row > last {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(last - start_row + 1);
        let mut row = start_row;
        while row <= last {
            let Some((entry_idx, local)) = self.locate(row) else {
                break;
            };
            let plain = Self::ensure_plain(&mut self.entries[entry_idx]);
            let take = (plain.len() - local).min(last - row + 1);
            out.extend_from_slice(&plain[local..local + take]);
            row += take;
        }
        out
    }

    pub fn all_plain_lines(&mut self) -> Vec<String> {
        if self.total_rows == 0 {
            return Vec::new();
        }
        self.plain_range(0, self.total_rows - 1)
    }

    fn rebuild_index(&mut self) {
        self.row_index.clear();
        let mut row = 0usize;
        for (idx, entry) in self.entries.iter().enumerate() {
            if !entry.styled.is_empty() {
                self.row_index.push((row, idx));
                row += entry.styled.len();
            }
        }
        self.total_rows = row;
    }
}

fn theme_signature(th: &Theme) -> u64 {
    let mut h = FastHasher::new();
    for s in [
        th.name.as_str(),
        th.edge.as_str(),
        th.teal.as_str(),
        th.vivid.as_str(),
        th.mid.as_str(),
        th.muted.as_str(),
        th.warn.as_str(),
        th.red.as_str(),
        th.ok.as_str(),
        th.accent.as_str(),
        th.text.as_str(),
        th.subtle.as_str(),
        th.page.as_str(),
        th.bg_code.as_str(),
        th.bg_think.as_str(),
        th.bg_user.as_str(),
        th.bg_card.as_str(),
        th.bg_modal.as_str(),
        th.bg_select.as_str(),
    ] {
        h.write_str(s);
    }
    h.finish()
}

fn explore_fingerprint(owner: usize, c: &ExploreCounts) -> u64 {
    let mut h = FastHasher::new();
    h.write_u64(0xE001);
    h.write_u64(owner as u64);
    h.write_u64(c.reads as u64);
    h.write_u64(c.searches as u64);
    h.write_u64(c.fetches as u64);
    h.finish()
}

fn item_fingerprint(
    it: &Item,
    owner: usize,
    verb: &str,
    tick: u64,
    now: i64,
    prev_non_empty: bool,
) -> u64 {
    // Item content is fingerprinted by its revision stamp instead of hashing
    // the full text: a large transcript stays cheap to check every frame.
    let mut h = FastHasher::new();
    h.write_u64(0x17E2);
    h.write_u64(it.rev);
    h.write_u64(owner as u64);
    let is_card = matches!(it.kind.as_str(), "assistant" | "user" | "compaction");
    h.write_u64(u64::from(verb == "low" && is_card && prev_non_empty));
    if it.running && matches!(it.kind.as_str(), "tool" | "proc") {
        h.write_u64((tick as usize % SPINNER.len()) as u64);
    } else {
        h.write_u64(0);
    }
    if let Some(f) = &it.footer {
        if !f.at.is_empty() {
            let age = fmt_relative_age(&f.at, now);
            h.write_str(&age);
        }
    }
    h.finish()
}

fn render_item_entry(
    it: &Item,
    owner: usize,
    w: usize,
    inner: usize,
    verb: &str,
    spin: usize,
    now: i64,
    prev_non_empty: bool,
    th: &Theme,
) -> (Vec<String>, Vec<i64>) {
    let rendered = match it.kind.as_str() {
        "user" => render_user(it, w, inner, th),
        "assistant" => render_assistant_at(it, w, inner, now, th),
        "reasoning" => render_reasoning(it, w, inner, verb, th),
        "tool" | "proc" => render_tool(it, w, inner, verb, spin, th),
        "permission" => render_permission(it, w, th),
        "compaction" => vec![format!(
            "{}─── {}{}{}{} ───{}",
            th.muted,
            th.subtle,
            clip_plain(&sanitize_text(&it.content), w.saturating_sub(8).max(8)),
            th.muted,
            "",
            RESET
        )],
        "status" => render_status(it, w, th),
        _ => Vec::new(),
    };
    if rendered.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut lines: Vec<String> = Vec::new();
    let mut owners: Vec<i64> = Vec::new();
    let is_card = matches!(it.kind.as_str(), "assistant" | "user" | "compaction");
    if verb == "low" && is_card && prev_non_empty {
        lines.push(String::new());
        owners.push(-1);
    }
    let mut item_lines: Vec<String> = Vec::new();
    if it.kind == "reasoning" {
        if verb == "low" && !it.expanded {
            // One compact amber line replaces the tinted card so thoughts
            // stay identifiable without competing with tool output.
            for l in rendered {
                item_lines.push(format!("{}  {}", th.page, l));
            }
        } else {
            let rail = format!("{}┊{}", th.warn, RESET);
            item_lines.extend(rail_card(&rendered, w, &th.bg_think, &rail, th));
        }
    } else if it.kind == "tool" || it.kind == "proc" {
        if verb == "low" {
            // Low verbosity keeps tools as one flat line; read-only runs
            // were collapsed above into an Explored summary.
            for l in rendered {
                item_lines.push(format!("{}  {}", th.page, l));
            }
        } else {
            let rail = format!("{}▌{}", tool_color(&it.tool_name, th), RESET);
            item_lines.extend(rail_card(&rendered, w, &th.bg_code, &rail, th));
        }
    } else if it.kind == "assistant" {
        item_lines.extend(frame_assistant_card(&rendered, w, BOX_LEFT, th));
    } else if it.kind == "user" && it.agent.is_empty() {
        item_lines.extend(frame_user_card(&rendered, w, BOX_LEFT, th));
    } else {
        for l in rendered {
            item_lines.push(format!("{}  {}", th.page, l));
        }
    }
    for l in item_lines {
        lines.push(l);
        owners.push(owner as i64);
    }
    let low_flat = verb == "low"
        && !is_card
        && matches!(
            it.kind.as_str(),
            "reasoning" | "tool" | "proc" | "permission" | "status"
        );
    if !low_flat {
        // The gap after a card is not clickable, like the Go owner list.
        lines.push(String::new());
        owners.push(-1);
    }
    (lines, owners)
}

fn sync_transcript_cache(cache: &mut TranscriptCache, m: &Model, w: usize, th: &Theme) {
    let inner = w.saturating_sub(7).max(1);
    let verb = if m.verbosity.is_empty() {
        "medium"
    } else {
        m.verbosity.as_str()
    };
    let theme_sig = theme_signature(th);
    if cache.width != w || cache.verbosity != verb || cache.theme_sig != theme_sig {
        cache.entries.clear();
        cache.width = w;
        cache.verbosity = verb.to_string();
        cache.theme_sig = theme_sig;
    }
    #[cfg(test)]
    {
        cache.last_hits = 0;
        cache.last_misses = 0;
    }
    let now = now_epoch();
    let mut slot = 0usize;
    let mut prev_non_empty = false;
    let mut explore = ExploreCounts::default();
    let mut explore_owner = 0usize;
    let mut explore_active = false;
    let mut i = 0usize;
    while i < m.items.len() {
        let it = &m.items[i];
        // A granted permission is already visible on the tool row that follows
        // it; keeping the pre-tool confirmation row duplicated every command.
        if it.kind == "permission" && it.outcome != "deny" && it.outcome != "denied" {
            i += 1;
            continue;
        }
        let explore_kind = if verb == "low" && it.kind == "tool" && !it.expanded {
            let failed = it.exit.map(|c| c != 0).unwrap_or(false);
            let skipped = it.output.starts_with("not run:");
            if failed || skipped {
                None
            } else {
                explore_kind_for(&it.tool_name)
            }
        } else {
            None
        };
        if let Some(kind) = explore_kind {
            if !explore_active {
                explore_active = true;
                explore_owner = i;
                explore = ExploreCounts::default();
            }
            explore.add(kind);
            i += 1;
            continue;
        }
        if explore_active {
            let fp = explore_fingerprint(explore_owner, &explore);
            let hit = cache
                .entries
                .get(slot)
                .map(|e| e.fingerprint == fp)
                .unwrap_or(false);
            if hit {
                #[cfg(test)]
                {
                    cache.last_hits += 1;
                }
            } else {
                #[cfg(test)]
                {
                    cache.last_misses += 1;
                }
                let row = format!("{}  {}", th.page, explore_summary(&explore, th));
                let entry = CachedEntry {
                    fingerprint: fp,
                    styled: vec![row],
                    owners: vec![explore_owner as i64],
                    plain: None,
                };
                if slot < cache.entries.len() {
                    cache.entries[slot] = entry;
                } else {
                    cache.entries.push(entry);
                }
            }
            if let Some(last) = cache.entries[slot].styled.last() {
                prev_non_empty = !last.is_empty();
            }
            slot += 1;
            explore_active = false;
        }
        let fp = item_fingerprint(it, i, verb, m.tick, now, prev_non_empty);
        let hit = cache
            .entries
            .get(slot)
            .map(|e| e.fingerprint == fp)
            .unwrap_or(false);
        if hit {
            #[cfg(test)]
            {
                cache.last_hits += 1;
            }
        } else {
            #[cfg(test)]
            {
                cache.last_misses += 1;
            }
            let (styled, owners) = render_item_entry(
                it,
                i,
                w,
                inner,
                verb,
                m.tick as usize,
                now,
                prev_non_empty,
                th,
            );
            let entry = CachedEntry {
                fingerprint: fp,
                styled,
                owners,
                plain: None,
            };
            if slot < cache.entries.len() {
                cache.entries[slot] = entry;
            } else {
                cache.entries.push(entry);
            }
        }
        if let Some(last) = cache.entries[slot].styled.last() {
            prev_non_empty = !last.is_empty();
        }
        slot += 1;
        i += 1;
    }
    if explore_active {
        let fp = explore_fingerprint(explore_owner, &explore);
        let hit = cache
            .entries
            .get(slot)
            .map(|e| e.fingerprint == fp)
            .unwrap_or(false);
        if hit {
            #[cfg(test)]
            {
                cache.last_hits += 1;
            }
        } else {
            #[cfg(test)]
            {
                cache.last_misses += 1;
            }
            let row = format!("{}  {}", th.page, explore_summary(&explore, th));
            let entry = CachedEntry {
                fingerprint: fp,
                styled: vec![row],
                owners: vec![explore_owner as i64],
                plain: None,
            };
            if slot < cache.entries.len() {
                cache.entries[slot] = entry;
            } else {
                cache.entries.push(entry);
            }
        }
        slot += 1;
    }
    cache.entries.truncate(slot);
    cache.rebuild_index();
    if cache.total_rows == 0 {
        cache.entries.push(CachedEntry {
            fingerprint: 0,
            styled: vec![String::new()],
            owners: vec![-1],
            plain: None,
        });
        cache.rebuild_index();
    }
}

#[cfg(test)]
fn transcript(m: &Model, w: usize, th: &Theme) -> (Vec<String>, Vec<i64>) {
    let mut cache = m.transcript_cache.borrow_mut();
    sync_transcript_cache(&mut cache, m, w, th);
    let mut lines = Vec::with_capacity(cache.total_rows);
    let mut owners = Vec::with_capacity(cache.total_rows);
    for entry in &cache.entries {
        lines.extend(entry.styled.iter().cloned());
        owners.extend(entry.owners.iter().copied());
    }
    (lines, owners)
}

#[derive(Clone, Copy, PartialEq)]
enum ExploreKind {
    Read,
    Search,
    Fetch,
}

#[derive(Default)]
struct ExploreCounts {
    reads: usize,
    searches: usize,
    fetches: usize,
}

impl ExploreCounts {
    fn add(&mut self, kind: ExploreKind) {
        match kind {
            ExploreKind::Read => self.reads += 1,
            ExploreKind::Search => self.searches += 1,
            ExploreKind::Fetch => self.fetches += 1,
        }
    }
}

fn explore_kind_for(name: &str) -> Option<ExploreKind> {
    match name {
        "read" | "read_image" => Some(ExploreKind::Read),
        "grep" | "web_search" => Some(ExploreKind::Search),
        "web_fetch" => Some(ExploreKind::Fetch),
        _ => None,
    }
}

fn explore_summary(c: &ExploreCounts, th: &Theme) -> String {
    fn plural(n: usize, one: &str, many: &str) -> String {
        format!("{} {}", n, if n == 1 { one } else { many })
    }
    let mut parts: Vec<String> = Vec::new();
    if c.reads > 0 {
        parts.push(plural(c.reads, "read", "reads"));
    }
    if c.searches > 0 {
        parts.push(plural(c.searches, "search", "searches"));
    }
    if c.fetches > 0 {
        parts.push(plural(c.fetches, "fetch", "fetches"));
    }
    format!(
        "{}→{} {}{}Explored:{} {}{}{}",
        th.teal,
        RESET,
        BOLD,
        th.teal,
        RESET,
        th.subtle,
        parts.join(", "),
        RESET
    )
}

fn tool_color<'a>(name: &str, th: &'a Theme) -> &'a str {
    match name {
        "bash" => th.text.as_str(),
        "edit" | "write" => th.accent.as_str(),
        "read" | "read_image" | "grep" | "web_search" | "web_fetch" => th.teal.as_str(),
        "subagent" | "send_message" => th.edge.as_str(),
        _ => th.accent.as_str(),
    }
}

fn rail_pad_row(w: usize, left: usize, right: usize, bg: &str, rail: &str, th: &Theme) -> String {
    let inner = w.saturating_sub(left + right).max(1);
    format!(
        "{}{}{}{}{}{}{}{}{}{}",
        th.page,
        " ".repeat(left),
        bg,
        rail,
        bg,
        " ".repeat(inner.saturating_sub(1)),
        RESET,
        th.page,
        " ".repeat(right),
        ""
    )
}

fn span_with_rail(
    body: &str,
    w: usize,
    left: usize,
    right: usize,
    bg: &str,
    rail: &str,
    th: &Theme,
) -> String {
    let inner = w.saturating_sub(left + right).max(1);
    let content_w = inner.saturating_sub(CARD_LEAD + CARD_RIGHT_PAD).max(1);
    let clipped = clip_styled(body, content_w);
    let content = reapply_bg(&clipped, bg);
    let pad = content_w.saturating_sub(width_of(&content)) + CARD_RIGHT_PAD;
    format!(
        "{}{}{}{}{}   {}{}{}{}{}{}",
        th.page,
        " ".repeat(left),
        bg,
        rail,
        bg,
        content,
        " ".repeat(pad),
        RESET,
        th.page,
        " ".repeat(right),
        ""
    )
}

fn rail_card(body: &[String], w: usize, bg: &str, rail: &str, th: &Theme) -> Vec<String> {
    let mut out = vec![rail_pad_row(w, BOX_LEFT, BOX_LEFT, bg, rail, th)];
    for l in body {
        out.push(span_with_rail(l, w, BOX_LEFT, BOX_LEFT, bg, rail, th));
    }
    out.push(rail_pad_row(w, BOX_LEFT, BOX_LEFT, bg, rail, th));
    out
}

fn frame_message_card(
    body: &[String],
    w: usize,
    margin: usize,
    bg: &str,
    head_rail: &str,
    cont_rail: &str,
    th: &Theme,
) -> Vec<String> {
    let mut out = vec![rail_pad_row(w, margin, margin, bg, cont_rail, th)];
    for (k, l) in body.iter().enumerate() {
        let rail = if k == 0 { head_rail } else { cont_rail };
        out.push(span_with_rail(l, w, margin, margin, bg, rail, th));
    }
    out.push(rail_pad_row(w, margin, margin, bg, cont_rail, th));
    out
}

fn frame_assistant_card(body: &[String], w: usize, margin: usize, th: &Theme) -> Vec<String> {
    let head = format!("{}◆{}", th.accent, RESET);
    let cont = format!("{}▏{}", th.accent, RESET);
    frame_message_card(body, w, margin, &th.bg_card, &head, &cont, th)
}

fn frame_user_card(body: &[String], w: usize, margin: usize, th: &Theme) -> Vec<String> {
    let head = format!("{}❯{}", th.accent, RESET);
    let cont = format!("{}▌{}", th.edge, RESET);
    frame_message_card(body, w, margin, &th.bg_user, &head, &cont, th)
}

fn render_user(it: &Item, w: usize, inner: usize, th: &Theme) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if !it.agent.is_empty() {
        let body = {
            let mut b = wrap_text(&it.content, w.saturating_sub(4).max(4));
            if b.is_empty() {
                b.push(String::new());
            }
            b
        };
        for (k, l) in body.iter().enumerate() {
            if k == 0 {
                out.push(format!(
                    "{}│{} {}[{}] {}{}{}",
                    th.muted, RESET, th.muted, it.agent, th.subtle, l, RESET
                ));
            } else {
                out.push(format!(
                    "{}│{} {}{}{}",
                    th.muted, RESET, th.subtle, l, RESET
                ));
            }
        }
    } else {
        let mut body = wrap_text(&it.content, inner.saturating_sub(3).max(4));
        if body.is_empty() {
            body.push(String::new());
        }
        for (k, l) in body.iter().enumerate() {
            let who = if k == 0 && it.steer {
                format!("{} (steered){}", th.warn, RESET)
            } else {
                String::new()
            };
            if k == 0 {
                out.push(format!("{}{}{}{}", BOLD, th.text, l, who) + BOLD_OFF + RESET);
            } else {
                out.push(format!("{}{}{}", th.text, l, RESET));
            }
        }
        if !it.attachments.is_empty() {
            let mut chips: Vec<String> = Vec::new();
            for att in &it.attachments {
                let base = std::path::Path::new(&att.path)
                    .file_name()
                    .map(|x| x.to_string_lossy().to_string())
                    .filter(|x| !x.is_empty() && x != ".")
                    .unwrap_or_else(|| att.path.clone());
                if !att.refused.is_empty() {
                    chips.push(format!(
                        "{}✗ {} ({}){}",
                        th.red,
                        clip_plain(&base, 24),
                        clip_plain(&att.refused, 24),
                        RESET
                    ));
                    continue;
                }
                let lower = att.path.to_lowercase();
                let is_img = att.kind == "image"
                    || [".png", ".jpg", ".jpeg", ".gif", ".webp"]
                        .iter()
                        .any(|e| lower.ends_with(e));
                let (badge, col) = if is_img {
                    ("img", th.warn.as_str())
                } else {
                    ("file", th.accent.as_str())
                };
                chips.push(format!(
                    "{}{} {}{} {}{}{}{}",
                    th.bg_select,
                    BOLD,
                    col,
                    badge,
                    BOLD_OFF,
                    RESET,
                    th.subtle,
                    clip_plain(&base, 28)
                ));
                chips.last_mut().unwrap().push_str(RESET);
            }
            out.push(String::new());
            out.push(chips.join("   "));
        }
    }
    out
}

fn render_assistant_at(it: &Item, w: usize, inner: usize, now: i64, th: &Theme) -> Vec<String> {
    let mut out = markdown::render(&it.content, inner.saturating_sub(3).max(8), th);
    if let Some(f) = &it.footer {
        if let Some(line) = render_turn_footer_at(f, now, th) {
            out.push(String::new());
            out.push(format!("  {}", line));
        }
    }
    let _ = w;
    out
}

fn render_turn_footer_at(f: &TurnFooter, now: i64, th: &Theme) -> Option<String> {
    let (mode, mode_col) = if f.mode == "plan" {
        ("Plan", th.warn.as_str())
    } else {
        ("Execute", th.accent.as_str())
    };
    let mut parts: Vec<String> = vec![format!("{}{}{}", mode_col, mode, RESET)];
    if !f.model.is_empty() {
        parts.push(format!("{}{}{}", th.subtle, f.model, RESET));
    }
    if f.ms > 0 {
        parts.push(format!("{}{}{}", th.subtle, fmt_duration_ms(f.ms), RESET));
    }
    if f.tok_per_s > 0.0 {
        parts.push(format!("{}{:.1} tok/s{}", th.subtle, f.tok_per_s, RESET));
    }
    if !f.at.is_empty() {
        let age = fmt_relative_age(&f.at, now);
        if !age.is_empty() {
            parts.push(format!("{}{}{}", th.subtle, age, RESET));
        }
    }
    if parts.len() <= 1 {
        return None;
    }
    let sep = format!("{} · {}", th.muted, RESET);
    Some(parts.join(&sep))
}

fn render_reasoning(it: &Item, w: usize, _inner: usize, verb: &str, th: &Theme) -> Vec<String> {
    if verb == "low" && !it.expanded {
        let preview = preview_one_line(&it.content, w.saturating_sub(19).max(12));
        return vec![format!(
            "{}✦{} {}{}Thought{} · {}{}{}",
            th.warn, RESET, BOLD, th.warn, RESET, th.subtle, preview, RESET
        )];
    }
    let content_w = if verb == "low" {
        w.saturating_sub(7).max(8)
    } else {
        w.saturating_sub(10).max(8)
    };
    let wrap_w = content_w.saturating_sub(4).max(8);
    if it.expanded || verb == "high" {
        let full = wrap_text(&it.content, wrap_w);
        let mut out = vec![format!(
            "{}▾{} {}{}Thought{} · {}{}{} lines{}",
            th.warn,
            RESET,
            BOLD,
            th.warn,
            RESET,
            th.muted,
            full.len(),
            "",
            RESET
        )];
        for l in full {
            out.push(format!("{}  │ {}{}{}", th.muted, th.subtle, l, RESET));
        }
        return out;
    }
    let line_count = wrap_text_count(&it.content, wrap_w);
    let meta = if line_count > 1 {
        format!("{} ({} lines){}", th.muted, line_count, RESET)
    } else {
        String::new()
    };
    let fixed = if line_count > 1 { 23 } else { 12 };
    let preview = preview_one_line(&it.content, content_w.saturating_sub(fixed).max(10));
    vec![format!(
        "{}▸{} {}{}Thought{}{}{} · {}{}{}",
        th.warn, RESET, BOLD, th.warn, RESET, meta, RESET, th.subtle, preview, RESET
    )]
}

/// How many output lines a folded tool card shows. Low verbosity hides a
/// successful run's output until the card is expanded; medium previews four.
pub fn tool_output_limit(verb: &str, failed: bool, skipped: bool) -> usize {
    if verb == "low" && !failed && !skipped {
        0
    } else if verb == "high" {
        40
    } else {
        4
    }
}

/// True when a tool card has output or a clipped call summary a click could
/// reveal, matching what render_tool folds at this width and verbosity.
pub fn tool_expandable(it: &Item, w: usize, verb: &str) -> bool {
    let output = &it.output;
    let failed = it.exit.map(|c| c != 0).unwrap_or(false);
    let skipped = output.starts_with("not run:");
    if !output.is_empty() && lines_of(output).len() > tool_output_limit(verb, failed, skipped) {
        return true;
    }
    let (label, summary, detail) = format_tool_call(&it.tool_name, &it.args);
    let content_w = if verb == "low" {
        w.saturating_sub(7).max(8)
    } else {
        w.saturating_sub(10).max(8)
    };
    let (state_len, state_text) = if it.running {
        (9, "running")
    } else if failed {
        (8, "failed")
    } else if skipped {
        (9, "not run")
    } else {
        (6, "done")
    };
    let rw = if verb == "low" && state_text == "done" {
        0
    } else {
        state_len
    };
    let budget = content_w.saturating_sub(2 + rw + 1);
    let label_len = sanitize_text(&label).chars().count();
    let summary_len = sanitize_text(&summary).chars().count();
    let detail_len = sanitize_text(&detail).chars().count();
    let raw = label_len
        .saturating_add(if summary_len > 0 { summary_len + 1 } else { 0 })
        .saturating_add(if detail_len > 0 { detail_len + 1 } else { 0 });
    raw > budget || label_len > (content_w / 3).max(6).min(budget)
}

/// True when a reasoning row is folded: newline or a preview too long for the
/// one-line summary the card draws at this width.
pub fn reasoning_expandable(it: &Item, w: usize, verb: &str) -> bool {
    if it.content.trim().is_empty() {
        return false;
    }
    if it.content.contains('\n') {
        return true;
    }
    let cap = if verb == "low" {
        w.saturating_sub(19).max(12)
    } else {
        w.saturating_sub(10).max(8).saturating_sub(23).max(10)
    };
    wrapped_line_count(&it.content, w.saturating_sub(14).max(8).min(60)) > 1
        || it.content.chars().count() > cap
}

fn render_tool(
    it: &Item,
    w: usize,
    _inner: usize,
    verb: &str,
    phase: usize,
    th: &Theme,
) -> Vec<String> {
    let output = &it.output;
    let failed = it.exit.map(|c| c != 0).unwrap_or(false);
    let skipped = output.starts_with("not run:");
    let mut icon = format!("{}✓{}", th.ok, RESET);
    let (state_label, state_col) = if it.running {
        icon = format!("{}{}{}", th.warn, SPINNER[phase % SPINNER.len()], RESET);
        ("running", th.warn.as_str())
    } else if failed {
        icon = format!("{}✗{}", th.red, RESET);
        ("failed", th.red.as_str())
    } else if skipped {
        icon = format!("{}⊘{}", th.warn, RESET);
        ("not run", th.warn.as_str())
    } else {
        ("done", th.ok.as_str())
    };
    let mut right = format!("{}[{}]{}", state_col, state_label, RESET);
    if verb == "low" && state_label == "done" {
        right.clear();
    }
    let content_w = if verb == "low" {
        w.saturating_sub(7).max(8)
    } else {
        w.saturating_sub(10).max(8)
    };
    let text_w = content_w.saturating_sub(4).max(4);
    let (label, summary, detail) = format_tool_call(&it.tool_name, &it.args);
    let avail = content_w.max(1);
    let rw = width_of(&right);
    // Reserve the icon, its space, the gap and the whole status badge first.
    // The right side used to overflow by one cell and the frame clipped ']'.
    let text_budget = avail.saturating_sub(2 + rw + 1);
    let label_raw = sanitize_text(&label);
    let summary_raw = sanitize_text(&summary);
    let detail_raw = sanitize_text(&detail);
    let label_cap = (avail / 3).max(6).min(text_budget);
    let label_clip = clip_plain(&label_raw, label_cap);
    let mut used = label_clip.chars().count();
    let mut summary_clip = String::new();
    if !summary_raw.is_empty() && text_budget > used + 1 {
        summary_clip = clip_plain(&summary_raw, text_budget - used - 1);
        used += 1 + summary_clip.chars().count();
    }
    let mut detail_clip = String::new();
    if !detail_raw.is_empty() && text_budget > used + 1 {
        detail_clip = clip_plain(&detail_raw, text_budget - used - 1);
    }
    let label_col = tool_color(&it.tool_name, th);
    let mut head = format!("{} {}{}{}{}", icon, BOLD, label_col, label_clip, RESET);
    if !summary_clip.is_empty() {
        head.push_str(&format!(" {}{}{}", th.text, summary_clip, RESET));
    }
    if !detail_clip.is_empty() {
        head.push_str(&format!(" {}{}{}", th.muted, detail_clip, RESET));
    }
    let lw = width_of(&head);
    let gap = avail.saturating_sub(lw + rw);
    head.push_str(&" ".repeat(gap));
    head.push_str(&right);
    let head_clipped =
        label_clip != label_raw || summary_clip != summary_raw || detail_clip != detail_raw;
    let mut out = vec![head];
    if it.expanded && head_clipped {
        let full = [
            label_raw.as_str(),
            summary_raw.as_str(),
            detail_raw.as_str(),
        ]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
        for l in wrap_text(&full, text_w) {
            out.push(format!("{}  │ {}{}{}", th.muted, RESET, th.subtle, l));
        }
    }
    if !output.is_empty() && (verb != "low" || it.expanded || failed || skipped) {
        let body = lines_of(output);
        let limit = tool_output_limit(verb, failed, skipped).max(1);
        let mut show = body.len();
        if !it.expanded && show > limit {
            show = limit;
        }
        let diff_mode = is_diff_tool(&it.tool_name);
        for l in body.iter().take(show) {
            if diff_mode {
                out.push(format!(
                    "{}  │ {}{}",
                    th.muted,
                    RESET,
                    style_diff_line(l, text_w, th)
                ));
            } else {
                out.push(format!(
                    "{}  │ {}{}{}{}",
                    th.muted,
                    RESET,
                    th.subtle,
                    clip_plain(&sanitize_text(l), text_w),
                    RESET
                ));
            }
        }
        if show < body.len() {
            out.push(format!(
                "{}  │ {}{}… {} more lines · click to expand{}",
                th.muted,
                RESET,
                th.muted,
                body.len() - show,
                RESET
            ));
        }
    }
    if let Some(code) = it.exit {
        if code != 0 {
            out.push(format!("{}  │ exit {}{}", th.red, code, RESET));
        }
    }
    if it.truncated {
        out.push(format!("{}  │ output truncated{}", th.muted, RESET));
    }
    out
}

fn render_permission(it: &Item, w: usize, th: &Theme) -> Vec<String> {
    let col = if it.outcome == "deny" || it.outcome == "denied" {
        th.red.as_str()
    } else {
        th.ok.as_str()
    };
    vec![format!(
        "{}⚿ {}{} {}{}{}",
        th.warn,
        clip_plain(
            &sanitize_text(&format!("{} {}", it.tool_name, it.content)),
            w.saturating_sub(12).max(8)
        ),
        RESET,
        col,
        it.outcome,
        RESET
    )]
}

fn render_status(it: &Item, w: usize, th: &Theme) -> Vec<String> {
    let mut txt = it.content.trim().to_string();
    if txt.is_empty() {
        return Vec::new();
    }
    if it.repeat > 1 {
        txt.push_str(&format!(" (x{})", it.repeat));
    }
    let lower = txt.to_lowercase();
    let (col, lead) = if it.outcome == "error" {
        (th.red.as_str(), "✗ ")
    } else if lower.contains("limit")
        || lower.contains("interrupted")
        || lower.contains("stopped")
        || lower.contains("failed")
        || lower.contains("error")
    {
        (th.warn.as_str(), "◆ ")
    } else {
        (th.subtle.as_str(), "")
    };
    let mut out: Vec<String> = Vec::new();
    for (i, l) in wrap_text(&txt, w.saturating_sub(4).max(8))
        .iter()
        .enumerate()
    {
        if i == 0 {
            out.push(format!("{}{}{}{}", col, lead, l, RESET));
        } else {
            out.push(format!("{}  {}{}", col, l, RESET));
        }
    }
    out
}

fn style_diff_line(l: &str, w: usize, th: &Theme) -> String {
    let clean = sanitize_text(l);
    let s = clip_plain(&clean, w);
    if clean.starts_with("+++")
        || clean.starts_with("---")
        || clean.starts_with("diff --git")
        || clean.starts_with("index ")
    {
        return format!("{}{}{}{}", BOLD, th.edge, s, RESET);
    }
    if clean.starts_with("@@") {
        return format!("{}{}{}", th.accent, s, RESET);
    }
    if clean.starts_with('+') {
        return format!("{}{}{}", th.ok, s, RESET);
    }
    if clean.starts_with('-') {
        return format!("{}{}{}", th.red, s, RESET);
    }
    format!("{}{}{}", th.subtle, s, RESET)
}

fn is_diff_tool(name: &str) -> bool {
    name == "edit" || name == "write"
}

fn format_tool_call(name: &str, raw_args: &str) -> (String, String, String) {
    let mut label = name.to_string();
    let mut summary = String::new();
    let mut detail = String::new();
    let parsed = json::parse(raw_args).ok();
    let args = parsed.as_ref().filter(|v| matches!(v, Value::Obj(_)));
    let get_str = |keys: &[&str]| -> String {
        if let Some(Value::Obj(_)) = args {
            let a = args.unwrap();
            for k in keys {
                let v = a.str_or(k, "");
                if !v.trim().is_empty() {
                    return one_line(&v);
                }
            }
        }
        String::new()
    };
    let get_num = |k: &str| -> i64 {
        if let Some(Value::Obj(_)) = args {
            args.unwrap().opt_int(k).unwrap_or(0)
        } else {
            0
        }
    };
    match name {
        "bash" => {
            label = "$".into();
            if args.is_some() {
                summary = get_str(&["command", "cmd"]);
                detail = get_str(&["description"]);
            }
        }
        "read" => {
            label = "read".into();
            if args.is_some() {
                summary = get_str(&["path", "file_path"]);
                let off = get_num("offset");
                if off > 0 {
                    let lim = get_num("limit");
                    if lim > 0 {
                        detail = format!("L{}-{}", off, off + lim - 1);
                    } else {
                        detail = format!("L{}+", off);
                    }
                }
            }
        }
        "edit" => {
            label = "edit".into();
            if args.is_some() {
                summary = get_str(&["path", "file_path"]);
            }
        }
        "write" => {
            label = "write".into();
            if args.is_some() {
                summary = get_str(&["path", "file_path"]);
            }
        }
        "grep" => {
            label = "grep".into();
            if args.is_some() {
                let pat = get_str(&["pattern", "query"]);
                if !pat.is_empty() {
                    summary = format!("\"{}\"", pat);
                }
                detail = get_str(&["path", "include", "glob"]);
            }
        }
        "web_search" => {
            label = "search".into();
            if args.is_some() {
                let q = get_str(&["query"]);
                if !q.is_empty() {
                    summary = format!("\"{}\"", q);
                }
            }
        }
        "web_fetch" => {
            label = "fetch".into();
            if args.is_some() {
                summary = get_str(&["url"]);
            }
        }
        "subagent" => {
            label = "agent".into();
            if args.is_some() {
                let ag = get_str(&["agent"]);
                let task = get_str(&["task", "prompt", "description"]);
                if !ag.is_empty() && !task.is_empty() {
                    summary = format!("{} · {}", ag, task);
                } else if !ag.is_empty() {
                    summary = ag;
                } else {
                    summary = task;
                }
            }
        }
        "todo_write" => {
            label = "todos".into();
            if let Some(Value::Obj(_)) = args {
                let a = args.unwrap();
                if let Some(list) = a.get("todos").and_then(|v| v.as_arr()) {
                    let done = list
                        .iter()
                        .filter(|x| matches!(x.str_or("status", "").as_str(), "done" | "completed"))
                        .count();
                    summary = format!("{}/{} completed", done, list.len());
                }
            }
        }
        "ask_user_question" => {
            label = "question".into();
            if let Some(Value::Obj(_)) = args {
                let a = args.unwrap();
                if let Some(qs) = a.get("questions").and_then(|v| v.as_arr()) {
                    if let Some(first) = qs.first() {
                        let q = first.str_or("question", "");
                        if !q.is_empty() {
                            summary = one_line(&q);
                        }
                    }
                    if qs.len() > 1 {
                        detail = format!("{} questions", qs.len());
                    }
                }
            }
        }
        "exit_plan_mode" => label = "plan approval".into(),
        "write_plan" => {
            label = "plan".into();
            if args.is_some() {
                summary = get_str(&["title", "summary"]);
            }
        }
        "remember" => {
            label = "remember".into();
            if args.is_some() {
                summary = get_str(&["note", "text", "content"]);
            }
        }
        "read_image" => {
            label = "image".into();
            if args.is_some() {
                summary = get_str(&["path"]);
            }
        }
        _ if name.starts_with("mcp__") => {
            let rest = name.trim_start_matches("mcp__");
            if let Some((server, tool)) = rest.split_once("__") {
                label = format!("mcp:{}/{}", server, tool);
            }
            if let Some(Value::Obj(fields)) = args {
                for (k, v) in fields {
                    if let Some(sv) = v.str() {
                        if !sv.trim().is_empty() {
                            summary = format!("{}={}", k, one_line(sv));
                            break;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    if summary.is_empty() && !raw_args.trim().is_empty() && raw_args.trim() != "{}" {
        if args.is_none() {
            summary = one_line(raw_args);
        } else {
            summary = get_str(&["path", "command", "query", "text", "id", "name"]);
        }
    }
    (label, summary, detail)
}

/// Slash commands in alphabetical order for inline completion.
pub fn slash_commands() -> Vec<(&'static str, &'static str)> {
    vec![
        ("/allowlist", "Review permanently allowed prefixes"),
        ("/attach", "Attach a local file or image path"),
        ("/branches", "List local and remote branches"),
        ("/compact", "Summarize older turns to free context"),
        ("/context", "Inspect context window and token breakdown"),
        ("/diff", "Open Git status, diff and log viewer"),
        (
            "/effort",
            "Set reasoning effort (auto, off, low, medium, high, xhigh)",
        ),
        ("/execute", "Switch session to Execute mode"),
        (
            "/git",
            "Stage, unstage, discard, commit or init the repository",
        ),
        ("/help", "Show keybindings and customization paths"),
        ("/log", "List recent commits"),
        ("/mcp", "Inspect and toggle MCP servers"),
        ("/memory", "View saved harness memory notes"),
        ("/mode", "Switch between plan and execute"),
        ("/model", "Switch this session's model and agent"),
        ("/new", "Start a new session"),
        ("/paste", "Paste clipboard image or file locally (Ctrl+V)"),
        ("/perm", "Change permission policy (ask, allowlist, full)"),
        ("/plan", "Switch session to Plan mode"),
        ("/project", "Switch or register a project folder"),
        ("/ps", "View or stop background shell processes"),
        ("/queue", "Manage queued prompts"),
        ("/quit", "Exit the terminal UI"),
        ("/rename", "Rename the current session"),
        ("/resend", "Resend the last user message"),
        ("/sessions", "Switch, rename or delete sessions"),
        ("/settings", "Edit harness settings and limits"),
        ("/status", "Show active mode, model, policy and context"),
        ("/stop", "Stop the running turn"),
        ("/theme", "Pick or live-preview a theme"),
        ("/theme-export", "Export a customizable theme JSON template"),
        ("/todos", "Open activity drawer (todos, subagents, shells)"),
        ("/tools", "Pick toolset preset or toggle individual tools"),
        ("/undo", "Undo file writes from the last turn"),
        ("/update", "Check and install the latest release"),
        (
            "/verbosity",
            "Set transcript verbosity (Few text, A bit more text, VERBOSE)",
        ),
    ]
}

fn filter_slash(typed: &str) -> Vec<(&'static str, &'static str)> {
    let q = typed.trim().to_lowercase();
    let all = slash_commands();
    if q.is_empty() || q == "/" {
        return all;
    }
    let needle = q.trim_start_matches('/').to_string();
    let mut prefix = Vec::new();
    let mut sub = Vec::new();
    for (c, d) in all {
        let bare = c.trim_start_matches('/');
        if bare.starts_with(&needle) {
            prefix.push((c, d));
        } else if bare.contains(&needle) || d.to_lowercase().contains(&needle) {
            sub.push((c, d));
        }
    }
    prefix.extend(sub);
    prefix
}

/// Slash command suggestions active for the current input.
pub fn slash_active(m: &Model) -> Option<(&'static str, Vec<(&'static str, &'static str)>)> {
    if !matches!(m.overlay, Overlay::None) || !m.input.starts_with('/') {
        return None;
    }
    if m.input.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let out = filter_slash(&m.input);
    if out.is_empty() {
        None
    } else {
        Some(("Commands", out))
    }
}

/// @mention suggestions active at the cursor.
pub fn mention_active(m: &Model) -> Option<Vec<(String, String)>> {
    if !matches!(m.overlay, Overlay::None) {
        return None;
    }
    let (_, _, query) = mentions::mention_token(&m.input, m.cursor)?;
    let hits = mentions::filter_mentions(&m.project_files, &query, 8);
    if hits.is_empty() {
        None
    } else {
        Some(hits)
    }
}

fn patch_inline_popup(
    m: &Model,
    w: usize,
    left: usize,
    th: &Theme,
    box_top: usize,
    frame: &mut [String],
) {
    let (is_mention, cursor, names, descs): (bool, usize, Vec<String>, Vec<String>) =
        if let Some((_, cmds)) = slash_active(m) {
            (
                false,
                m.slash_index.min(cmds.len().saturating_sub(1)),
                cmds.iter()
                    .map(|(c, _)| *c)
                    .map(|s| s.to_string())
                    .collect(),
                cmds.iter()
                    .map(|(_, d)| *d)
                    .map(|s| s.to_string())
                    .collect(),
            )
        } else if let Some(hits) = mention_active(m) {
            (
                true,
                m.mention_index.min(hits.len().saturating_sub(1)),
                hits.iter().map(|(p, _)| format!("@{}", p)).collect(),
                hits.iter().map(|(_, d)| d.clone()).collect(),
            )
        } else {
            return;
        };
    if names.is_empty() || box_top < 2 {
        return;
    }
    let max_rows = box_top.saturating_sub(3).max(1).min(10);
    let vis = names.len().min(max_rows);
    let start = if names.len() > vis {
        cursor.saturating_sub(vis / 2).min(names.len() - vis)
    } else {
        0
    };
    let box_w = w.saturating_sub(2 * left).max(20);
    let inner = box_w.saturating_sub(4).max(10);
    let cmd_col = if is_mention {
        (inner / 2).clamp(18, 36)
    } else {
        (inner / 3).clamp(14, 22)
    };
    let desc_col = inner.saturating_sub(cmd_col + 1).max(6);
    let margin = " ".repeat(left);
    let gap = format!("{}{}{}", RESET, th.page, margin);
    let bg = &th.bg_modal;
    let mut pop: Vec<String> = Vec::new();
    for i in start..start + vis {
        let idx = i - start;
        let sel = i == cursor;
        let row_bg = if sel { &th.bg_select } else { bg };
        let bar = if sel {
            format!("{}▌{}", th.edge, RESET)
        } else {
            format!("{}┃{}", th.muted, RESET)
        };
        let name_str = if sel {
            format!(
                "{}{}{}{}",
                BOLD,
                th.edge,
                clip_plain(&names[i], cmd_col),
                BOLD_OFF
            )
        } else {
            format!("{}{}", th.text, clip_plain(&names[i], cmd_col))
        };
        let desc_str = if sel {
            format!("{}{}", th.text, clip_plain(&descs[i], desc_col))
        } else {
            format!("{}{}", th.subtle, clip_plain(&descs[i], desc_col))
        };
        let name_w = cmd_col.min(names[i].chars().count());
        let desc_w = desc_col.min(descs[i].chars().count());
        let mid_gap = cmd_col.saturating_sub(name_w) + 1;
        let tail_pad = desc_col.saturating_sub(desc_w);
        let sb = " ";
        let row = format!(
            "{}{}{}{} {}{}{}{}{} {}{}{}{}",
            th.page,
            margin,
            row_bg,
            bar,
            name_str,
            " ".repeat(mid_gap),
            desc_str,
            " ".repeat(tail_pad),
            sb,
            RESET,
            th.page,
            margin,
            ""
        );
        let _ = idx;
        pop.push(row);
    }
    let pop_start = box_top.saturating_sub(pop.len());
    for (k, line) in pop.into_iter().enumerate() {
        if pop_start + k < frame.len() {
            frame[pop_start + k] = line;
        }
    }
}

#[derive(Debug, Clone)]
pub struct PaletteCommand {
    pub slash: String,
    pub name: String,
    pub category: String,
    pub badge: String,
    pub hint: String,
}

/// The command palette catalog grouped like ronto's Commands modal.
pub fn palette_commands(m: &Model) -> Vec<PaletteCommand> {
    let model = {
        let s = m.model_name();
        if s.is_empty() {
            "no model".to_string()
        } else {
            clip_plain(&s, 22)
        }
    };
    let agent = {
        let s = m.agent_name();
        if s.is_empty() {
            "no agent".to_string()
        } else {
            clip_plain(&s, 18)
        }
    };
    let effort = if m.effort().is_empty() {
        "auto".to_string()
    } else {
        m.effort()
    };
    let perm = m.permissions();
    let toolset = m
        .state
        .get("config")
        .and_then(|c| c.opt_str("toolset"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "full".to_string());
    let theme_name = m.theme.name.clone();
    let verbosity = verbosity_pill_plain(m).to_string();
    let item = |slash: &str, cat: &str, name: &str, badge: String, hint: &str| PaletteCommand {
        slash: slash.to_string(),
        name: name.to_string(),
        category: cat.to_string(),
        badge,
        hint: hint.to_string(),
    };
    vec![
        item(
            "/new",
            "Session",
            "New session",
            "ctrl+n".into(),
            "Start a fresh conversation in this project",
        ),
        item(
            "/sessions",
            "Session",
            "Switch session",
            "ctrl+s".into(),
            "Browse, rename or delete project sessions",
        ),
        item(
            "/rename",
            "Session",
            "Rename session",
            "/rename".into(),
            "Set a custom title for the current session",
        ),
        item(
            "/mode",
            "Session",
            "Toggle plan mode",
            "shift+tab".into(),
            "Switch between Execute and Plan modes",
        ),
        item(
            "/compact",
            "Session",
            "Compact conversation",
            "/compact".into(),
            "Summarize older turns to free context",
        ),
        item(
            "/undo",
            "Session",
            "Undo last turn",
            "/undo".into(),
            "Revert files changed in the last turn",
        ),
        item(
            "/context",
            "Session",
            "Context window",
            "/context".into(),
            "Inspect context fill, token breakdown and window limit",
        ),
        item(
            "/resend",
            "Session",
            "Resend last message",
            "/resend".into(),
            "Run the previous user message again",
        ),
        item(
            "",
            "Session",
            "Answer now",
            "ctrl+o".into(),
            "Ask a thinking reply to finish and answer",
        ),
        item(
            "/queue",
            "Session",
            "Queued messages",
            "/queue".into(),
            "Reorder, edit, force send or delete queued prompts",
        ),
        item(
            "/model",
            "Model & agent",
            "Switch model",
            model,
            &format!("Choose the model and agent for this session ({})", agent),
        ),
        item(
            "/effort",
            "Model & agent",
            "Reasoning effort",
            format!("ctrl+e · {}", effort),
            "Set thinking budget: auto, off, low, medium, high, xhigh",
        ),
        item(
            "/diff",
            "Workspace & git",
            "Git diff & status",
            "ctrl+g".into(),
            "Inspect staged and unstaged changes in this repo",
        ),
        item(
            "/project",
            "Workspace & git",
            "Switch project",
            "/project".into(),
            "Move to another folder registered in the harness",
        ),
        item(
            "/todos",
            "Workspace & git",
            "Activity drawer (todos/agents/shells)",
            "ctrl+t · ↓".into(),
            "Inspect todos, subagents and background shells in tabbed tabs",
        ),
        item(
            "/ps",
            "Workspace & git",
            "Background processes",
            "/ps".into(),
            "Inspect output or stop background shell commands",
        ),
        item(
            "/memory",
            "Workspace & git",
            "View memory notes",
            "/memory".into(),
            "Read remembered notes stored by the harness",
        ),
        item(
            "/perm",
            "Harness settings",
            "Permission policy",
            perm,
            "Switch between ask, allowlist and full auto",
        ),
        item(
            "/allowlist",
            "Harness settings",
            "Project allowlist",
            "/allowlist".into(),
            "Review or remove permanently allowed command prefixes",
        ),
        item(
            "/tools",
            "Harness settings",
            "Toolset & tools",
            toolset,
            "Pick preset (full, minimal, readonly) or toggle tools",
        ),
        item(
            "/mcp",
            "Harness settings",
            "MCP servers",
            "/mcp".into(),
            "Inspect MCP status and toggle servers on or off",
        ),
        item(
            "/settings",
            "Harness settings",
            "General settings",
            "/settings".into(),
            "Edit compaction threshold, shell, timeouts and limits",
        ),
        item(
            "/theme",
            "Appearance & system",
            "Theme",
            theme_name,
            "Live preview built-in and custom JSON themes",
        ),
        item(
            "/update",
            "Appearance & system",
            "Check for updates",
            "/update".into(),
            "Download and verify the latest GitHub release",
        ),
        item(
            "/verbosity",
            "Appearance & system",
            "Verbosity",
            format!("ctrl+l · {}", verbosity),
            "Control transcript detail: Few text, A bit more text or VERBOSE",
        ),
        item(
            "/theme-export",
            "Appearance & system",
            "Export theme template",
            "/theme-export".into(),
            "Write a customizable JSON theme into the themes folder",
        ),
        item(
            "/status",
            "Appearance & system",
            "View status",
            "/status".into(),
            "Show active mode, agent, model, context fill and policy",
        ),
        item(
            "/help",
            "Appearance & system",
            "Help & keybindings",
            "/help".into(),
            "Show shortcuts, slash commands and customization paths",
        ),
        item(
            "/quit",
            "Appearance & system",
            "Quit",
            "ctrl+c".into(),
            "Leave the terminal UI (the harness keeps running)",
        ),
    ]
}

pub fn palette_filtered(m: &Model, filter: &str) -> Vec<PaletteCommand> {
    let q = filter.trim_start_matches('/').trim().to_lowercase();
    let all = palette_commands(m);
    if q.is_empty() {
        return all;
    }
    all.into_iter()
        .filter(|c| {
            let hay = format!("{} {} {} {}", c.category, c.name, c.badge, c.hint).to_lowercase();
            hay.contains(&q)
        })
        .collect()
}

struct PaletteItem {
    name: String,
    badge: String,
    category: String,
    hint: String,
    active: bool,
}

fn palette_box(
    title: &str,
    searchable: bool,
    query: &str,
    subtitle: &str,
    items: &[PaletteItem],
    cursor: usize,
    footer: &str,
    w: usize,
    h: usize,
    th: &Theme,
) -> (Vec<String>, usize, usize) {
    let bw = w.saturating_sub(8).clamp(36, 72);
    let inner = bw.saturating_sub(4).max(10);
    let max_items = h.saturating_sub(13).clamp(6, 18);
    let bg = &th.bg_modal;
    let edge = &th.edge;
    let mut out: Vec<String> = Vec::new();
    if searchable {
        let prompt = if query.is_empty() {
            format!(
                "{}❯ {}Search {}…{}",
                th.accent,
                RESET,
                title.to_lowercase(),
                th.subtle
            ) + RESET
        } else {
            format!(
                "{}❯ {} {}{}{}",
                th.accent,
                BOLD,
                th.text,
                clip_plain(query, inner.saturating_sub(12)),
                RESET
            ) + &format!("{}▏{}", th.edge, RESET)
        };
        out.push(prompt);
        out.push(format!("{}{}{}", th.muted, "─".repeat(inner), RESET));
    } else if !subtitle.is_empty() {
        out.push(format!(
            "{}{}{}",
            th.subtle,
            clip_plain(subtitle, inner),
            RESET
        ));
        out.push(format!("{}{}{}", th.muted, "─".repeat(inner), RESET));
    }
    if items.is_empty() {
        out.push(String::new());
        out.push(format!("  {}No matching entries{}", th.subtle, RESET));
        out.push(String::new());
    } else {
        let mut rows: Vec<(Option<usize>, String)> = Vec::new();
        let mut last_cat = String::new();
        let mut cursor_row = 0usize;
        for (i, it) in items.iter().enumerate() {
            if !it.category.is_empty() && it.category != last_cat {
                if !rows.is_empty() {
                    rows.push((None, String::new()));
                }
                last_cat = it.category.clone();
                rows.push((None, format!("{}{}{}{}", th.subtle, BOLD, last_cat, RESET)));
            }
            if i == cursor {
                cursor_row = rows.len();
            }
            let badge_w = it.badge.chars().count();
            let name_max = inner.saturating_sub(badge_w + 5).max(8);
            let label = clip_plain(&it.name, name_max);
            let name_w = label.chars().count();
            let gap = inner.saturating_sub(name_w + badge_w + 3).max(1);
            let line = if i == cursor {
                let lead = format!("{}▌ {}", th.edge, RESET);
                let b_style = if it.badge.is_empty() {
                    String::new()
                } else {
                    format!("{}{}{}", th.edge, it.badge, RESET)
                };
                format!(
                    "{}{}{}{}{}{}{}{}{} {}",
                    th.bg_select,
                    lead,
                    BOLD,
                    th.text,
                    label,
                    RESET,
                    th.bg_select,
                    " ".repeat(gap),
                    b_style,
                    RESET
                )
            } else {
                let dot = if it.active {
                    format!("{}● {}", th.ok, RESET)
                } else {
                    "  ".to_string()
                };
                let b_style = if it.badge.is_empty() {
                    String::new()
                } else {
                    format!("{}{}{}", th.subtle, it.badge, RESET)
                };
                format!(
                    "{}{}{}{}{}{} {}",
                    dot,
                    th.text,
                    label,
                    RESET,
                    " ".repeat(gap),
                    b_style,
                    RESET
                )
            };
            rows.push((Some(i), line));
        }
        let start = if rows.len() > max_items {
            cursor_row
                .saturating_sub(max_items / 2)
                .min(rows.len() - max_items)
        } else {
            0
        };
        let end = rows.len().min(start + max_items);
        for (_, row) in &rows[start..end] {
            out.push(row.clone());
        }
        if cursor < items.len() && !items[cursor].hint.is_empty() {
            out.push(format!("{}{}{}", th.muted, "─".repeat(inner), RESET));
            out.push(format!(
                "{}{}{}",
                th.subtle,
                clip_plain(&items[cursor].hint, inner),
                RESET
            ));
        }
        if rows.len() > max_items {
            out.push(format!(
                "{}{}/{}{}",
                th.muted,
                cursor + 1,
                items.len(),
                RESET
            ));
        }
    }
    let footer = if footer.is_empty() {
        "↑↓ move · Enter select · Esc close"
    } else {
        footer
    };
    let box_lines = render_modal_box(title, footer, &out, bw, th);
    let top = (h.saturating_sub(box_lines.len())) / 2;
    let left = (w.saturating_sub(bw)) / 2;
    let _ = (bg, edge);
    (box_lines, top.max(1), left.max(1))
}

fn render_modal_box(
    title: &str,
    footer: &str,
    body: &[String],
    bw: usize,
    th: &Theme,
) -> Vec<String> {
    let inner = bw.saturating_sub(4).max(10);
    let bg = &th.bg_modal;
    let edge = &th.edge;
    let esc = " esc ";
    let title_text = format!(
        " {} ",
        clip_plain(title, bw.saturating_sub(esc.len() + 6).max(6))
    );
    let title_w = title_text.chars().count();
    let bar_len = bw.saturating_sub(2 + title_w + esc.len() + 1).max(1);
    let top = format!(
        "{}{}╭─{}{}{}{}{}{}{}{}╮{}",
        bg,
        edge,
        BOLD,
        th.text,
        title_text,
        BOLD_OFF,
        th.muted,
        "─".repeat(bar_len),
        th.subtle,
        esc,
        RESET
    );
    let mut out = Vec::new();
    out.push(top);
    out.push(modal_row("", inner, bg, th));
    for l in body {
        out.push(modal_row(l, inner, bg, th));
    }
    out.push(modal_row("", inner, bg, th));
    if !footer.is_empty() {
        let ft = format!(" {} ", clip_plain(footer, bw.saturating_sub(6).max(6)));
        let ft_w = ft.chars().count();
        let rem = bw.saturating_sub(2 + ft_w + 1).max(1);
        let bot = format!(
            "{}{}╰─{}{}{}{}{}╯{}",
            bg,
            edge,
            th.subtle,
            ft,
            th.muted,
            "─".repeat(rem),
            edge,
            RESET
        );
        out.push(bot);
    } else {
        out.push(format!(
            "{}{}╰{}╯{}",
            bg,
            edge,
            "─".repeat(bw.saturating_sub(2)),
            RESET
        ));
    }
    out
}

fn modal_row(content: &str, inner: usize, bg: &str, th: &Theme) -> String {
    let row_bg = if content.starts_with(&th.bg_select) {
        th.bg_select.as_str()
    } else {
        bg
    };
    let clipped = clip_styled(content, inner);
    let body = reapply_bg(&clipped, row_bg);
    let pad = inner.saturating_sub(width_of(&body));
    format!(
        "{}{}│{}{} {}{} {}│{}{}",
        bg,
        th.edge,
        RESET,
        row_bg,
        body,
        " ".repeat(pad),
        th.edge,
        RESET,
        bg
    ) + &format!("{}{}", th.edge, RESET)
}

fn viewer_box(
    title: &str,
    subtitle: &str,
    lines: &[String],
    scroll: usize,
    footer: &str,
    w: usize,
    h: usize,
    th: &Theme,
) -> (Vec<String>, usize, usize) {
    let bw = w.saturating_sub(6).clamp(44, 108);
    let inner = bw.saturating_sub(4).max(10);
    let mut vis = h.saturating_sub(10).clamp(6, 34);
    let mut body: Vec<String> = Vec::new();
    if !subtitle.is_empty() {
        body.push(format!(
            "{}{}{}",
            th.subtle,
            clip_plain(subtitle, inner),
            RESET
        ));
        body.push(format!("{}{}{}", th.muted, "─".repeat(inner), RESET));
        vis = vis.saturating_sub(2).max(4);
    }
    let total = lines.len();
    let start = scroll.min(total.saturating_sub(vis));
    let end = total.min(start + vis);
    if total == 0 {
        body.push(format!("{}(empty){}", th.subtle, RESET));
    } else {
        for l in &lines[start..end] {
            body.push(l.clone());
        }
    }
    let footer = if footer.is_empty() {
        if total > vis {
            format!(
                "Lines {}-{} of {} · ↑↓ PgUp/PgDn scroll · Esc close",
                start + 1,
                end,
                total
            )
        } else {
            "Esc close".to_string()
        }
    } else {
        footer.to_string()
    };
    let box_lines = render_modal_box(title, &footer, &body, bw, th);
    let top = (h.saturating_sub(box_lines.len())) / 2;
    let left = (w.saturating_sub(bw)) / 2;
    (box_lines, top.max(1), left.max(1))
}

fn build_overlay(
    m: &Model,
    w: usize,
    h: usize,
    th: &Theme,
) -> Option<(Vec<String>, usize, usize, bool)> {
    match &m.overlay {
        Overlay::None => None,
        Overlay::Help => {
            let mut lines: Vec<String> = vec![
                format!("{}{}Enter{} send · Shift+Enter newline · Tab complete slash and @ mentions", th.text, "", RESET),
                format!("{}{}Esc{} stops a running turn (twice) or clears a notice · Ctrl+C twice quits", th.text, "", RESET),
                format!("{}{}Ctrl+N{} new session · Ctrl+S switch session · Ctrl+G git diff & status", th.text, "", RESET),
                format!("{}{}Ctrl+T{} activity drawer · Ctrl+E reasoning effort · Ctrl+X commands", th.text, "", RESET),
                format!("{}{}Click{} a tool card or long thought row to expand or fold its full content", th.text, "", RESET),
                format!("{}{}Ctrl+C{} quit · y/a/d permission keys · ↑↓ scroll · PgUp/PgDn page", th.text, "", RESET),
                String::new(),
                format!("{}{}{}Slash commands{}", BOLD, th.edge, th.text, RESET),
            ];
            let _ = &lines;
            for (c, d) in slash_commands() {
                lines.push(format!("  {}{:<16}{} {}", th.accent, c, th.text, d));
            }
            let (b, t, l) = viewer_box("Help", "Keys, commands and paths", &lines, 0, "", w, h, th);
            Some((b, t, l, false))
        }
        Overlay::Themes { index } => {
            let items: Vec<PaletteItem> = m
                .themes
                .iter()
                .enumerate()
                .map(|(i, t)| PaletteItem {
                    name: t.name.clone(),
                    badge: t.raw.get("page").cloned().unwrap_or_default(),
                    category: String::new(),
                    hint: t.desc.clone(),
                    active: i == m.theme_index,
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let sub = format!(
                "{} themes · custom load from {}/themes/*.json",
                m.themes.len(),
                m.home_dir
            );
            let (b, t, l) = palette_box(
                "Themes",
                false,
                "",
                &sub,
                &items,
                cur,
                "↑↓ live preview · Enter save · Esc revert",
                w,
                h,
                th,
            );
            Some((b, t, l, true))
        }
        Overlay::Sessions { index } => {
            // Show only the (clipped) conversation title; internal session ids
            // and timestamps were noisy in the session picker.
            let lines: Vec<String> = m
                .sessions
                .iter()
                .map(|x| {
                    let title = x.str_or("title", "");
                    if title.is_empty() {
                        "untitled".into()
                    } else {
                        title
                    }
                })
                .collect();
            let lines = if lines.is_empty() {
                vec![format!(
                    "{}No sessions in this project yet{}",
                    th.subtle, RESET
                )]
            } else {
                lines
            };
            let items: Vec<PaletteItem> = lines
                .iter()
                .map(|l| PaletteItem {
                    name: l.clone(),
                    badge: String::new(),
                    category: String::new(),
                    hint: String::new(),
                    active: false,
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let sub = format!("Project {}", m.project_name());
            let (b, t, l) = palette_box(
                "Sessions",
                false,
                "",
                &sub,
                &items,
                cur,
                "↑↓ move · Enter open · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::Projects { index } => {
            let projects: Vec<String> = m
                .state
                .get("projects")
                .and_then(|p| p.as_arr())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let lines = if projects.is_empty() {
                vec![format!(
                    "{}Register a folder with /project <path>{}",
                    th.subtle, RESET
                )]
            } else {
                projects
            };
            let items: Vec<PaletteItem> = lines
                .iter()
                .map(|l| PaletteItem {
                    name: l.clone(),
                    badge: if l == &m.project {
                        "current".into()
                    } else {
                        String::new()
                    },
                    category: String::new(),
                    hint: String::new(),
                    active: l == &m.project,
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let (b, t, l) = palette_box(
                "Projects",
                false,
                "",
                "Choose the folder a new session works in",
                &items,
                cur,
                "↑↓ move · Enter switch · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::Agents { index } => {
            let lines: Vec<(String, String)> = m
                .state
                .get("agents")
                .and_then(|p| p.as_arr())
                .map(|a| {
                    a.iter()
                        .map(|x| {
                            let cur = x.str_or("id", "") == m.agent_id();
                            (
                                format!(
                                    "{} {} {}",
                                    x.str_or("name", ""),
                                    x.str_or("model", ""),
                                    x.str_or("url", "")
                                ),
                                if cur { "current".into() } else { String::new() },
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let lines = if lines.is_empty() {
                vec![(
                    "No agents configured: POST /api/agents or edit config.json".to_string(),
                    String::new(),
                )]
            } else {
                lines
            };
            let items: Vec<PaletteItem> = lines
                .iter()
                .map(|(n, badge)| PaletteItem {
                    name: n.clone(),
                    badge: badge.clone(),
                    category: String::new(),
                    hint: String::new(),
                    active: !badge.is_empty(),
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let (b, t, l) = palette_box(
                "Agents",
                false,
                "",
                "Choose the model endpoint this session talks to",
                &items,
                cur,
                "↑↓ move · Enter select · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::Commands { filter, index } => {
            let cmds = palette_filtered(m, filter);
            let items: Vec<PaletteItem> = cmds
                .iter()
                .map(|c| PaletteItem {
                    name: c.name.clone(),
                    badge: c.badge.clone(),
                    category: c.category.clone(),
                    hint: c.hint.clone(),
                    active: false,
                })
                .collect();
            let cur = if items.is_empty() {
                0
            } else {
                (*index).min(items.len() - 1)
            };
            let (b, t, l) = palette_box(
                "Commands",
                true,
                filter,
                "",
                &items,
                cur,
                "Type to filter · ↑↓ move · Enter run · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::Viewer {
            kind,
            title,
            subtitle,
            lines,
            scroll,
        } => {
            let styled: Vec<String> = if kind == "diff" {
                lines
                    .iter()
                    .map(|l| style_diff_line(l, w.saturating_sub(10), th))
                    .collect()
            } else {
                lines.iter().map(|l| format!("{}{}", th.text, l)).collect()
            };
            let footer = if kind == "diff" {
                "r refresh · ↑↓ scroll · Esc close"
            } else {
                ""
            };
            let (b, t, l) = viewer_box(title, subtitle, &styled, *scroll, footer, w, h, th);
            Some((b, t, l, false))
        }
        Overlay::Mcp { index } => {
            let lines: Vec<String> = m
                .mcp_servers
                .iter()
                .map(|srv| {
                    let state = srv.str_or("state", "idle");
                    let dot = if state == "running" {
                        format!("{}●{}", th.ok, RESET)
                    } else if state == "failed" {
                        format!("{}●{}", th.red, RESET)
                    } else {
                        format!("{}○{}", th.muted, RESET)
                    };
                    let enabled = if srv.opt_bool("enabled").unwrap_or(true) {
                        ""
                    } else {
                        " (off)"
                    };
                    let tools = srv
                        .get("tools")
                        .and_then(|x| x.as_arr())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    format!(
                        "{} {} [{}] {} · {} tools{}{}",
                        dot,
                        srv.str_or("name", ""),
                        srv.str_or("transport", ""),
                        state,
                        tools,
                        enabled,
                        if srv.str_or("problem", "").is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", srv.str_or("problem", ""))
                        }
                    )
                })
                .collect();
            let lines = if lines.is_empty() {
                vec!["No MCP servers configured: edit via /api/mcp or mcp.json".to_string()]
            } else {
                lines
            };
            let items: Vec<PaletteItem> = lines
                .iter()
                .map(|l| PaletteItem {
                    name: l.clone(),
                    badge: String::new(),
                    category: String::new(),
                    hint: String::new(),
                    active: false,
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let (b, t, l) = palette_box(
                "MCP servers",
                false,
                "",
                "Tools named mcp__<server>__<tool> join each turn",
                &items,
                cur,
                "↑↓ move · Enter/space toggle · t test · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::Drawer {
            tab,
            cursor,
            show_inactive,
        } => {
            let todos = m.todos();
            let todo_done = todos
                .iter()
                .filter(|(_, s)| s == "done" || s == "completed")
                .count();
            let kids_all = m.children();
            let kid_active = |k: &Value| {
                let s = k.str_or("state", "");
                s != "" && s != "idle" && s != "stopped" && s != "failed"
            };
            let kids: Vec<Value> = kids_all
                .iter()
                .filter(|k| *show_inactive || kid_active(k))
                .cloned()
                .collect();
            let active_kids = kids_all.iter().filter(|k| kid_active(k)).count();
            let mut todo_tab = format!("Todos {}/{}", todo_done, todos.len());
            if todos.is_empty() {
                todo_tab = "Todos".into();
            }
            let mut sub_tab = "Subagents".to_string();
            if active_kids > 0 {
                sub_tab.push_str(&format!(" {}", active_kids));
            } else if *show_inactive && !kids_all.is_empty() {
                sub_tab.push_str(&format!(" {}", kids_all.len()));
            }
            let tabs = [todo_tab, sub_tab, "Shells".to_string()];
            let mut lines: Vec<String> = Vec::new();
            match *tab {
                0 => {
                    if todos.is_empty() {
                        lines.push("No active todos".to_string());
                    }
                    let start = cursor.saturating_sub(3).min(todos.len().saturating_sub(7));
                    for (_i, (c, st)) in todos.iter().enumerate().skip(start).take(7) {
                        let mark = match st.as_str() {
                            "completed" | "done" => "[✓]",
                            "in_progress" | "running" => "[▸]",
                            _ => "[ ]",
                        };
                        lines.push(format!("{} {}", mark, c));
                    }
                }
                1 => {
                    if kids.is_empty() {
                        if !kids_all.is_empty() && !*show_inactive {
                            lines.push(format!(
                                "No active subagents ({} finished, press ctrl+a to show)",
                                kids_all.len()
                            ));
                        } else {
                            lines.push("No active subagents".to_string());
                        }
                    }
                    for (_i, k) in kids.iter().enumerate().take(7) {
                        let dot = if kid_active(k) { "●" } else { "○" };
                        let title = {
                            let t = k.str_or("title", "");
                            if t.is_empty() {
                                k.str_or("id", "").to_string()
                            } else {
                                t.to_string()
                            }
                        };
                        let agent = {
                            let a = k.str_or("agent", "");
                            if a.is_empty() {
                                "agent".to_string()
                            } else {
                                a.to_string()
                            }
                        };
                        let state = {
                            let s = k.str_or("state", "");
                            if s.is_empty() {
                                "idle".to_string()
                            } else {
                                s.to_string()
                            }
                        };
                        lines.push(format!("{} {} {} · {}", dot, title, agent, state));
                    }
                }
                _ => {
                    if m.procs.is_empty() {
                        lines.push("No active background shells".to_string());
                    } else {
                        for p in m
                            .procs
                            .iter()
                            .filter(|p| p.str_or("status", "") == "running")
                            .chain(
                                m.procs
                                    .iter()
                                    .filter(|p| p.str_or("status", "") != "running"),
                            )
                        {
                            let id = p.str_or("id", "");
                            let st = p.str_or("status", "");
                            let cmd = p.str_or("command", "");
                            let mark = if st == "running" { "●" } else { "○" };
                            lines.push(format!("{} {} [{}] {}", mark, id, st, cmd));
                            if let Some(tail) = p.get("tail").and_then(|t| t.as_arr()) {
                                if let Some(last) = tail.last().and_then(|x| x.str()) {
                                    if !last.trim().is_empty() {
                                        lines.push(format!("    {}", one_line(last)));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let sub = tabs
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    if i == *tab {
                        format!("{}{}{}", BOLD, t, BOLD_OFF)
                    } else {
                        t.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("   ");
            let items: Vec<PaletteItem> = lines
                .iter()
                .map(|l| PaletteItem {
                    name: l.clone(),
                    badge: String::new(),
                    category: String::new(),
                    hint: String::new(),
                    active: false,
                })
                .collect();
            let cur = (*cursor).min(items.len().saturating_sub(1));
            let (b, t, l) = palette_box(
                "Activity",
                false,
                "",
                &sub,
                &items,
                cur,
                "tabs ←/→ · ↑↓ move · ctrl+a inactive · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::Effort { index } => {
            let levels = ["auto", "off", "low", "medium", "high", "xhigh"];
            let cur_level = m.effort();
            let items: Vec<PaletteItem> = levels
                .iter()
                .map(|l| PaletteItem {
                    name: l.to_string(),
                    badge: String::new(),
                    category: String::new(),
                    hint: String::new(),
                    active: *l == cur_level || (cur_level.is_empty() && *l == "auto"),
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let (b, t, l) = palette_box(
                "Reasoning effort",
                false,
                "",
                "Thinking budget for the next turns in this session",
                &items,
                cur,
                "↑↓ move · Enter apply · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::Queue { index } => {
            let items: Vec<PaletteItem> = m
                .steers
                .iter()
                .enumerate()
                .map(|(i, st)| {
                    let text = one_line(&st.text);
                    let label = if text.is_empty() && !st.attachments.is_empty() {
                        format!("({} attachment(s))", st.attachments.len())
                    } else if text.is_empty() {
                        "(empty)".to_string()
                    } else {
                        clip_plain(&text, 44)
                    };
                    PaletteItem {
                        name: label,
                        badge: format!("#{}", i + 1),
                        category: String::new(),
                        hint: format!("Queued #{} of {}", i + 1, m.steers.len()),
                        active: false,
                    }
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let (b, t, l) = palette_box(
                "Queued messages",
                false,
                "",
                &format!("{} waiting in queue", m.steers.len()),
                &items,
                cur,
                "↑↓ move · Enter actions · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::QueueActions { steer, index } => {
            let actions = m.queue_actions(steer);
            let pos = m.steers.iter().position(|s| s.id == *steer).unwrap_or(0);
            let items: Vec<PaletteItem> = actions
                .iter()
                .map(|(name, hint)| PaletteItem {
                    name: name.to_string(),
                    badge: String::new(),
                    category: String::new(),
                    hint: hint.to_string(),
                    active: false,
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let (b, t, l) = palette_box(
                "Queued message",
                false,
                "",
                &format!("Queued #{} of {}", pos + 1, m.steers.len()),
                &items,
                cur,
                "↑↓ move · Enter run · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
        Overlay::Update {
            current,
            latest,
            index,
        } => {
            let bw = w.saturating_sub(8).clamp(48, 76);
            let cur = (*index).min(1);
            let mut body: Vec<String> = Vec::new();
            body.push(format!(
                "{}{}Stharness {} is installed.{}",
                BOLD, th.text, latest, BOLD_OFF
            ));
            body.push(String::new());
            body.push(format!(
                "{}This window still runs {} until you restart.{}",
                th.subtle, current, RESET
            ));
            body.push(format!(
                "{}Restart now closes stharness and stops the serve process.{}",
                th.subtle, RESET
            ));
            body.push(format!(
                "{}Start stharness again to use {}; sessions stay saved.{}",
                th.subtle, latest, RESET
            ));
            body.push(format!(
                "{}A running turn stops when you restart.{}",
                th.subtle, RESET
            ));
            body.push(String::new());
            for (i, label) in ["Restart now", "Later"].iter().enumerate() {
                if i == cur {
                    body.push(format!(
                        "{}{}▌ {}{}{}{}",
                        th.bg_select, th.edge, BOLD, th.text, label, RESET
                    ));
                } else {
                    body.push(format!("  {}{}{}", th.text, label, RESET));
                }
            }
            let lines = render_modal_box(
                "Update installed",
                "↑↓ move · Enter select · Esc later",
                &body,
                bw,
                th,
            );
            let top = (h.saturating_sub(lines.len())) / 2;
            let left = (w.saturating_sub(bw)) / 2;
            Some((lines, top.max(1), left.max(1), false))
        }
        Overlay::Verbosity { index } => {
            let levels: [(&str, &str, &str); 3] = [
                (
                    "low",
                    "Few text",
                    "Compact thoughts, one-line tools, grouped exploration",
                ),
                (
                    "medium",
                    "A bit more text",
                    "Collapsed thoughts and up to 4 lines of tool output",
                ),
                (
                    "high",
                    "VERBOSE",
                    "Expanded thoughts and up to 40 lines of tool output",
                ),
            ];
            let cur_level = if m.verbosity.is_empty() {
                "medium"
            } else {
                m.verbosity.as_str()
            };
            let items: Vec<PaletteItem> = levels
                .iter()
                .map(|(l, label, hint)| PaletteItem {
                    name: label.to_string(),
                    badge: String::new(),
                    category: String::new(),
                    hint: hint.to_string(),
                    active: *l == cur_level,
                })
                .collect();
            let cur = (*index).min(items.len().saturating_sub(1));
            let (b, t, l) = palette_box(
                "Verbosity",
                false,
                "",
                "Controls transcript detail (saved in tui-verbosity)",
                &items,
                cur,
                "↑↓ move · Enter apply · Esc close",
                w,
                h,
                th,
            );
            Some((b, t, l, false))
        }
    }
}

/// Plain-text rendering used by tests and screenshots.
pub fn frame_text(m: &Model) -> String {
    let mut out = String::new();
    render(m, |s| out = s);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::model::{AttachmentView, Model};

    #[test]
    fn selection_copy_strips_rendered_card_rails() {
        let mut m = Model::new(100, 30, "0.6.17", "");
        m.session_id = "s1".into();
        m.apply_session(
            json::parse(
                r#"{"id":"s1","state":"idle","mode":"execute","entries":[
                  {"seq":1,"kind":"user","content":"hello user"},
                  {"seq":2,"kind":"assistant","reasoning":"think","content":"hello assistant","tool_calls":[{"id":"c1","function":{"name":"bash","arguments":"{\"command\":\"echo hi\"}"}}]},
                  {"seq":3,"kind":"tool","tool_call_id":"c1","tool_name":"bash","content":"line one\nline two","exit_code":0}
                ]}"#,
            )
            .unwrap(),
        );
        let _ = render_frame_meta(&m);
        let plain = m.transcript_plain_lines();
        let last = plain.len().saturating_sub(1) as i64;
        let sel = crate::tui::selection::normalize_chat_sel(0, 0, last, 200);
        let txt = crate::tui::selection::extract_chat_selection(&plain, sel);
        for rail in ["▏", "▌", "◆", "❯", "┊"] {
            assert!(!txt.contains(rail), "rail {rail} leaked: {txt:?}");
        }
        assert!(txt.contains("hello user"));
        assert!(txt.contains("hello assistant"));
        assert!(txt.contains("line one"));
    }

    #[test]
    fn home_frame_has_emblem_wordmark_and_palette() {
        let mut m = Model::new(100, 30, "0.6.0", "");
        let mut frame = String::new();
        render(&m, |s| frame = s);
        assert!(frame.contains('\u{2588}') || frame.contains('\u{2580}'));
        assert!(frame.contains("stharness"));
        assert!(!frame.contains("S T H A R N E S S"));
        assert!(!frame.contains("  HARNESS"));
        assert!(frame.contains("\x1b[48;2;18;16;18m"));
        assert!(frame.contains("STHARNESS"));
        assert!(frame.contains("Ask anything"));
        m.input = "hello".into();
        m.cursor = 5;
        let mut frame2 = String::new();
        render(&m, |s| frame2 = s);
        assert!(frame2.contains("hello"));
    }

    #[test]
    fn visual_revamp_uses_dark_rose_minimal_chrome() {
        let mut m = Model::new(100, 30, "0.6.0", "");
        let frame = frame_text(&m);
        assert!(frame.contains("\x1b[48;2;18;16;18m"));
        assert!(frame.contains("\x1b[38;2;234;159;183m"));
        assert!(frame.contains("╭"));
        assert!(frame.contains("╰"));
        assert!(frame.contains("❯"));
        assert!(!frame.contains("╴"));
        let lines = theme::render_st_logo(&m.theme);
        assert_eq!(lines.len(), 6);
        m.session_id = "s1".into();
        m.items.push(crate::tui::model::Item {
            kind: "user".into(),
            role: "user".into(),
            content: "ship it".into(),
            ..Default::default()
        });
        m.items.push(crate::tui::model::Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: r#"{"command":"echo hi"}"#.into(),
            output: "hi".into(),
            exit: Some(0),
            ..Default::default()
        });
        let chat = frame_text(&m);
        let plain = strip_ansi(&chat);
        assert!(
            plain.contains("❯   ship it"),
            "user card has horizontal padding"
        );
        assert!(plain.contains("[done]"));
        assert!(plain.contains("echo hi"));
        assert!(plain.contains("╭"));
        assert!(!plain.contains("╴"));
    }

    #[test]
    fn input_region_keeps_the_page_background() {
        let mut m = Model::new(100, 30, "0.6.0", "");
        m.input = "hello".into();
        m.cursor = 5;
        let (box_rows, _, _, _) = composer_box(&m, 100, 30, &m.theme, BOX_LEFT, false);
        let joined = box_rows.join("\n");
        assert!(joined.contains(&m.theme.page));
        assert!(!joined.contains(&m.theme.bg_user));
        assert!(!joined.contains(&m.theme.bg_card));
        let frame = frame_text(&m);
        assert!(frame.contains("❯"));
        assert!(frame.contains("hello"));
    }

    #[test]
    fn slash_popup_and_mention_popup_show() {
        let mut m = Model::new(100, 30, "0.6.0", "");
        m.input = "/di".into();
        m.cursor = 3;
        let frame = frame_text(&m);
        assert!(frame.contains("/diff"));
        m.overlay = Overlay::None;
        m.input = "see @src/ma".into();
        m.cursor = m.input.chars().count();
        m.project_files = vec!["src/main.rs".into(), "README.md".into()];
        let frame = frame_text(&m);
        assert!(frame.contains("@src/main.rs"));
    }

    #[test]
    fn viewer_overlay_draws_lines_and_scrolls() {
        let mut m = Model::new(90, 26, "0.6.0", "");
        m.overlay = Overlay::Viewer {
            kind: "diff".into(),
            title: "Git diff".into(),
            subtitle: "Branch main".into(),
            lines: vec!["Staged changes".into(), "+hello".into(), "-bye".into()],
            scroll: 0,
        };
        let frame = frame_text(&m);
        assert!(frame.contains("Git diff"));
        assert!(frame.contains("hello"));
    }

    #[test]
    fn commands_overlay_renders_grouped_palette() {
        let mut m = Model::new(100, 36, "0.6.0", "");
        m.overlay = Overlay::Commands {
            filter: String::new(),
            index: 0,
        };
        let frame = frame_text(&m);
        assert!(frame.contains("Commands"));
        assert!(frame.contains("Search commands"));
        assert!(frame.contains("Session"));
        assert!(frame.contains("New session"));
        assert!(frame.contains("ctrl+n"));
        assert!(frame.contains("Model & agent"));
        assert!(
            frame.contains(SHADOW_BG),
            "modal draws a right/bottom drop shadow"
        );
    }

    #[test]
    fn assistant_card_low_verbosity_and_reasoning_tints_differ() {
        let mut m = Model::new(100, 34, "0.6.0", "");
        m.session_id = "s1".into();
        m.items.push(Item {
            kind: "assistant".into(),
            role: "assistant".into(),
            content: "Final answer line one\nFinal answer line two".into(),
            ..Default::default()
        });
        m.items.push(Item {
            kind: "reasoning".into(),
            role: "assistant".into(),
            content: "thinking hard".into(),
            ..Default::default()
        });
        m.items.push(Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: r#"{"command":"echo hi"}"#.into(),
            output: "hi".into(),
            exit: Some(0),
            ..Default::default()
        });
        let medium = frame_text(&m);
        assert!(medium.contains("◆"), "assistant card gets an accent marker");
        assert!(medium.contains(&m.theme.bg_card), "assistant body tinted");
        assert!(medium.contains(&m.theme.bg_think), "reasoning tinted");
        assert!(
            medium.contains(&m.theme.bg_code),
            "tool card tinted at medium"
        );
        assert!(medium.contains("[done]"), "medium shows done badge");
        m.verbosity = "low".into();
        let low = frame_text(&m);
        assert!(low.contains("◆"));
        assert!(
            !low.contains(&m.theme.bg_code),
            "low verbosity tools stay flat"
        );
        assert!(low.contains("echo hi"));
        assert!(!low.contains("[done]"), "low drops the done badge");
    }

    #[test]
    fn modal_keeps_dimmed_transcript_in_the_margins() {
        let mut m = Model::new(120, 34, "0.6.0", "");
        m.session_id = "s1".into();
        let body = (0..30)
            .map(|i| format!("MARGIN{} ", i).repeat(14))
            .collect::<Vec<_>>()
            .join("\n");
        m.items.push(Item {
            kind: "assistant".into(),
            role: "assistant".into(),
            content: body,
            ..Default::default()
        });
        m.overlay = Overlay::Commands {
            filter: String::new(),
            index: 0,
        };
        let frame = frame_text(&m);
        let mut rows: Vec<String> = Vec::new();
        for row in 1..=34 {
            let start = frame.find(&format!("\x1b[{};1H", row)).unwrap();
            let end = frame
                .find(&format!("\x1b[{};1H", row + 1))
                .unwrap_or(frame.len());
            rows.push(strip_ansi(&frame[start..end]));
        }
        let mut kept = false;
        for r in rows.iter().filter(|r| r.contains('│') || r.contains('╭')) {
            let Some(border) = r.find('│').or_else(|| r.find('╭')) else {
                continue;
            };
            let prefix = &r[..border];
            let after = r
                .rfind('│')
                .or_else(|| r.rfind('╮'))
                .map(|i| &r[i + 3..])
                .unwrap_or("");
            if prefix.contains("MARGIN") && after.contains('M') {
                kept = true;
                break;
            }
        }
        assert!(
            kept,
            "dimmed transcript should remain in both margins around the modal"
        );
    }

    #[test]
    fn low_verbosity_groups_exploration_and_drops_duplicate_permissions() {
        let mut m = Model::new(100, 34, "0.6.0", "");
        m.session_id = "s1".into();
        m.verbosity = "low".into();
        m.items.push(Item {
            kind: "permission".into(),
            role: "system".into(),
            content: "DUPLICATE_CMD".into(),
            tool_name: "bash".into(),
            outcome: "once".into(),
            ..Default::default()
        });
        for path in ["a.rs", "b.rs"] {
            m.items.push(Item {
                kind: "tool".into(),
                role: "tool".into(),
                tool_name: "read".into(),
                args: json::write_compact(&json::obj(vec![("path", json::s(path))])),
                output: "OUTPUT_HIDDEN_AT_LOW".into(),
                exit: Some(0),
                ..Default::default()
            });
        }
        m.items.push(Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: json::write_compact(&json::obj(vec![("command", json::s("echo hi"))])),
            output: "hi".into(),
            exit: Some(0),
            ..Default::default()
        });
        let plain = strip_ansi(&frame_text(&m));
        assert!(plain.contains("Explored: 2 reads"), "{:?}", plain);
        assert!(plain.contains("echo hi"));
        assert_eq!(plain.matches("echo hi").count(), 1);
        assert!(!plain.contains("DUPLICATE_CMD"), "permission row folded");
        assert!(!plain.contains("OUTPUT_HIDDEN_AT_LOW"));
        assert!(!plain.contains("[done]"));
    }

    #[test]
    fn verbosity_tiers_differ_in_thought_and_output_depth() {
        let mut m = Model::new(100, 34, "0.6.0", "");
        m.session_id = "s1".into();
        m.items.push(Item {
            kind: "reasoning".into(),
            role: "assistant".into(),
            content: (1..=6)
                .map(|n| format!("thought line {}", n))
                .collect::<Vec<_>>()
                .join("\n"),
            ..Default::default()
        });
        m.items.push(Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: r#"{"command":"seq 1 8"}"#.into(),
            output: (1..=8)
                .map(|n| format!("out {}", n))
                .collect::<Vec<_>>()
                .join("\n"),
            exit: Some(0),
            ..Default::default()
        });
        m.verbosity = "low".into();
        let low = strip_ansi(&frame_text(&m));
        assert!(!low.contains("out 1"), "low hides successful output");
        m.verbosity = "medium".into();
        let medium = strip_ansi(&frame_text(&m));
        assert!(medium.contains("out 4"), "medium shows preview");
        assert!(!medium.contains("out 5"), "medium caps preview at 4 lines");
        assert!(medium.contains("thought line 1"));
        m.verbosity = "high".into();
        let high = strip_ansi(&frame_text(&m));
        assert!(high.contains("out 8"), "high expands tool output");
        assert!(high.contains("thought line 6"), "high expands thoughts");
        assert!(high.contains("(6 lines)") || high.contains("6 lines"));
    }

    #[test]
    fn width_ignores_ansi() {
        assert_eq!(width_of("\x1b[38;2;1;2;3mabc\x1b[0m"), 3);
    }

    #[test]
    fn question_card_highlights_selected_option() {
        let mut m = Model::new(100, 30, "0.6.21", "");
        m.set_question(Some(
            json::parse(r#"{"id":"q1","question":"pick one","options":["one","two","three"]}"#)
                .unwrap(),
        ));
        m.question_index = 1;
        let rows = render_frame_parts(&m).rows;
        let first = rows.iter().find(|r| r.contains("1) one")).unwrap();
        let second = rows.iter().find(|r| r.contains("2) two")).unwrap();
        assert!(!first.contains(&m.theme.bg_select));
        assert!(second.contains(&m.theme.bg_select));
    }

    #[test]
    fn border_animation_repaints_only_composer_rows() {
        let mut m = Model::new(100, 30, "0.6.0", "");
        m.busy = true;
        m.session_id = "s1".into();
        m.items.push(crate::tui::model::Item {
            kind: "user".into(),
            role: "user".into(),
            content: "ship it".into(),
            ..Default::default()
        });
        m.items.push(crate::tui::model::Item {
            kind: "assistant".into(),
            role: "assistant".into(),
            content: "on it".into(),
            ..Default::default()
        });
        m.tick = 0;
        let first = render_frame_parts(&m);
        m.tick = 1;
        let second = render_frame_parts(&m);
        let top = first.meta.box_top - 1;
        let bottom = top + first.meta.box_rows;
        for i in 0..first.rows.len() {
            if i < top || i >= bottom {
                assert_eq!(first.rows[i], second.rows[i], "row {} changed", i + 1);
            }
        }
        assert!(first.rows[top..bottom] != second.rows[top..bottom]);
    }

    #[test]
    fn every_row_paints_the_page_background() {
        let page = "\x1b[48;2;18;16;18m";
        let line = write_line("   \x1b[38;2;1;2;3mhi\x1b[0m", 12, page);
        assert!(line.starts_with(page));
        assert!(line.contains(&format!("\x1b[0m{}", page)));
        let m = Model::new(100, 30, "0.6.0", "");
        let frame = frame_text(&m);
        for row in 1..=30 {
            let at = frame.find(&format!("\x1b[{};1H", row)).unwrap();
            let rest = &frame[at..];
            let after = rest.split_once('H').unwrap().1;
            assert!(
                after.starts_with(page),
                "row {} lacks page bg: {:?}",
                row,
                &after[..40.min(after.len())]
            );
        }
    }

    #[test]
    fn notices_align_with_the_composer_margin() {
        let mut m = Model::new(100, 30, "0.6.0", "");
        m.notice = Some("Press Ctrl+C again to quit".into());
        let (rows, _) = dock_lines(&m, 100, 8, &m.theme);
        assert!(rows[0].starts_with("        "));
        assert!(rows[0].contains("● Press Ctrl+C again to quit"));
    }

    #[test]
    fn pending_phase_shows_processing_before_first_token() {
        let mut m = Model::new(100, 30, "0.6.10", "");
        m.fill = 176_800;
        m.apply_event(&crate::json::obj(vec![
            ("type", crate::json::s("status")),
            ("state", crate::json::s("streaming")),
        ]));
        assert_eq!(composer_title(&m), "PROCESSING");
        let cue = strip_ansi(&pending_phase_cue(&m, &m.theme));
        assert!(cue.contains("Processing prompt"), "cue = {}", cue);
        assert!(cue.contains("176.8K tok"), "cue = {}", cue);

        m.apply_event(&crate::json::obj(vec![
            ("type", crate::json::s("delta")),
            ("text", crate::json::s("hi")),
        ]));
        assert_eq!(composer_title(&m), "WRITING");
        assert!(pending_phase_cue(&m, &m.theme).is_empty());

        m.apply_event(&crate::json::obj(vec![
            ("type", crate::json::s("status")),
            ("state", crate::json::s("loading")),
        ]));
        assert_eq!(composer_title(&m), "LOADING");
        let load = strip_ansi(&pending_phase_cue(&m, &m.theme));
        assert!(load.contains("Loading model"), "load = {}", load);
    }

    #[test]
    fn background_shells_append_a_count_to_the_composer_label() {
        let mut m = Model::new(100, 30, "0.6.21", "");
        m.items.push(Item {
            kind: "user".into(),
            role: "user".into(),
            content: "run it".into(),
            ..Default::default()
        });
        m.apply_event(&json::obj(vec![
            ("type", json::s("procs")),
            (
                "procs",
                Value::Arr(vec![
                    json::obj(vec![
                        ("id", json::s("p-1")),
                        ("command", json::s("sleep 10")),
                        ("status", json::s("running")),
                    ]),
                    json::obj(vec![
                        ("id", json::s("p-2")),
                        ("command", json::s("npm run dev")),
                        ("status", json::s("running")),
                    ]),
                ]),
            ),
        ]));
        assert_eq!(composer_title(&m), "STHARNESS · 2 SHELLS");
        m.apply_event(&json::obj(vec![
            ("type", json::s("procs")),
            (
                "procs",
                Value::Arr(vec![json::obj(vec![
                    ("id", json::s("p-1")),
                    ("command", json::s("sleep 10")),
                    ("status", json::s("running")),
                ])]),
            ),
        ]));
        assert_eq!(composer_title(&m), "STHARNESS · 1 SHELL");
        let frame = strip_ansi(&frame_text(&m));
        assert!(frame.contains("STHARNESS · 1 SHELL"), "{:?}", frame);
    }

    #[test]
    fn cursor_stays_on_the_input_row_after_text() {
        let mut m = Model::new(100, 34, "0.6.0", "");
        m.input = "hello".into();
        m.cursor = 5;
        let frame = frame_text(&m);
        let mut input_row = 0usize;
        let mut input_plain = String::new();
        for row in 1..=34 {
            let start = frame.find(&format!("\x1b[{};1H", row)).unwrap();
            let end = frame
                .find(&format!("\x1b[{};1H", row + 1))
                .unwrap_or(frame.len());
            let plain = strip_ansi(&frame[start..end]);
            if plain.contains("hello") {
                input_row = row;
                input_plain = plain.clone();
            }
        }
        assert!(input_row > 0);
        let pos = frame.rfind("\x1b[?25h").unwrap();
        let pre = &frame[..pos];
        let h = pre.rfind('H').unwrap();
        let start = pre[..h].rfind('[').unwrap();
        let coords = &pre[start + 1..h];
        let mut parts = coords.split(';');
        let row: usize = parts.next().unwrap().parse().unwrap();
        let col: usize = parts.next().unwrap().parse().unwrap();
        assert_eq!(row, input_row);
        let byte_idx = input_plain.find("hello").unwrap();
        let chars_before = input_plain[..byte_idx].chars().count();
        let expected_col = chars_before + 1 + "hello".len();
        assert_eq!(col, expected_col, "plain row {:?}", input_plain);
    }

    #[test]
    fn chat_frame_renders_entries() {
        let mut m = Model::new(100, 30, "0.6.0", "");
        m.session_id = "s1".into();
        m.items.push(crate::tui::model::Item {
            kind: "user".into(),
            role: "user".into(),
            content: "hi".into(),
            ..Default::default()
        });
        m.items.push(crate::tui::model::Item {
            kind: "status".into(),
            role: "system".into(),
            content: "No agent configured".into(),
            ..Default::default()
        });
        let frame = frame_text(&m);
        assert!(frame.contains("hi"));
        assert!(frame.contains("No agent configured"));
        assert!(frame.contains("ctrl+s"));
        assert!(frame.contains("ctrl+x"));
    }

    #[test]
    fn tool_card_and_thought_render_like_ronto() {
        let mut m = Model::new(100, 32, "0.6.0", "");
        m.session_id = "s1".into();
        m.items.push(crate::tui::model::Item {
            kind: "reasoning".into(),
            role: "assistant".into(),
            content: "First line\nSecond line\nThird line".into(),
            ..Default::default()
        });
        m.items.push(crate::tui::model::Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: r#"{"command":"ls -la"}"#.into(),
            output: "a.txt\nb.txt".into(),
            exit: Some(0),
            ..Default::default()
        });
        let frame = frame_text(&m);
        assert!(frame.contains("Thought"));
        assert!(frame.contains("3 lines"));
        assert!(frame.contains("ls -la"));
        assert!(frame.contains("a.txt"));
        assert!(frame.contains("exit code") || frame.contains("✓"));
    }

    #[test]
    fn wrap_text_handles_multibyte_text_by_chars() {
        let lines = wrap_text("éééé x", 5);
        assert_eq!(lines, vec!["éééé", "x"]);
        let long = format!("éééé {}", "x".repeat(120));
        let wrapped = wrap_text(&long, 5);
        assert_eq!(wrapped[0], "éééé");
        assert_eq!(
            wrapped
                .iter()
                .map(|l| l.chars().filter(|c| *c == 'x').count())
                .sum::<usize>(),
            120
        );
    }

    #[test]
    fn tool_status_badge_is_never_clipped() {
        let long = "Confirm render entry point and keep status visible".repeat(6);
        let args = json::write_compact(&json::obj(vec![
            ("command", json::s(&long)),
            ("description", json::s(&long)),
        ]));
        for width in [24usize, 40, 60, 100] {
            for (running, exit, output, want) in [
                (true, None, "", "[running]"),
                (false, Some(0), "ok", "[done]"),
                (false, Some(2), "bad", "[failed]"),
                (false, None, "not run: nope", "[not run]"),
            ] {
                let mut m = Model::new(width, 30, "0.6.7", "");
                m.session_id = "s1".into();
                m.items.push(Item {
                    kind: "tool".into(),
                    role: "tool".into(),
                    tool_name: "bash".into(),
                    args: args.clone(),
                    output: output.into(),
                    exit,
                    running,
                    ..Default::default()
                });
                let (lines, _) = transcript(&m, width, &m.theme);
                let hit = lines
                    .iter()
                    .map(|l| strip_ansi(l))
                    .find(|l| l.contains('$'))
                    .unwrap_or_default();
                assert!(
                    hit.trim_end().ends_with(want),
                    "width {} missing {} badge in {:?}",
                    width,
                    want,
                    hit
                );
            }
        }
    }

    #[test]
    fn user_card_renders_attachment_chips_and_composer_shows_pending_chips() {
        let mut m = Model::new(100, 32, "0.6.0", "");
        m.session_id = "s1".into();
        m.items.push(Item {
            kind: "user".into(),
            role: "user".into(),
            content: "check [Image 1]".into(),
            attachments: vec![
                AttachmentView {
                    path: "/tmp/space.png".into(),
                    kind: "image".into(),
                    refused: String::new(),
                },
                AttachmentView {
                    path: "/tmp/notes.txt".into(),
                    kind: "file".into(),
                    refused: String::new(),
                },
            ],
            ..Default::default()
        });
        let plain = strip_ansi(&frame_text(&m));
        for want in ["[Image 1]", "img", "space.png", "file", "notes.txt"] {
            assert!(plain.contains(want), "user card missing {}", want);
        }

        m.attachments.push(crate::tui::model::PendingAttachment {
            tag: "[Image 1]".into(),
            name: "space.png".into(),
            path: "/tmp/space.png".into(),
            is_image: true,
        });
        m.attachments.push(crate::tui::model::PendingAttachment {
            tag: "[File 2]".into(),
            name: "notes.txt".into(),
            path: "/tmp/notes.txt".into(),
            is_image: false,
        });
        m.input = "look [Image 1] [File 2]".into();
        m.cursor = m.input.chars().count();
        let frame = frame_text(&m);
        let plain = strip_ansi(&frame);
        assert!(plain.contains("img space.png"), "composer chip missing");
        assert!(plain.contains("file notes.txt"), "composer chip missing");
        assert!(
            frame.contains(&m.theme.bg_select),
            "attachment tags highlighted"
        );
        assert!(frame.contains(&m.theme.warn), "image tag uses warn color");
    }

    #[test]
    fn scroll_thumb_tracks_start_and_has_one_row_minimum() {
        assert_eq!(scroll_thumb(0, 10, 10), (0, 0));
        assert_eq!(scroll_thumb(0, 0, 50), (0, 0));
        assert_eq!(scroll_thumb(0, 10, 100), (0, 1));
        assert_eq!(scroll_thumb(45, 10, 100), (4, 5));
        assert_eq!(scroll_thumb(90, 10, 100), (9, 10));
        assert_eq!(scroll_thumb(5, 10, 30), (1, 4));
    }

    #[test]
    fn transcript_scrollbar_and_jump_badge_render_when_scrolled_up() {
        let mut m = Model::new(80, 24, "0.6.0", "");
        m.session_id = "s1".into();
        for i in 0..60 {
            m.items.push(Item {
                kind: "status".into(),
                role: "system".into(),
                content: format!("line {}", i),
                ..Default::default()
            });
        }
        let frame = frame_text(&m);
        assert!(frame.contains("┃"), "thumb drawn at bottom");
        assert!(frame.contains("│"), "track drawn");
        assert!(!frame.contains("lines · End"), "no jump badge at bottom");
        m.scroll = 7;
        let frame = frame_text(&m);
        assert!(frame.contains("┃"), "thumb drawn scrolled up");
        assert!(frame.contains("↓ 7 lines · End"), "jump badge on composer");
        let plain_rows: Vec<String> = (1..=24)
            .map(|r| {
                let start = frame.find(&format!("\x1b[{};1H", r)).unwrap();
                let end = frame
                    .find(&format!("\x1b[{};1H", r + 1))
                    .unwrap_or(frame.len());
                strip_ansi(&frame[start..end])
            })
            .collect();
        let has_thumb_at_right = plain_rows
            .iter()
            .any(|row| row.chars().count() == 80 && row.ends_with('┃'));
        let has_track_at_right = plain_rows
            .iter()
            .any(|row| row.chars().count() == 80 && row.ends_with('│'));
        assert!(has_thumb_at_right, "thumb rendered inline in column 80");
        assert!(has_track_at_right, "track rendered inline in column 80");
        assert!(
            !frame.contains(";80H"),
            "scrollbar must be rendered in one pass without second-pass cursor jumps"
        );
    }

    #[test]
    fn streaming_content_keeps_a_scrolled_up_view_anchored() {
        let mut m = Model::new(80, 24, "0.6.21", "");
        m.session_id = "s1".into();
        for i in 0..40 {
            m.items.push(Item {
                kind: "status".into(),
                role: "system".into(),
                content: format!("line {}", i),
                ..Default::default()
            });
        }
        let (_, _, meta1) = render_frame_meta(&m);
        m.total_rows = meta1.total_rows;
        m.view_rows = meta1.view_rows;
        m.scroll = 10;
        let (_, _, meta2) = render_frame_meta(&m);
        assert_eq!(meta2.scroll, 10);
        let max2 = meta2.total_rows.saturating_sub(meta2.view_rows);
        let top_before = m.transcript_plain_lines()[max2 - 10].clone();
        m.total_rows = meta2.total_rows;
        m.view_rows = meta2.view_rows;
        m.scroll = meta2.scroll;
        for i in 40..60 {
            m.items.push(Item {
                kind: "status".into(),
                role: "system".into(),
                content: format!("line {}", i),
                ..Default::default()
            });
        }
        let (_, _, meta3) = render_frame_meta(&m);
        assert!(
            meta3.scroll > meta2.scroll,
            "scroll distance grows as content appends"
        );
        let max3 = meta3.total_rows.saturating_sub(meta3.view_rows);
        let top_after = m.transcript_plain_lines()[max3 - meta3.scroll].clone();
        assert_eq!(top_after, top_before, "the same row stays at the top");
        // Reaching the bottom re-attaches the view so streaming follows again.
        m.total_rows = meta3.total_rows;
        m.view_rows = meta3.view_rows;
        m.scroll = 0;
        m.items.push(Item {
            kind: "status".into(),
            role: "system".into(),
            content: "tail".into(),
            ..Default::default()
        });
        let (_, _, meta4) = render_frame_meta(&m);
        assert_eq!(meta4.scroll, 0, "bottom stays stuck to the newest row");
    }

    #[test]
    fn duplicate_user_message_seq_is_deduplicated() {
        let mut m = Model::new(100, 30, "0.6.11", "");
        let ev = crate::json::obj(vec![
            ("type", crate::json::s("message")),
            ("kind", crate::json::s("user")),
            ("seq", crate::json::Value::Int(1)),
            ("content", crate::json::s("first prompt")),
        ]);
        m.apply_event(&ev);
        m.apply_event(&ev);
        let users: Vec<_> = m.items.iter().filter(|it| it.kind == "user").collect();
        assert_eq!(users.len(), 1, "replayed user message must not duplicate");
        assert_eq!(users[0].seq, 1);
    }

    #[test]
    fn transcript_cards_pad_content_on_both_axes() {
        let mut m = Model::new(100, 34, "0.6.9", "");
        m.session_id = "s1".into();
        m.verbosity = "medium".into();
        m.items.push(Item {
            kind: "user".into(),
            role: "user".into(),
            content: "ship it".into(),
            ..Default::default()
        });
        m.items.push(Item {
            kind: "reasoning".into(),
            role: "assistant".into(),
            content: "thinking".into(),
            ..Default::default()
        });
        m.items.push(Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: r#"{"command":"echo hi"}"#.into(),
            output: "hi".into(),
            exit: Some(0),
            ..Default::default()
        });
        m.items.push(Item {
            kind: "assistant".into(),
            role: "assistant".into(),
            content: "final".into(),
            ..Default::default()
        });
        let (lines, _) = transcript(&m, 100, &m.theme);
        let plains: Vec<String> = lines.iter().map(|l| strip_ansi(l)).collect();
        let user = plains.iter().position(|l| l.contains("ship it")).unwrap();
        assert!(lines[user - 1].contains(&m.theme.bg_user));
        assert!(lines[user + 1].contains(&m.theme.bg_user));
        assert!(!plains[user - 1].contains("ship it"));
        assert!(plains[user].contains("❯   ship it"), "{:?}", plains[user]);
        let thought = plains.iter().position(|l| l.contains("Thought")).unwrap();
        assert!(lines[thought - 1].contains(&m.theme.bg_think));
        assert!(lines[thought + 1].contains(&m.theme.bg_think));
        assert!(
            plains[thought].contains("┊   ▸ Thought"),
            "{:?}",
            plains[thought]
        );
        let tool = plains.iter().position(|l| l.contains("echo hi")).unwrap();
        assert!(lines[tool - 1].contains(&m.theme.bg_code));
        assert!(lines[tool + 1].contains(&m.theme.bg_code));
        assert!(plains[tool].contains("▌   ✓ $"), "{:?}", plains[tool]);
        let assistant = plains.iter().position(|l| l.contains("final")).unwrap();
        assert!(lines[assistant - 1].contains(&m.theme.bg_card));
        assert!(lines[assistant + 1].contains(&m.theme.bg_card));
        assert!(
            plains[assistant].contains("◆   ") && plains[assistant].contains("final"),
            "{:?}",
            plains[assistant]
        );
    }

    #[test]
    fn sessions_overlay_shows_only_the_conversation_title() {
        let mut m = Model::new(100, 30, "0.6.9", "");
        m.sessions.push(
            json::parse(
                r#"{"id":"s_deadbeef","title":"Fix modal backdrop","updated":"2026-12-22T00:00:00Z"}"#,
            )
            .unwrap(),
        );
        m.overlay = Overlay::Sessions { index: 0 };
        let plain = strip_ansi(&frame_text(&m));
        assert!(plain.contains("Fix modal backdrop"), "{:?}", plain);
        assert!(!plain.contains("s_deadbeef"), "session id hidden");
        assert!(!plain.contains("2026-12-22"), "timestamp hidden");
    }

    #[test]
    fn composer_keeps_natural_leading_between_input_and_status_chips() {
        let m = Model::new(100, 30, "0.6.9", "");
        let (rows, _, _, _) = composer_box(&m, 100, 30, &m.theme, BOX_LEFT, false);
        let plains: Vec<String> = rows.iter().map(|l| strip_ansi(l)).collect();
        let input = plains
            .iter()
            .position(|l| l.contains("Ask anything"))
            .unwrap();
        let meta = plains.iter().position(|l| l.contains("execute")).unwrap();
        assert_eq!(
            meta,
            input + 1,
            "one extra blank row looked too tall: {:?}",
            plains
        );
    }

    #[test]
    fn synchronized_updates_are_optional_for_tmux() {
        let mut m = Model::new(100, 30, "0.6.9", "");
        assert!(m.sync_updates);
        let on = frame_text(&m);
        assert!(on.contains("\x1b[?2026h"));
        assert!(on.contains("\x1b[?2026l"));
        m.sync_updates = false;
        let off = frame_text(&m);
        assert!(!off.contains("2026"), "no nested sync mode under tmux");
        assert!(off.contains("\x1b[?25h"));
    }

    #[test]
    fn wrap_text_count_and_preview_match_full_helpers() {
        let samples = [
            "",
            "short",
            "alpha beta gamma delta epsilon zeta eta theta",
            "éééé x y z\r\nsecond\tline with\ttabs",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbb",
            "   leading   and   multiple\n\nnewlines\t\there   ",
        ];
        for s in samples {
            for w in [1usize, 5, 12, 40] {
                assert_eq!(
                    wrap_text_count(s, w),
                    wrap_text(s, w).len(),
                    "mismatch for {:?} at width {}",
                    s,
                    w
                );
            }
            for cap in [0usize, 1, 2, 5, 12, 50] {
                assert_eq!(
                    preview_one_line(s, cap),
                    clip_plain(&one_line(s), cap),
                    "preview mismatch for {:?} at cap {}",
                    s,
                    cap
                );
            }
        }
    }

    #[test]
    fn transcript_cache_reuses_unchanged_items_and_matches_cold_render() {
        let mut m = Model::new(100, 32, "0.6.16", "");
        m.session_id = "s1".into();
        for i in 0..25 {
            m.items.push(Item {
                kind: "user".into(),
                role: "user".into(),
                content: format!("prompt {}", i),
                ..Default::default()
            });
            m.items.push(Item {
                kind: "reasoning".into(),
                role: "assistant".into(),
                content: format!("thinking step {} line1\nline2\nline3", i),
                ..Default::default()
            });
            m.items.push(Item {
                kind: "tool".into(),
                role: "tool".into(),
                tool_name: "read".into(),
                args: format!(r#"{{"path":"file_{}.rs"}}"#, i),
                output: "fn main() {}".into(),
                exit: Some(0),
                ..Default::default()
            });
            m.items.push(Item {
                kind: "assistant".into(),
                role: "assistant".into(),
                content: format!("Reply **{}**\n\n```rs\nlet x = {};\n```", i, i),
                ..Default::default()
            });
        }
        assert_eq!(m.items.len(), 100);

        let _ = render_frame_meta(&m);
        {
            let c = m.transcript_cache.borrow();
            assert_eq!(c.last_misses, 100);
            assert_eq!(c.last_hits, 0);
        }

        // Advancing tick while no tool is running must hit all 100 cached items.
        m.tick = m.tick.wrapping_add(1);
        let _ = render_frame_meta(&m);
        {
            let c = m.transcript_cache.borrow();
            assert_eq!(c.last_hits, 100);
            assert_eq!(c.last_misses, 0);
        }

        // Appending a streaming delta to the last item only re-renders that item.
        let last_idx = m.items.len() - 1;
        m.items[last_idx].content.push_str(" more tokens");
        m.touch_item(last_idx);
        let warm = render_frame_meta(&m);
        {
            let c = m.transcript_cache.borrow();
            assert_eq!(c.last_hits, 99);
            assert_eq!(c.last_misses, 1);
        }
        let mut cold_model = Model::new(100, 32, "0.6.16", "");
        cold_model.session_id = m.session_id.clone();
        cold_model.tick = m.tick;
        cold_model.items = m.items.clone();
        let cold = render_frame_meta(&cold_model);
        assert_eq!(warm.0, cold.0);
        assert_eq!(warm.1, cold.1);
        assert_eq!(warm.2.total_rows, cold.2.total_rows);

        // Running tool spinner invalidates only the running item on tick advance.
        m.items.push(Item {
            kind: "tool".into(),
            role: "tool".into(),
            tool_name: "bash".into(),
            args: r#"{"command":"cargo test"}"#.into(),
            running: true,
            ..Default::default()
        });
        let _ = render_frame_meta(&m);
        m.tick = m.tick.wrapping_add(1);
        let _ = render_frame_meta(&m);
        {
            let c = m.transcript_cache.borrow();
            assert_eq!(c.last_hits, 100);
            assert_eq!(c.last_misses, 1);
        }

        // Switching to low verbosity (Explore grouping) invalidates and matches cold render.
        m.verbosity = "low".into();
        let warm_low = render_frame_meta(&m);
        cold_model.verbosity = "low".into();
        cold_model.tick = m.tick;
        cold_model.items = m.items.clone();
        let cold_low = render_frame_meta(&cold_model);
        assert_eq!(warm_low.0, cold_low.0);
        assert_eq!(warm_low.1, cold_low.1);
        assert_eq!(warm_low.2.total_rows, cold_low.2.total_rows);
    }
}
