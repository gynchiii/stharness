//! Git support over the git binary. Every path it takes and returns is
//! relative to the project folder, which may sit below the top of the repo.

pub mod ops;
pub mod parse;
pub mod status;

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(120);
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(180);

pub const ERR_MISSING: &str = "git is not installed";
pub const ERR_NOT_REPO: &str = "not a git repository";

/// Reports whether a git binary is on PATH.
pub fn available() -> bool {
    Command::new("git")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// A project folder resolved against the repository holding it.
#[derive(Debug, Clone, Default)]
pub struct Repo {
    pub dir: String,
    pub top: String,
    pub prefix: String,
}

impl Repo {
    pub fn open(dir: &str) -> Result<Repo, String> {
        if !available() {
            return Err(ERR_MISSING.into());
        }
        let out = run(
            dir,
            READ_TIMEOUT,
            None,
            true,
            &["rev-parse", "--show-toplevel", "--show-prefix"],
        )
        .map_err(|e| {
            if e.contains(ERR_NOT_REPO) {
                ERR_NOT_REPO.to_string()
            } else {
                e
            }
        })?;
        let lines: Vec<&str> = out.trim_end_matches('\n').split('\n').collect();
        if lines.is_empty() || lines[0].is_empty() {
            return Err(ERR_NOT_REPO.into());
        }
        let prefix = if lines.len() > 1 {
            lines[1].to_string()
        } else {
            String::new()
        };
        Ok(Repo {
            dir: dir.to_string(),
            top: lines[0].to_string(),
            prefix,
        })
    }

    pub fn init(dir: &str) -> Result<(), String> {
        if !available() {
            return Err(ERR_MISSING.into());
        }
        run(dir, WRITE_TIMEOUT, None, false, &["init"]).map(|_| ())
    }

    pub fn read(&self, args: &[&str]) -> Result<String, String> {
        run(&self.top, READ_TIMEOUT, None, true, args)
    }

    pub fn write(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<String, String> {
        run(&self.top, WRITE_TIMEOUT, stdin, false, args)
    }

    pub fn remote(&self, args: &[&str]) -> Result<String, String> {
        run(&self.top, REMOTE_TIMEOUT, None, false, args)
    }

    /// Turns a project path into one relative to the top of the repository.
    pub fn full(&self, path: &str) -> String {
        format!("{}{}", self.prefix, path)
    }

    /// Turns a repository path into a project path, or None when outside it.
    pub fn local(&self, path: &str) -> Option<String> {
        if self.prefix.is_empty() {
            return Some(path.to_string());
        }
        path.strip_prefix(&self.prefix).map(|s| s.to_string())
    }

    /// The pathspec that limits a command to the project.
    pub fn scope(&self) -> Vec<String> {
        if self.prefix.is_empty() {
            Vec::new()
        } else {
            vec!["--".to_string(), self.prefix.clone()]
        }
    }

    pub fn fulls(&self, paths: &[String]) -> Vec<String> {
        let mut out = vec!["--".to_string()];
        for p in paths {
            out.push(self.full(p));
        }
        out
    }

    /// Resolves a project path to a file under the project folder, refusing
    /// one that climbs out of it.
    pub fn inside(&self, path: &str) -> Result<String, String> {
        let abs = Path::new(&self.dir).join(path);
        let normalized = normalize(&abs);
        let base = normalize(Path::new(&self.dir));
        let rel = normalized
            .strip_prefix(&base)
            .ok()
            .map(|p| p.to_string_lossy().to_string());
        match rel {
            Some(r) if r != ".." && !r.starts_with(&format!("..{}", std::path::MAIN_SEPARATOR)) => {
                Ok(normalized.to_string_lossy().to_string())
            }
            _ => Err(format!("{} is outside the project", path)),
        }
    }

    pub fn to_top(&self, path: &str) -> String {
        let p = Path::new(&self.dir).join(path);
        let abs = std::path::absolute(&p).unwrap_or(p);
        let top = Path::new(&self.top);
        match abs.strip_prefix(top) {
            Ok(rel) => rel.to_string_lossy().to_string(),
            Err(_) => self.full(path),
        }
    }

    pub fn from_top(&self, path: &str) -> String {
        self.local(path).unwrap_or_else(|| {
            path.strip_prefix(self.prefix.as_str())
                .unwrap_or(path)
                .to_string()
        })
    }
}

fn normalize(p: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn git_args(args: &[&str]) -> Vec<String> {
    let mut full: Vec<String> = vec![
        "-c".into(),
        "color.ui=false".into(),
        "-c".into(),
        "core.quotePath=false".into(),
        "-c".into(),
        "advice.detachedHead=false".into(),
    ];
    for a in args {
        full.push((*a).to_string());
    }
    full
}

/// Runs git in dir. A failure carries what git printed, since that is the
/// only account of why.
pub fn run(
    dir: &str,
    limit: Duration,
    stdin: Option<&[u8]>,
    read_only: bool,
    args: &[&str],
) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir);
    cmd.args(git_args(args));
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("GIT_LITERAL_PATHSPECS", "1");
    cmd.env("GIT_EDITOR", ":");
    cmd.env("GIT_MERGE_AUTOEDIT", "no");
    cmd.env("LC_ALL", "C");
    if read_only {
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Err(ERR_MISSING.into());
            }
            return Err(format!(
                "git {}: {}",
                args.first().copied().unwrap_or(""),
                e
            ));
        }
    };
    if let Some(data) = stdin {
        if let Some(mut s) = child.stdin.take() {
            let data = data.to_vec();
            std::thread::spawn(move || {
                let _ = s.write_all(&data);
            });
        }
    }
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let (tx, rx) = mpsc::channel::<(usize, Vec<u8>)>();
    let tx1 = tx.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = out_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        let _ = tx1.send((1, buf));
    });
    let tx2 = tx.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = err_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        let _ = tx2.send((2, buf));
    });
    drop(tx);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if started.elapsed() > limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "git {} took longer than {} s and was stopped",
                        args.first().copied().unwrap_or(""),
                        limit.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                break child
                    .wait()
                    .map_err(|e| format!("git {}: {}", args.first().copied().unwrap_or(""), e))?;
            }
        }
    };
    for _ in 0..2 {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok((1, buf)) => stdout = buf,
            Ok((_, buf)) => stderr = buf,
            Err(_) => break,
        }
    }
    let stdout_s = String::from_utf8_lossy(&stdout).to_string();
    if status.success() {
        return Ok(stdout_s);
    }
    let msg = clean_stderr(&String::from_utf8_lossy(&stderr));
    let msg = if msg.is_empty() {
        stdout_s.trim().to_string()
    } else {
        msg
    };
    let msg = if msg.is_empty() {
        format!("exit status {:?}", status.code())
    } else {
        msg
    };
    Err(format!(
        "git {}: {}",
        args.first().copied().unwrap_or(""),
        msg
    ))
}

/// Drops the hint lines git prints for a terminal and keeps the lines that
/// say what went wrong.
pub fn clean_stderr(s: &str) -> String {
    let mut keep: Vec<String> = Vec::new();
    for line in s.split('\n') {
        let line = line.trim();
        if line.is_empty() || line.starts_with("hint:") {
            continue;
        }
        let mut l = line.to_string();
        for p in ["fatal: ", "error: "] {
            if let Some(rest) = l.strip_prefix(p) {
                l = rest.to_string();
            }
        }
        keep.push(l);
    }
    keep.join("\n")
}

/// The message part of a git error string ("git <op>: <message>").
pub fn error_message(err: &str) -> String {
    if let Some((_, rest)) = err.split_once(": ") {
        if err.starts_with("git ") {
            return rest.to_string();
        }
    }
    err.to_string()
}

/// Whether the error says the folder is not a repository.
pub fn is_missing(err: &str) -> bool {
    err == ERR_MISSING
}

pub fn is_not_repo(err: &str) -> bool {
    err == ERR_NOT_REPO || err.contains(ERR_NOT_REPO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_a_repo_and_reports_status() {
        let dir = std::env::temp_dir().join(format!("st-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir_str = dir.to_string_lossy().to_string();
        Repo::init(&dir_str).unwrap();
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        let r = Repo::open(&dir_str).unwrap();
        let st = r.status().unwrap();
        assert!(st
            .unstaged
            .iter()
            .any(|f| f.path == "a.txt" && f.state == status::STATE_UNTRACKED));
        assert_eq!(Repo::open("/").unwrap_err(), "not a git repository");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn twenty(edit: &[(usize, &str)]) -> String {
        let mut b = String::new();
        for i in 1..=20usize {
            match edit.iter().find(|(n, _)| *n == i) {
                Some((_, s)) => {
                    b.push_str(s);
                    b.push('\n');
                }
                None => {
                    b.push_str(&format!("line {}\n", (b'a' + (i as u8 - 1)) as char));
                }
            }
        }
        b
    }

    #[test]
    fn status_groups_sides_and_applies_hunks() {
        if !available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("st-git-hunks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir_str = dir.to_string_lossy().to_string();
        Repo::init(&dir_str).unwrap();
        let r = Repo::open(&dir_str).unwrap();
        let _ = r.write(&["checkout", "-b", "main"], None);
        r.write(&["config", "user.name", "Test"], None).unwrap();
        r.write(&["config", "user.email", "test@example.com"], None)
            .unwrap();
        std::fs::write(dir.join("a.txt"), twenty(&[])).unwrap();
        std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        r.stage(&["a.txt".to_string(), "gone.txt".to_string()])
            .unwrap();
        r.commit_req(&ops::CommitRequest {
            message: "First".into(),
            ..Default::default()
        })
        .unwrap();
        std::fs::write(dir.join("a.txt"), twenty(&[(2, "TWO"), (19, "NINETEEN")])).unwrap();
        std::fs::write(dir.join("new.txt"), "fresh\nfile\n").unwrap();
        std::fs::write(dir.join("added.txt"), "staged new\n").unwrap();
        r.stage(&["added.txt".to_string()]).unwrap();
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        let st = r.status().unwrap();
        assert_eq!(st.branch, "main");
        assert!(st
            .staged
            .iter()
            .any(|f| f.path == "added.txt" && f.state == status::STATE_NEW && f.added == 1));
        let a = st.unstaged.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(a.state, status::STATE_CHANGED);
        assert_eq!((a.added, a.removed), (2, 2));
        assert_eq!(a.hunks.len(), 2);
        let new = st.unstaged.iter().find(|f| f.path == "new.txt").unwrap();
        assert_eq!(
            (new.state.as_str(), new.added),
            (status::STATE_UNTRACKED, 2)
        );
        let gone = st.unstaged.iter().find(|f| f.path == "gone.txt").unwrap();
        assert_eq!(
            (gone.state.as_str(), gone.removed),
            (status::STATE_DELETED, 1)
        );

        let h = a.hunks[0].clone();
        let href = ops::HunkRef {
            path: "a.txt".into(),
            old_start: h.old_start,
            old_lines: h.old_lines,
            new_start: h.new_start,
            new_lines: h.new_lines,
            ..Default::default()
        };
        r.apply_hunk(&href, ops::HUNK_STAGE).unwrap();
        let st = r.status().unwrap();
        let staged = st.staged.iter().find(|f| f.path == "a.txt").unwrap();
        let unstaged = st.unstaged.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!((staged.hunks.len(), unstaged.hunks.len()), (1, 1));
        let text: String = staged.hunks[0]
            .lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("TWO") && !text.contains("NINETEEN"));

        let sh = staged.hunks[0].clone();
        let back = ops::HunkRef {
            path: "a.txt".into(),
            staged: true,
            old_start: sh.old_start,
            old_lines: sh.old_lines,
            new_start: sh.new_start,
            new_lines: sh.new_lines,
        };
        r.apply_hunk(&back, ops::HUNK_UNSTAGE).unwrap();
        let st = r.status().unwrap();
        assert!(!st.staged.iter().any(|f| f.path == "a.txt"));

        let a = st.unstaged.iter().find(|f| f.path == "a.txt").unwrap();
        let h = a.hunks[1].clone();
        let href = ops::HunkRef {
            path: "a.txt".into(),
            old_start: h.old_start,
            old_lines: h.old_lines,
            new_start: h.new_start,
            new_lines: h.new_lines,
            ..Default::default()
        };
        r.apply_hunk(&href, ops::HUNK_DISCARD).unwrap();
        let data = std::fs::read_to_string(dir.join("a.txt"))
            .unwrap()
            .replace("\r\n", "\n");
        assert_eq!(data, twenty(&[(2, "TWO")]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
