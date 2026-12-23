//! Frame transport shared pieces: newline splitting, stderr tail, and the
//! transport contract.

use std::io::Read;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use super::jsonrpc::Message;
use super::{McpError, MAX_FRAME};

/// A set-once flag with a condvar wait, for connection end and start waits.
pub struct Flag {
    state: Mutex<bool>,
    cv: Condvar,
}

impl Flag {
    pub fn new() -> Flag {
        Flag {
            state: Mutex::new(false),
            cv: Condvar::new(),
        }
    }
    pub fn set(&self) {
        let mut g = self.state.lock().unwrap();
        *g = true;
        self.cv.notify_all();
    }
    pub fn is_set(&self) -> bool {
        *self.state.lock().unwrap()
    }
    /// Waits until set or the timeout passes; true when set.
    pub fn wait(&self, timeout: Option<Duration>) -> bool {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut g = self.state.lock().unwrap();
        loop {
            if *g {
                return true;
            }
            match deadline {
                None => {
                    g = self.cv.wait(g).unwrap();
                }
                Some(d) => {
                    let now = Instant::now();
                    if now >= d {
                        return false;
                    }
                    let (ng, _) = self.cv.wait_timeout(g, d - now).unwrap();
                    g = ng;
                }
            }
        }
    }
}

/// Carries frames to and from one server. Messages that arrive go to recv,
/// which returns None when the connection ends; err then says why.
pub trait Transport: Send + Sync {
    fn send(&self, frame: &[u8]) -> Result<(), McpError>;
    fn recv(&self) -> Option<Message>;
    fn err(&self) -> Option<McpError>;
    fn close(&self) -> Result<(), McpError>;
    fn set_version(&self, _version: &str) {}
}

/// Splits a reader on newlines and hands each complete line to fn. A line
/// past MAX_FRAME is skipped whole. Returns what ended the read.
pub fn read_lines<R: Read>(r: &mut R, mut f: impl FnMut(&[u8])) -> Result<(), String> {
    let mut chunk = [0u8; 64 << 10];
    let mut line: Vec<u8> = Vec::new();
    let mut skipping = false;
    loop {
        let n = match r.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        if n == 0 {
            if !skipping {
                let t = trim_space(&line);
                if !t.is_empty() && t.len() <= MAX_FRAME {
                    f(t);
                }
            }
            return Ok(());
        }
        let mut start = 0usize;
        for i in 0..n {
            if chunk[i] == b'\n' {
                if !skipping {
                    line.extend_from_slice(&chunk[start..i]);
                    let t = trim_space(&line);
                    if !t.is_empty() && t.len() <= MAX_FRAME {
                        f(t);
                    }
                }
                line.clear();
                skipping = false;
                start = i + 1;
            } else if !skipping && line.len() + (i - start) > MAX_FRAME {
                // The line is longer than a frame: drop it until its newline.
                line.clear();
                skipping = true;
            }
        }
        if !skipping && start < n {
            line.extend_from_slice(&chunk[start..n]);
        }
    }
}

fn trim_space(b: &[u8]) -> &[u8] {
    let mut a = 0;
    let mut z = b.len();
    while a < z && b[a].is_ascii_whitespace() {
        a += 1;
    }
    while z > a && b[z - 1].is_ascii_whitespace() {
        z -= 1;
    }
    &b[a..z]
}

/// Keeps the end of what a server wrote to stderr, which is usually the line
/// that says why it failed.
pub struct Tail {
    buf: Mutex<Vec<u8>>,
}

pub const TAIL_BYTES: usize = 4096;

impl Tail {
    pub fn new() -> Tail {
        Tail {
            buf: Mutex::new(Vec::new()),
        }
    }
    pub fn write(&self, p: &[u8]) {
        let mut b = self.buf.lock().unwrap();
        b.extend_from_slice(p);
        if b.len() > TAIL_BYTES {
            let cut = b.len() - TAIL_BYTES;
            b.drain(..cut);
        }
    }
    /// The last non-empty line written, empty when there was none.
    pub fn last_line(&self) -> String {
        let b = self.buf.lock().unwrap();
        let text = String::from_utf8_lossy(&b);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        for l in trimmed.split('\n').rev() {
            let l = l.trim();
            if !l.is_empty() {
                return l.to_string();
            }
        }
        String::new()
    }
}

pub fn exit_reason(status: &std::process::ExitStatus) -> Option<String> {
    if status.success() {
        return None;
    }
    if let Some(c) = status.code() {
        return Some(format!("exit status {}", c));
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return Some(format!("signal: {}", sig));
        }
    }
    Some("exit status unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_lines_and_keeps_tail() {
        let mut c = Cursor::new(b"one\n\n two \nthree");
        let mut got: Vec<String> = Vec::new();
        read_lines(&mut c, |l| got.push(String::from_utf8_lossy(l).to_string())).unwrap();
        assert_eq!(got, vec!["one", "two", "three"]);
        let t = Tail::new();
        t.write(b"first\nlast line\n");
        assert_eq!(t.last_line(), "last line");
    }
}
