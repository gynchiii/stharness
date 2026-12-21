//! Git actions: stage, unstage, discard, hunks, commit, branches, log, show,
//! patch, checkout, stash, fetch, pull, push and undo.

use std::collections::{HashMap, HashSet};

use super::status::{self, File, Hunk, STATE_CHANGED, STATE_DELETED, STATE_NEW};
use super::{error_message, Repo};
use crate::json::{obj, s, Value};

pub const ERR_HUNK_MOVED: &str = "that hunk has changed since it was shown";

pub const HUNK_STAGE: &str = "stage";
pub const HUNK_UNSTAGE: &str = "unstage";
pub const HUNK_DISCARD: &str = "discard";

#[derive(Debug, Clone, Default)]
pub struct HunkRef {
    pub path: String,
    pub staged: bool,
    pub old_start: i64,
    pub old_lines: i64,
    pub new_start: i64,
    pub new_lines: i64,
}

impl HunkRef {
    pub fn from_json(v: &Value) -> HunkRef {
        HunkRef {
            path: v.str_or("path", ""),
            staged: v.opt_bool("staged").unwrap_or(false),
            old_start: v.opt_int("old_start").unwrap_or(0),
            old_lines: v.opt_int("old_lines").unwrap_or(0),
            new_start: v.opt_int("new_start").unwrap_or(0),
            new_lines: v.opt_int("new_lines").unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CommitRequest {
    pub message: String,
    pub amend: bool,
    pub all: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CheckoutRequest {
    pub branch: String,
    pub create: bool,
    pub start: String,
    pub stash: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Branch {
    pub name: String,
    pub current: bool,
    pub upstream: String,
    pub ahead: i64,
    pub behind: i64,
}

impl Branch {
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![
            ("name", s(&self.name)),
            ("current", Value::Bool(self.current)),
        ];
        if !self.upstream.is_empty() {
            f.push(("upstream", s(&self.upstream)));
        }
        f.push(("ahead", Value::Int(self.ahead)));
        f.push(("behind", Value::Int(self.behind)));
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub subject: String,
    pub body: String,
    pub author: String,
    pub when: i64,
    pub pushed: bool,
}

impl Commit {
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![
            ("hash", s(&self.hash)),
            ("short", s(&self.short)),
            ("subject", s(&self.subject)),
        ];
        if !self.body.is_empty() {
            f.push(("body", s(&self.body)));
        }
        f.push(("author", s(&self.author)));
        f.push(("when", Value::Int(self.when)));
        f.push(("pushed", Value::Bool(self.pushed)));
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct CommitFile {
    pub path: String,
    pub state: String,
    pub added: i64,
    pub removed: i64,
    pub binary: bool,
}

impl CommitFile {
    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = vec![
            ("path", s(&self.path)),
            ("state", s(&self.state)),
            ("added", Value::Int(self.added)),
            ("removed", Value::Int(self.removed)),
        ];
        if self.binary {
            f.push(("binary", Value::Bool(true)));
        }
        obj(f)
    }
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(|x| x.as_str()).collect()
}

fn rread(r: &Repo, args: &[String]) -> Result<String, String> {
    let refs = strs(args);
    r.read(&refs)
}

fn rwrite(r: &Repo, args: &[String], stdin: Option<&[u8]>) -> Result<String, String> {
    let refs = strs(args);
    r.write(&refs, stdin)
}

fn rremote(r: &Repo, args: &[String]) -> Result<String, String> {
    let refs = strs(args);
    r.remote(&refs)
}

impl Repo {
    /// Adds paths to the index, deletions included.
    pub fn stage(&self, paths: &[String]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["add".to_string(), "-A".to_string()];
        args.extend(self.fulls(paths));
        rwrite(self, &args, None).map(|_| ())
    }

    /// Takes paths out of the index and leaves the working tree alone.
    pub fn unstage(&self, paths: &[String]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        if !self.has_head() {
            let mut args: Vec<String> = vec![
                "rm".into(),
                "--cached".into(),
                "-r".into(),
                "-q".into(),
                "--ignore-unmatch".into(),
            ];
            args.extend(self.fulls(paths));
            return rwrite(self, &args, None).map(|_| ());
        }
        let mut args: Vec<String> = vec!["reset".into(), "-q".into(), "HEAD".into()];
        args.extend(self.fulls(paths));
        rwrite(self, &args, None).map(|_| ())
    }

    /// Puts unstaged changes back to the index; an untracked path is deleted.
    pub fn discard(&self, paths: &[String]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let untracked = self.untracked_set(paths)?;
        let mut tracked: Vec<String> = Vec::new();
        for p in paths {
            if !untracked.contains(p) {
                tracked.push(p.clone());
                continue;
            }
            let abs = self.inside(p)?;
            if let Err(e) = std::fs::remove_file(&abs) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(format!("delete {}: {}", p, e));
                }
            }
        }
        if tracked.is_empty() {
            return Ok(());
        }
        let mut args: Vec<String> = vec!["checkout".into(), "-q".into()];
        args.extend(self.fulls(&tracked));
        rwrite(self, &args, None).map(|_| ())
    }

    pub fn untracked_set(&self, paths: &[String]) -> Result<HashSet<String>, String> {
        let mut args: Vec<String> = vec![
            "ls-files".into(),
            "-z".into(),
            "--others".into(),
            "--exclude-standard".into(),
        ];
        args.extend(self.fulls(paths));
        let out = rread(self, &args)?;
        let mut set = HashSet::new();
        for p in out.split('\0') {
            if p.is_empty() {
                continue;
            }
            if let Some(local) = self.local(p) {
                set.insert(local);
            }
        }
        Ok(set)
    }

    /// Stages, unstages or discards one hunk. A file git does not track has no
    /// diff to cut a hunk from, so the whole file is staged or deleted.
    pub fn apply_hunk(&self, href: &HunkRef, action: &str) -> Result<(), String> {
        if !href.staged {
            let untracked = self.untracked_set(&[href.path.clone()])?;
            if untracked.contains(&href.path) {
                if action == HUNK_DISCARD {
                    return self.discard(&[href.path.clone()]);
                }
                return self.stage(&[href.path.clone()]);
            }
        }
        let files = self.diff_files(href.staged, &[href.path.clone()])?;
        let f = match files.get(&href.path) {
            Some(f) => f,
            None => return Err(ERR_HUNK_MOVED.into()),
        };
        let mut patch = String::new();
        for h in &f.hunks {
            if h.old_start == href.old_start
                && h.old_lines == href.old_lines
                && h.new_start == href.new_start
                && h.new_lines == href.new_lines
            {
                patch = format!("{}{}", f.head, h.raw);
                break;
            }
        }
        if patch.is_empty() {
            return Err(ERR_HUNK_MOVED.into());
        }
        let mut args: Vec<String> = vec!["apply".into(), "--whitespace=nowarn".into()];
        if !self.prefix.is_empty() {
            args.push(format!("--directory={}", self.prefix.trim_end_matches('/')));
        }
        match action {
            HUNK_STAGE => args.push("--cached".into()),
            HUNK_UNSTAGE => {
                args.push("--cached".into());
                args.push("--reverse".into());
            }
            HUNK_DISCARD => args.push("--reverse".into()),
            other => return Err(format!("unknown hunk action {:?}", other)),
        }
        args.push("-".into());
        rwrite(self, &args, Some(patch.as_bytes())).map(|_| ())
    }

    /// Records the index and answers with the new commit's short hash.
    pub fn commit_req(&self, req: &CommitRequest) -> Result<String, String> {
        if req.all {
            let mut args: Vec<String> = vec!["add".into(), "-A".into()];
            args.extend(self.all_scope());
            rwrite(self, &args, None)?;
        }
        let mut args: Vec<String> = vec!["commit".into(), "-q".into()];
        if req.amend {
            args.push("--amend".into());
        }
        let mut stdin: Option<Vec<u8>> = None;
        if req.message.trim().is_empty() {
            if !req.amend {
                return Err("a commit needs a message".into());
            }
            args.push("--no-edit".into());
        } else {
            args.push("-F".into());
            args.push("-".into());
            stdin = Some(req.message.clone().into_bytes());
        }
        rwrite(self, &args, stdin.as_deref())?;
        let out = self.read(&["rev-parse", "--short", "HEAD"])?;
        Ok(out.trim().to_string())
    }

    pub fn all_scope(&self) -> Vec<String> {
        if self.prefix.is_empty() {
            vec!["--".into(), ".".into()]
        } else {
            self.scope()
        }
    }

    /// Moves the branch back one commit and keeps that commit's changes staged.
    pub fn undo(&self) -> Result<(), String> {
        if self
            .read(&["rev-parse", "--verify", "-q", "HEAD~1"])
            .is_err()
        {
            let args = vec![
                "update-ref".to_string(),
                "-d".to_string(),
                "HEAD".to_string(),
            ];
            rwrite(self, &args, None)?;
            return Ok(());
        }
        let args = vec![
            "reset".to_string(),
            "--soft".to_string(),
            "-q".to_string(),
            "HEAD~1".to_string(),
        ];
        rwrite(self, &args, None).map(|_| ())
    }

    pub fn has_head(&self) -> bool {
        self.read(&["rev-parse", "--verify", "-q", "HEAD"]).is_ok()
    }

    pub fn fetch(&self) -> Result<(), String> {
        let args = vec![
            "fetch".to_string(),
            "--all".to_string(),
            "--prune".to_string(),
            "-q".to_string(),
        ];
        rremote(self, &args).map(|_| ())
    }

    pub fn pull(&self) -> Result<(), String> {
        let args = vec![
            "pull".to_string(),
            "--ff-only".to_string(),
            "-q".to_string(),
        ];
        rremote(self, &args).map(|_| ())
    }

    pub fn push(&self) -> Result<(), String> {
        if self
            .read(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
            .is_ok()
        {
            let args = vec!["push".to_string(), "-q".to_string()];
            return rremote(self, &args).map(|_| ());
        }
        let out = self.read(&["remote"])?;
        let remotes: Vec<&str> = out.split_whitespace().collect();
        let mut name = "";
        for rm in &remotes {
            if *rm == "origin" {
                name = rm;
            }
        }
        if name.is_empty() && remotes.len() == 1 {
            name = remotes[0];
        }
        if name.is_empty() {
            if remotes.is_empty() {
                return Err("this repository has no remote to push to".into());
            }
            return Err(
                "this branch has no upstream and there is more than one remote to choose from"
                    .into(),
            );
        }
        let args = vec![
            "push".to_string(),
            "-q".to_string(),
            "-u".to_string(),
            name.to_string(),
            "HEAD".to_string(),
        ];
        rremote(self, &args).map(|_| ())
    }

    /// Puts every change, untracked files included, on the stash.
    pub fn stash(&self, message: &str) -> Result<(), String> {
        let mut args: Vec<String> = vec![
            "stash".into(),
            "push".into(),
            "-q".into(),
            "--include-untracked".into(),
        ];
        if !message.is_empty() {
            args.push("-m".into());
            args.push(message.to_string());
        }
        rwrite(self, &args, None).map(|_| ())
    }

    /// Switches branch; a remote branch with no local one is checked out as a
    /// new local branch tracking it.
    pub fn checkout(&self, req: &CheckoutRequest) -> Result<(), String> {
        let name = req.branch.trim();
        if name.is_empty() {
            return Err("a branch needs a name".into());
        }
        if req.stash {
            self.stash(&format!("Before switching to {}", name))?;
        }
        if req.create {
            if self.read(&["check-ref-format", "--branch", name]).is_err() {
                return Err(format!("{:?} is not a valid branch name", name));
            }
            let mut args: Vec<String> =
                vec!["switch".into(), "-q".into(), "-c".into(), name.into()];
            if !req.start.is_empty() {
                args.push(req.start.clone());
            }
            return rwrite(self, &args, None).map(|_| ());
        }
        if self
            .read(&[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{}", name),
            ])
            .is_ok()
        {
            let args: Vec<String> = vec!["switch".into(), "-q".into(), name.into()];
            return rwrite(self, &args, None).map(|_| ());
        }
        if self
            .read(&[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/remotes/{}", name),
            ])
            .is_ok()
        {
            let local = name.split('/').next().unwrap_or(name);
            if self
                .read(&[
                    "rev-parse",
                    "--verify",
                    "-q",
                    &format!("refs/heads/{}", local),
                ])
                .is_ok()
            {
                let args: Vec<String> = vec!["switch".into(), "-q".into(), local.into()];
                return rwrite(self, &args, None).map(|_| ());
            }
            let args: Vec<String> =
                vec!["switch".into(), "-q".into(), "--track".into(), name.into()];
            return rwrite(self, &args, None).map(|_| ());
        }
        Err(format!("there is no branch named {}", name))
    }

    /// Lists local branches, most recently committed first, and remote ones.
    pub fn branches(&self) -> Result<(Vec<Branch>, Vec<String>), String> {
        let out = self.read(&[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)%00%(HEAD)%00%(upstream:short)%00%(upstream:track,nobracket)",
            "refs/heads",
        ])?;
        let mut local: Vec<Branch> = Vec::new();
        for line in out.trim_end_matches('\n').split('\n') {
            let f: Vec<&str> = line.split('\x00').collect();
            if f.len() < 4 || f[0].is_empty() {
                continue;
            }
            let mut b = Branch {
                name: f[0].to_string(),
                current: f[1] == "*",
                upstream: f[2].to_string(),
                ..Default::default()
            };
            for part in f[3].split(',') {
                let part = part.trim();
                if let Some(n) = part.strip_prefix("ahead ") {
                    b.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix("behind ") {
                    b.behind = n.parse().unwrap_or(0);
                }
            }
            local.push(b);
        }
        let out = self.read(&[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)%00%(symref)",
            "refs/remotes",
        ])?;
        let mut remote: Vec<String> = Vec::new();
        for line in out.trim_end_matches('\n').split('\n') {
            let mut it = line.splitn(2, '\x00');
            let name = it.next().unwrap_or("");
            let symref = it.next().unwrap_or("");
            if name.is_empty() || !symref.is_empty() || !name.contains('/') {
                continue;
            }
            remote.push(name.to_string());
        }
        Ok((local, remote))
    }

    /// Lists the newest commits on HEAD.
    pub fn log(&self, limit: i64) -> Result<Vec<Commit>, String> {
        if !self.has_head() {
            return Ok(Vec::new());
        }
        let fmt = "--format=%H%x00%h%x00%s%x00%b%x00%an%x00%at%x1e";
        let n = format!("-{}", limit);
        let out = self.read(&["log", "-n", &n, fmt])?;
        let mut unpushed: HashMap<String, bool> = HashMap::new();
        if let Ok(pending) = self.read(&["rev-list", "-n", &n, "HEAD", "--not", "--remotes"]) {
            for h in pending.split_whitespace() {
                unpushed.insert(h.to_string(), true);
            }
        }
        let mut commits: Vec<Commit> = Vec::new();
        for rec in out.split('\x1e') {
            let f: Vec<&str> = rec.trim_start_matches('\n').split('\x00').collect();
            if f.len() < 6 || f[0].is_empty() {
                continue;
            }
            let when: i64 = f[5].trim().parse().unwrap_or(0);
            commits.push(Commit {
                hash: f[0].to_string(),
                short: f[1].to_string(),
                subject: f[2].to_string(),
                body: f[3].trim().to_string(),
                author: f[4].to_string(),
                when,
                pushed: !unpushed.contains_key(f[0]),
            });
        }
        Ok(commits)
    }

    /// Lists what one commit changed inside the project.
    pub fn show(&self, hash: &str) -> Result<Vec<CommitFile>, String> {
        let mut base: Vec<String> = vec![
            "diff-tree".into(),
            "--no-commit-id".into(),
            "-r".into(),
            "--root".into(),
            "--no-renames".into(),
            "-z".into(),
        ];
        if !self.prefix.is_empty() {
            base.push(format!("--relative={}", self.prefix));
        }
        let mut name_args = base.clone();
        name_args.push("--name-status".into());
        name_args.push(hash.into());
        let states = rread(self, &name_args)?;
        let mut num_args = base.clone();
        num_args.push("--numstat".into());
        num_args.push(hash.into());
        let counts = rread(self, &num_args)?;
        let mut files: Vec<CommitFile> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let f: Vec<&str> = states.trim_end_matches('\0').split('\0').collect();
        let mut i = 0;
        while i + 1 < f.len() {
            let st = match f[i] {
                "A" => STATE_NEW,
                "D" => STATE_DELETED,
                _ => STATE_CHANGED,
            };
            index.insert(f[i + 1].to_string(), files.len());
            files.push(CommitFile {
                path: f[i + 1].to_string(),
                state: st.to_string(),
                ..Default::default()
            });
            i += 2;
        }
        for rec in counts.trim_end_matches('\0').split('\0') {
            let parts: Vec<&str> = rec.splitn(3, '\t').collect();
            if parts.len() != 3 {
                continue;
            }
            let Some(&at) = index.get(parts[2]) else {
                continue;
            };
            if parts[0] == "-" {
                files[at].binary = true;
                continue;
            }
            files[at].added = parts[0].parse().unwrap_or(0);
            files[at].removed = parts[1].parse().unwrap_or(0);
        }
        Ok(files)
    }

    /// The project's uncommitted changes as one unified diff.
    pub fn patch(&self, staged_only: bool) -> Result<String, String> {
        build_patch(self, staged_only)
    }

    /// Lists the subjects of the newest commits.
    pub fn subjects(&self, n: i64) -> Vec<String> {
        if !self.has_head() {
            return Vec::new();
        }
        let count = format!("-n{}", n);
        match self.read(&["log", &count, "--format=%s"]) {
            Ok(out) => out
                .trim_end_matches('\n')
                .split('\n')
                .map(|s| s.to_string())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Reports whether anything in the project is staged.
    pub fn has_staged(&self) -> bool {
        let mut args: Vec<String> = vec!["diff".into(), "--cached".into(), "--quiet".into()];
        args.extend(self.scope());
        rread(self, &args).is_err()
    }
}

pub fn build_patch(r: &Repo, staged_only: bool) -> Result<String, String> {
    let mut b = String::new();
    let staged_args = r.diff_args(true, &[]);
    let staged = rread(r, &staged_args)?;
    b.push_str(&staged);
    if staged_only {
        return Ok(b);
    }
    let unstaged_args = r.diff_args(false, &[]);
    let unstaged = rread(r, &unstaged_args)?;
    b.push_str(&unstaged);
    let mut other_args: Vec<String> = vec![
        "ls-files".into(),
        "-z".into(),
        "--others".into(),
        "--exclude-standard".into(),
    ];
    other_args.extend(r.scope());
    let others = rread(r, &other_args)?;
    for p in others.split('\0') {
        if p.is_empty() {
            continue;
        }
        let Some(local) = r.local(p) else {
            continue;
        };
        let f = r.untracked(&local);
        let a = quote_path(&format!("a/{}", local));
        let bb = quote_path(&format!("b/{}", local));
        if f.link {
            let Ok(abs) = r.inside(&local) else {
                continue;
            };
            let target = match std::fs::read_link(&abs) {
                Ok(t) => t.to_string_lossy().to_string(),
                Err(_) => continue,
            };
            let (body, ended) = match target.strip_suffix('\n') {
                Some(x) => (x.to_string(), true),
                None => (target.clone(), false),
            };
            let lines: Vec<&str> = body.split('\n').collect();
            let mut count = "1".to_string();
            if lines.len() > 1 {
                count.push(',');
                count.push_str(&lines.len().to_string());
            }
            b.push_str(&format!(
                "diff --git {} {}\nnew file mode 120000\n--- /dev/null\n+++ {}\n@@ -0,0 +{} @@\n",
                a, bb, bb, count
            ));
            for l in &lines {
                b.push('+');
                b.push_str(l);
                b.push('\n');
            }
            if !ended {
                b.push_str("\\ No newline at end of file\n");
            }
            continue;
        }
        if f.binary {
            b.push_str(&format!(
                "diff --git {} {}\nnew file mode 100644\nBinary files /dev/null and {} differ\n",
                a, bb, bb
            ));
            continue;
        }
        b.push_str(&format!(
            "diff --git {} {}\nnew file mode 100644\n--- /dev/null\n+++ {}\n@@ -0,0 +1,{} @@\n",
            a, bb, bb, f.added
        ));
        for h in &f.hunks {
            for l in &h.lines {
                b.push('+');
                b.push_str(&l.text);
                b.push('\n');
            }
        }
    }
    Ok(b)
}

/// Writes a path in a patch header the way git does: as is, or in double
/// quotes with C escapes when it holds a quote, a backslash or a control char.
pub fn quote_path(p: &str) -> String {
    let needs = p
        .chars()
        .any(|c| (c as u32) < 0x20 || c as u32 == 0x7f || c == '"' || c == '\\');
    if !needs {
        return p.to_string();
    }
    let mut q = String::new();
    q.push('"');
    for &c in p.as_bytes() {
        match c {
            b'"' => q.push_str("\\\""),
            b'\\' => q.push_str("\\\\"),
            b'\n' => q.push_str("\\n"),
            b'\t' => q.push_str("\\t"),
            0x00..=0x1f | 0x7f => q.push_str(&format!("\\{:03o}", c)),
            _ => q.push(c as char),
        }
    }
    q.push('"');
    q
}

#[allow(dead_code)]
fn _unused(f: File, h: Hunk) -> (File, Hunk) {
    let _ = status::FILE_LINES;
    (f, h)
}

#[allow(dead_code)]
fn _err_msg(e: &str) -> String {
    error_message(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_path_escapes_when_needed() {
        assert_eq!(quote_path("plain.txt"), "plain.txt");
        assert_eq!(quote_path("a\tb"), "\"a\\tb\"");
    }
}
