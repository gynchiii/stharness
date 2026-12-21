//! edit changes text inside a file: replace_all changes every occurrence;
//! without it a repeated old_string is refused with the lines it is on. A file
//! with CRLF endings throughout matches with them folded and is written back CRLF.

use crate::json::Value;
use crate::tools::{Result_, Runner};

impl Runner {
    pub fn edit_file(&self, args: &Value) -> std::result::Result<Result_, String> {
        let path_arg = args.opt_str("path").unwrap_or_default();
        if path_arg.is_empty() {
            return Err("edit needs a path".into());
        }
        let old_string = args.opt_str("old_string").unwrap_or_default();
        let new_string = args.opt_str("new_string").unwrap_or_default();
        let replace_all = args.opt_bool("replace_all").unwrap_or(false);
        if old_string.is_empty() {
            return Err("edit needs an old_string".into());
        }
        if old_string == new_string {
            return Err("old_string and new_string are the same: nothing would change".into());
        }
        let path = self.resolve(&path_arg)?;
        let raw = std::fs::read(&path).map_err(|_| format!("{}: no such file", path_arg))?;
        if raw.contains(&0) {
            return Err(format!("{} looks like a binary file, not edited", path_arg));
        }
        let text = String::from_utf8_lossy(&raw).to_string();
        let crlf = text.contains("\r\n") && text.replace("\r\n", "").find('\n').is_none();
        let (hay, needle, repl) = if crlf {
            (
                text.replace("\r\n", "\n"),
                old_string.replace("\r\n", "\n"),
                new_string.replace("\r\n", "\n"),
            )
        } else {
            (text.clone(), old_string.clone(), new_string.clone())
        };
        let occurrences = count_occurrences(&hay, &needle);
        if occurrences == 0 {
            return Err(format!("{} does not contain the old_string", path_arg));
        }
        let updated = if replace_all || occurrences == 1 {
            hay.replacen(&needle, &repl, occurrences)
        } else {
            let lines = lines_of(&hay, &needle);
            return Err(format!(
                "{} has {} occurrences of the old_string, at lines {}: set replace_all or pick a longer old_string",
                path_arg,
                occurrences,
                lines.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")
            ));
        };
        let written = if crlf {
            updated.replace('\n', "\r\n")
        } else {
            updated
        };
        use std::os::unix::fs::PermissionsExt;
        let perm = std::fs::metadata(&path)
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0o644);
        if let Some(cb) = &self.before_modify {
            let rel = self.rel(&path);
            cb(&rel, &path);
        }
        crate::config::write_atomic_nosync(&path, written.as_bytes(), perm)
            .map_err(|e| format!("write {}: {}", path_arg, e))?;
        self.note_file(&path);
        let rel = self.rel(&path);
        let mut out = if replace_all && occurrences > 1 {
            format!(
                "edited {}: {} of {} replacements applied, in {} places",
                rel, occurrences, occurrences, occurrences
            )
        } else if replace_all {
            format!(
                "edited {} in 1 place, at line {}",
                rel,
                line_of(&hay, &needle).unwrap_or(1)
            )
        } else {
            format!(
                "edited {} at line {} (-{} +{})",
                rel,
                line_of(&hay, &needle).unwrap_or(1),
                count_lines(&needle),
                count_lines(&repl)
            )
        };
        if let Some(note) =
            crate::tools::diag::check_file(&rel, &path, written.as_bytes(), &self.root)
        {
            out.push('\n');
            out.push_str(&note);
        }
        Ok(Result_ {
            output: out,
            ..Default::default()
        })
    }
}

fn count_occurrences(hay: &str, needle: &str) -> usize {
    hay.match_indices(needle).count()
}

fn lines_of(hay: &str, needle: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, _) in hay.match_indices(needle) {
        out.push(hay[..i].matches('\n').count() + 1);
    }
    out
}

fn line_of(hay: &str, needle: &str) -> Option<usize> {
    hay.find(needle).map(|i| hay[..i].matches('\n').count() + 1)
}

fn count_lines(s: &str) -> usize {
    if s.is_empty() {
        0
    } else {
        s.lines().count()
    }
}
