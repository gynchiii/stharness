//! Uploads: pasted or dropped files kept in the state directory.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::Result as CrateResult;

pub struct Uploads {
    dir: PathBuf,
    mu: Mutex<()>,
}

pub fn open_uploads(dir: &std::path::Path) -> CrateResult<Uploads> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Create {}: {}", dir.display(), e))?;
    Ok(Uploads {
        dir: dir.to_path_buf(),
        mu: Mutex::new(()),
    })
}

impl Uploads {
    /// Save one upload under a trimmed name; a clash gains a suffix.
    pub fn save(&self, name: &str, data: &[u8]) -> CrateResult<String> {
        let _g = self.mu.lock().unwrap();
        let base = trim_name(name);
        let mut candidate = base.clone();
        let mut n = 1;
        while self.dir.join(&candidate).exists() {
            let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(&base);
            let ext = base
                .rsplit_once('.')
                .map(|(_, e)| format!(".{}", e))
                .unwrap_or_default();
            candidate = format!("{}-{}{}", stem, n, ext);
            n += 1;
        }
        let path = self.dir.join(&candidate);
        std::fs::write(&path, data).map_err(|e| format!("Write {}: {}", path.display(), e))?;
        Ok(path.to_string_lossy().to_string())
    }
}

pub fn trim_name(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name).trim();
    let base = if base.is_empty() || base == "." || base == ".." {
        "upload".to_string()
    } else {
        base.to_string()
    };
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.chars().count() > 80 {
        cleaned.chars().take(80).collect()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_dedupes_names() {
        let dir = std::env::temp_dir().join(format!("st-uploads-{}", std::process::id()));
        let u = open_uploads(&dir).unwrap();
        let a = u.save("note.txt", b"one").unwrap();
        let b = u.save("note.txt", b"two").unwrap();
        assert!(a.ends_with("note.txt"));
        assert!(b.ends_with("note-1.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
