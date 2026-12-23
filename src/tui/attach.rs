//! Attachment badges, dropped-file detection and host clipboard helpers for
//! the composer.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::tui::model::PendingAttachment;

const IMAGE_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".tiff", ".tif",
];

pub fn is_image_path(p: &str) -> bool {
    let lower = p.to_lowercase();
    IMAGE_EXTS.iter().any(|ext| lower.ends_with(ext))
}

/// Checks whether a bracketed paste consists solely of one or more existing
/// local file paths (such as files dragged from Finder into a terminal).
/// Returns None when the paste is ordinary text.
pub fn extract_dropped_paths(paste: &str) -> Option<Vec<String>> {
    let trimmed = paste.trim();
    if trimmed.is_empty() {
        return None;
    }
    let tokens = split_shell_paths(trimmed);
    if tokens.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for tok in tokens {
        let p = normalize_dropped_path(&tok);
        if p.is_empty() {
            return None;
        }
        let path = Path::new(&p);
        let Ok(info) = std::fs::metadata(path) else {
            return None;
        };
        if info.is_dir() {
            return None;
        }
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        out.push(abs.to_string_lossy().to_string());
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn normalize_dropped_path(tok: &str) -> String {
    let mut tok = tok.trim().to_string();
    if tok.is_empty() {
        return String::new();
    }
    if let Some(rest) = tok.strip_prefix("file://") {
        let stripped = rest.split('?').next().unwrap_or(rest);
        let path = if stripped.starts_with('/') {
            let decoded = percent_decode(stripped);
            if cfg!(windows)
                && decoded.len() >= 3
                && decoded.as_bytes()[0] == b'/'
                && decoded.as_bytes()[1].is_ascii_alphabetic()
                && decoded.as_bytes()[2] == b':'
            {
                decoded[1..].to_string()
            } else {
                decoded
            }
        } else if cfg!(windows)
            && stripped.len() >= 2
            && stripped.as_bytes()[0].is_ascii_alphabetic()
            && stripped.as_bytes()[1] == b':'
        {
            percent_decode(stripped)
        } else {
            match stripped.find('/') {
                Some(i) => percent_decode(&stripped[i..]),
                None => percent_decode(stripped),
            }
        };
        tok = path;
    }
    if let Some(rest) = tok.strip_prefix("~/") {
        if let Some(home) = std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .or_else(|| std::env::var("USERPROFILE").ok().filter(|h| !h.is_empty()))
        {
            tok = Path::new(&home).join(rest).to_string_lossy().to_string();
        }
    }
    let p = Path::new(&tok);
    if !p.is_absolute() {
        return String::new();
    }
    tok
}

/// Splits space-separated shell-escaped paths, handling backslash spaces and
/// single or double quotes as terminals format dragged files.
pub fn split_shell_paths(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut in_tok = false;
    for r in s.chars() {
        if escaped {
            if cfg!(windows) && r != ' ' && r != '"' && r != '\'' {
                cur.push('\\');
            }
            cur.push(r);
            escaped = false;
            in_tok = true;
            continue;
        }
        if quote == Some('\'') {
            if r == '\'' {
                quote = None;
            } else {
                cur.push(r);
            }
            continue;
        }
        if quote == Some('"') {
            if r == '"' {
                quote = None;
            } else if r == '\\' && !cfg!(windows) {
                escaped = true;
            } else {
                cur.push(r);
            }
            continue;
        }
        match r {
            '\\' => {
                escaped = true;
                in_tok = true;
            }
            '\'' | '"' => {
                quote = Some(r);
                in_tok = true;
            }
            ' ' | '\t' | '\n' | '\r' => {
                if in_tok {
                    out.push(std::mem::take(&mut cur));
                    in_tok = false;
                }
            }
            _ => {
                cur.push(r);
                in_tok = true;
            }
        }
    }
    if in_tok {
        out.push(cur);
    }
    out
}

/// All `[Image N]` and `[File N]` token spans as rune offsets inside input.
pub fn attach_rune_spans(input: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '[' {
            let kind_len = if chars[i + 1..].starts_with(&['I', 'm', 'a', 'g', 'e', ' ']) {
                Some(6)
            } else if chars[i + 1..].starts_with(&['F', 'i', 'l', 'e', ' ']) {
                Some(5)
            } else {
                None
            };
            if let Some(klen) = kind_len {
                let mut j = i + 1 + klen;
                let digit_start = j;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                if j > digit_start && j < chars.len() && chars[j] == ']' {
                    out.push((i, j + 1));
                    i = j + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// Span of an attachment token if cursor sits at its end or inside it, so one
/// Backspace removes the whole token atomically.
pub fn attach_span_touching_back(input: &str, cursor: usize) -> Option<(usize, usize)> {
    attach_rune_spans(input)
        .into_iter()
        .find(|&(lo, hi)| cursor > lo && cursor <= hi)
}

/// Span of an attachment token if cursor sits at its start or inside it, so
/// one Delete removes the whole token atomically.
pub fn attach_span_touching_forward(input: &str, cursor: usize) -> Option<(usize, usize)> {
    attach_rune_spans(input)
        .into_iter()
        .find(|&(lo, hi)| cursor >= lo && cursor < hi)
}

/// Moves cursor by dir (-1 or +1), jumping over attachment tokens as single
/// atomic units.
pub fn step_over_attach(input: &str, cursor: usize, dir: isize) -> usize {
    let n = input.chars().count() as isize;
    let next = (cursor as isize + dir).clamp(0, n) as usize;
    for (lo, hi) in attach_rune_spans(input) {
        if next > lo && next < hi {
            return if dir < 0 { lo } else { hi };
        }
    }
    next
}

/// Removes tokens no longer present in input from the pending attachment list.
pub fn prune_removed(attachments: &mut Vec<PendingAttachment>, input: &str) {
    if attachments.is_empty() {
        return;
    }
    attachments.retain(|a| input.contains(&a.tag));
}

// ---------- host clipboard ----------

fn run_output(cmd: &mut Command, _timeout: Duration) -> Option<Vec<u8>> {
    let out = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(out.stdout)
}

fn run_output_timeout(cmd: &mut Command, timeout: Duration) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut out = Vec::new();
                stdout.read_to_end(&mut out).ok()?;
                return Some(out);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn look_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let p = dir.join(name);
        let Ok(m) = std::fs::metadata(&p) else {
            continue;
        };
        if !m.is_dir() {
            return Some(p);
        }
    }
    None
}

fn temp_clip_path(ext: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "stharness-clip-{}-{}-{}{}",
        std::process::id(),
        nanos,
        n,
        ext
    ))
}

/// Reads raw image bytes from the host clipboard using built-in OS tools.
pub fn read_clipboard_image() -> Option<(String, Vec<u8>)> {
    match std::env::consts::OS {
        "macos" => read_mac_clipboard_image(),
        "linux" => read_linux_clipboard_image(),
        "windows" => read_windows_clipboard_image(),
        _ => None,
    }
}

fn read_mac_clipboard_image() -> Option<(String, Vec<u8>)> {
    if let Some(bin) = look_path("pngpaste") {
        if let Some(data) = run_output(
            &mut {
                let mut c = Command::new(bin);
                c.arg("-");
                c
            },
            Duration::from_secs(4),
        ) {
            if !data.is_empty() {
                return Some(("clipboard.png".into(), data));
            }
        }
    }
    let tmp = temp_clip_path("");
    let tmp_s = tmp.to_string_lossy().to_string();
    for (class, ext, convert) in [
        ("«class PNGf»", ".png", false),
        ("JPEG picture", ".jpg", false),
        ("TIFF picture", ".tiff", true),
    ] {
        let script = format!(
            "try\nset imgData to the clipboard as {}\nset outFile to open for access POSIX file \"{}\" with write permission\nset eof outFile to 0\nwrite imgData to outFile\nclose access outFile\nreturn \"ok\"\non error\nreturn \"no\"\nend try",
            class,
            tmp_s.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let mut c = Command::new("osascript");
        c.arg("-e").arg(script);
        let Some(out) = run_output_timeout(&mut c, Duration::from_secs(4)) else {
            continue;
        };
        if String::from_utf8_lossy(&out).trim() != "ok" {
            continue;
        }
        if convert {
            let png = PathBuf::from(format!("{}.png", tmp_s));
            let mut sips = Command::new("sips");
            sips.arg("-s")
                .arg("format")
                .arg("png")
                .arg(&tmp)
                .arg("--out")
                .arg(&png);
            if run_output_timeout(&mut sips, Duration::from_secs(4)).is_some() {
                if let Ok(data) = std::fs::read(&png) {
                    if !data.is_empty() {
                        let _ = std::fs::remove_file(&png);
                        let _ = std::fs::remove_file(&tmp);
                        return Some(("clipboard.png".into(), data));
                    }
                }
            }
            let _ = std::fs::remove_file(&png);
        }
        if let Ok(data) = std::fs::read(&tmp) {
            if !data.is_empty() {
                let _ = std::fs::remove_file(&tmp);
                return Some((format!("clipboard{}", ext), data));
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

fn read_linux_clipboard_image() -> Option<(String, Vec<u8>)> {
    if let Some(bin) = look_path("wl-paste") {
        let mut c = Command::new(bin);
        c.args(["--no-newline", "--type", "image/png"]);
        if let Some(data) = run_output(&mut c, Duration::from_secs(4)) {
            if !data.is_empty() {
                return Some(("clipboard.png".into(), data));
            }
        }
    }
    if let Some(bin) = look_path("xclip") {
        let mut c = Command::new(bin);
        c.args(["-selection", "clipboard", "-t", "image/png", "-o"]);
        if let Some(data) = run_output(&mut c, Duration::from_secs(4)) {
            if !data.is_empty() {
                return Some(("clipboard.png".into(), data));
            }
        }
    }
    None
}

fn read_windows_clipboard_image() -> Option<(String, Vec<u8>)> {
    let tmp = temp_clip_path(".png");
    if let Ok(()) = std::fs::File::create(&tmp).map(|_| ()) {
        let path = tmp.to_string_lossy().replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $img = [System.Windows.Forms.Clipboard]::GetImage(); if ($img -ne $null) {{ $img.Save('{}', [System.Drawing.Imaging.ImageFormat]::Png); Write-Output 'ok' }}",
            path
        );
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", &script]);
        if let Some(out) = run_output_timeout(&mut c, Duration::from_secs(4)) {
            if String::from_utf8_lossy(&out).trim() == "ok" {
                if let Ok(data) = std::fs::read(&tmp) {
                    if !data.is_empty() {
                        let _ = std::fs::remove_file(&tmp);
                        return Some(("clipboard.png".into(), data));
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

/// Checks whether the file manager copied a file reference to the clipboard.
pub fn read_clipboard_file() -> Option<String> {
    match std::env::consts::OS {
        "macos" => {
            let mut c = Command::new("osascript");
            c.args([
                "-e",
                "try\nreturn POSIX path of (the clipboard as «class furl»)\non error\nreturn \"\"\nend try",
            ]);
            let out = run_output_timeout(&mut c, Duration::from_secs(2))?;
            let p = String::from_utf8_lossy(&out).trim().to_string();
            if p.is_empty() {
                return None;
            }
            match std::fs::metadata(&p) {
                Ok(info) if !info.is_dir() => Some(p),
                _ => None,
            }
        }
        "linux" => {
            let mut raw = Vec::new();
            if let Some(bin) = look_path("wl-paste") {
                let mut c = Command::new(bin);
                c.args(["--no-newline", "--type", "text/uri-list"]);
                raw = run_output(&mut c, Duration::from_secs(2)).unwrap_or_default();
            }
            if raw.is_empty() {
                if let Some(bin) = look_path("xclip") {
                    let mut c = Command::new(bin);
                    c.args(["-selection", "clipboard", "-t", "text/uri-list", "-o"]);
                    raw = run_output(&mut c, Duration::from_secs(2)).unwrap_or_default();
                }
            }
            for line in String::from_utf8_lossy(&raw).split('\n') {
                let p = normalize_dropped_path(line);
                if p.is_empty() {
                    continue;
                }
                if let Ok(info) = std::fs::metadata(&p) {
                    if !info.is_dir() {
                        return Some(p);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Reads plain text from the host clipboard.
pub fn read_clipboard_text() -> Option<String> {
    match std::env::consts::OS {
        "macos" => {
            let out = Command::new("pbpaste").output().ok()?;
            if out.status.success() && !out.stdout.is_empty() {
                Some(String::from_utf8_lossy(&out.stdout).to_string())
            } else {
                None
            }
        }
        "linux" => {
            for (bin, args) in [
                ("wl-paste", vec!["--no-newline"]),
                ("xclip", vec!["-selection", "clipboard", "-o"]),
                ("xsel", vec!["--clipboard", "--output"]),
            ] {
                if let Some(path) = look_path(bin) {
                    let mut c = Command::new(path);
                    c.args(&args);
                    if let Some(out) = run_output(&mut c, Duration::from_secs(2)) {
                        if !out.is_empty() {
                            return Some(String::from_utf8_lossy(&out).to_string());
                        }
                    }
                }
            }
            None
        }
        "windows" => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-Command", "Get-Clipboard -Raw"]);
            let out = run_output(&mut c, Duration::from_secs(2))?;
            if out.is_empty() {
                None
            } else {
                Some(String::from_utf8_lossy(&out).to_string())
            }
        }
        _ => None,
    }
}

/// Normalizes CRLF and lone CR from pasted text to LF so the composer layout
/// treats lines consistently.
pub fn normalize_pasted_text(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_dropped_paths_with_spaces_quotes_and_plain_text() {
        let dir = std::env::temp_dir().join(format!("st-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("my screen shot.png");
        let txt = dir.join("notes.txt");
        std::fs::write(&img, b"png").unwrap();
        std::fs::write(&txt, b"hello").unwrap();

        let escaped = img.to_string_lossy().replace(' ', "\\ ");
        let got = extract_dropped_paths(&escaped).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0],
            std::fs::canonicalize(&img).unwrap().to_string_lossy()
        );

        let multi = format!("\"{}\" '{}'", img.to_string_lossy(), txt.to_string_lossy());
        let got = extract_dropped_paths(&multi).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0],
            std::fs::canonicalize(&img).unwrap().to_string_lossy()
        );
        assert_eq!(
            got[1],
            std::fs::canonicalize(&txt).unwrap().to_string_lossy()
        );

        assert!(extract_dropped_paths("hello world /not/a/real/file.png").is_none());
        assert!(extract_dropped_paths("   ").is_none());
        assert!(extract_dropped_paths(&dir.to_string_lossy()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes_file_uri_and_home_paths() {
        let dir = std::env::temp_dir().join(format!("st-drop-uri-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let spaced = dir.join("a b.png");
        std::fs::write(&spaced, b"png").unwrap();
        let uri = format!("file://{}", spaced.to_string_lossy().replace(' ', "%20"));
        let got = extract_dropped_paths(&uri).unwrap();
        assert_eq!(
            got[0],
            std::fs::canonicalize(&spaced).unwrap().to_string_lossy()
        );
        assert!(normalize_dropped_path("relative.txt").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn badge_deletes_atomically_and_cursor_steps_over_it() {
        let input = "see [Image 1] ok";
        let spans = attach_rune_spans(input);
        assert_eq!(spans, vec![(4, 13)]);
        assert_eq!(attach_span_touching_back(input, 13), Some((4, 13)));
        assert_eq!(attach_span_touching_back(input, 12), Some((4, 13)));
        assert_eq!(attach_span_touching_back(input, 4), None);
        assert_eq!(attach_span_touching_forward(input, 4), Some((4, 13)));
        assert_eq!(attach_span_touching_forward(input, 13), None);
        assert_eq!(step_over_attach(input, 4, -1), 3);
        assert_eq!(step_over_attach(input, 3, 1), 4);
        assert_eq!(step_over_attach(input, 5, 1), 13);
        assert_eq!(step_over_attach(input, 12, -1), 4);
        assert_eq!(step_over_attach(input, 14, -1), 13);
        assert_eq!(step_over_attach(input, 0, 1), 1);
        assert!(attach_rune_spans("plain text").is_empty());
        assert!(attach_rune_spans("[Image ]").is_empty());
        assert_eq!(
            attach_rune_spans("[File 12] [Image 3]"),
            vec![(0, 9), (10, 19)]
        );
    }

    #[test]
    fn normalizes_crlf_and_cr_from_paste() {
        assert_eq!(normalize_pasted_text("a\r\nb\rc\r\n"), "a\nb\nc\n");
        assert_eq!(normalize_pasted_text("plain"), "plain");
    }

    #[test]
    fn prune_keeps_only_tokens_still_in_input() {
        let mut atts = vec![
            PendingAttachment {
                tag: "[Image 1]".into(),
                name: "a.png".into(),
                path: "/tmp/a.png".into(),
                is_image: true,
            },
            PendingAttachment {
                tag: "[File 2]".into(),
                name: "b.txt".into(),
                path: "/tmp/b.txt".into(),
                is_image: false,
            },
        ];
        prune_removed(&mut atts, "still [File 2]");
        assert_eq!(atts.len(), 1);
        assert_eq!(atts[0].tag, "[File 2]");
    }
}
