//! @file and @/folder mentions in the composer.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

pub const MAX_MENTION_FILES: usize = 4000;
pub const MAX_MENTION_RESULTS: usize = 20;

/// A mention token ending at rune offset cursor: (start, end, query).
pub fn mention_token(input: &str, cursor: usize) -> Option<(usize, usize, String)> {
    let runes: Vec<char> = input.chars().collect();
    let cursor = cursor.min(runes.len());
    if cursor == 0 {
        return None;
    }
    let mut s = cursor;
    while s > 0 && !runes[s - 1].is_whitespace() {
        s -= 1;
    }
    if s == cursor {
        return None;
    }
    let mut at = s;
    while at < cursor && matches!(runes[at], '(' | '[' | '"' | '\'' | '`') {
        at += 1;
    }
    if at >= cursor || runes[at] != '@' {
        return None;
    }
    let mut e = cursor;
    while e < runes.len() && !runes[e].is_whitespace() {
        e += 1;
    }
    let query: String = runes[at + 1..cursor].iter().collect();
    Some((at, e, query))
}

/// Replaces runes[start..end] with "@relPath", adding a trailing space when
/// asked and none follows. Returns the new input and cursor.
pub fn apply_mention(
    input: &str,
    start: usize,
    end: usize,
    rel: &str,
    add_space: bool,
) -> (String, usize) {
    let runes: Vec<char> = input.chars().collect();
    let start = start.min(runes.len());
    let end = end.clamp(start, runes.len());
    let trail = if add_space && (end >= runes.len() || !runes[end].is_whitespace()) {
        " "
    } else {
        ""
    };
    let insert: Vec<char> = format!("@{}{}", rel, trail).chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(runes.len());
    out.extend_from_slice(&runes[..start]);
    out.extend_from_slice(&insert);
    out.extend_from_slice(&runes[end..]);
    let mut cur = start + insert.len();
    if add_space && trail.is_empty() && cur < out.len() {
        cur += 1;
    }
    (out.into_iter().collect(), cur)
}

fn skip_dir(name: &str) -> bool {
    // Only git metadata is kept out of mention suggestions. Gitignored files
    // and folders (target/, build/, hidden .env-style dirs) stay addressable
    // with @ just like tracked sources.
    name == ".git"
}

/// Walks a root up to limit entries breadth-first, folders with a trailing
/// slash included. Breadth-first keeps shallow project folders and files
/// ahead of the deep trees inside ignored build and dependency directories,
/// so those ignored paths remain reachable without crowding out the sources.
pub fn list_project_files(root: &str, limit: usize) -> Vec<String> {
    if root.is_empty() || limit == 0 {
        return Vec::new();
    }
    let base = PathBuf::from(root);
    let mut entries: Vec<String> = Vec::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    queue.push_back(base.clone());
    while let Some(dir) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut items: Vec<_> = rd.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for e in items {
            if entries.len() >= limit {
                break;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            let Ok(rel) = p.strip_prefix(&base) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let Ok(ft) = e.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if skip_dir(&name) {
                    continue;
                }
                entries.push(format!("{}/", rel));
                queue.push_back(p);
            } else {
                entries.push(rel);
            }
        }
        if entries.len() >= limit {
            break;
        }
    }
    entries.sort();
    entries
}

fn fuzzy_subseq(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hb = hay.as_bytes();
    let mut hi = 0usize;
    for nb in needle.bytes() {
        match hb[hi..].iter().position(|b| *b == nb) {
            Some(idx) => hi += idx + 1,
            None => return false,
        }
    }
    true
}

fn score_file_match(path: &str, q: &str) -> i32 {
    let is_dir = path.ends_with('/');
    let clean = path.trim_end_matches('/');
    let lp = path.to_lowercase();
    let lclean = clean.to_lowercase();
    let base = clean.rsplit('/').next().unwrap_or(clean).to_lowercase();
    if q.ends_with('/') {
        if lp.starts_with(q) && lp != q {
            let rest = &lp[q.len()..];
            let rest_clean = rest.trim_end_matches('/');
            if !rest_clean.contains('/') {
                return if is_dir { 95 } else { 90 };
            }
            return 65;
        }
        if lp == q {
            return 85;
        }
        return 0;
    }
    if base == q {
        100
    } else if base.starts_with(q) {
        80
    } else if lclean.starts_with(q) {
        70
    } else if base.contains(q) {
        60
    } else if lclean.contains(q) {
        45
    } else if fuzzy_subseq(&lclean, q) {
        25
    } else {
        0
    }
}

/// Rust-like scoring of project entries for the inline popup; a leading "/"
/// in the query filters folders only.
pub fn filter_mentions(entries: &[String], query: &str, limit: usize) -> Vec<(String, String)> {
    if entries.is_empty() || limit == 0 {
        return Vec::new();
    }
    let raw_q = query.trim().to_lowercase();
    let dirs_only = raw_q.starts_with('/');
    let q = raw_q.trim_start_matches('/');
    let mut hits: Vec<(String, i32, usize)> = Vec::new();
    for f in entries {
        let is_dir = f.ends_with('/');
        if dirs_only && !is_dir {
            continue;
        }
        let clean = f.trim_end_matches('/');
        let depth = clean.matches('/').count();
        if q.is_empty() {
            let sc = if is_dir { 2 } else { 1 };
            hits.push((f.clone(), sc, depth));
            continue;
        }
        let sc = score_file_match(f, q);
        if sc > 0 {
            hits.push((f.clone(), sc, depth));
        }
    }
    hits.sort_by(|a, b| {
        if q.is_empty() {
            a.2.cmp(&b.2).then(b.1.cmp(&a.1)).then(a.0.cmp(&b.0))
        } else {
            b.1.cmp(&a.1).then(a.2.cmp(&b.2)).then_with(|| {
                if !q.ends_with('/') && a.0.len() != b.0.len() {
                    a.0.len().cmp(&b.0.len())
                } else {
                    a.0.cmp(&b.0)
                }
            })
        }
    });
    hits.truncate(limit);
    hits.into_iter()
        .map(|(path, _, _)| {
            let is_dir = path.ends_with('/');
            let clean = path.trim_end_matches('/');
            let base = clean.rsplit('/').next().unwrap_or(clean);
            let parent = match clean.rsplit_once('/') {
                Some((p, _)) if !p.is_empty() => p.to_string(),
                _ => String::new(),
            };
            let desc = if is_dir {
                if parent.is_empty() {
                    "dir".into()
                } else {
                    format!("dir · {}", parent)
                }
            } else {
                parent
            };
            (path.clone(), desc)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_applies_tokens() {
        let (s, e, q) = mention_token("look at (@src/ma", 16).unwrap();
        assert_eq!((s, e, q.as_str()), (9, 16, "src/ma"));
        assert!(mention_token("mail me@host", 12).is_none());
        let (out, cur) = apply_mention("look at (@src/ma", 9, 16, "src/main.rs", true);
        assert_eq!(out, "look at (@src/main.rs ");
        assert_eq!(cur, 22);
    }

    #[test]
    fn filters_mentions_by_base_name() {
        let entries = vec![
            "src/".to_string(),
            "src/main.rs".to_string(),
            "README.md".to_string(),
        ];
        let got = filter_mentions(&entries, "main", 10);
        assert_eq!(got[0].0, "src/main.rs");
        let dirs = filter_mentions(&entries, "/", 10);
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0].0, "src/");
    }

    fn touch(root: &Path, rel: &str) {
        let full = root.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, b"x").unwrap();
    }

    #[test]
    fn includes_gitignored_and_hidden_folders_and_files() {
        let root = std::env::temp_dir().join(format!("st-mentions-ign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for rel in [
            ".git/config",
            ".gitignore",
            "ignored.txt",
            ".env",
            ".hidden/secret.txt",
            "target/debug/keep.rs",
            "build/out.txt",
            "dist/app.js",
            "node_modules/pkg/index.js",
            "vendor/lib.go",
            ".next/cache.json",
            "__pycache__/x.pyc",
            "venv/bin/python",
            ".venv/conf",
            "temp-prints/shot.png",
            "src/main.rs",
        ] {
            touch(&root, rel);
        }
        std::fs::write(
            root.join(".gitignore"),
            "ignored.txt\n.hidden/\ntarget/\nbuild/\n",
        )
        .unwrap();

        let entries = list_project_files(root.to_str().unwrap(), 100);
        for want in [
            ".gitignore",
            ".env",
            ".hidden/",
            ".hidden/secret.txt",
            "ignored.txt",
            "target/",
            "target/debug/",
            "target/debug/keep.rs",
            "build/",
            "build/out.txt",
            "dist/app.js",
            "node_modules/pkg/index.js",
            "vendor/lib.go",
            ".next/",
            "__pycache__/x.pyc",
            "venv/bin/python",
            ".venv/conf",
            "temp-prints/shot.png",
            "src/",
            "src/main.rs",
        ] {
            assert!(entries.contains(&want.to_string()), "missing {}", want);
        }
        assert!(
            !entries.iter().any(|e| e.starts_with(".git/")),
            "git metadata skipped"
        );

        let keep = filter_mentions(&entries, "keep", 10);
        assert_eq!(keep[0].0, "target/debug/keep.rs");
        let secret = filter_mentions(&entries, "secret", 10);
        assert_eq!(secret[0].0, ".hidden/secret.txt");
        let shot = filter_mentions(&entries, "shot", 10);
        assert_eq!(shot[0].0, "temp-prints/shot.png");
        let dirs = filter_mentions(&entries, "/", 20);
        let names: Vec<&str> = dirs.iter().map(|(p, _)| p.as_str()).collect();
        for want in ["build/", "target/", ".hidden/", "src/"] {
            assert!(names.contains(&want), "@/ missing {}", want);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn breadth_first_keeps_shallow_sources_ahead_of_deep_ignored_trees() {
        let root = std::env::temp_dir().join(format!("st-mentions-bfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        touch(&root, "src/keep.rs");
        for i in 0..40 {
            touch(&root, &format!("target/debug/deep/f{:02}.o", i));
        }
        let entries = list_project_files(root.to_str().unwrap(), 20);
        assert!(entries.contains(&"src/keep.rs".to_string()));
        assert!(entries.contains(&"src/".to_string()));
        assert!(entries.contains(&"target/".to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }
}
