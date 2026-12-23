//! Uploads: pasted or dropped files kept in the state directory. Each upload
//! gets a directory of its own so it can keep a name a person can read while
//! remaining inside the uploads root.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::store::files::new_file_id;
use crate::Result as CrateResult;

/// How long a pasted file is kept. It is read when the message is sent,
/// moments after it is written, so anything older was abandoned.
pub const UPLOAD_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

/// Keeps a name inside what a filesystem takes. A longer one is cut down,
/// extension kept, since that is what the composer draws.
pub const MAX_UPLOAD_NAME: usize = 64;

pub struct Uploads {
    dir: PathBuf,
    mu: Mutex<()>,
}

pub fn open_uploads(dir: &std::path::Path) -> CrateResult<Uploads> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir).map_err(|_| {
        format!(
            "Create {}: check the permissions on its parent",
            dir.display()
        )
    })?;
    Ok(Uploads {
        dir: dir.to_path_buf(),
        mu: Mutex::new(()),
    })
}

impl Uploads {
    /// Save writes data under name and returns the path to it. The name comes
    /// from a browser, so it is reduced to its last element before being
    /// joined.
    pub fn save(&self, name: &str, data: &[u8]) -> CrateResult<String> {
        let _g = self.mu.lock().unwrap();
        let mut base = clean_base(name);
        if base.is_empty() || base == "." || base == "/" {
            base = "Pasted file".to_string();
        }
        let base = trim_name(&base);
        let mut dir = self.dir.join(new_file_id());
        while dir.exists() {
            dir = self.dir.join(new_file_id());
        }
        let mut db = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            db.mode(0o700);
        }
        db.create(&dir)
            .map_err(|e| format!("Store the pasted file: {}", e))?;
        let path = dir.join(&base);
        if let Err(e) = write_private(&path, data) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("Store the pasted file: {}", e).into());
        }
        Ok(path.to_string_lossy().to_string())
    }

    /// Prune drops what earlier pastes left behind.
    pub fn prune(&self) {
        self.prune_with_life(UPLOAD_LIFE);
    }

    pub(crate) fn prune_with_life(&self, life: Duration) {
        let _g = self.mu.lock().unwrap();
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.flatten() {
            let Ok(info) = e.metadata() else {
                continue;
            };
            let Ok(modified) = info.modified() else {
                continue;
            };
            let age = std::time::SystemTime::now()
                .duration_since(modified)
                .unwrap_or(Duration::ZERO);
            if age < life {
                continue;
            }
            let _ = std::fs::remove_dir_all(e.path());
            // An entry that is a file rather than an upload directory is left
            // clean as well when it ages out.
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(data)?;
    f.flush()
}

fn clean_base(name: &str) -> String {
    // filepath.Base(filepath.Clean("/" + name)): clean the joined path from
    // the filesystem root and keep its last element.
    let mut stack: Vec<&str> = Vec::new();
    for seg in name.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    stack.last().map(|s| s.to_string()).unwrap_or_default()
}

/// trimName cuts a long name so the extension survives, matching the Go
/// upload naming rule.
pub fn trim_name(name: &str) -> String {
    if name.len() <= MAX_UPLOAD_NAME {
        return name.to_string();
    }
    let mut ext = "";
    if let Some(pos) = name.rfind('.') {
        let candidate = &name[pos..];
        if candidate.len() <= 8 {
            ext = candidate;
        }
    }
    let cap = MAX_UPLOAD_NAME - ext.len();
    let mut cut = cap;
    while cut > 0 && !name.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{}", &name[..cut], ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_in_own_directory_under_base_name() {
        let root = std::env::temp_dir().join(format!("st-uploads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let u = open_uploads(&root).unwrap();
        let a = u.save("note.txt", b"one").unwrap();
        let b = u.save("note.txt", b"two").unwrap();
        assert_eq!(
            std::path::Path::new(&a)
                .file_name()
                .unwrap()
                .to_string_lossy(),
            "note.txt"
        );
        assert_eq!(
            std::path::Path::new(&b)
                .file_name()
                .unwrap()
                .to_string_lossy(),
            "note.txt"
        );
        assert_ne!(a, b);
        let pa = std::path::Path::new(&a);
        let pb = std::path::Path::new(&b);
        assert_eq!(pa.parent().unwrap().parent().unwrap(), root.as_path());
        assert_eq!(pb.parent().unwrap().parent().unwrap(), root.as_path());
        assert_eq!(std::fs::read(&a).unwrap(), b"one");
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn browser_name_cannot_escape_uploads_root() {
        let root = std::env::temp_dir().join(format!("st-uploads-esc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let u = open_uploads(&root).unwrap();
        let p = u.save("../../escape.txt", b"x").unwrap();
        let path = std::path::Path::new(&p);
        assert_eq!(path.file_name().unwrap().to_string_lossy(), "escape.txt");
        assert_eq!(path.parent().unwrap().parent().unwrap(), root.as_path());
        let p2 = u.save("..", b"x").unwrap();
        assert_eq!(
            std::path::Path::new(&p2)
                .file_name()
                .unwrap()
                .to_string_lossy(),
            "Pasted file"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trim_keeps_extension_and_prune_drops_old_entries() {
        let long = format!("{}.png", "a".repeat(100));
        let trimmed = trim_name(&long);
        assert_eq!(trimmed.len(), MAX_UPLOAD_NAME);
        assert!(trimmed.ends_with(".png"));

        let root = std::env::temp_dir().join(format!("st-uploads-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let u = open_uploads(&root).unwrap();
        let p = u.save("old.txt", b"old").unwrap();
        assert!(std::path::Path::new(&p).exists());
        u.prune();
        assert!(std::path::Path::new(&p).exists(), "fresh upload kept");
        u.prune_with_life(Duration::ZERO);
        assert!(!std::path::Path::new(&p).exists(), "old upload pruned");
        let _ = std::fs::remove_dir_all(&root);
    }
}
