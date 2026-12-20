//! read: numbered lines from a text file in the project, with offset and limit,
//! binary detection and a note at what it left.

use crate::json::Value;
use crate::tools::truncate::{looks_binary, truncate};
use crate::tools::{Result_, Runner};

const MAX_READABLE_FILE: u64 = 64 << 20;

impl Runner {
    pub fn read_file(&self, args: &Value) -> std::result::Result<Result_, String> {
        let path_arg = args.opt_str("path").unwrap_or_default();
        if path_arg.is_empty() {
            return Err("read needs a path".into());
        }
        let path = self.resolve_read(&path_arg)?;
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => return Err(format!("{}: no such file", path_arg)),
        };
        if meta.is_dir() {
            return Err(format!("{} is a directory", path_arg));
        }
        if meta.len() > MAX_READABLE_FILE {
            return Err(format!(
                "{} is {} MB, too large to read: use bash with sed -n to take a range of lines",
                path_arg,
                meta.len() / (1 << 20)
            ));
        }
        if meta.len() == 0 {
            self.note_file(&path);
            return Ok(Result_ {
                output: format!("{} is empty", path_arg),
                ..Default::default()
            });
        }
        let raw = std::fs::read(&path)
            .map_err(|_| format!("open {}: check the permissions on the file", path_arg))?;
        let sniff = &raw[..raw.len().min(8192)];
        if looks_binary(sniff) {
            return Err(format!("{} looks like a binary file, not read", path_arg));
        }
        self.note_file(&path);
        let text = String::from_utf8_lossy(&raw);
        let lines: Vec<&str> = split_lines(&text);
        let offset = args.opt_int("offset").unwrap_or(1).max(1) as usize;
        let limit = args.opt_int("limit").unwrap_or(2000).max(1) as usize;
        if offset > lines.len() && !lines.is_empty() {
            return Ok(Result_ {
                output: format!(
                    "{} has no line {}, the file has {} lines",
                    path_arg,
                    offset,
                    lines.len()
                ),
                ..Default::default()
            });
        }
        let mut out = String::new();
        let mut shown = 0usize;
        let mut i = offset - 1;
        while i < lines.len() && shown < limit {
            let line = 2000.min(lines[i].len());
            let text = if lines[i].len() > line {
                format!("{}...", &lines[i][..line])
            } else {
                lines[i].to_string()
            };
            out.push_str(&format!("{:>6}\t{}\n", i + 1, text));
            shown += 1;
            i += 1;
        }
        if i < lines.len() {
            if shown > 0 && i == lines.len() - 1 {
                out.push_str(&format!("... more lines follow, use offset {}\n", i + 1));
            } else {
                out.push_str(&format!(
                    "... {} more lines, use offset {}\n",
                    lines.len() - i,
                    i + 1
                ));
            }
        }
        let (output, truncated) = truncate(&out, self.output_limit);
        Ok(Result_ {
            output,
            truncated,
            ..Default::default()
        })
    }
}

fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') || text.is_empty() {
        lines.pop();
    }
    lines
}
