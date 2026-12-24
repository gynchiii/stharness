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
    for para in s.split('\n') {
        let cleaned;
        let mut rest = if para.contains('\r') {
            cleaned = para.replace('\r', "");
            cleaned.as_str()
        } else {
            para
        };
        if rest.is_empty() {
            out.push(String::new());
            continue;
        }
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

/// Render one markdown text into styled rows clipped to width.
pub fn render(text: &str, width: usize, th: &Theme) -> Vec<String> {
    let w = width.max(8);
    let normalized = text.replace("\r\n", "\n");
    let raw: Vec<&str> = normalized.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();
    let mut i = 0usize;
    while i < raw.len() {
        let line = raw[i];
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
            i += 1;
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
            i += 1;
            continue;
        }
        if trim.is_empty() {
            out.push(String::new());
            i += 1;
            continue;
        }
        if i + 1 < raw.len() && is_table_row(trim) && is_table_sep(raw[i + 1].trim()) {
            let mut end = i + 2;
            while end < raw.len() && is_table_row(raw[end].trim()) {
                end += 1;
            }
            out.extend(render_table(&raw[i..end], w.saturating_sub(4), th));
            i = end;
            continue;
        }
        if is_diagram_line(line) {
            let expanded = expand_tabs(line);
            let shown = if expanded.chars().count() > w.saturating_sub(4) {
                clip(&expanded, w.saturating_sub(4))
            } else {
                expanded
            };
            out.push(format!("  {}{}{}", th.text, shown, RESET));
            i += 1;
            continue;
        }
        if is_rule(trim) {
            out.push(format!(
                "  {}{}{}",
                th.muted,
                "─".repeat(w.saturating_sub(4).clamp(4, 48)),
                RESET
            ));
            i += 1;
            continue;
        }
        if let Some((lvl, title)) = parse_heading(trim) {
            let col = if lvl >= 3 { &th.teal } else { &th.edge };
            for wl in wrap(title, w.saturating_sub(4)) {
                out.push(format!("  {}{}{}{}", BOLD, col, wl, RESET));
            }
            i += 1;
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
            i += 1;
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
            i += 1;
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
            i += 1;
            continue;
        }
        for wl in wrap(trim, w.saturating_sub(4)) {
            out.push(format!("  {}{}", inline(&wl, th), RESET));
        }
        i += 1;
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

fn split_table_cells(line: &str) -> Vec<String> {
    let mut s = line.trim();
    if let Some(rest) = s.strip_prefix('|') {
        s = rest;
    }
    if let Some(rest) = s.strip_suffix('|') {
        s = rest;
    }
    s.split('|').map(|p| p.trim().to_string()).collect()
}

fn is_table_sep(s: &str) -> bool {
    if !s.contains('-') || !s.contains('|') {
        return false;
    }
    let cells = split_table_cells(s);
    if cells.is_empty() {
        return false;
    }
    for c in cells {
        let t = c.trim();
        if t.is_empty() {
            return false;
        }
        let mut dashes = 0usize;
        for ch in t.chars() {
            match ch {
                '-' => dashes += 1,
                ':' => {}
                _ => return false,
            }
        }
        if dashes == 0 {
            return false;
        }
    }
    true
}

fn is_diagram_line(s: &str) -> bool {
    if s.chars().any(|r| ('\u{2500}'..='\u{257F}').contains(&r)) {
        return true;
    }
    let t = s.trim();
    t.starts_with("+---") || t.starts_with("+===")
}

/// Format a GFM markdown table into aligned Unicode box-drawing rows with
/// per-cell wrapping and inline emphasis support.
fn render_table(rows: &[&str], max_w: usize, th: &Theme) -> Vec<String> {
    if rows.len() < 2 {
        return Vec::new();
    }
    let max_w = max_w.max(16);
    let header = split_table_cells(rows[0]);
    let seps = split_table_cells(rows[1]);
    let mut cols = header.len().max(seps.len());
    let mut body: Vec<Vec<String>> = Vec::with_capacity(rows.len().saturating_sub(2));
    for r in &rows[2..] {
        let cells = split_table_cells(r);
        cols = cols.max(cells.len());
        body.push(cells);
    }
    if cols == 0 {
        return Vec::new();
    }

    let mut aligns = vec!['l'; cols];
    for (c, slot) in aligns.iter_mut().enumerate() {
        if let Some(raw) = seps.get(c) {
            let t = raw.trim();
            let left = t.starts_with(':');
            let right = t.ends_with(':');
            *slot = if left && right {
                'c'
            } else if right {
                'r'
            } else {
                'l'
            };
        }
    }

    let mut col_w = vec![3usize; cols];
    let measure = |cells: &[String], widths: &mut [usize]| {
        for (c, cell) in cells.iter().enumerate().take(cols) {
            let vis = strip(&inline(cell, th)).chars().count();
            if vis > widths[c] {
                widths[c] = vis;
            }
        }
    };
    measure(&header, &mut col_w);
    for r in &body {
        measure(r, &mut col_w);
    }

    let chrome = cols * 3 + 1;
    let avail = max_w.saturating_sub(chrome).max(cols * 3);
    while col_w.iter().sum::<usize>() > avail {
        let mut widest = 0usize;
        for c in 1..cols {
            if col_w[c] > col_w[widest] {
                widest = c;
            }
        }
        if col_w[widest] <= 4 {
            break;
        }
        col_w[widest] -= 1;
    }

    let border_line = |l: &str, mid: &str, r: &str| -> String {
        let mut b = format!("  {}{}", th.muted, l);
        for (c, cw) in col_w.iter().enumerate() {
            b.push_str(&"─".repeat(cw + 2));
            if c + 1 < cols {
                b.push_str(mid);
            }
        }
        b.push_str(r);
        b.push_str(RESET);
        b
    };

    let format_cell = |plain: &str, cw: usize, align: char, is_head: bool| -> String {
        let mut styled = if is_head {
            format!("{}{}{}{}", BOLD, th.edge, strip(&inline(plain, th)), RESET)
        } else {
            inline(plain, th)
        };
        let mut vis = strip(&styled).chars().count();
        if vis > cw {
            let clipped = clip(&styled, cw);
            styled = if is_head {
                format!("{}{}{}{}", BOLD, th.edge, clipped, RESET)
            } else {
                format!("{}{}{}", th.text, clipped, RESET)
            };
            vis = cw;
        }
        let pad = cw.saturating_sub(vis);
        match align {
            'r' => format!("{}{}", " ".repeat(pad), styled),
            'c' => {
                let lp = pad / 2;
                format!("{}{}{}", " ".repeat(lp), styled, " ".repeat(pad - lp))
            }
            _ => format!("{}{}", styled, " ".repeat(pad)),
        }
    };

    let emit_row = |cells: &[String], is_head: bool| -> Vec<String> {
        let mut wrapped: Vec<Vec<String>> = Vec::with_capacity(cols);
        let mut max_lines = 1usize;
        for c in 0..cols {
            let txt = cells.get(c).map(|s| s.as_str()).unwrap_or("");
            let plain_vis = strip(&inline(txt, th));
            let cell_lines = if plain_vis.chars().count() <= col_w[c] {
                vec![txt.to_string()]
            } else {
                wrap(&plain_vis, col_w[c])
            };
            max_lines = max_lines.max(cell_lines.len().max(1));
            wrapped.push(cell_lines);
        }
        let mut res = Vec::with_capacity(max_lines);
        for li in 0..max_lines {
            let mut b = format!("  {}│{}", th.muted, RESET);
            for c in 0..cols {
                let seg = wrapped[c].get(li).map(|s| s.as_str()).unwrap_or("");
                b.push_str(&format!(
                    " {} {}│{}",
                    format_cell(seg, col_w[c], aligns[c], is_head),
                    th.muted,
                    RESET
                ));
            }
            res.push(b);
        }
        res
    };

    let mut out = Vec::new();
    out.push(border_line("╭", "┬", "╮"));
    out.extend(emit_row(&header, true));
    out.push(border_line("├", "┼", "┤"));
    for r in &body {
        out.extend(emit_row(r, false));
    }
    out.push(border_line("╰", "┴", "╯"));
    out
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

    #[test]
    fn renders_gfm_tables_with_aligned_box_borders() {
        let th = builtin_themes()[0].clone();
        let md = "| Metric | Ronto | Stharness |\n|---|---:|---:|\n| Wall | 182.1 s | **167.0 s** |\n| RAM | 45.2 MB | 9.1 MB |";
        let rows = render(md, 60, &th);
        let plain: Vec<String> = rows.iter().map(|r| strip(r)).collect();
        assert!(plain[0].contains('╭') && plain[0].contains('┬') && plain[0].contains('╮'));
        assert!(plain
            .iter()
            .any(|r| r.contains("Metric") && r.contains("Ronto") && r.contains("Stharness")));
        assert!(plain
            .iter()
            .any(|r| r.contains('├') && r.contains('┼') && r.contains('┤')));
        assert!(plain
            .iter()
            .any(|r| r.contains("167.0 s") && !r.contains("**")));
        assert!(plain.last().unwrap().contains('╰') && plain.last().unwrap().contains('╯'));
        // All box rows share the exact same visible width.
        let w0 = plain[0].chars().count();
        for r in &plain {
            assert_eq!(r.chars().count(), w0, "misaligned row: {:?}", r);
        }
    }
}
