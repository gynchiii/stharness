//! bash starts a fresh shell per call with NO_COLOR and TERM=dumb, merges
//! stdout and stderr, kills the process group after a silence, and cuts output
//! to its head and tail.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::json::Value;
use crate::tools::truncate::truncate;
use crate::tools::{Result_, Runner};

impl Runner {
    pub fn bash(
        &self,
        args: &Value,
        cancel: &Arc<AtomicBool>,
    ) -> std::result::Result<Result_, String> {
        let command = args.opt_str("command").unwrap_or_default();
        if command.trim().is_empty() {
            return Err("bash needs a command".into());
        }
        let timeout = Duration::from_secs_f64(
            args.opt_float("timeout_s")
                .or_else(|| args.opt_float("timeout"))
                .filter(|t| *t > 0.0)
                .unwrap_or(self.command_timeout.as_secs_f64()),
        );
        let mut cmd = {
            #[cfg(windows)]
            {
                let sh = self.shell.trim();
                let lower = std::path::Path::new(sh)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if sh.is_empty() || lower == "sh" || lower == "cmd" || lower == "cmd.exe" {
                    let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
                    let mut c = Command::new(comspec);
                    c.arg("/C").arg(&command);
                    c
                } else if lower == "powershell"
                    || lower == "powershell.exe"
                    || lower == "pwsh"
                    || lower == "pwsh.exe"
                {
                    let mut c = Command::new(sh);
                    c.args(["-NoProfile", "-Command", &command]);
                    c
                } else {
                    let mut c = Command::new(sh);
                    c.arg("-c").arg(&command);
                    c
                }
            }
            #[cfg(not(windows))]
            {
                let mut c = Command::new(&self.shell);
                c.arg("-c").arg(&command);
                c
            }
        };
        cmd.current_dir(&self.root)
            .env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .env("PAGER", "cat")
            .env("GIT_PAGER", "cat")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("start {}: {}", self.shell, e))?;
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let out_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let err_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let t_out = {
            let buf = out_buf.clone();
            std::thread::spawn(move || {
                if let Some(s) = stdout.as_mut() {
                    let mut chunk = [0u8; 8192];
                    loop {
                        match s.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.lock().unwrap().extend_from_slice(&chunk[..n]),
                        }
                    }
                }
            })
        };
        let t_err = {
            let buf = err_buf.clone();
            std::thread::spawn(move || {
                if let Some(s) = stderr.as_mut() {
                    let mut chunk = [0u8; 8192];
                    loop {
                        match s.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.lock().unwrap().extend_from_slice(&chunk[..n]),
                        }
                    }
                }
            })
        };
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
        let _ = t_out.join();
        let _ = t_err.join();
        let mut bytes = out_buf.lock().unwrap().clone();
        bytes.extend_from_slice(&err_buf.lock().unwrap());
        let text = String::from_utf8_lossy(&bytes).to_string();
        let mut out = text.clone();
        let (mut kept, mut truncated) = truncate(&text, self.output_limit);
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
            out = format!("{}stopped by the user\n", kept);
            kept = out.clone();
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
        if canceled {
            truncated = false;
        }
        Ok(Result_ {
            output: kept,
            exit_code: code,
            truncated,
            is_error: false,
            ..Default::default()
        })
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
