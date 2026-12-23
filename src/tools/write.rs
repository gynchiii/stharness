//! write replaces a file whole, creating parent folders, atomically, keeping
//! the existing file mode.

use crate::json::Value;
use crate::tools::diag;
use crate::tools::{Result_, Runner};

impl Runner {
    pub fn write_file(&self, args: &Value) -> std::result::Result<Result_, String> {
        let path_arg = args.opt_str("path").unwrap_or_default();
        if path_arg.is_empty() {
            return Err("write needs a path".into());
        }
        let content = args.opt_str("content").unwrap_or_default();
        let path = self.resolve(&path_arg)?;
        let mut verb = "wrote";
        let mut perm = 0o644u32;
        if let Ok(info) = std::fs::metadata(&path) {
            if info.is_dir() {
                return Err(format!("{} is a directory", path_arg));
            }
            verb = "replaced";
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                perm = info.permissions().mode() & 0o777;
            }
        }
        if let Some(cb) = &self.before_modify {
            let rel = self.rel(&path);
            cb(&rel, &path);
        }
        if let Some(parent) = std::path::Path::new(&path).parent() {
            std::fs::create_dir_all(parent).map_err(|_| {
                format!(
                    "create the folder for {}: check the permissions on the project",
                    path_arg
                )
            })?;
        }
        crate::config::write_atomic_nosync(&path, content.as_bytes(), perm)
            .map_err(|e| format!("write {}: {}", path_arg, e))?;
        self.note_file(&path);
        let lines = content.matches('\n').count()
            + usize::from(!content.is_empty() && !content.ends_with('\n'));
        let rel = self.rel(&path);
        let mut out = format!(
            "{} {} ({} bytes, {} lines)",
            verb,
            rel,
            content.len(),
            lines
        );
        if let Some(note) = diag::check_file(&rel, &path, content.as_bytes(), &self.root) {
            out.push('\n');
            out.push_str(&note);
        }
        Ok(Result_ {
            output: out,
            ..Default::default()
        })
    }
}
