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
    if at >= s.len() {
        return s.len();
    }
    let bytes = s.as_bytes();
    let end = (at + 512).min(bytes.len());
    // Search raw bytes for ASCII '\n' (0x0a), which never appears inside a
    // multi-byte UTF-8 sequence, so `at` and `end` do not need to be char
    // boundaries and `at + i + 1` is always a valid char boundary.
    if let Some(i) = bytes[at..end].iter().position(|&b| b == b'\n') {
        return at + i + 1;
    }
    let mut at = at;
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn back_to_newline(s: &str, at: usize) -> usize {
    let at = at.min(s.len());
    let bytes = s.as_bytes();
    let start = at.saturating_sub(512);
    if let Some(i) = bytes[start..at].iter().rposition(|&b| b == b'\n') {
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
    fn truncates_multibyte_utf8_at_arbitrary_byte_limits_without_panicking() {
        // Place multi-byte UTF-8 characters across every possible byte offset
        // around both head and tail cut points, with and without newlines.
        let with_nl = "a".repeat(20) + &"Ùção🚀\n".repeat(40);
        for limit in 1..200 {
            let (out, cut) = truncate(&with_nl, limit);
            assert!(cut || out == with_nl);
        }
        let no_nl = "Ù".repeat(400);
        for limit in 1..200 {
            let (out, _) = truncate(&no_nl, limit);
            assert!(out.is_char_boundary(out.len()));
        }
    }

    #[test]
    fn binary_sniff() {
        assert!(looks_binary(&[0, 1, 2]));
        assert!(!looks_binary(b"hello text\n"));
    }
}
