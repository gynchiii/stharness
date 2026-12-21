//! Markdown into terminal rows: wrapped prose, headings, lists, blockquotes,
//! fenced code blocks and inline emphasis. Half-written output stays literal.

use super::theme::{Theme, BOLD, BOLD_OFF, RESET};

const ITALIC: &str = "\x1b[3m";
const ITALIC_OFF: &str = "\x1b[23m";

fn strip(s: &str) -> String {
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

fn hard_wrap(s: &str, w: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let end = (i + w.max(1)).min(chars.len());
        out.push(chars[i..end].iter().collect());
        i = end;
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

fn wrap(s: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut out = Vec::new();
    for para in s.replace('\r', "").split('\n') {
        let mut rest = para.to_string();
        if rest.is_empty() {
            out.push(String::new());
            continue;
        }
        loop {
            if rest.chars().count() <= w {
                out.push(rest);
                break;
            }
            let chars: Vec<char> = rest.chars().collect();
            let cut = w.min(chars.len());
            let head: String = chars[..cut].iter().collect();
            if let Some(pos) = head.rfind(' ') {
                if pos > 0 {
                    // pos is a byte offset in the prefix of rest; slicing the
                    // char vector by it used to panic on accented text.
                    out.push(head[..pos].trim_end().to_string());
                    rest = rest[pos..].trim_start().to_string();
                    continue;
                }
            }
            out.push(head);
            rest = chars[cut..]
                .iter()
                .collect::<String>()
                .trim_start()
                .to_string();
        }
    }
    out
}

/// Render one markdown text into styled rows clipped to width.
pub fn render(text: &str, width: usize, th: &Theme) -> Vec<String> {
    let w = width.max(8);
    let normalized = text.replace("\r\n", "\n");
    let raw: Vec<&str> = normalized.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();
    for (i, line) in raw.iter().enumerate() {
        let trim = line.trim();
        if trim.starts_with("```") {
            if !in_code {
                in_code = true;
                code_lang = trim.trim_start_matches('`').trim().to_string();
                let tag = if code_lang.is_empty() {
                    "code".to_string()
                } else {
                    code_lang.clone()
                };
                let rule = w.saturating_sub(tag.chars().count() + 6).max(2);
                out.push(format!(
                    "  {}╭─ {}{}{} {}{}{}{}",
                    th.muted,
                    RESET,
                    th.accent,
                    tag,
                    RESET,
                    th.muted,
                    "─".repeat(rule),
                    RESET
                ));
            } else {
                in_code = false;
                code_lang.clear();
                out.push(format!(
                    "  {}╰{}{}",
                    th.muted,
                    "─".repeat(w.saturating_sub(3).max(2)),
                    RESET
                ));
            }
            continue;
        }
        if in_code {
            let expanded = expand_tabs(line);
            if expanded.chars().count() > w.saturating_sub(5) {
                for seg in hard_wrap(&expanded, w.saturating_sub(5)) {
                    out.push(format!("  {}│ {}{}{}", th.muted, RESET, th.text, seg) + RESET);
                }
            } else {
                out.push(format!(
                    "  {}│ {}{}{}{}",
                    th.muted, RESET, th.text, expanded, RESET
                ));
            }
            continue;
        }
        if trim.is_empty() {
            out.push(String::new());
            continue;
        }
        if is_table_row(trim) && i + 1 < raw.len() && is_table_sep(raw[i + 1].trim()) {
            // Keep table rows verbatim with muted separators.
            if is_table_sep(trim) {
                out.push(format!(
                    "  {}{}{}",
                    th.muted,
                    clip(trim, w.saturating_sub(4)),
                    RESET
                ));
            } else {
                out.push(format!(
                    "  {}{}{}",
                    th.text,
                    clip(trim, w.saturating_sub(4)),
                    RESET
                ));
            }
            continue;
        }
        if is_rule(trim) {
            out.push(format!(
                "  {}{}{}",
                th.muted,
                "─".repeat(w.saturating_sub(4).clamp(4, 48)),
                RESET
            ));
            continue;
        }
        if let Some((lvl, title)) = parse_heading(trim) {
            let col = if lvl >= 3 { &th.teal } else { &th.edge };
            for wl in wrap(title, w.saturating_sub(4)) {
                out.push(format!("  {}{}{}{}", BOLD, col, wl, RESET));
            }
            continue;
        }
        if trim.starts_with("> ") || trim == ">" {
            let body = trim.strip_prefix("> ").unwrap_or(">");
            for wl in wrap(body, w.saturating_sub(6)) {
                out.push(format!(
                    "  {}│ {}{}{}{}",
                    th.teal,
                    RESET,
                    th.subtle,
                    inline(&wl, th),
                    RESET
                ));
            }
            continue;
        }
        if let Some(body) = bullet_body(line) {
            let wrapped = wrap(body, w.saturating_sub(6));
            for (k, wl) in wrapped.iter().enumerate() {
                if k == 0 {
                    out.push(format!(
                        "  {}• {}{}{}",
                        th.accent,
                        RESET,
                        inline(wl, th),
                        RESET
                    ));
                } else {
                    out.push(format!("    {}{}", inline(wl, th), RESET));
                }
            }
            continue;
        }
        if let Some((num, body)) = numbered_body(line) {
            let prefix = format!("{}. ", num);
            let wrapped = wrap(body, w.saturating_sub(6 + prefix.chars().count()));
            for (k, wl) in wrapped.iter().enumerate() {
                if k == 0 {
                    out.push(format!(
                        "  {}{}{}{}{}",
                        th.accent,
                        prefix,
                        RESET,
                        inline(wl, th),
                        RESET
                    ));
                } else {
                    out.push(format!(
                        "    {}{}{}",
                        " ".repeat(prefix.chars().count()),
                        inline(wl, th),
                        RESET
                    ));
                }
            }
            continue;
        }
        for wl in wrap(trim, w.saturating_sub(4)) {
            out.push(format!("  {}{}", inline(&wl, th), RESET));
        }
    }
    if in_code {
        out.push(format!(
            "  {}╰{}{}",
            th.muted,
            "─".repeat(w.saturating_sub(3).max(2)),
            RESET
        ));
    }
    out
}

fn expand_tabs(s: &str) -> String {
    let mut out = String::new();
    let mut col = 0usize;
    for r in s.chars() {
        if r == '\t' {
            let n = 8 - col % 8;
            out.push_str(&" ".repeat(n));
            col += n;
        } else {
            out.push(r);
            col += 1;
        }
    }
    out
}

fn is_rule(s: &str) -> bool {
    if s.len() < 3 {
        return false;
    }
    let ch = s.chars().next().unwrap();
    if ch != '-' && ch != '*' && ch != '_' {
        return false;
    }
    s.chars().all(|c| c == ch || c == ' ')
}

fn is_table_row(s: &str) -> bool {
    s.contains('|') && (s.starts_with('|') || s.matches('|').count() >= 2)
}

fn is_table_sep(s: &str) -> bool {
    s.contains('-')
        && s.contains('|')
        && s.chars()
            .all(|c| c.is_ascii_punctuation() || c.is_whitespace())
}

fn parse_heading(s: &str) -> Option<(usize, &str)> {
    let hashes = s.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = s[hashes..].trim_start();
    if !rest.is_empty() || s.len() == hashes {
        Some((hashes, rest))
    } else {
        None
    }
}

fn bullet_body(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let indent = line.len() - t.len();
    if indent > 6 {
        return None;
    }
    for mark in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = t.strip_prefix(mark) {
            return Some(rest);
        }
    }
    None
}

fn numbered_body(line: &str) -> Option<(String, &str)> {
    let t = line.trim_start();
    let indent = line.len() - t.len();
    if indent > 6 {
        return None;
    }
    let mut digits = 0usize;
    for c in t.chars() {
        if c.is_ascii_digit() {
            digits += 1;
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    let rest = &t[digits..];
    let body = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some((t[..digits].to_string(), body))
}

fn inline(text: &str, th: &Theme) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = String::new();
    let mut i = 0usize;
    while i < n {
        if chars[i] == '`' {
            let mut j = i + 1;
            while j < n && chars[j] != '`' {
                j += 1;
            }
            if j > i + 1 && j < n {
                let code: String = chars[i + 1..j].iter().collect();
                out.push_str(&format!("{}{}{}{}", th.bg_code, th.vivid, code, RESET));
                i = j + 1;
                continue;
            }
        }
        if i + 1 < n && chars[i] == '*' && chars[i + 1] == '*' {
            let mut j = i + 2;
            let mut close = None;
            while j + 1 < n {
                if chars[j] == '*' && chars[j + 1] == '*' {
                    close = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(c) = close {
                let inner: String = chars[i + 2..c].iter().collect();
                out.push_str(&format!(
                    "{}{}{}{}{}{}",
                    BOLD,
                    th.text,
                    inline(&inner, th),
                    BOLD_OFF,
                    th.text,
                    RESET
                ));
                i = c + 2;
                continue;
            }
        }
        if chars[i] == '*' && (i == 0 || chars[i - 1] == ' ' || chars[i - 1] == '(') {
            let mut end = None;
            let mut j = i + 1;
            while j < n {
                if chars[j] == '*' && j > i + 1 {
                    end = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(c) = end {
                let inner: String = chars[i + 1..c].iter().collect();
                out.push_str(&format!(
                    "{}{}{}{}{}{}",
                    ITALIC, th.subtle, inner, ITALIC_OFF, th.text, RESET
                ));
                i = c + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Clip a plain string to width characters.
pub fn clip(s: &str, width: usize) -> String {
    if width < 1 {
        return String::new();
    }
    let plain = strip(s);
    let n = plain.chars().count();
    if n <= width {
        return plain;
    }
    let mut cut: String = plain.chars().take(width.saturating_sub(1)).collect();
    if width > 1 {
        cut.push('…');
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::theme::builtin_themes;

    #[test]
    fn wrap_handles_multibyte_text_by_chars() {
        assert_eq!(wrap("ééééééé x", 8), vec!["ééééééé", "x"]);
    }

    #[test]
    fn renders_code_and_headings() {
        let th = builtin_themes()[0].clone();
        let rows = render("## Title\n\n```rust\nfn x() {}\n```\n- item", 40, &th);
        assert!(rows.iter().any(|r| r.contains("Title")));
        assert!(rows.iter().any(|r| r.contains("fn x() {}")));
        assert!(rows.iter().any(|r| r.contains("•")));
        assert!(rows.iter().any(|r| r.contains("rust")));
    }
}
