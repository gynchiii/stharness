//! edit changes text inside a file: accepts either a batch `edits` array
//! (applied in order) or a single flat `old_string`/`new_string` replacement.
//! A file with CRLF endings throughout matches with them folded and is written
//! back CRLF.

use crate::json::Value;
use crate::tools::{Result_, Runner};

struct Replacement {
    old_string: String,
    new_string: String,
    replace_all: bool,
}

impl Runner {
    pub fn edit_file(&self, args: &Value) -> std::result::Result<Result_, String> {
        let path_arg = args.opt_str("path").unwrap_or_default();
        if path_arg.is_empty() {
            return Err("edit needs a path".into());
        }
        let mut edits: Vec<Replacement> = Vec::new();
        if let Some(arr) = args.get("edits").and_then(|v| v.as_arr()) {
            for item in arr {
                edits.push(Replacement {
                    old_string: item.opt_str("old_string").unwrap_or_default(),
                    new_string: item.opt_str("new_string").unwrap_or_default(),
                    replace_all: item.opt_bool("replace_all").unwrap_or(false),
                });
            }
        }
        if edits.is_empty() {
            let old_string = args.opt_str("old_string").unwrap_or_default();
            let new_string = args.opt_str("new_string").unwrap_or_default();
            let replace_all = args.opt_bool("replace_all").unwrap_or(false);
            if !old_string.is_empty() || !new_string.is_empty() {
                edits.push(Replacement {
                    old_string,
                    new_string,
                    replace_all,
                });
            }
        }
        if edits.is_empty() {
            return Err("edit needs edits or old_string: to create a file, use write".into());
        }
        if edits.len() == 1 {
            if edits[0].old_string.is_empty() {
                return Err("edit needs an old_string".into());
            }
            if edits[0].old_string == edits[0].new_string {
                return Err("old_string and new_string are the same: nothing would change".into());
            }
        }

        let path = self.resolve(&path_arg)?;
        let raw = std::fs::read(&path).map_err(|_| format!("{}: no such file", path_arg))?;
        if raw.contains(&0) {
            return Err(format!("{} looks like a binary file, not edited", path_arg));
        }
        let text = String::from_utf8_lossy(&raw).to_string();
        let crlf = text.contains("\r\n") && !text.replace("\r\n", "").contains('\n');
        let mut hay = if crlf {
            text.replace("\r\n", "\n")
        } else {
            text.clone()
        };

        let total = edits.len();
        let mut applied = 0usize;
        let mut places = 0usize;
        let mut last_line = 1usize;
        let mut last_old_lines = 0usize;
        let mut last_new_lines = 0usize;
        let mut failures: Vec<String> = Vec::new();

        for (idx, ed) in edits.iter().enumerate() {
            let num = idx + 1;
            if ed.old_string.is_empty() {
                failures.push(format!("edit {}: old_string is empty", num));
                continue;
            }
            if ed.old_string == ed.new_string {
                failures.push(format!(
                    "edit {}: old_string and new_string are the same",
                    num
                ));
                continue;
            }
            let (needle, repl) = if crlf {
                (
                    ed.old_string.replace("\r\n", "\n"),
                    ed.new_string.replace("\r\n", "\n"),
                )
            } else {
                (ed.old_string.clone(), ed.new_string.clone())
            };
            let occurrences = count_occurrences(&hay, &needle);
            if occurrences == 0 {
                failures.push(format!(
                    "edit {}: {} does not contain the old_string",
                    num, path_arg
                ));
                continue;
            }
            if !ed.replace_all && occurrences > 1 {
                let lines = lines_of(&hay, &needle);
                failures.push(format!(
                    "edit {}: {} has {} occurrences of the old_string, at lines {}: set replace_all or pick a longer old_string",
                    num,
                    path_arg,
                    occurrences,
                    lines.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")
                ));
                continue;
            }
            last_line = line_of(&hay, &needle).unwrap_or(1);
            last_old_lines = count_lines(&needle);
            last_new_lines = count_lines(&repl);
            hay = hay.replacen(&needle, &repl, occurrences);
            applied += 1;
            places += occurrences;
        }

        if applied == 0 {
            if total == 1 && !failures.is_empty() {
                let msg = failures[0]
                    .strip_prefix("edit 1: ")
                    .unwrap_or(&failures[0])
                    .to_string();
                return Err(msg);
            }
            return Err(failures.join("\n"));
        }

        let written = if crlf { hay.replace('\n', "\r\n") } else { hay };
        let perm = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::metadata(&path)
                    .map(|m| m.permissions().mode() & 0o777)
                    .unwrap_or(0o644)
            }
            #[cfg(not(unix))]
            {
                0o644u32
            }
        };
        if let Some(cb) = &self.before_modify {
            let rel = self.rel(&path);
            cb(&rel, &path);
        }
        crate::config::write_atomic_nosync(&path, written.as_bytes(), perm)
            .map_err(|e| format!("write {}: {}", path_arg, e))?;
        self.note_file(&path);
        let rel = self.rel(&path);
        let mut out = if total > 1 || places > 1 {
            format!(
                "edited {}: {} of {} replacements applied, in {} places",
                rel, applied, total, places
            )
        } else {
            format!(
                "edited {} at line {} (-{} +{})",
                rel, last_line, last_old_lines, last_new_lines
            )
        };
        if !failures.is_empty() {
            out.push_str("\nnot applied:\n");
            out.push_str(&failures.join("\n"));
        }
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
    if needle.is_empty() {
        return 0;
    }
    hay.matches(needle).count()
}

fn lines_of(hay: &str, needle: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut start = 0usize;
    while let Some(pos) = hay[start..].find(needle) {
        let abs = start + pos;
        let line = hay[..abs].bytes().filter(|&b| b == b'\n').count() + 1;
        out.push(line);
        start = abs + needle.len().max(1);
    }
    out
}

fn line_of(hay: &str, needle: &str) -> Option<usize> {
    hay.find(needle)
        .map(|pos| hay[..pos].bytes().filter(|&b| b == b'\n').count() + 1)
}

fn count_lines(s: &str) -> usize {
    if s.is_empty() {
        0
    } else {
        s.bytes().filter(|&b| b == b'\n').count() + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::{obj, s};

    #[test]
    fn edit_supports_batch_edits_and_flat_shape() {
        let root = std::env::temp_dir().join(format!("st-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        std::fs::write(&file, "alpha = 1\nbeta = 2\n").unwrap();

        let cfg = crate::config::defaults();
        let runner = Runner::new(root.to_str().unwrap(), &cfg);
        let res = runner
            .edit_file(&obj(vec![
                ("path", s("a.txt")),
                (
                    "edits",
                    Value::Arr(vec![
                        obj(vec![
                            ("old_string", s("alpha = 1")),
                            ("new_string", s("alpha = 10")),
                        ]),
                        obj(vec![
                            ("old_string", s("beta = 2")),
                            ("new_string", s("beta = 20")),
                        ]),
                    ]),
                ),
            ]))
            .unwrap();
        assert!(
            res.output.contains("2 of 2 replacements applied"),
            "{}",
            res.output
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "alpha = 10\nbeta = 20\n"
        );

        let flat = runner
            .edit_file(&obj(vec![
                ("path", s("a.txt")),
                ("old_string", s("alpha = 10")),
                ("new_string", s("alpha = 99")),
            ]))
            .unwrap();
        assert!(flat.output.contains("edited a.txt"), "{}", flat.output);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "alpha = 99\nbeta = 20\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
