//! Reads git diff output into files with every hunk whole.

use super::status::{File, Hunk};
use crate::diff as linediff;

/// Reads the output of git diff into files with every hunk whole. Combined
/// diffs, which git prints for a path in conflict, are skipped: the path is
/// listed from the status instead.
pub fn parse_diff(out: &str) -> Vec<File> {
    let mut files: Vec<File> = Vec::new();
    let mut cur: Option<File> = None;
    let mut hunk: Option<Hunk> = None;
    let mut head = String::new();
    let mut raw = String::new();
    let mut skip = false;

    fn end_hunk(cur: &mut Option<File>, hunk: &mut Option<Hunk>, raw: &mut String) {
        if let (Some(c), Some(mut h)) = (cur.as_mut(), hunk.take()) {
            h.raw = raw.clone();
            c.hunks.push(h);
        }
        *hunk = None;
        raw.clear();
    }
    fn end_file(
        cur: &mut Option<File>,
        files: &mut Vec<File>,
        hunk: &mut Option<Hunk>,
        raw: &mut String,
        head: &mut String,
    ) {
        end_hunk(cur, hunk, raw);
        if let Some(mut c) = cur.take() {
            c.head = std::mem::take(head);
            files.push(c);
        }
    }

    let body = out.strip_suffix('\n').unwrap_or(out);
    for line in body.split('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            end_file(&mut cur, &mut files, &mut hunk, &mut raw, &mut head);
            skip = false;
            cur = Some(File {
                path: git_path(rest),
                ..Default::default()
            });
            head.push_str(line);
            head.push('\n');
            continue;
        }
        if line.starts_with("diff --cc ") || line.starts_with("diff --combined ") {
            end_file(&mut cur, &mut files, &mut hunk, &mut raw, &mut head);
            skip = true;
            continue;
        }
        if skip || cur.is_none() {
            continue;
        }
        if hunk.is_none() && !line.starts_with("@@ ") {
            if let Some(p) = line.strip_prefix("+++ ") {
                if p != "/dev/null" {
                    if let Some(c) = cur.as_mut() {
                        c.path = strip(&unquote(p));
                    }
                }
            } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
                if let Some(c) = cur.as_mut() {
                    c.binary = true;
                }
            }
            head.push_str(line);
            head.push('\n');
            continue;
        }
        if line.starts_with("@@ ") {
            end_hunk(&mut cur, &mut hunk, &mut raw);
            if let Some(h) = parse_hunk_header(line) {
                hunk = Some(h);
                raw.push_str(line);
                raw.push('\n');
            }
            continue;
        }
        raw.push_str(line);
        raw.push('\n');
        if line.is_empty() {
            if let Some(h) = hunk.as_mut() {
                h.lines.push(linediff::Line {
                    kind: linediff::Kind::Context,
                    text: String::new(),
                });
            }
            continue;
        }
        let ch = line.as_bytes()[0];
        if let (Some(h), Some(c)) = (hunk.as_mut(), cur.as_mut()) {
            match ch {
                b'+' => {
                    h.lines.push(linediff::Line {
                        kind: linediff::Kind::Added,
                        text: line[1..].to_string(),
                    });
                    c.added += 1;
                }
                b'-' => {
                    h.lines.push(linediff::Line {
                        kind: linediff::Kind::Removed,
                        text: line[1..].to_string(),
                    });
                    c.removed += 1;
                }
                b' ' => {
                    h.lines.push(linediff::Line {
                        kind: linediff::Kind::Context,
                        text: line[1..].to_string(),
                    });
                }
                _ => {}
            }
        }
    }
    end_file(&mut cur, &mut files, &mut hunk, &mut raw, &mut head);
    files
}

/// Reads "@@ -a,b +c,d @@ section". A count left out is one.
pub fn parse_hunk_header(line: &str) -> Option<Hunk> {
    let rest = line.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let ranges: Vec<&str> = rest[..end].split_whitespace().collect();
    if ranges.len() != 2 || !ranges[0].starts_with('-') || !ranges[1].starts_with('+') {
        return None;
    }
    let (old_start, old_lines) = parse_range(&ranges[0][1..])?;
    let (new_start, new_lines) = parse_range(&ranges[1][1..])?;
    Some(Hunk {
        old_start,
        old_lines,
        new_start,
        new_lines,
        section: rest[end + 3..].trim().to_string(),
        lines: Vec::new(),
        raw: String::new(),
    })
}

fn parse_range(s: &str) -> Option<(i64, i64)> {
    match s.split_once(',') {
        Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
        None => Some((s.parse().ok()?, 1)),
    }
}

/// Takes the path out of "a/x b/x". Renames are off, so both halves name the
/// same path and the line splits in the middle.
pub fn git_path(s: &str) -> String {
    if s.starts_with('"') {
        if let Some(i) = s.find("\" ") {
            if i > 0 {
                return strip(&unquote(&s[..i + 1]));
            }
        }
    }
    let n = s.len();
    if n >= 5 && (n - 5) % 2 == 0 {
        let half = (n - 5) / 2;
        if s.starts_with("a/") && s[2 + half..].starts_with(" b/") {
            return s[2..2 + half].to_string();
        }
    }
    strip(s)
}

/// Reads a path git wrote in C-style quotes because it holds a character a
/// line cannot.
pub fn unquote(s: &str) -> String {
    if s.len() < 2 || !s.starts_with('"') {
        return s.to_string();
    }
    let inner = &s[1..s.len() - 1];
    let bytes = inner.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'n' => {
                out.push(b'\n');
                i += 1;
            }
            b't' => {
                out.push(b'\t');
                i += 1;
            }
            b'r' => {
                out.push(b'\r');
                i += 1;
            }
            b'a' => {
                out.push(7);
                i += 1;
            }
            b'b' => {
                out.push(8);
                i += 1;
            }
            b'f' => {
                out.push(12);
                i += 1;
            }
            b'v' => {
                out.push(11);
                i += 1;
            }
            b'\\' => {
                out.push(b'\\');
                i += 1;
            }
            b'"' => {
                out.push(b'"');
                i += 1;
            }
            b'x' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(0));
                i += 3;
            }
            b'0'..=b'7' => {
                let mut v = 0u8;
                let mut n = 0;
                while n < 3 && i < bytes.len() && (b'0'..=b'7').contains(&bytes[i]) {
                    v = v.wrapping_mul(8).wrapping_add(bytes[i] - b'0');
                    i += 1;
                    n += 1;
                }
                out.push(v);
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn strip(p: &str) -> String {
    if p.starts_with("a/") || p.starts_with("b/") {
        p[2..].to_string()
    } else {
        p.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_file_with_two_hunks() {
        let diff = "diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n line a\n-line b\n+TWO\n@@ -18,3 +18,3 @@\n line r\n-line s\n+NINETEEN\n";
        let files = parse_diff(diff);
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(f.path, "a.txt");
        assert_eq!(f.added, 2);
        assert_eq!(f.removed, 2);
        assert_eq!(f.hunks.len(), 2);
        assert_eq!(f.hunks[0].old_start, 1);
        assert_eq!(f.hunks[1].new_start, 18);
        assert!(f.head.contains("diff --git a/a.txt b/a.txt"));
        assert!(f.hunks[0].raw.starts_with("@@ -1,3 +1,3 @@"));
    }

    #[test]
    fn unquotes_paths() {
        assert_eq!(unquote("\"a\\tb\""), "a\tb");
        assert_eq!(git_path("a/x b/x"), "x");
    }
}
