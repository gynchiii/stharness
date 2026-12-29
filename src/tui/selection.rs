//! Input and transcript text selection helpers ported from ronto's chatsel.go
//! and run.go, plus the host clipboard writer.

use crate::tui::theme::{Theme, RESET};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatSel {
    pub start_row: usize,
    pub start_col: usize,
    pub end_row: usize,
    pub end_col: usize,
}

pub fn normalize_chat_sel(r1: i64, c1: usize, r2: i64, c2: usize) -> Option<ChatSel> {
    if r1 < 0 || r2 < 0 {
        return None;
    }
    let (mut sr, mut sc, mut er, mut ec) = (r1 as usize, c1, r2 as usize, c2);
    if sr > er || (sr == er && sc > ec) {
        std::mem::swap(&mut sr, &mut er);
        std::mem::swap(&mut sc, &mut ec);
    }
    if sr == er && sc == ec {
        return None;
    }
    Some(ChatSel {
        start_row: sr,
        start_col: sc,
        end_row: er,
        end_col: ec,
    })
}

impl ChatSel {
    /// Half-open visible column slice [lo, hi) selected on transcript row r.
    pub fn row_cols(&self, r: usize, line_w: usize) -> Option<(usize, usize)> {
        if r < self.start_row || r > self.end_row || line_w == 0 {
            return None;
        }
        let mut lo = 0usize;
        let mut hi = line_w;
        if r == self.start_row {
            lo = self.start_col.min(line_w);
        }
        if r == self.end_row {
            hi = self.end_col.min(line_w);
        }
        if lo >= hi {
            None
        } else {
            Some((lo, hi))
        }
    }
}

/// Wraps visible columns [lo, hi) of an ANSI-styled line in reverse video while
/// preserving existing escapes outside the range.
pub fn highlight_ansi_range(s: &str, lo: usize, hi: usize, th: &Theme) -> String {
    if lo >= hi {
        return s.to_string();
    }
    let mut b = String::with_capacity(s.len() + 24);
    let mut vis = 0usize;
    let mut in_esc = false;
    let mut in_sel = false;
    let mut last_esc = String::new();
    let mut cur_esc = String::new();

    for r in s.chars() {
        if in_esc {
            cur_esc.push(r);
            if r.is_ascii_alphabetic() {
                in_esc = false;
                let seq = std::mem::take(&mut cur_esc);
                if seq == RESET {
                    last_esc.clear();
                } else {
                    last_esc.push_str(&seq);
                }
                if !in_sel {
                    b.push_str(&seq);
                }
            }
            continue;
        }
        if r == '\x1b' {
            in_esc = true;
            cur_esc.clear();
            cur_esc.push(r);
            continue;
        }
        if !in_sel && vis == lo {
            b.push_str("\x1b[7m");
            b.push_str(&th.edge);
            in_sel = true;
        }
        if in_sel && vis == hi {
            b.push_str("\x1b[27m");
            b.push_str(RESET);
            b.push_str(&last_esc);
            in_sel = false;
        }
        b.push(r);
        vis += 1;
    }
    if in_sel {
        b.push_str("\x1b[27m");
        b.push_str(RESET);
        b.push_str(&last_esc);
    }
    b
}

pub fn strip_left_gutter(s: &str) -> String {
    let trimmed = s.trim_start_matches(' ');
    if trimmed.starts_with('╰') {
        return String::new();
    }
    if let Some(rest) = trimmed.strip_prefix("╭─ ") {
        return rest.to_string();
    }
    // Card rows carry one decorative rail glyph after the left margin and a
    // three-space lead before the text; stripping it keeps pasted prose clean.
    for rail in ["┃", "│", "▏", "▌", "◆", "❯", "┊", "▎"] {
        if let Some(rest) = trimmed.strip_prefix(rail) {
            let rest = rest
                .strip_prefix("   ")
                .unwrap_or_else(|| rest.trim_start_matches(' '));
            for inner in ["  │ ", " │ ", "│ "] {
                if let Some(after) = rest.strip_prefix(inner) {
                    return after.to_string();
                }
            }
            return rest.to_string();
        }
    }
    if let Some(rest) = s.strip_prefix("    ") {
        return rest.to_string();
    }
    if let Some(rest) = s.strip_prefix("  ") {
        return rest.to_string();
    }
    s.to_string()
}

/// Builds clean copyable text from stripped transcript lines over sel,
/// stripping UI padding and box-chrome margins.
pub fn extract_chat_selection(plain_lines: &[String], sel: Option<ChatSel>) -> String {
    let Some(sel) = sel else {
        return String::new();
    };
    if plain_lines.is_empty() {
        return String::new();
    }
    let start = sel.start_row.min(plain_lines.len() - 1);
    let end = sel.end_row.min(plain_lines.len() - 1);
    if start > end {
        return String::new();
    }
    let mut out: Vec<String> = Vec::new();
    for r in start..=end {
        let runes: Vec<char> = plain_lines[r].chars().collect();
        let Some((lo, hi)) = sel.row_cols(r, runes.len()) else {
            if r > start && r < end {
                out.push(String::new());
            }
            continue;
        };
        let mut seg: String = runes[lo..hi].iter().collect();
        seg = seg.trim_end_matches(' ').to_string();
        if lo <= 5 {
            seg = strip_left_gutter(&seg);
        }
        out.push(seg);
    }
    while out.len() > 1 && out[0].trim().is_empty() {
        out.remove(0);
    }
    while out.len() > 1 && out.last().map(|x| x.trim().is_empty()).unwrap_or(false) {
        out.pop();
    }
    out.join("\n")
}

pub fn trim_content_bounds(line: &str) -> (usize, usize) {
    let runes: Vec<char> = line.chars().collect();
    let mut lo = 0usize;
    while lo < runes.len() && matches!(runes[lo], ' ' | '┃' | '│') {
        lo += 1;
    }
    let mut hi = runes.len();
    while hi > lo && runes[hi - 1] == ' ' {
        hi -= 1;
    }
    (lo, hi)
}

pub fn word_bounds_at(chars: &[char], pos: usize) -> (usize, usize) {
    if chars.is_empty() {
        return (0, 0);
    }
    let pos = pos.min(chars.len());
    let space = |c: char| c.is_whitespace();
    let mut lo = pos;
    if lo == chars.len() && lo > 0 {
        lo -= 1;
    }
    if space(chars[lo]) {
        while lo > 0 && space(chars[lo - 1]) {
            lo -= 1;
        }
        while lo < pos && space(chars[lo]) {
            lo += 1;
        }
    } else {
        while lo > 0 && !space(chars[lo - 1]) {
            lo -= 1;
        }
    }
    let mut hi = pos;
    if hi < chars.len() && !space(chars[hi]) {
        while hi < chars.len() && !space(chars[hi]) {
            hi += 1;
        }
    } else {
        while hi < chars.len() && space(chars[hi]) {
            hi += 1;
        }
    }
    if lo > hi {
        (hi, lo)
    } else {
        (lo, hi)
    }
}

/// Styles the runes of one composed visual line that fall inside the input
/// selection span [lo, hi), with rune offsets relative to input.
pub fn style_input_selection(
    text: &str,
    line_start: usize,
    lo: usize,
    hi: usize,
    th: &Theme,
) -> String {
    if lo >= hi {
        return format!("{}{}{}", th.text, text, RESET);
    }
    let mut out = String::new();
    out.push_str(&th.text);
    let mut in_sel = false;
    for (i, ch) in text.chars().enumerate() {
        let at = line_start + i;
        let want = at >= lo && at < hi;
        if want && !in_sel {
            // Recolor only the selected letters; no reverse-video pink bar.
            out.push_str(&th.edge);
            in_sel = true;
        } else if !want && in_sel {
            out.push_str(RESET);
            out.push_str(&th.text);
            in_sel = false;
        }
        out.push(ch);
    }
    out.push_str(RESET);
    out
}

/// Copies plain text to the host clipboard using the built-in OS tool.
pub fn write_clipboard_text(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    use std::io::Write;
    use std::process::{Command, Stdio};
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else if cfg!(target_os = "windows") {
        &[("clip", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    };
    for (bin, args) in candidates {
        let Ok(mut child) = Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            if stdin.write_all(text.as_bytes()).is_err() {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            }
        }
        if child.wait().map(|s| s.success()).unwrap_or(false) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::theme;

    #[test]
    fn chat_selection_normalizes_and_highlights() {
        let sel = normalize_chat_sel(2, 9, 1, 3).unwrap();
        assert_eq!((sel.start_row, sel.start_col), (1, 3));
        assert_eq!((sel.end_row, sel.end_col), (2, 9));
        let plain = vec![
            "first".to_string(),
            "hello world".to_string(),
            "third line".to_string(),
        ];
        let got = extract_chat_selection(&plain, Some(sel));
        assert!(got.contains("world"));
        assert!(got.contains("third"));
        let th = theme::builtin_themes().remove(0);
        let styled = highlight_ansi_range("hello world", 6, 11, &th);
        assert!(styled.contains("\x1b[7m"));
        assert!(styled.contains("world"));
    }

    #[test]
    fn chat_selection_strips_card_gutters() {
        let plain = vec!["   ┃ hello".to_string(), "   ┃ world".to_string()];
        let sel = normalize_chat_sel(0, 0, 1, 11);
        let txt = extract_chat_selection(&plain, sel);
        assert_eq!(txt, "hello\nworld");
    }

    #[test]
    fn chat_selection_strips_modern_rails_and_inner_gutter() {
        let plain = vec![
            "  ▏   first line".to_string(),
            "  ❯   second line".to_string(),
            "  ▌     │ output line".to_string(),
        ];
        let sel = normalize_chat_sel(0, 0, 2, 30);
        let txt = extract_chat_selection(&plain, sel);
        assert_eq!(txt, "first line\nsecond line\noutput line");
    }

    #[test]
    fn input_selection_styles_only_the_selected_span() {
        let th = theme::builtin_themes().remove(0);
        let styled = style_input_selection("abcdef", 0, 1, 4, &th);
        assert!(!styled.contains("\x1b[7m"), "no reverse-video pink bar");
        assert!(styled.contains("bcd"));
        let start = styled.find(&th.edge).expect("selected span uses edge fg");
        let span = &styled[start..];
        assert!(span.starts_with(&format!("{}bcd", th.edge)));
        assert!(!span[..span.find(RESET).unwrap()].contains("\x1b[48;"));
    }

    #[test]
    fn word_bounds_pick_a_whole_word() {
        let chars: Vec<char> = "hello world".chars().collect();
        assert_eq!(word_bounds_at(&chars, 8), (6, 11));
        assert_eq!(word_bounds_at(&chars, 2), (0, 5));
    }
}
