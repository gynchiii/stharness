//! Shell processes started by a session's bash tool. A background call and a
//! foreground call that outlives its wait share this machinery: each process
//! keeps a capped tail of its output, publishes its state to the TUI and calls
//! `on_end` once when the child exits.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::json::{self, obj, s, Value};

const TAIL_LINES: usize = 20;

#[derive(Clone)]
pub struct Proc {
    pub id: String,
    pub command: String,
    pub pid: u32,
    pub started_at: i64,
    pub status: Arc<Mutex<String>>,
    pub exit: Arc<Mutex<Option<i64>>>,
    pub tail: Arc<Mutex<Vec<String>>>,
    pub done: Arc<AtomicBool>,
    /// Set when the session itself stopped the process: its end should not
    /// start a new turn.
    pub silent: Arc<AtomicBool>,
    /// The end notice is delivered once, by whoever sees the process finish
    /// first.
    pub notified: Arc<AtomicBool>,
}

impl Proc {
    pub fn running(&self) -> bool {
        !self.done.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        if !self.running() {
            return;
        }
        let _ = self.status.lock().map(|mut s| *s = "stopped".into());
        kill_group(self.pid);
    }

    /// Stop without telling the conversation, for a session being stopped.
    pub fn stop_silent(&self) {
        self.silent.store(true, Ordering::Relaxed);
        self.stop();
    }

    pub fn json(&self) -> Value {
        let status = self.status.lock().map(|s| s.clone()).unwrap_or_default();
        let exit = *self.exit.lock().unwrap_or_else(|e| e.into_inner());
        let tail = self.tail.lock().map(|t| t.clone()).unwrap_or_default();
        let mut fields = vec![
            ("id", s(&self.id)),
            ("command", s(&self.command)),
            ("pid", Value::Int(self.pid as i64)),
            ("status", s(&status)),
            ("started_at", Value::Int(self.started_at)),
            (
                "tail",
                Value::Arr(tail.into_iter().map(Value::Str).collect()),
            ),
        ];
        if let Some(code) = exit {
            fields.push(("exit_code", Value::Int(code)));
        }
        obj(fields)
    }
}

/// A running command plus the full output collected for a call still waiting
/// on it. Once the call moves the command to the background, `collect` is
/// turned off so a noisy process does not keep growing the buffer.
pub struct Watched {
    pub proc: Proc,
    pub bytes: Arc<Mutex<Vec<u8>>>,
    pub collect: Arc<AtomicBool>,
}

/// Spawn one command in the background, keeping its tail for the browser.
pub fn spawn(
    command: &str,
    shell: &str,
    root: &str,
    on_end: Arc<dyn Fn() + Send + Sync>,
) -> Result<Proc, String> {
    let w = watch(command, shell, root, on_end)?;
    w.collect.store(false, Ordering::Relaxed);
    Ok(w.proc)
}

/// Spawn one command under supervision and collect everything it prints into
/// `bytes` until the caller stops collecting. Output is read through one pipe
/// (where the platform has one) so stdout and stderr keep the order the
/// command wrote them in.
pub fn watch(
    command: &str,
    shell: &str,
    root: &str,
    on_end: Arc<dyn Fn() + Send + Sync>,
) -> Result<Watched, String> {
    if command.trim().is_empty() {
        return Err("bash needs a command".into());
    }
    let mut cmd = build_command(shell, command);
    cmd.current_dir(root)
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .stdin(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let merged = merged_pipe(&mut cmd);
    if merged.is_none() {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|e| format!("start {}: {}", shell, e))?;
    // The Command still owns the write end of the pipe; dropping it here makes
    // the reader see end of file when the child exits.
    drop(cmd);
    let pid = child.id();
    let started_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let proc = Proc {
        id: format!("p-{}", crate::store::new_id()),
        command: command.to_string(),
        pid,
        started_at,
        status: Arc::new(Mutex::new("running".into())),
        exit: Arc::new(Mutex::new(None)),
        tail: Arc::new(Mutex::new(Vec::new())),
        done: Arc::new(AtomicBool::new(false)),
        silent: Arc::new(AtomicBool::new(false)),
        notified: Arc::new(AtomicBool::new(false)),
    };
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let collect = Arc::new(AtomicBool::new(true));
    match merged {
        Some(reader) => spawn_reader(reader, proc.clone(), bytes.clone(), collect.clone()),
        None => {
            if let Some(out) = child.stdout.take() {
                spawn_reader(out, proc.clone(), bytes.clone(), collect.clone());
            }
            if let Some(err) = child.stderr.take() {
                spawn_reader(err, proc.clone(), bytes.clone(), collect.clone());
            }
        }
    }
    let p2 = proc.clone();
    std::thread::spawn(move || {
        let code = match child.wait() {
            Ok(st) => st.code().map(|c| c as i64).unwrap_or(137),
            Err(_) => 137,
        };
        *p2.exit.lock().unwrap_or_else(|e| e.into_inner()) = Some(code);
        if let Ok(mut st) = p2.status.lock() {
            if st.as_str() == "running" {
                *st = "done".into();
            }
        }
        p2.done.store(true, Ordering::Relaxed);
        on_end();
    });
    Ok(Watched {
        proc,
        bytes,
        collect,
    })
}

/// Point stdout and stderr of `cmd` at one pipe and return its read end. The
/// fallback is None, where the caller reads the two pipes separately.
#[cfg(unix)]
fn merged_pipe(cmd: &mut Command) -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    let reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let writer = unsafe { std::fs::File::from_raw_fd(fds[1]) };
    let writer2 = writer.try_clone().ok()?;
    cmd.stdout(Stdio::from(writer));
    cmd.stderr(Stdio::from(writer2));
    Some(reader)
}

#[cfg(not(unix))]
fn merged_pipe(_cmd: &mut Command) -> Option<std::fs::File> {
    None
}

fn spawn_reader<R: std::io::Read + Send + 'static>(
    mut reader: R,
    proc: Proc,
    bytes: Arc<Mutex<Vec<u8>>>,
    collect: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut pending = String::new();
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if collect.load(Ordering::Relaxed) {
                bytes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(&buf[..n]);
            }
            pending.push_str(&String::from_utf8_lossy(&buf[..n]));
            while let Some(pos) = pending.find('\n') {
                let line: String = pending.drain(..=pos).collect();
                push_tail(&proc, line);
            }
        }
        if !pending.is_empty() {
            push_tail(&proc, pending);
        }
    });
}

fn push_tail(proc: &Proc, line: String) {
    let line = line.trim_end_matches(['\r', '\n']).to_string();
    let mut tail = proc.tail.lock().unwrap_or_else(|e| e.into_inner());
    tail.push(line);
    if tail.len() > TAIL_LINES {
        let drop = tail.len() - TAIL_LINES;
        tail.drain(..drop);
    }
}

fn build_command(shell: &str, command: &str) -> Command {
    #[cfg(windows)]
    {
        let sh = shell.trim();
        let lower = std::path::Path::new(sh)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if sh.is_empty() || lower == "sh" || lower == "cmd" || lower == "cmd.exe" {
            let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
            let mut c = Command::new(comspec);
            c.arg("/C").arg(command);
            c
        } else if lower == "powershell"
            || lower == "powershell.exe"
            || lower == "pwsh"
            || lower == "pwsh.exe"
        {
            let mut c = Command::new(sh);
            c.args(["-NoProfile", "-Command", command]);
            c
        } else {
            let mut c = Command::new(sh);
            c.arg("-c").arg(command);
            c
        }
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new(shell);
        c.arg("-c").arg(command);
        c
    }
}

fn kill_group(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// A queued message shaped for the procs list in session snapshots.
pub fn list_json(procs: &[Proc]) -> Value {
    Value::Arr(procs.iter().map(Proc::json).collect())
}

/// The procs event carries both the list and how many are still running.
pub fn procs_event(procs: &[Proc]) -> Value {
    let running = procs.iter().filter(|p| p.running()).count() as i64;
    json::obj(vec![
        ("type", s("procs")),
        ("running", Value::Int(running)),
        ("procs", list_json(procs)),
    ])
}

#[allow(dead_code)]
fn _unused() -> Duration {
    Duration::ZERO
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_command_keeps_tail_and_finishes() {
        let ended = Arc::new(AtomicBool::new(false));
        let e2 = ended.clone();
        let p = spawn(
            "printf 'one\\ntwo\\n'",
            "/bin/sh",
            ".",
            Arc::new(move || e2.store(true, Ordering::Relaxed)),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while p.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!p.running());
        assert!(ended.load(Ordering::Relaxed));
        let tail = p.tail.lock().unwrap().clone();
        assert_eq!(tail, vec!["one", "two"]);
        assert_eq!(*p.exit.lock().unwrap(), Some(0));
    }

    #[test]
    fn procs_event_reports_running_count() {
        let p = spawn("sleep 1", "/bin/sh", ".", Arc::new(|| {})).unwrap();
        assert_eq!(
            procs_event(&[p.clone()])
                .get("running")
                .and_then(|v| v.as_int()),
            Some(1)
        );
        p.stop();
        let deadline = Instant::now() + Duration::from_secs(3);
        while p.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!p.running());
    }

    #[cfg(unix)]
    #[test]
    fn watched_command_keeps_stdout_and_stderr_in_the_order_written() {
        let w = watch(
            "printf 'one\\n'; printf 'two\\n' >&2; printf 'three\\n'",
            "/bin/sh",
            ".",
            Arc::new(|| {}),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while w.proc.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        // The reader thread may still be draining the pipe; wait for the lines.
        let mut tail = Vec::new();
        while Instant::now() < deadline {
            tail = w.proc.tail.lock().unwrap().clone();
            if tail.len() >= 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(tail, vec!["one", "two", "three"]);
        let text = String::from_utf8_lossy(&w.bytes.lock().unwrap()).to_string();
        assert_eq!(text, "one\ntwo\nthree\n");
    }
}
