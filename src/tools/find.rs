//! grep: search inside the project on the path guard, skipping links that
//! point outside it and the state folder.

use std::path::{Path, PathBuf};

use crate::json::Value;
use crate::tools::truncate::truncate;
use crate::tools::{Result_, Runner};

const FIND_MAX_FILES: usize = 200;
const FIND_MAX_MATCHES: usize = 200;
const CLIP: usize = 300;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    "vendor",
    ".venv",
    "target",
];

impl Runner {
    pub fn grep(&self, args: &Value) -> std::result::Result<Result_, String> {
        // Accept both `text` (documented in tool_grep.md) and `pattern`.
        let mut text_pat = args
            .opt_str("text")
            .filter(|s| !s.is_empty())
            .or_else(|| args.opt_str("pattern").filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let mut name = args.opt_str("name").unwrap_or_default();
        if text_pat == "*" {
            text_pat.clear();
            if name.is_empty() {
                name = "*".into();
            }
        }
        let inside = args.opt_str("path").unwrap_or_default();
        let target = if inside.is_empty() {
            self.root.clone()
        } else {
            self.resolve(&inside)?
        };
        let meta = std::fs::metadata(&target)
            .map_err(|_| format!("{}: no such file or folder", inside))?;
        let matcher = if text_pat.is_empty() {
            None
        } else {
            Some(SimpleRegex::new_case_insensitive(&text_pat)?)
        };
        let name_matcher = if name.is_empty() || name == "*" {
            None
        } else {
            Some(SimpleRegex::new_glob(&name)?)
        };

        let mut files: Vec<String> = Vec::new();
        let mut lines: Vec<(String, usize, String)> = Vec::new();
        let mut matches = 0usize;

        let mut scan_file = |p: &Path| {
            let rel = self.rel(&p.to_string_lossy());
            let base = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Some(nm) = &name_matcher {
                if !nm.matches(&base) {
                    return;
                }
            }
            if files.len() >= FIND_MAX_FILES {
                return;
            }
            if let Some(m) = &matcher {
                let Ok(text) = std::fs::read_to_string(p) else {
                    return;
                };
                if text.as_bytes().contains(&0) {
                    return;
                }
                let mut found = false;
                for (i, line) in text.lines().enumerate() {
                    if m.matches(line) {
                        found = true;
                        matches += 1;
                        if lines.len() < FIND_MAX_MATCHES {
                            lines.push((rel.clone(), i + 1, clip(line)));
                        }
                    }
                }
                if found {
                    files.push(rel);
                }
            } else {
                files.push(rel);
                matches += 1;
            }
        };

        if meta.is_file() {
            scan_file(Path::new(&target));
        } else {
            let explicit_path = !inside.is_empty();
            let mut stack = vec![PathBuf::from(&target)];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                let mut entries: Vec<_> = entries.flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                for e in entries {
                    let p = e.path();
                    let name_os = e.file_name();
                    let base = name_os.to_string_lossy();
                    let ft = match e.file_type() {
                        Ok(f) => f,
                        Err(_) => continue,
                    };
                    if ft.is_dir() {
                        if base == ".git" || (!explicit_path && SKIP_DIRS.contains(&base.as_ref()))
                        {
                            continue;
                        }
                        stack.push(p);
                        continue;
                    }
                    if ft.is_symlink() {
                        let real = crate::tools::path::real_path(&p.to_string_lossy());
                        if !crate::tools::path::within(Path::new(&self.root), Path::new(&real)) {
                            continue;
                        }
                    }
                    scan_file(&p);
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
            for (file, lineno, text) in &lines {
                if shown >= 100 {
                    out.push_str(&format!("... {} more matches\n", matches - shown));
                    break;
                }
                if file != &last_file {
                    out.push('\n');
                    out.push_str(file);
                    out.push_str(":\n");
                    last_file = file.clone();
                }
                out.push_str(&format!("  {}: {}\n", lineno, text.trim()));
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

#[derive(Debug, Clone)]
enum Atom {
    Any,
    Wild,
    Digit,
    Word,
    Space,
    Literal(char),
}

#[derive(Debug, Clone)]
struct Branch {
    anchored_start: bool,
    anchored_end: bool,
    atoms: Vec<Atom>,
}

/// Lightweight case-insensitive matcher supporting alternation (`|`), anchors
/// (`^`, `$`), wildcards (`*`, `.*`, `?`, `.`), escapes (`\[`, `\.`, `\d`, `\w`,
/// `\s`) and filename globs without pulling in a regex crate.
pub struct SimpleRegex {
    case_insensitive: bool,
    branches: Vec<Branch>,
}

impl SimpleRegex {
    pub fn new(pattern: &str) -> std::result::Result<SimpleRegex, String> {
        Self::compile(pattern, false, true)
    }

    pub fn new_case_insensitive(pattern: &str) -> std::result::Result<SimpleRegex, String> {
        Self::compile(pattern, true, false)
    }

    pub fn new_glob(pattern: &str) -> std::result::Result<SimpleRegex, String> {
        let anchored = format!("^{}$", pattern);
        Self::compile(&anchored, true, true)
    }

    fn compile(
        pattern: &str,
        case_insensitive: bool,
        glob_mode: bool,
    ) -> std::result::Result<SimpleRegex, String> {
        if pattern.is_empty() {
            return Err("empty pattern".into());
        }
        let mut raw_branches: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut escaped = false;
        for ch in pattern.chars() {
            if escaped {
                cur.push('\\');
                cur.push(ch);
                escaped = false;
                continue;
            }
            if ch == '\\' && !glob_mode {
                escaped = true;
                continue;
            }
            if ch == '|' && !glob_mode {
                raw_branches.push(std::mem::take(&mut cur));
                continue;
            }
            cur.push(ch);
        }
        if escaped {
            cur.push('\\');
        }
        raw_branches.push(cur);

        let mut branches = Vec::with_capacity(raw_branches.len());
        for raw in raw_branches {
            if raw.is_empty() {
                continue;
            }
            let mut s = raw.as_str();
            let anchored_start = s.starts_with('^');
            if anchored_start {
                s = &s[1..];
            }
            let anchored_end = s.ends_with('$') && !s.ends_with("\\$");
            if anchored_end && !s.is_empty() {
                s = &s[..s.len() - 1];
            }
            let chars: Vec<char> = s.chars().collect();
            let mut atoms = Vec::with_capacity(chars.len());
            let mut idx = 0usize;
            while idx < chars.len() {
                let c = chars[idx];
                if !glob_mode && c == '\\' && idx + 1 < chars.len() {
                    let next = chars[idx + 1];
                    match next {
                        'd' => atoms.push(Atom::Digit),
                        'w' => atoms.push(Atom::Word),
                        's' => atoms.push(Atom::Space),
                        lit => atoms.push(Atom::Literal(fold_char(lit, case_insensitive))),
                    }
                    idx += 2;
                    continue;
                }
                if glob_mode {
                    match c {
                        '*' => atoms.push(Atom::Wild),
                        '?' => atoms.push(Atom::Any),
                        lit => atoms.push(Atom::Literal(fold_char(lit, case_insensitive))),
                    }
                    idx += 1;
                    continue;
                }
                if c == '.' && idx + 1 < chars.len() && chars[idx + 1] == '*' {
                    atoms.push(Atom::Wild);
                    idx += 2;
                    continue;
                }
                if c == '.' && idx + 1 < chars.len() && chars[idx + 1] == '+' {
                    atoms.push(Atom::Any);
                    atoms.push(Atom::Wild);
                    idx += 2;
                    continue;
                }
                match c {
                    '.' | '?' => atoms.push(Atom::Any),
                    '*' => atoms.push(Atom::Wild),
                    lit => atoms.push(Atom::Literal(fold_char(lit, case_insensitive))),
                }
                idx += 1;
            }
            branches.push(Branch {
                anchored_start,
                anchored_end,
                atoms,
            });
        }
        if branches.is_empty() {
            return Err("empty pattern".into());
        }
        Ok(SimpleRegex {
            case_insensitive,
            branches,
        })
    }

    pub fn matches(&self, text: &str) -> bool {
        let chars: Vec<char> = text
            .chars()
            .map(|c| fold_char(c, self.case_insensitive))
            .collect();
        self.branches.iter().any(|b| branch_matches(b, &chars))
    }
}

fn fold_char(c: char, ci: bool) -> char {
    if ci {
        c.to_ascii_lowercase()
    } else {
        c
    }
}

fn branch_matches(b: &Branch, chars: &[char]) -> bool {
    if b.anchored_start {
        return match_from(&b.atoms, b.anchored_end, 0, chars, 0);
    }
    for i in 0..=chars.len() {
        if match_from(&b.atoms, b.anchored_end, 0, chars, i) {
            return true;
        }
    }
    false
}

fn match_from(atoms: &[Atom], anchored_end: bool, pi: usize, chars: &[char], ci: usize) -> bool {
    if pi == atoms.len() {
        return !anchored_end || ci == chars.len();
    }
    match atoms[pi] {
        Atom::Wild => {
            for skip in ci..=chars.len() {
                if match_from(atoms, anchored_end, pi + 1, chars, skip) {
                    return true;
                }
            }
            false
        }
        Atom::Any => ci < chars.len() && match_from(atoms, anchored_end, pi + 1, chars, ci + 1),
        Atom::Digit => {
            ci < chars.len()
                && chars[ci].is_ascii_digit()
                && match_from(atoms, anchored_end, pi + 1, chars, ci + 1)
        }
        Atom::Word => {
            ci < chars.len()
                && (chars[ci].is_ascii_alphanumeric() || chars[ci] == '_')
                && match_from(atoms, anchored_end, pi + 1, chars, ci + 1)
        }
        Atom::Space => {
            ci < chars.len()
                && chars[ci].is_whitespace()
                && match_from(atoms, anchored_end, pi + 1, chars, ci + 1)
        }
        Atom::Literal(want) => {
            ci < chars.len()
                && chars[ci] == want
                && match_from(atoms, anchored_end, pi + 1, chars, ci + 1)
        }
    }
}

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
    use crate::json::{obj, s};

    #[test]
    fn glob_regex_matches() {
        let r = SimpleRegex::new("*.rs").unwrap();
        assert!(r.matches("foo.rs"));
        assert!(!r.matches("foo.go"));
    }

    #[test]
    fn grep_supports_single_file_text_alternation_escapes_and_line_numbers() {
        let root = std::env::temp_dir().join(format!("st-grep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let log = root.join("prod.log");
        std::fs::write(
            &log,
            "ok line\nWARN something happened\n[payments]\nERROR boom\n",
        )
        .unwrap();

        let cfg = crate::config::defaults();
        let runner = Runner::new(root.to_str().unwrap(), &cfg);
        let res = runner
            .grep(&obj(vec![
                ("text", s("error|warn")),
                ("path", s("prod.log")),
            ]))
            .unwrap();
        assert!(
            res.output.contains("2: WARN something happened"),
            "{}",
            res.output
        );
        assert!(res.output.contains("4: ERROR boom"), "{}", res.output);

        let esc = runner
            .grep(&obj(vec![
                ("text", s(r"\[payments\]")),
                ("path", s("prod.log")),
            ]))
            .unwrap();
        assert!(esc.output.contains("3: [payments]"), "{}", esc.output);
        let _ = std::fs::remove_dir_all(&root);
    }
}
