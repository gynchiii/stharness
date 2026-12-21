//! grep: search inside the project on the path guard, skipping links that
//! point outside it and the state folder.

use crate::json::Value;
use crate::tools::truncate::truncate;
use crate::tools::{Result_, Runner};

const FIND_MAX_FILES: usize = 200;
const FIND_MAX_MATCHES: usize = 200;
const CLIP: usize = 300;

impl Runner {
    pub fn grep(&self, args: &Value) -> std::result::Result<Result_, String> {
        let pattern = args.opt_str("pattern").unwrap_or_default();
        let name = args.opt_str("name").unwrap_or_default();
        let inside = args.opt_str("path").unwrap_or_default();
        let target = if inside.is_empty() {
            self.root.clone()
        } else {
            self.resolve(&inside)?
        };
        let matcher = if pattern.is_empty() {
            None
        } else {
            Some(SimpleRegex::new(&pattern)?)
        };
        let name_matcher = if name.is_empty() {
            None
        } else {
            Some(SimpleRegex::new(&name)?)
        };
        let mut files: Vec<String> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let mut matches = 0usize;
        let mut stack = vec![std::path::PathBuf::from(&target)];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<_> = entries.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let p = e.path();
                let rel = self.rel(&p.to_string_lossy());
                if rel.starts_with(".git/") || rel == ".git" {
                    continue;
                }
                let ft = match e.file_type() {
                    Ok(f) => f,
                    Err(_) => continue,
                };
                if ft.is_dir() {
                    stack.push(p);
                    continue;
                }
                if ft.is_symlink() {
                    let real = crate::tools::path::real_path(&p.to_string_lossy());
                    if !crate::tools::path::within(
                        std::path::Path::new(&self.root),
                        std::path::Path::new(&real),
                    ) {
                        continue;
                    }
                }
                if files.len() >= FIND_MAX_FILES {
                    continue;
                }
                let base = e.file_name().to_string_lossy().to_string();
                let name_ok = match &name_matcher {
                    Some(m) => m.matches(&base),
                    None => true,
                };
                if !name_ok {
                    continue;
                }
                if let Some(m) = &matcher {
                    let Ok(text) = std::fs::read_to_string(&p) else {
                        continue;
                    };
                    if text.as_bytes().contains(&0) {
                        continue;
                    }
                    let mut found = false;
                    for (i, line) in text.lines().enumerate() {
                        if m.matches(line) {
                            found = true;
                            matches += 1;
                            if lines.len() < FIND_MAX_MATCHES {
                                lines.push(format!("{}:{}: {}", rel, i + 1, clip(line)));
                            }
                        }
                    }
                    if found {
                        files.push(rel.clone());
                    }
                } else {
                    files.push(rel.clone());
                    matches += 1;
                }
            }
        }
        let mut out = String::new();
        if matcher.is_none() {
            for f in &files {
                out.push_str(f);
                out.push('\n');
            }
            out.push_str(&format!("{}\n", count(files.len(), "file", "files")));
        } else if files.is_empty() {
            out.push_str("No matches.\n");
        } else {
            out.push_str(&format!(
                "{} in {}\n",
                count(matches, "match", "matches"),
                count(files.len(), "file", "files")
            ));
            let mut shown = 0usize;
            let mut last_file = String::new();
            for line in &lines {
                let file = line.split(':').next().unwrap_or("");
                if shown >= 100 {
                    out.push_str(&format!("... {} more matches\n", matches - shown));
                    break;
                }
                if file != last_file {
                    out.push('\n');
                    out.push_str(file);
                    out.push_str(":\n");
                    last_file = file.to_string();
                }
                out.push_str(&format!(
                    "  {}\n",
                    line.splitn(3, ':').nth(2).unwrap_or("").trim()
                ));
                shown += 1;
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

fn clip(line: &str) -> String {
    let l: String = line.chars().take(CLIP).collect();
    l.trim_end().to_string()
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {}", one)
    } else {
        format!("{} {}", n, many)
    }
}

/// A small regex over the patterns grep accepts: *, ? and literals, plus a
/// leading ^ and trailing $.
pub struct SimpleRegex {
    anchored_start: bool,
    anchored_end: bool,
    parts: Vec<char>,
}

impl SimpleRegex {
    pub fn new(pattern: &str) -> std::result::Result<SimpleRegex, String> {
        if pattern.is_empty() {
            return Err("empty pattern".into());
        }
        let mut p = pattern;
        let anchored_start = p.starts_with('^');
        if anchored_start {
            p = &p[1..];
        }
        let anchored_end = p.ends_with('$');
        if anchored_end && p.len() > 0 {
            p = &p[..p.len() - 1];
        }
        Ok(SimpleRegex {
            anchored_start,
            anchored_end,
            parts: p.chars().collect(),
        })
    }

    pub fn matches(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        if self.anchored_start {
            return self.matches_at(&chars, 0);
        }
        for i in 0..=chars.len() {
            if self.matches_at(&chars, i) {
                return true;
            }
        }
        false
    }

    fn matches_at(&self, chars: &[char], start: usize) -> bool {
        let mut i = start;
        let mut pi = 0usize;
        while pi < self.parts.len() {
            match self.parts[pi] {
                '*' => {
                    // Try every run length.
                    for skip in i..=chars.len() {
                        if self.match_rest(pi + 1, chars, skip) {
                            return true;
                        }
                    }
                    return false;
                }
                '?' => {
                    if i >= chars.len() {
                        return self.anchored_end && pi + 1 == self.parts.len();
                    }
                    i += 1;
                    pi += 1;
                }
                c => {
                    if i >= chars.len() || chars[i] != c {
                        return false;
                    }
                    i += 1;
                    pi += 1;
                }
            }
        }
        if self.anchored_end {
            i == chars.len()
        } else {
            true
        }
    }

    fn match_rest(&self, pi: usize, chars: &[char], from: usize) -> bool {
        if pi == self.parts.len() {
            return !self.anchored_end || from == chars.len();
        }
        let mut p = pi;
        let mut i = from;
        while p < self.parts.len() {
            match self.parts[p] {
                '*' => {
                    for skip in i..=chars.len() {
                        if self.match_rest(p + 1, chars, skip) {
                            return true;
                        }
                    }
                    return false;
                }
                '?' => {
                    if i >= chars.len() {
                        return self.anchored_end && p + 1 == self.parts.len();
                    }
                    i += 1;
                    p += 1;
                }
                c => {
                    if i >= chars.len() || chars[i] != c {
                        return false;
                    }
                    i += 1;
                    p += 1;
                }
            }
        }
        !self.anchored_end || i == chars.len()
    }
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    "vendor",
    ".venv",
    "target",
];

/// Finds files under a project root matching every word of q, for the @
/// mention popup and the files picker. Ranked by matches in the base name,
/// then shortest path, then lexical order.
pub fn find_files(root: &str, q: &str, limit: usize) -> Result<Vec<String>, String> {
    let base = crate::tools::path::real_path(root);
    let words: Vec<String> = q
        .to_lowercase()
        .split_whitespace()
        .map(|w| w.to_string())
        .collect();
    let mut hits: Vec<(String, i32)> = Vec::new();
    let mut scanned = 0usize;
    let mut stack: Vec<(std::path::PathBuf, String)> =
        vec![(std::path::PathBuf::from(&base), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            let r = if rel.is_empty() {
                name.clone()
            } else {
                format!("{}/{}", rel, name)
            };
            let ft = match e.file_type() {
                Ok(f) => f,
                Err(_) => continue,
            };
            if ft.is_dir() {
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                subdirs.push((e.path(), r));
                continue;
            }
            scanned += 1;
            if scanned > 50_000 {
                break;
            }
            let lower = r.to_lowercase();
            let lname = name.to_lowercase();
            let mut rank = 0i32;
            let mut ok = true;
            for w in &words {
                if !lower.contains(w.as_str()) {
                    ok = false;
                    break;
                }
                if !lname.contains(w.as_str()) {
                    rank += 1;
                }
            }
            if !ok {
                continue;
            }
            if !words.is_empty() && lname.starts_with(words[words.len() - 1].as_str()) {
                rank -= 1;
            }
            hits.push((r, rank));
        }
        for (p, r) in subdirs.into_iter().rev() {
            stack.push((p, r));
        }
    }
    hits.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then(a.0.len().cmp(&b.0.len()))
            .then(a.0.cmp(&b.0))
    });
    Ok(hits.into_iter().take(limit).map(|h| h.0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_regex_matches() {
        let r = SimpleRegex::new("*.rs").unwrap();
        assert!(r.matches("main.rs"));
        assert!(!r.matches("main.go"));
        let r = SimpleRegex::new("*").unwrap();
        assert!(r.matches("anything"));
        let r = SimpleRegex::new("a?c").unwrap();
        assert!(r.matches("abc"));
        assert!(!r.matches("ac"));
    }
}
