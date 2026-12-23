//! Atomic file replacement: temp file in the same directory, fsync, rename.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(1);

pub fn write_atomic(path: impl AsRef<Path>, data: &[u8], perm: u32) -> Result<(), String> {
    write_atomic_inner(path.as_ref(), data, perm, true)
}

pub fn write_atomic_nosync(path: impl AsRef<Path>, data: &[u8], perm: u32) -> Result<(), String> {
    write_atomic_inner(path.as_ref(), data, perm, false)
}

fn write_atomic_inner(path: &Path, data: &[u8], perm: u32, sync: bool) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let base = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(
        ".tmp-{}-{}-{}-{}",
        base,
        std::process::id(),
        nanos,
        seq
    ));
    let wrap = |e: std::io::Error| {
        format!(
            "Write {}: {}: check the permissions on the state directory",
            path.display(),
            e
        )
    };
    let result = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        #[cfg(unix)]
        f.set_permissions(fs::Permissions::from_mode(perm))?;
        #[cfg(not(unix))]
        let _ = perm;
        f.write_all(data)?;
        if sync {
            f.sync_all()?;
        }
        drop(f);
        if let Err(e) = fs::rename(&tmp, path) {
            #[cfg(windows)]
            {
                let _ = fs::remove_file(path);
                fs::rename(&tmp, path).map_err(|_| e)?;
            }
            #[cfg(not(windows))]
            return Err(e);
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            if sync {
                if let Ok(d) = File::open(dir) {
                    let _ = d.sync_all();
                }
            }
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(wrap(e))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_content_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("st-atomic-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");
        write_atomic(&p, b"one", 0o600).unwrap();
        write_atomic(&p, b"two", 0o600).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        let temps: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp-"))
            .collect();
        assert!(temps.is_empty());
        #[cfg(unix)]
        {
            let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fails_on_missing_directory() {
        let err = write_atomic("/nonexistent-dir-xyz/file", b"x", 0o600).unwrap_err();
        assert!(err.starts_with("Write "));
    }
}
