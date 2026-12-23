//! The path guard: resolve to an absolute path, follow existing links, refuse
//! the state directory and classify what lies outside the project.

use std::path::{Component, Path, PathBuf};

use super::Runner;

/// Split a clean absolute path into the longest existing prefix and the rest.
fn split_existing(p: &Path) -> (PathBuf, PathBuf) {
    let mut prefix = p.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if prefix.exists() {
            break;
        }
        match prefix.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                if !prefix.pop() {
                    break;
                }
            }
            None => break,
        }
    }
    tail.reverse();
    let mut out = PathBuf::from("");
    for part in tail {
        out.push(part);
    }
    (prefix, out)
}

/// True when p is base or lies under it. Both are clean and absolute.
pub fn within(base: &Path, p: &Path) -> bool {
    let Ok(rel) = p.strip_prefix(base) else {
        return false;
    };
    let _ = rel;
    // strip_prefix matches component-wise on the lexical path.
    true
}

pub fn clean_path(p: &str) -> PathBuf {
    let pb = Path::new(p);
    let mut out = PathBuf::new();
    for c in pb.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

/// Follow the links in the part of p that exists.
pub fn real_path(p: &str) -> String {
    let clean = clean_path(p);
    let (prefix, tail) = split_existing(&clean);
    match std::fs::canonicalize(&prefix) {
        Ok(real) => {
            let mut joined = real;
            joined.push(tail);
            joined.to_string_lossy().to_string()
        }
        Err(_) => clean.to_string_lossy().to_string(),
    }
}

impl Runner {
    /// Turn a tool path argument into an absolute path, relative ones taken
    /// from Root, or return the message the model is shown.
    pub fn resolve(&self, p: &str) -> std::result::Result<String, String> {
        if p.trim().is_empty() {
            return Err("path is empty".into());
        }
        if p.contains('\0') {
            return Err("path contains a null byte".into());
        }
        let arg = p;
        let joined = if p.starts_with('/') {
            p.to_string()
        } else {
            format!("{}/{}", self.root, p)
        };
        let clean = clean_path(&joined);
        let (prefix, tail) = split_existing(&clean);
        let real = std::fs::canonicalize(&prefix).unwrap_or(prefix);
        let resolved = if tail.as_os_str().is_empty() {
            real
        } else {
            real.join(tail)
        };
        let resolved_str = resolved.to_string_lossy().to_string();
        if !self.hidden.is_empty() && within(Path::new(&self.hidden), &resolved) {
            return Err(format!(
                "path is in the harness state folder, which no tool reaches: {}",
                arg
            ));
        }
        Ok(resolved_str)
    }

    /// resolve for what only the project may be read through.
    pub fn resolve_inside(&self, p: &str) -> std::result::Result<String, String> {
        let abs = self.resolve(p)?;
        if !within(Path::new(&self.root), Path::new(&abs)) {
            return Err(format!("path is outside the project: {}", p));
        }
        Ok(abs)
    }

    /// Whether a tool path argument lands outside the project.
    pub fn outside(&self, p: &str) -> bool {
        if p.trim().is_empty() || p.contains('\0') {
            return false;
        }
        let joined = if p.starts_with('/') {
            p.to_string()
        } else {
            format!("{}/{}", self.root, p)
        };
        let real = real_path(&joined);
        let rp = Path::new(&real);
        if within(Path::new(&self.root), rp) {
            return false;
        }
        if !self.spill.is_empty() && within(Path::new(&self.spill), rp) {
            return false;
        }
        if !self.hidden.is_empty() && within(Path::new(&self.hidden), rp) {
            return false;
        }
        true
    }

    /// resolve for tools that only read, which also reach the spill folder.
    pub fn resolve_read(&self, p: &str) -> std::result::Result<String, String> {
        if !self.spill.is_empty() && p.starts_with('/') && !p.contains('\0') {
            let real = real_path(p);
            if within(Path::new(&self.spill), Path::new(&real)) {
                return Ok(real);
            }
        }
        self.resolve(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::config;

    fn runner(root: &str) -> Runner {
        let mut cfg = config::defaults();
        cfg.shell = "/bin/sh".into();
        Runner::new(root, &cfg)
    }

    #[test]
    fn resolves_relative_and_classifies_outside() {
        let dir = std::env::temp_dir().join(format!("st-path-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let real = std::fs::canonicalize(&dir).unwrap();
        let r = runner(real.to_str().unwrap());
        let got = r.resolve("a.txt").unwrap();
        assert_eq!(
            std::path::Path::new(&got)
                .file_name()
                .unwrap()
                .to_string_lossy(),
            "a.txt"
        );
        assert!(!r.outside("a.txt"));
        assert!(r.outside("/etc/passwd"));
        assert!(r.resolve("").is_err());
        assert!(r.resolve_inside("../escape").is_err());
        assert!(within(&real.join("sub"), &real.join("sub/x")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hidden_state_folder_is_refused() {
        let dir = std::env::temp_dir().join(format!("st-path-hidden-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".st")).unwrap();
        let real = std::fs::canonicalize(&dir).unwrap();
        let r = runner(real.to_str().unwrap()).with_hidden(real.join(".st").to_str().unwrap());
        assert!(r.resolve(".st/x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
