//! grep: search inside the project on the path guard, skipping links that
//! point outside it and the state folder.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::json::Value;
use crate::tools::truncate::truncate;
use crate::tools::{Result_, Runner};

/// Bounds matching ripgrep-style searches: one page of results by default,
/// a hard time and file budget, and a cap on how much of one file is scanned.
const DEFAULT_SEARCH_LIMIT: usize = 100;
const MAX_SEARCH_LIMIT: usize = 200;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_SCAN_FILES: usize = 50_000;
const MAX_SEARCH_FILE_BYTES: u64 = 2 << 20;
const MAX_MATCH_LINE_CHARS: usize = 2_000;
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
    pub fn grep(
        &self,
        args: &Value,
        cancel: &Arc<AtomicBool>,
    ) -> std::result::Result<Result_, String> {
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
        let limit = args
            .opt_int("limit")
            .unwrap_or(DEFAULT_SEARCH_LIMIT as i64)
            .clamp(1, MAX_SEARCH_LIMIT as i64) as usize;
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

        let started = Instant::now();
        let mut scanned_files = 0usize;
        let mut skipped_large = 0usize;
        let mut files: Vec<String> = Vec::new();
        let mut lines: Vec<(String, usize, String)> = Vec::new();
        let mut truncated = false;

        let mut scan_file = |p: &Path| -> std::result::Result<bool, String> {
            check_search(cancel, started)?;
            let rel = self.rel(&p.to_string_lossy());
            let base = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Some(nm) = &name_matcher {
                if !nm.matches(&base) {
                    return Ok(false);
                }
            }
            scanned_files += 1;
            if scanned_files > MAX_SCAN_FILES {
                return Err(format!(
                    "grep stopped after {} files: use a more specific path, name or pattern",
                    MAX_SCAN_FILES
                ));
            }
            let Some(m) = &matcher else {
                if files.len() >= limit {
                    truncated = true;
                    return Ok(true);
                }
                files.push(rel);
                return Ok(false);
            };
            let Ok(meta) = std::fs::metadata(p) else {
                return Ok(false);
            };
            if meta.len() > MAX_SEARCH_FILE_BYTES {
                skipped_large += 1;
                return Ok(false);
            }
            let Ok(text) = std::fs::read_to_string(p) else {
                return Ok(false);
            };
            if text.as_bytes().contains(&0) {
                return Ok(false);
            }
            let mut file_pushed = false;
            for (i, line) in text.lines().enumerate() {
                if i % 128 == 0 {
                    check_search(cancel, started)?;
                }
                let clipped_line: String;
                let hay = if line.chars().nth(MAX_MATCH_LINE_CHARS).is_some() {
                    clipped_line = line.chars().take(MAX_MATCH_LINE_CHARS).collect();
                    clipped_line.as_str()
                } else {
                    line
                };
                if m.matches(hay) {
                    if !file_pushed {
                        files.push(rel.clone());
                        file_pushed = true;
                    }
                    if lines.len() >= limit {
                        truncated = true;
                        return Ok(true);
                    }
                    lines.push((rel.clone(), i + 1, clip(line)));
                }
            }
            Ok(false)
        };

        if meta.is_file() {
            let _ = scan_file(Path::new(&target))?;
        } else {
            let explicit_path = !inside.is_empty();
            let mut stack = vec![PathBuf::from(&target)];
            'walk: while let Some(dir) = stack.pop() {
                check_search(cancel, started)?;
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                let mut entries: Vec<_> = entries.flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                for e in entries {
                    check_search(cancel, started)?;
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
                    if scan_file(&p)? {
                        break 'walk;
                    }
                }
            }
        }

        let mut out = String::new();
        if matcher.is_none() {
            for f in &files {
                out.push_str(f);
                out.push('\n');
            }
            if truncated {
                out.push_str(&format!(
                    "... results truncated: showing first {} files. Use a more specific path, name or limit.\n",
                    files.len()
                ));
            } else {
                out.push_str(&format!("{}\n", count(files.len(), "file", "files")));
            }
        } else if files.is_empty() {
            out.push_str("No matches.\n");
        } else {
            if truncated {
                out.push_str(&format!(
                    "more than {} matches in {}\n",
                    limit,
                    count(files.len(), "file", "files")
                ));
            } else {
                out.push_str(&format!(
                    "{} in {}\n",
                    count(lines.len(), "match", "matches"),
                    count(files.len(), "file", "files")
                ));
            }
            let mut last_file = String::new();
            for (file, lineno, text) in &lines {
                if file != &last_file {
                    out.push('\n');
                    out.push_str(file);
                    out.push_str(":\n");
                    last_file = file.clone();
                }
                out.push_str(&format!("  {}: {}\n", lineno, text.trim()));
            }
            if truncated {
                out.push_str(&format!(
                    "... results truncated: showing first {} matches. Use a more specific path, name or limit.\n",
                    lines.len()
                ));
            }
        }
        if skipped_large > 0 {
            out.push_str(&format!(
                "{} larger than {} MB skipped\n",
                count(skipped_large, "file", "files"),
                MAX_SEARCH_FILE_BYTES / (1 << 20)
            ));
        }
        let (output, byte_cut) = truncate(&out, self.output_limit);
        Ok(Result_ {
            output,
            truncated: truncated || byte_cut || skipped_large > 0,
            ..Default::default()
        })
    }
}

fn check_search(cancel: &AtomicBool, started: Instant) -> std::result::Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("grep stopped".into());
    }
    if started.elapsed() >= SEARCH_TIMEOUT {
        return Err(format!(
            "grep timed out after {} seconds: use a more specific path or pattern",
            SEARCH_TIMEOUT.as_secs()
        ));
    }
    Ok(())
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
    // A position table keeps wildcard matching linear in pattern times line
    // length, so repeated `.*` cannot backtrack exponentially on long lines.
    let n = chars.len();
    let mut cur = vec![false; n + 1];
    if b.anchored_start {
        cur[0] = true;
    } else {
        cur.fill(true);
    }
    for atom in &b.atoms {
        let mut next = vec![false; n + 1];
        if matches!(atom, Atom::Wild) {
            let mut any = false;
            for j in 0..=n {
                any = any || cur[j];
                next[j] = any;
            }
        } else {
            for j in 0..n {
                if cur[j] && atom_matches(atom, chars[j]) {
                    next[j + 1] = true;
                }
            }
        }
        cur = next;
    }
    if b.anchored_end {
        cur[n]
    } else {
        cur.into_iter().any(|x| x)
    }
}

fn atom_matches(atom: &Atom, c: char) -> bool {
    match atom {
        Atom::Any => true,
        Atom::Wild => false,
        Atom::Digit => c.is_ascii_digit(),
        Atom::Word => c.is_ascii_alphanumeric() || c == '_',
        Atom::Space => c.is_whitespace(),
        Atom::Literal(want) => c == *want,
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
        let cancel = Arc::new(AtomicBool::new(false));
        let res = runner
            .grep(
                &obj(vec![("text", s("error|warn")), ("path", s("prod.log"))]),
                &cancel,
            )
            .unwrap();
        assert!(
            res.output.contains("2: WARN something happened"),
            "{}",
            res.output
        );
        assert!(res.output.contains("4: ERROR boom"), "{}", res.output);

        let esc = runner
            .grep(
                &obj(vec![("text", s(r"\[payments\]")), ("path", s("prod.log"))]),
                &cancel,
            )
            .unwrap();
        assert!(esc.output.contains("3: [payments]"), "{}", esc.output);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn grep_stops_at_limit_and_marks_results_truncated() {
        let root = std::env::temp_dir().join(format!("st-grep-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let text: String = (1..=20).map(|i| format!("needle {}\n", i)).collect();
        std::fs::write(root.join("big.txt"), text).unwrap();
        let cfg = crate::config::defaults();
        let runner = Runner::new(root.to_str().unwrap(), &cfg);
        let cancel = Arc::new(AtomicBool::new(false));
        let res = runner
            .grep(
                &obj(vec![
                    ("text", s("needle")),
                    ("path", s("big.txt")),
                    ("limit", Value::Int(5)),
                ]),
                &cancel,
            )
            .unwrap();
        assert!(res.truncated, "{}", res.output);
        assert!(res.output.contains("needle 1"), "{}", res.output);
        assert!(res.output.contains("needle 5"), "{}", res.output);
        assert!(!res.output.contains("needle 6"), "{}", res.output);
        assert!(res.output.contains("results truncated"), "{}", res.output);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn grep_skips_large_files_and_reports_them() {
        let root = std::env::temp_dir().join(format!("st-grep-large-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut text = String::from("needle\n");
        text.push_str(&"x".repeat((MAX_SEARCH_FILE_BYTES as usize) + 8));
        std::fs::write(root.join("huge.txt"), text).unwrap();
        let cfg = crate::config::defaults();
        let runner = Runner::new(root.to_str().unwrap(), &cfg);
        let cancel = Arc::new(AtomicBool::new(false));
        let res = runner
            .grep(
                &obj(vec![("text", s("needle")), ("path", s("huge.txt"))]),
                &cancel,
            )
            .unwrap();
        assert!(res.truncated, "{}", res.output);
        assert!(
            res.output.contains("1 file larger than 2 MB skipped"),
            "{}",
            res.output
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn grep_stops_immediately_when_canceled() {
        let root = std::env::temp_dir().join(format!("st-grep-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "needle\n").unwrap();
        let cfg = crate::config::defaults();
        let runner = Runner::new(root.to_str().unwrap(), &cfg);
        let cancel = Arc::new(AtomicBool::new(true));
        let err = runner
            .grep(&obj(vec![("text", s("needle"))]), &cancel)
            .unwrap_err();
        assert_eq!(err, "grep stopped");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn greedy_regex_stays_linear_on_long_lines() {
        let regex = SimpleRegex::new_case_insensitive(".*a.*a.*a.*a.*b").unwrap();
        let line = "a".repeat(2_000);
        let started = Instant::now();
        assert!(!regex.matches(&line));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
