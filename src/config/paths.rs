//! Paths under the state directory and the environment override.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub config: PathBuf,
    pub allowlist: PathBuf,
    pub mcp: PathBuf,
    pub memory: PathBuf,
    pub routines: PathBuf,
    pub sessions: PathBuf,
    pub files: PathBuf,
    pub uploads: PathBuf,
    pub log: PathBuf,
    pub token: PathBuf,
    pub url: PathBuf,
}

/// Honours $STHARNESS_HOME and otherwise puts the state beside the user's home.
pub fn discover_paths() -> Result<Paths, String> {
    if let Ok(h) = std::env::var("STHARNESS_HOME") {
        if !h.is_empty() {
            let abs = std::fs::canonicalize(&h)
                .or_else(|_| std::path::absolute(&h))
                .map_err(|_| format!("Resolve $STHARNESS_HOME {}: give it an absolute path", h))?;
            return Ok(discover_paths_in(&abs));
        }
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("USERPROFILE").ok().filter(|h| !h.is_empty()))
        .ok_or_else(|| {
            "Find your home directory: set $STHARNESS_HOME to the state directory you want"
                .to_string()
        })?;
    Ok(discover_paths_in(&Path::new(&home).join(".stharness")))
}

pub fn discover_paths_in(home: impl Into<PathBuf>) -> Paths {
    let home = home.into();
    Paths {
        config: home.join("config.json"),
        allowlist: home.join("allowlist.json"),
        mcp: home.join("mcp.json"),
        memory: home.join("memory.md"),
        routines: home.join("routines.json"),
        sessions: home.join("sessions"),
        files: home.join("files"),
        uploads: home.join("uploads"),
        log: home.join("log"),
        token: home.join("token"),
        url: home.join("url"),
        home,
    }
}

impl Paths {
    /// Create the state directories at 0700. An existing directory is left
    /// alone, mode included.
    pub fn ensure_dirs(&self) -> Result<(), String> {
        for d in [
            &self.home,
            &self.sessions,
            &self.files,
            &self.uploads,
            &self.log,
        ] {
            let mut b = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            if let Err(e) = b.create(d) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(format!(
                        "Create {}: check the permissions on its parent",
                        d.display()
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_every_path_under_home() {
        let p = discover_paths_in("/tmp/st-home");
        let root = Path::new("/tmp/st-home");
        assert_eq!(p.config, root.join("config.json"));
        assert_eq!(p.sessions, root.join("sessions"));
        assert_eq!(p.routines, root.join("routines.json"));
    }
}
