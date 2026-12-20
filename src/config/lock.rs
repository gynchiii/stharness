//! State ownership: flock on the state directory and on the sessions directory.

use std::fs::OpenOptions;
use std::os::unix::io::AsRawFd;
use std::path::Path;

pub const SESSIONS_LOCK_NAME: &str = ".sessions.lock";

pub struct LockGuard {
    file: std::fs::File,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn lock_directory_entry(dir: &Path, name: &str) -> Result<LockGuard, String> {
    let path = dir.join(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| {
            format!(
                "Open {}: check the permissions on {}: {}",
                path.display(),
                dir.display(),
                e
            )
        })?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            if name == SESSIONS_LOCK_NAME {
                return Err(format!(
                    "Another stharness daemon is using the sessions directory {}: stop it or choose a separate sessions directory",
                    dir.display()
                ));
            }
            return Err(format!(
                "Another stharness daemon is already running on the state in {}: stop it first, or pass --home to use another state directory",
                dir.display()
            ));
        }
        return Err(format!("Lock {}: {}", path.display(), err));
    }
    Ok(LockGuard { file })
}

/// Claims the state directory for the life of the server.
pub fn lock_state(home: &Path) -> Result<LockGuard, String> {
    lock_directory_entry(home, "lock")
}

/// Also covers a sessions directory shared by separate state homes.
pub fn lock_sessions(dir: &Path) -> Result<LockGuard, String> {
    lock_directory_entry(dir, SESSIONS_LOCK_NAME)
}
