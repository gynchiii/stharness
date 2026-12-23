//! A server started as a child process that speaks newline-delimited JSON-RPC
//! on stdin and stdout.

use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::jsonrpc::{self, Message};
use super::transport::{exit_reason, read_lines, Flag, Tail, Transport};
use super::{McpError, ERR_CLOSED};

#[derive(Debug, Clone, Default)]
pub struct StdioSpec {
    pub command: String,
    pub args: Vec<String>,
    /// Added to the harness's own environment, as KEY=value.
    pub env: Vec<String>,
    /// The working directory; empty is the harness's own.
    pub dir: String,
    /// Where the child's stderr is appended, when set.
    pub log_path: Option<String>,
}

struct Shared {
    done: Flag,
    err: Mutex<Option<McpError>>,
    closed: AtomicBool,
    tail: Arc<Tail>,
}

pub struct StdioTransport {
    stdin: Mutex<Option<ChildStdin>>,
    pid: i32,
    rx: Mutex<Receiver<Message>>,
    shared: Arc<Shared>,
}

pub fn start_stdio(spec: &StdioSpec) -> Result<Arc<StdioTransport>, McpError> {
    if spec.command.is_empty() {
        return Err(McpError::other("no command is set"));
    }
    let mut cmd = Command::new(&spec.command);
    cmd.args(&spec.args);
    for kv in &spec.env {
        match kv.split_once('=') {
            Some((k, v)) => {
                cmd.env(k, v);
            }
            None => {
                cmd.env(kv, "");
            }
        }
    }
    if !spec.dir.is_empty() {
        cmd.current_dir(&spec.dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| McpError::other(format!("start {}: {}", spec.command, e)))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let pid = child.id() as i32;
    let (tx, rx) = channel::<Message>();
    let shared = Arc::new(Shared {
        done: Flag::new(),
        err: Mutex::new(None),
        closed: AtomicBool::new(false),
        tail: Arc::new(Tail::new()),
    });
    let log_path = spec.log_path.clone();
    let t = shared.clone();
    std::thread::spawn(move || {
        let t2 = t.clone();
        let stderr_handle = std::thread::spawn(move || {
            if let Some(mut err) = stderr {
                let mut log = log_path.as_ref().and_then(|p| {
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(p)
                        .ok()
                });
                let mut buf = [0u8; 4096];
                loop {
                    match err.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            t2.tail.write(&buf[..n]);
                            if let Some(f) = log.as_mut() {
                                let _ = f.write_all(&buf[..n]);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
        });
        if let Some(mut out) = stdout {
            let _ = read_lines(&mut out, |line| {
                let text = String::from_utf8_lossy(line);
                if let Ok(v) = jsonrpc::parse_frame(&text) {
                    let _ = tx.send(v);
                }
            });
        }
        let _ = stderr_handle.join();
        let status = child.wait();
        let closed = t.closed.load(Ordering::Relaxed);
        let e = if closed {
            McpError {
                kind: super::ErrorKind::Closed,
                message: ERR_CLOSED.to_string(),
            }
        } else {
            let mut reason = "the server exited".to_string();
            if let Ok(st) = &status {
                if let Some(s) = exit_reason(st) {
                    reason.push_str(&format!(" ({})", s));
                }
            }
            let line = t.tail.last_line();
            if !line.is_empty() {
                reason.push_str(&format!(": {}", line));
            }
            McpError::closed(&reason)
        };
        *t.err.lock().unwrap() = Some(e);
        t.done.set();
        // tx drops here, closing the receive side.
    });
    Ok(Arc::new(StdioTransport {
        stdin: Mutex::new(stdin),
        pid,
        rx: Mutex::new(rx),
        shared,
    }))
}

impl StdioTransport {
    fn kill_group(pid: i32, force: bool) {
        if pid <= 0 {
            return;
        }
        #[cfg(unix)]
        {
            let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
            let _ = unsafe { libc::kill(-pid, sig) };
        }
        #[cfg(windows)]
        {
            let _ = force;
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

impl Transport for StdioTransport {
    fn send(&self, frame: &[u8]) -> Result<(), McpError> {
        let mut g = self.stdin.lock().unwrap();
        let Some(stdin) = g.as_mut() else {
            return Err(self
                .shared
                .err
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| McpError::other(ERR_CLOSED)));
        };
        let mut data = frame.to_vec();
        data.push(b'\n');
        match stdin.write_all(&data).and_then(|_| stdin.flush()) {
            Ok(()) => Ok(()),
            Err(e) => {
                if self.shared.done.is_set() {
                    return Err(self
                        .shared
                        .err
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(|| McpError::other(ERR_CLOSED)));
                }
                Err(McpError::other(format!("write to the server: {}", e)))
            }
        }
    }

    fn recv(&self) -> Option<Message> {
        let g = self.rx.lock().unwrap();
        g.recv().ok()
    }

    fn err(&self) -> Option<McpError> {
        self.shared.err.lock().unwrap().clone()
    }

    fn close(&self) -> Result<(), McpError> {
        if self.shared.closed.swap(true, Ordering::SeqCst) {
            self.shared.done.wait(None);
            return Ok(());
        }
        if let Some(mut s) = self.stdin.lock().unwrap().take() {
            let _ = s.flush();
            drop(s);
        }
        Self::kill_group(self.pid, false);
        if !self.shared.done.wait(Some(Duration::from_secs(2))) {
            Self::kill_group(self.pid, true);
            self.shared.done.wait(None);
        }
        Ok(())
    }
}

#[allow(dead_code)]
fn _types(_: Sender<Message>, _: Child) {}
