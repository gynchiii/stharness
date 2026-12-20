//! Tar reader for the updater's release archive: just enough of ustar to find
//! one regular file by name.

/// Find a regular file named `want` in a tar archive. The name matches the
/// ustar prefix as a directory ahead of the entry name.
pub fn extract_by_name(data: &[u8], want: &str) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    while pos + 512 <= data.len() {
        let header = &data[pos..pos + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let name = field(header, 0, 100);
        let prefix = field(header, 345, 155);
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{}/{}", prefix, name)
        };
        let size_text = field(header, 124, 12);
        let size = parse_size(size_text.as_bytes(), header)?;
        let typeflag = header[156];
        let data_start = pos + 512;
        let data_end = data_start.checked_add(size)?;
        if data_end > data.len() {
            return None;
        }
        if full == want && (typeflag == b'0' || typeflag == 0) {
            return Some(data[data_start..data_end].to_vec());
        }
        pos = data_start + size.div_ceil(512) * 512;
    }
    None
}

fn field(header: &[u8], start: usize, len: usize) -> String {
    let raw = &header[start..header.len().min(start + len)];
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_string()
}

fn parse_size(text: &[u8], header: &[u8]) -> Option<usize> {
    // GNU base-256 form: top bit of the first byte set.
    if text.first().map(|&b| b & 0x80 != 0).unwrap_or(false) {
        let mut n: u64 = (text[0] & 0x7f) as u64;
        for &b in &text[1..] {
            n = (n << 8) | b as u64;
        }
        return usize::try_from(n).ok();
    }
    let _ = header;
    let s = String::from_utf8_lossy(text).trim().to_string();
    if s.is_empty() {
        return Some(0);
    }
    usize::from_str_radix(&s, 8).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gzip::gunzip;

    #[test]
    fn extracts_the_stharness_binary() {
        let fixture = include_bytes!("../tests/testdata/tar-sample.tar.gz");
        let raw = gunzip(fixture).unwrap();
        let body = extract_by_name(&raw, "stharness").expect("stharness entry");
        assert_eq!(body, b"#!/bin/sh\necho hi\n");
        assert!(extract_by_name(&raw, "other").is_none());
    }
}
