//! Reading the working tree, the index and the branch.

use std::collections::HashMap;

use super::Repo;
use crate::diff as linediff;
use crate::json::{obj, s, Value};

pub const STATE_CHANGED: &str = "changed";
pub const STATE_NEW: &str = "new";
pub const STATE_DELETED: &str = "deleted";
pub const STATE_UNTRACKED: &str = "untracked";
pub const STATE_CONFLICT: &str = "conflict";

pub const LIST_LIMIT: usize = 1000;
pub const UNTRACKED_READ: u64 = 1 << 20;
pub const FILE_LINES: usize = 600;

#[derive(Debug, Clone, Default)]
pub struct Hunk {
    pub old_start: i64,
    pub old_lines: i64,
    pub new_start: i64,
    pub new_lines: i64,
    pub section: String,
    pub lines: Vec<linediff::Line>,
    pub raw: String,
}

impl Hunk {
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![
            ("old_start", Value::Int(self.old_start)),
            ("old_lines", Value::Int(self.old_lines)),
            ("new_start", Value::Int(self.new_start)),
            ("new_lines", Value::Int(self.new_lines)),
        ];
        if !self.section.is_empty() {
            f.push(("section", s(&self.section)));
        }
        f.push((
            "lines",
            Value::Arr(
                self.lines
                    .iter()
                    .map(|l| obj(vec![("kind", s(l.kind.as_str())), ("text", s(&l.text))]))
                    .collect(),
            ),
        ));
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct File {
    pub path: String,
    pub state: String,
    pub binary: bool,
    pub link: bool,
    pub added: i64,
    pub removed: i64,
    pub omitted: i64,
    pub hunks: Vec<Hunk>,
    pub head: String,
}

impl File {
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![("path", s(&self.path)), ("state", s(&self.state))];
        if self.binary {
            f.push(("binary", Value::Bool(true)));
        }
        if self.link {
            f.push(("link", Value::Bool(true)));
        }
        f.push(("added", Value::Int(self.added)));
        f.push(("removed", Value::Int(self.removed)));
        f.push(("omitted", Value::Int(self.omitted)));
        f.push((
            "hunks",
            Value::Arr(self.hunks.iter().map(|h| h.to_json()).collect()),
        ));
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub branch: String,
    pub detached: bool,
    pub head: String,
    pub upstream: String,
    pub ahead: i64,
    pub behind: i64,
    pub remotes: bool,
    pub staged: Vec<File>,
    pub unstaged: Vec<File>,
    pub hidden: i64,
}

impl Status {
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![
            ("branch", s(&self.branch)),
            ("detached", Value::Bool(self.detached)),
            ("head", s(&self.head)),
        ];
        if !self.upstream.is_empty() {
            f.push(("upstream", s(&self.upstream)));
        }
        f.push(("ahead", Value::Int(self.ahead)));
        f.push(("behind", Value::Int(self.behind)));
        f.push(("remotes", Value::Bool(self.remotes)));
        f.push((
            "staged",
            Value::Arr(self.staged.iter().map(|x| x.to_json()).collect()),
        ));
        f.push((
            "unstaged",
            Value::Arr(self.unstaged.iter().map(|x| x.to_json()).collect()),
        ));
        f.push(("hidden", Value::Int(self.hidden)));
        obj(f)
    }

    pub fn clean(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub path: String,
    pub x: u8,
    pub y: u8,
}

impl Repo {
    /// Reads the branch, the index and the working tree.
    pub fn status(&self) -> Result<Status, String> {
        let mut args: Vec<String> = vec![
            "status".into(),
            "--porcelain=v2".into(),
            "-z".into(),
            "--branch".into(),
            "--untracked-files=all".into(),
            "--no-renames".into(),
        ];
        args.extend(self.scope());
        let refs = strs(&args);
        let out = self.read(&refs)?;
        let (mut st, entries) = parse_status(&out);
        if let Ok(remotes) = self.read(&["remote"]) {
            st.remotes = !remotes.trim().is_empty();
        }
        let staged = self.diff_files(true, &[])?;
        let unstaged = self.diff_files(false, &[])?;
        st.staged = Vec::new();
        st.unstaged = Vec::new();
        for e in entries {
            let Some(path) = self.local(&e.path) else {
                continue;
            };
            if e.x == b'u' {
                add_file(
                    &mut st.unstaged,
                    File {
                        path,
                        state: STATE_CONFLICT.into(),
                        ..Default::default()
                    },
                    &mut st.hidden,
                );
                continue;
            }
            if e.x == b'?' {
                let f = self.untracked(&path);
                add_file(&mut st.unstaged, f, &mut st.hidden);
                continue;
            }
            if e.x != b'.' {
                let f = pick(&staged, &path, e.x);
                add_file(&mut st.staged, f, &mut st.hidden);
            }
            if e.y != b'.' {
                let f = pick(&unstaged, &path, e.y);
                add_file(&mut st.unstaged, f, &mut st.hidden);
            }
        }
        Ok(st)
    }

    /// Runs git diff for one side of the index and parses it by path.
    pub fn diff_files(
        &self,
        staged: bool,
        paths: &[String],
    ) -> Result<HashMap<String, File>, String> {
        let args = self.diff_args(staged, paths);
        let refs = strs(&args);
        let out = self.read(&refs)?;
        let mut files = HashMap::new();
        for f in super::parse::parse_diff(&out) {
            files.insert(f.path.clone(), f);
        }
        Ok(files)
    }

    pub fn diff_args(&self, staged: bool, paths: &[String]) -> Vec<String> {
        let mut args: Vec<String> = vec![
            "diff".into(),
            "--no-ext-diff".into(),
            "--no-textconv".into(),
            "--no-renames".into(),
            "-U3".into(),
        ];
        if staged {
            args.push("--cached".into());
        }
        if !self.prefix.is_empty() {
            args.push(format!("--relative={}", self.prefix));
        }
        if !paths.is_empty() {
            args.extend(self.fulls(paths));
        } else {
            args.extend(self.scope());
        }
        args
    }

    /// Shows a file git does not know as wholly added.
    pub fn untracked(&self, path: &str) -> File {
        let mut f = File {
            path: path.to_string(),
            state: STATE_UNTRACKED.into(),
            ..Default::default()
        };
        let abs = match self.inside(path) {
            Ok(a) => a,
            Err(_) => return f,
        };
        let meta = std::fs::symlink_metadata(&abs);
        if let Ok(m) = &meta {
            if m.file_type().is_symlink() {
                f.link = true;
                return f;
            }
        }
        let regular = meta.as_ref().map(|m| m.is_file()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(u64::MAX);
        if meta.is_err() || !regular || size > UNTRACKED_READ {
            f.binary = meta.is_ok() && regular;
            return f;
        }
        let data = match std::fs::read(&abs) {
            Ok(d) => d,
            Err(_) => return f,
        };
        if data.contains(&0) || std::str::from_utf8(&data).is_err() {
            f.binary = true;
            return f;
        }
        let text = String::from_utf8_lossy(&data);
        let res = linediff::compute("", &text, FILE_LINES);
        f.added = res.added as i64;
        f.omitted = res.omitted as i64;
        for h in res.hunks {
            f.hunks.push(Hunk {
                old_start: 0,
                old_lines: 0,
                new_start: h.new_start as i64,
                new_lines: h.lines.len() as i64,
                section: String::new(),
                lines: h.lines,
                raw: String::new(),
            });
        }
        if f.hunks.len() == 1 {
            f.hunks[0].new_lines = res.added as i64;
        }
        f
    }
}

fn add_file(list: &mut Vec<File>, f: File, hidden: &mut i64) {
    if list.len() >= LIST_LIMIT {
        *hidden += 1;
        return;
    }
    list.push(f);
}

fn pick(diffs: &HashMap<String, File>, path: &str, letter: u8) -> File {
    let mut f = match diffs.get(path) {
        Some(f) => trim_file(f.clone()),
        None => File {
            path: path.to_string(),
            ..Default::default()
        },
    };
    f.state = match letter {
        b'A' => STATE_NEW.into(),
        b'D' => STATE_DELETED.into(),
        _ => STATE_CHANGED.into(),
    };
    f
}

/// Reads porcelain v2 with -z. Renames are off, so every entry is one path.
pub fn parse_status(out: &str) -> (Status, Vec<Entry>) {
    let mut st = Status::default();
    let mut entries = Vec::new();
    for rec in out.split('\0') {
        let line = rec;
        if let Some(oid) = line.strip_prefix("# branch.oid ") {
            if oid != "(initial)" && oid.len() >= 7 {
                st.head = oid[..7].to_string();
            }
        } else if let Some(head) = line.strip_prefix("# branch.head ") {
            if head == "(detached)" {
                st.detached = true;
            } else {
                st.branch = head.to_string();
            }
        } else if let Some(up) = line.strip_prefix("# branch.upstream ") {
            st.upstream = up.to_string();
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            for f in ab.split_whitespace() {
                if f.len() < 2 {
                    continue;
                }
                let n: i64 = f[1..].parse().unwrap_or(0);
                if f.as_bytes()[0] == b'+' {
                    st.ahead = n;
                } else {
                    st.behind = n;
                }
            }
        } else if let Some(rest) = line.strip_prefix("1 ") {
            let mut fields: Vec<&str> = rest.splitn(8, ' ').collect();
            if fields.len() == 8 && fields[0].len() >= 2 {
                let xy = fields[0].as_bytes();
                let path = fields.pop().unwrap().to_string();
                entries.push(Entry {
                    path,
                    x: xy[0],
                    y: xy[1],
                });
            }
            let _ = &mut fields;
        } else if let Some(rest) = line.strip_prefix("u ") {
            let fields: Vec<&str> = rest.splitn(10, ' ').collect();
            if fields.len() == 10 {
                entries.push(Entry {
                    path: fields[9].to_string(),
                    x: b'u',
                    y: b'u',
                });
            }
        } else if let Some(path) = line.strip_prefix("? ") {
            entries.push(Entry {
                path: path.to_string(),
                x: b'?',
                y: b'?',
            });
        }
    }
    (st, entries)
}

/// Cuts a file's hunks to the line budget for display. The counts stay true
/// and omitted says how many lines were left off.
pub fn trim_file(mut f: File) -> File {
    let mut budget = FILE_LINES as i64;
    let mut kept: Vec<Hunk> = Vec::new();
    for mut h in std::mem::take(&mut f.hunks) {
        if budget <= 0 {
            f.omitted += h.lines.len() as i64;
            continue;
        }
        if h.lines.len() as i64 > budget {
            f.omitted += h.lines.len() as i64 - budget;
            h.lines.truncate(budget as usize);
        }
        budget -= h.lines.len() as i64;
        kept.push(h);
    }
    f.hunks = kept;
    f
}

pub fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(|x| x.as_str()).collect()
}
