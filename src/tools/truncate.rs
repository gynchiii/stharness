//! Truncation keeps the head and the tail within a byte limit, cutting on line
//! boundaries where one is close enough. The marker is added on top of the
//! limit rather than inside it.

pub fn truncate(s: &str, limit: usize) -> (String, bool) {
    if limit == 0 || s.len() <= limit {
        return (s.to_string(), false);
    }
    let head = limit * 2 / 3;
    let tail = limit - head;
    let head = forward_to_newline(s, head);
    let tail_start = back_to_newline(s, s.len().saturating_sub(tail));
    let tail_start = tail_start.max(head);
    let omitted = tail_start.saturating_sub(head);
    if omitted == 0 {
        return (s.to_string(), false);
    }
    let cut = format!(
        "{}\n... {} bytes omitted ...\n{}",
        &s[..head],
        omitted,
        &s[tail_start..]
    );
    (cut, true)
}

fn forward_to_newline(s: &str, at: usize) -> usize {
    let end = (at + 512).min(s.len());
    if at >= s.len() {
        return s.len();
    }
    if let Some(i) = s[at..end].find('\n') {
        return at + i + 1;
    }
    let mut at = at;
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn back_to_newline(s: &str, at: usize) -> usize {
    let start = at.saturating_sub(512);
    if let Some(i) = s[start..at].rfind('\n') {
        return start + i + 1;
    }
    let mut at = at;
    while at < s.len() && !s.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// A NUL byte settles binary; otherwise invalid UTF-8 over one percent of an
/// 8 KiB sniff does.
pub fn looks_binary(sniff: &[u8]) -> bool {
    if sniff.contains(&0) {
        return true;
    }
    if sniff.is_empty() {
        return false;
    }
    // Count bytes that are not part of valid UTF-8.
    let mut bad = 0usize;
    let text = String::from_utf8_lossy(sniff);
    if text.contains('\u{fffd}') {
        // Approximate by counting replacement chars.
        bad = text.matches('\u{fffd}').count();
    }
    bad * 100 > sniff.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_with_head_and_tail() {
        let s: String = (0..500).map(|i| format!("line {}\n", i)).collect();
        let (out, cut) = truncate(&s, 200);
        assert!(cut);
        assert!(out.contains("bytes omitted"));
        assert!(out.starts_with("line 0\n"));
        assert!(out.ends_with("line 499\n"));
        assert!(out.len() > 200);
    }

    #[test]
    fn leaves_short_text_alone() {
        assert_eq!(truncate("short", 100), ("short".to_string(), false));
    }

    #[test]
    fn binary_sniff() {
        assert!(looks_binary(&[0, 1, 2]));
        assert!(!looks_binary(b"hello text\n"));
    }
}
