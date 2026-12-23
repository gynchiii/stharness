//! State ownership: non-blocking exclusive lock on the state and sessions directories.

use std::fs::OpenOptions;
use std::path::Path;

pub const SESSIONS_LOCK_NAME: &str = ".sessions.lock";

pub struct LockGuard {
    #[allow(dead_code)]
    file: std::fs::File,
}

#[cfg(unix)]
impl Drop for LockGuard {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(windows)]
mod win_lock {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    const ERROR_LOCK_VIOLATION: i32 = 33;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            h_file: *mut c_void,
            dw_flags: u32,
            dw_reserved: u32,
            n_bytes_low: u32,
            n_bytes_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn UnlockFileEx(
            h_file: *mut c_void,
            dw_reserved: u32,
            n_bytes_low: u32,
            n_bytes_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
    }

    pub fn try_lock(file: &std::fs::File) -> Result<(), (bool, std::io::Error)> {
        let mut ov = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: std::ptr::null_mut(),
        };
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut ov,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            let err = std::io::Error::last_os_error();
            let busy = err.raw_os_error() == Some(ERROR_LOCK_VIOLATION);
            Err((busy, err))
        }
    }

    pub fn unlock(file: &std::fs::File) {
        let mut ov = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: std::ptr::null_mut(),
        };
        unsafe {
            UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut ov);
        }
    }
}

#[cfg(windows)]
impl Drop for LockGuard {
    fn drop(&mut self) {
        win_lock::unlock(&self.file);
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
    let busy_msg = || {
        if name == SESSIONS_LOCK_NAME {
            format!(
                "Another stharness daemon is using the sessions directory {}: stop it or choose a separate sessions directory",
                dir.display()
            )
        } else {
            format!(
                "Another stharness daemon is already running on the state in {}: stop it first, or pass --home to use another state directory",
                dir.display()
            )
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
                return Err(busy_msg());
            }
            return Err(format!("Lock {}: {}", path.display(), err));
        }
    }
    #[cfg(windows)]
    {
        if let Err((busy, err)) = win_lock::try_lock(&file) {
            if busy {
                return Err(busy_msg());
            }
            return Err(format!("Lock {}: {}", path.display(), err));
        }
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
