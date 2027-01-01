//! read: numbered lines from a text file in the project, with offset and limit,
//! binary detection and a note at what it left. A line longer than the clip is
//! cut on a char boundary so multibyte text never panics the turn.

use crate::json::Value;
use crate::tools::truncate::{looks_binary, truncate};
use crate::tools::{Result_, Runner};

const MAX_READABLE_FILE: u64 = 64 << 20;
const MAX_LINE_BYTES: usize = 2000;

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
            let text = clip_line(lines[i], MAX_LINE_BYTES);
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

/// Keep at most max bytes of one line, backing up to a char boundary, and
/// mark the cut so the model knows the line continues.
fn clip_line(line: &str, max: usize) -> String {
    if line.len() <= max {
        return line.to_string();
    }
    let mut at = max;
    while at > 0 && !line.is_char_boundary(at) {
        at -= 1;
    }
    format!("{}...", &line[..at])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::{obj, s};

    #[test]
    fn long_line_with_multibyte_text_is_clipped_on_a_char_boundary() {
        let root = std::env::temp_dir().join(format!("st-readclip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Each run has three bytes, so byte 2000 lands inside one of them.
        let long: String = "\u{e1}\u{bb}\u{8b}".repeat(1000);
        std::fs::write(root.join("long.txt"), format!("{}\nshort\n", long)).unwrap();
        let cfg = crate::config::defaults();
        let runner = Runner::new(root.to_str().unwrap(), &cfg);
        let res = runner
            .read_file(&obj(vec![("path", s("long.txt"))]))
            .unwrap();
        assert!(res.output.contains("1\t"), "{}", res.output);
        assert!(res.output.contains("..."), "{}", res.output);
        assert!(res.output.contains("2\tshort"), "{}", res.output);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clip_line_keeps_short_lines_and_cuts_long_ascii() {
        assert_eq!(clip_line("hello", 10), "hello");
        assert_eq!(
            clip_line(&"a".repeat(20), 10),
            format!("{}...", "a".repeat(10))
        );
    }
}
