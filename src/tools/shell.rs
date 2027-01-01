//! bash starts a fresh shell per call with NO_COLOR and TERM=dumb, merges
//! stdout and stderr in the order the command wrote them, kills the process
//! group after a timeout or a stop, and cuts output to its head and tail.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::json::Value;
use crate::tools::truncate::truncate;
use crate::tools::{Result_, Runner};

impl Runner {
    /// Timeout for a bash call: the call's own timeout_s when given, else the
    /// configured command timeout.
    pub fn bash_timeout(&self, args: &Value) -> Duration {
        Duration::from_secs_f64(
            args.opt_float("timeout_s")
                .or_else(|| args.opt_float("timeout"))
                .filter(|t| *t > 0.0)
                .unwrap_or(self.command_timeout.as_secs_f64()),
        )
    }

    /// Turn captured output and how the command ended into the tool result.
    /// The whole output is spilled to a file when it was cut and the session
    /// has a spill folder, so the model can read the rest.
    pub fn render_bash_result(
        &self,
        text: &str,
        code: Option<i64>,
        canceled: bool,
        timed_out: bool,
        timeout: Duration,
    ) -> Result_ {
        let (mut kept, mut truncated) = truncate(text, self.output_limit);
        let mut extra = String::new();
        if truncated && !self.spill.is_empty() {
            let name = format!("bash-{}.log", crate::store::new_id());
            let spill_path = std::path::Path::new(&self.spill).join(&name);
            if std::fs::create_dir_all(&self.spill).is_ok()
                && std::fs::write(&spill_path, text.as_bytes()).is_ok()
            {
                extra = format!(
                    "\nthe whole output, {} bytes, is saved to {}: read it with offset and limit, or grep it\n",
                    text.len(),
                    spill_path.display()
                );
            }
        }
        if canceled {
            kept = format!("{}stopped by the user\n", kept);
            truncated = false;
        } else if timed_out {
            kept.push_str(&format!(
                "\nthe command was killed after {} seconds\n",
                timeout.as_secs()
            ));
        }
        if let Some(c) = code {
            kept.push_str(&format!("exit code: {}\n", c));
        }
        kept.push_str(&extra);
        Result_ {
            output: kept,
            exit_code: code,
            truncated,
            is_error: false,
            ..Default::default()
        }
    }

    pub fn bash(
        &self,
        args: &Value,
        cancel: &Arc<AtomicBool>,
    ) -> std::result::Result<Result_, String> {
        let command = args.opt_str("command").unwrap_or_default();
        if command.trim().is_empty() {
            return Err("bash needs a command".into());
        }
        let timeout = self.bash_timeout(args);
        let mut cmd = build_command(&self.shell, &command);
        cmd.current_dir(&self.root)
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
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("start {}: {}", self.shell, e))?;
        // The Command still owns the write end of the pipe; dropping it here
        // makes the reader see end of file when the child exits.
        drop(cmd);
        let out_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let mut readers = Vec::new();
        match merged {
            Some(reader) => readers.push(spawn_reader(reader, out_buf.clone())),
            None => {
                if let Some(out) = child.stdout.take() {
                    readers.push(spawn_reader(out, out_buf.clone()));
                }
                if let Some(err) = child.stderr.take() {
                    readers.push(spawn_reader(err, out_buf.clone()));
                }
            }
        }
        let started = Instant::now();
        let mut code: Option<i64> = None;
        let mut timed_out = false;
        let mut canceled = false;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    code = Some(status.code().map(|c| c as i64).unwrap_or(137));
                    break;
                }
                _ => {}
            }
            if cancel.load(Ordering::Relaxed) {
                canceled = true;
                kill_group(&mut child);
                break;
            }
            if started.elapsed() > timeout {
                timed_out = true;
                kill_group(&mut child);
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        for t in readers {
            let _ = t.join();
        }
        let text = {
            let bytes = out_buf.lock().unwrap_or_else(|e| e.into_inner());
            String::from_utf8_lossy(&bytes).to_string()
        };
        Ok(self.render_bash_result(&text, code, canceled, timed_out, timeout))
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    mut reader: R,
    buf: Arc<std::sync::Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(&chunk[..n]),
            }
        }
    })
}

/// Point stdout and stderr of `cmd` at one pipe and return its read end, so
/// the order the command wrote its output in is kept. None on platforms
/// without a pipe, where the caller reads the two streams separately.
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

fn kill_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::obj;

    #[cfg(unix)]
    #[test]
    fn bash_keeps_stdout_and_stderr_in_written_order() {
        let root = std::env::temp_dir().join(format!("st-shellorder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut cfg = crate::config::defaults();
        cfg.shell = "/bin/sh".into();
        let runner = Runner::new(root.to_str().unwrap(), &cfg);
        let cancel = Arc::new(AtomicBool::new(false));
        let res = runner
            .bash(
                &obj(vec![(
                    "command",
                    crate::json::s("printf 'one\\n'; printf 'two\\n' >&2; printf 'three\\n'"),
                )]),
                &cancel,
            )
            .unwrap();
        assert_eq!(res.output, "one\ntwo\nthree\nexit code: 0\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn bash_cancel_keeps_what_was_printed_and_says_stopped() {
        let root = std::env::temp_dir().join(format!("st-shellstop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut cfg = crate::config::defaults();
        cfg.shell = "/bin/sh".into();
        let runner = Runner::new(root.to_str().unwrap(), &cfg);
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            c2.store(true, Ordering::Relaxed);
        });
        let res = runner
            .bash(
                &obj(vec![(
                    "command",
                    crate::json::s("printf 'first\\n'; sleep 5"),
                )]),
                &cancel,
            )
            .unwrap();
        assert!(res.output.contains("first"), "{}", res.output);
        assert!(res.output.contains("stopped by the user"), "{}", res.output);
        let _ = std::fs::remove_dir_all(&root);
    }
}
