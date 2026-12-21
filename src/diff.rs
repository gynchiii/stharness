//! Line diffs for the change panel. Edits come from a small Myers search and
//! the shaping is the same as ronto's: unified hunks with three context lines,
//! a section heading, a cap on the lines carried and honest counts for what the
//! cap left off.

use crate::json::{obj, s, Value};

const CONTEXT_LINES: usize = 3;
const SECTION_WIDTH: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
}

impl Kind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Context => "context",
            Kind::Added => "added",
            Kind::Removed => "removed",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub kind: Kind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hunk {
    pub old_start: usize,
    pub new_start: usize,
    pub section: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Result {
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub removed: usize,
    pub omitted: usize,
    pub identical: bool,
}

impl Result {
    pub fn to_json(&self) -> Value {
        obj(vec![
            (
                "hunks",
                Value::Arr(
                    self.hunks
                        .iter()
                        .map(|h| {
                            let mut fields = vec![
                                ("old_start", Value::Int(h.old_start as i64)),
                                ("new_start", Value::Int(h.new_start as i64)),
                            ];
                            if !h.section.is_empty() {
                                fields.push(("section", s(&h.section)));
                            }
                            fields.push((
                                "lines",
                                Value::Arr(
                                    h.lines
                                        .iter()
                                        .map(|l| {
                                            obj(vec![
                                                ("kind", s(l.kind.as_str())),
                                                ("text", s(&l.text)),
                                            ])
                                        })
                                        .collect(),
                                ),
                            ));
                            obj(fields)
                        })
                        .collect(),
                ),
            ),
            ("added", Value::Int(self.added as i64)),
            ("removed", Value::Int(self.removed as i64)),
            ("omitted", Value::Int(self.omitted as i64)),
            ("identical", Value::Bool(self.identical)),
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Equal,
    Insert,
    Delete,
}

/// Compare two versions of a file. A max_lines of zero or less carries no cap.
pub fn compute(old: &str, new: &str, max_lines: usize) -> Result {
    if old == new {
        return Result {
            hunks: Vec::new(),
            added: 0,
            removed: 0,
            omitted: 0,
            identical: true,
        };
    }
    let a = split_lines(old);
    let b = split_lines(new);
    let ops = myers(&a, &b);
    let raw = hunks(&ops, &a, &b);
    let mut out = Result {
        hunks: Vec::new(),
        added: 0,
        removed: 0,
        omitted: 0,
        identical: false,
    };
    for (_, _, lines) in &raw {
        for line in lines {
            match line.kind {
                Kind::Added => out.added += 1,
                Kind::Removed => out.removed += 1,
                Kind::Context => {}
            }
        }
    }
    let mut emitted = 0usize;
    for (old_start, new_start, lines) in raw {
        let mut hunk = Hunk {
            old_start,
            new_start,
            section: section(&a, old_start),
            lines: Vec::new(),
        };
        for line in lines {
            if max_lines > 0 && emitted >= max_lines {
                out.omitted += 1;
                continue;
            }
            hunk.lines.push(line);
            emitted += 1;
        }
        if !hunk.lines.is_empty() {
            out.hunks.push(hunk);
        }
    }
    out
}

fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') || text.is_empty() {
        lines.pop();
    }
    lines
}

fn myers(a: &[&str], b: &[&str]) -> Vec<Op> {
    let n = a.len();
    let m = b.len();
    // Trim shared prefix and suffix to keep the search small.
    let mut pre = 0;
    while pre < n && pre < m && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < n - pre && suf < m - pre && a[n - 1 - suf] == b[m - 1 - suf] {
        suf += 1;
    }
    let a_mid = &a[pre..n - suf];
    let b_mid = &b[pre..m - suf];
    let mut ops = Vec::with_capacity(n + m);
    for _ in 0..pre {
        ops.push(Op::Equal);
    }
    ops.extend(myers_core(a_mid, b_mid));
    for _ in 0..suf {
        ops.push(Op::Equal);
    }
    ops
}

fn myers_core(a: &[&str], b: &[&str]) -> Vec<Op> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    if n == 0 {
        return vec![Op::Insert; b.len()];
    }
    if m == 0 {
        return vec![Op::Delete; a.len()];
    }
    let max = (n + m) as usize;
    let offset = max;
    let mut v = vec![0isize; 2 * max + 2];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    'outer: for d in 0..=max as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let idx = (k + offset as isize) as usize;
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                break 'outer;
            }
            k += 2;
        }
    }
    // Backtrack.
    let mut ops = Vec::new();
    let mut x = n;
    let mut y = m;
    for d in (0..trace.len() as isize).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let idx = (k + offset as isize) as usize;
        let prev_k = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_idx = (prev_k + offset as isize) as usize;
        let prev_x = v[prev_idx];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            ops.push(Op::Equal);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            if x == prev_x {
                ops.push(Op::Insert);
            } else {
                ops.push(Op::Delete);
            }
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();
    ops
}

type RawHunk = (usize, usize, Vec<Line>);

struct Positioned {
    line: Line,
    old_before: usize,
    new_before: usize,
}

fn hunks(ops: &[Op], a: &[&str], b: &[&str]) -> Vec<RawHunk> {
    // One positioned line per op, tracking how many old and new lines came before.
    let mut all: Vec<Positioned> = Vec::with_capacity(ops.len());
    let mut ai = 0usize;
    let mut bi = 0usize;
    for op in ops {
        match op {
            Op::Equal => {
                all.push(Positioned {
                    line: Line {
                        kind: Kind::Context,
                        text: trim_eol(a[ai]),
                    },
                    old_before: ai,
                    new_before: bi,
                });
                ai += 1;
                bi += 1;
            }
            Op::Delete => {
                all.push(Positioned {
                    line: Line {
                        kind: Kind::Removed,
                        text: trim_eol(a[ai]),
                    },
                    old_before: ai,
                    new_before: bi,
                });
                ai += 1;
            }
            Op::Insert => {
                all.push(Positioned {
                    line: Line {
                        kind: Kind::Added,
                        text: trim_eol(b[bi]),
                    },
                    old_before: ai,
                    new_before: bi,
                });
                bi += 1;
            }
        }
    }
    // Indices of every non-context line.
    let changes: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, p)| p.line.kind != Kind::Context)
        .map(|(i, _)| i)
        .collect();
    if changes.is_empty() {
        return Vec::new();
    }
    // Group changes separated by at most 2 * CONTEXT_LINES context lines.
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut start = changes[0];
    let mut end = changes[0];
    for &idx in &changes[1..] {
        if idx - end - 1 <= 2 * CONTEXT_LINES {
            end = idx;
        } else {
            groups.push((start, end));
            start = idx;
            end = idx;
        }
    }
    groups.push((start, end));

    let mut out = Vec::new();
    let mut prev_end: Option<usize> = None;
    for (gstart, gend) in groups {
        let mut from = gstart.saturating_sub(CONTEXT_LINES);
        if let Some(pe) = prev_end {
            from = from.max(pe + 1);
        }
        let to = (gend + CONTEXT_LINES).min(all.len() - 1);
        prev_end = Some(to);
        let slice = &all[from..=to];
        let first = &slice[0];
        let old_has = slice.iter().any(|p| p.line.kind != Kind::Added);
        let new_has = slice.iter().any(|p| p.line.kind != Kind::Removed);
        let old_start = if old_has {
            first.old_before + 1
        } else {
            first.old_before
        };
        let new_start = if new_has {
            first.new_before + 1
        } else {
            first.new_before
        };
        let lines: Vec<Line> = slice.iter().map(|p| p.line.clone()).collect();
        out.push((old_start, new_start, lines));
    }
    out
}

fn section(lines: &[&str], from: usize) -> String {
    if from == 0 {
        return String::new();
    }
    let mut i = ((from - 1).min(lines.len().saturating_sub(1))) as isize - 1;
    while i >= 0 {
        let line = trim_eol(lines[i as usize]).to_string();
        if line.is_empty() {
            i -= 1;
            continue;
        }
        let c = line.as_bytes()[0];
        if c == b'_' || c == b'$' || c.is_ascii_alphabetic() {
            let trimmed = line.trim_end_matches([' ', '\t']).to_string();
            let cut: String = trimmed.chars().take(SECTION_WIDTH).collect();
            return cut;
        }
        i -= 1;
    }
    String::new()
}

fn trim_eol(s: &str) -> String {
    let mut t = s;
    if let Some(x) = t.strip_suffix('\n') {
        t = x;
    }
    if let Some(x) = t.strip_suffix('\r') {
        t = x;
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_is_flagged() {
        let r = compute("a\nb\n", "a\nb\n", 0);
        assert!(r.identical);
        assert!(r.hunks.is_empty());
    }

    #[test]
    fn counts_and_hunks() {
        let old = "a\nb\nc\n";
        let new = "a\nB\nc\n";
        let r = compute(old, new, 0);
        assert!(!r.identical);
        assert_eq!(r.added, 1);
        assert_eq!(r.removed, 1);
        assert_eq!(r.hunks.len(), 1);
        let h = &r.hunks[0];
        assert_eq!(h.lines[0].kind, Kind::Context);
        assert!(h
            .lines
            .iter()
            .any(|l| l.kind == Kind::Removed && l.text == "b"));
        assert!(h
            .lines
            .iter()
            .any(|l| l.kind == Kind::Added && l.text == "B"));
    }

    #[test]
    fn cap_keeps_counts_true() {
        let old = "a\nb\nc\nd\ne\n";
        let new = "a\nB\nC\nD\ne\n";
        let r = compute(old, new, 2);
        assert_eq!(r.added, 3);
        assert_eq!(r.removed, 3);
        assert!(r.omitted > 0);
    }

    #[test]
    fn section_names_the_nearest_heading() {
        let mut old = String::from("package tools\n\nfunc (p *Proc) pump() {\n");
        for _ in 0..20 {
            old.push_str("\tstep()\n");
        }
        old.push_str("}\n");
        let changed = old.replacen("\tstep()\n\tstep()\n}", "\tstep()\n\tdone()\n}", 1);
        let r = compute(&old, &changed, 0);
        assert_eq!(r.hunks.len(), 1);
        assert_eq!(r.hunks[0].section, "func (p *Proc) pump() {");
        let r = compute("a\nb\n", "x\nb\n", 0);
        assert_eq!(r.hunks[0].section, "");
    }

    #[test]
    fn positions_and_counts_match_go() {
        let r = compute("a\nb\n", "a\nx\nb\n", 0);
        assert_eq!((r.added, r.removed), (1, 0));
        let r = compute("a\nb\n", "a\nc", 0);
        assert_eq!((r.added, r.removed), (1, 1));
        let mut old = String::new();
        let mut new = String::new();
        for _ in 0..200 {
            old.push_str("old line\n");
            new.push_str("new line\n");
        }
        let r = compute(&old, &new, 50);
        assert_eq!((r.added, r.removed, r.omitted), (200, 200, 350));
        let drawn: usize = r.hunks.iter().map(|h| h.lines.len()).sum();
        assert_eq!(drawn, 50);
        let old = (1..=20).map(|n| format!("{}\n", n)).collect::<String>();
        let new = old.replace("\n3\n", "\nx\n").replace("\n18\n", "\ny\n");
        let r = compute(&old, &new, 0);
        assert_eq!(r.hunks.len(), 2);
        assert!(r.hunks[0].old_start < r.hunks[1].old_start);
        assert!(r.hunks[0].old_start >= 1);
    }

    #[test]
    fn lines_carry_no_sign() {
        let r = compute("x\n", "y\n", 0);
        for h in &r.hunks {
            for l in &h.lines {
                assert!(!l.text.starts_with('+') && !l.text.starts_with('-'));
            }
        }
    }
}
