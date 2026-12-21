//! read_image: a picture a vision model can read, checked inside the project
//! root and sniffed from its bytes.

use std::io::Read;

use crate::json::Value;
use crate::tools::{Result_, Runner};

pub const MAX_IMAGE: u64 = 6 << 20;

/// A picture a result carries beside its text. Abs is where it was found; the
/// engine copies it into the file store before the next request.
#[derive(Debug, Clone, Default)]
pub struct Image {
    pub abs: String,
    pub path: String,
    pub mime: String,
    pub bytes: usize,
}

/// Sniff the image type from the first bytes; the extension proves nothing.
pub fn detect_image(head: &[u8]) -> Option<(&'static str, &'static str)> {
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some(("image/png", "PNG"));
    }
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(("image/jpeg", "JPEG"));
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some(("image/gif", "GIF"));
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some(("image/webp", "WebP"));
    }
    None
}

fn size_label(n: u64) -> String {
    if n < 1 << 20 {
        format!("{} KB", (n + 1023) / 1024)
    } else {
        format!("{:.1} MB", n as f64 / (1 << 20) as f64)
    }
}

impl Runner {
    pub fn read_image(&self, args: &Value) -> std::result::Result<Result_, String> {
        let path_arg = args.opt_str("path").unwrap_or_default();
        if path_arg.is_empty() {
            return Err("read_image needs a path".into());
        }
        let path = self.resolve_read(&path_arg)?;
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => return Err(format!("{}: no such file", path_arg)),
        };
        if meta.is_dir() {
            return Err(format!("{} is a directory", path_arg));
        }
        if meta.len() == 0 {
            return Err(format!("{} is empty", path_arg));
        }
        if meta.len() > MAX_IMAGE {
            return Err(format!(
                "{} is {} MB, the limit is {} MB",
                path_arg,
                meta.len() / (1 << 20),
                MAX_IMAGE / (1 << 20)
            ));
        }
        let mut f = std::fs::File::open(&path)
            .map_err(|_| format!("open {}: check the permissions on the file", path_arg))?;
        let mut head = [0u8; 512];
        let n = f
            .read(&mut head)
            .map_err(|e| format!("read {}: {}", path_arg, e))?;
        let Some((mime, name)) = detect_image(&head[..n]) else {
            return Err(format!(
                "{} is not a PNG, JPEG, GIF or WebP image: use read for a text file",
                path_arg
            ));
        };
        let rel = self.rel(&path);
        let size = meta.len() as usize;
        Ok(Result_ {
            output: format!("{}, {}, {}.", rel, name, size_label(meta.len())),
            bytes: Some(size),
            image: Some(Image {
                abs: path,
                path: rel,
                mime: mime.to_string(),
                bytes: size,
            }),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::config;
    use crate::json;

    const ONE_PIXEL_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89,
    ];

    #[test]
    fn detects_formats_from_bytes() {
        assert_eq!(detect_image(ONE_PIXEL_PNG).unwrap().0, "image/png");
        assert_eq!(detect_image(&[0xff, 0xd8, 0xff, 0x00]).unwrap().1, "JPEG");
        assert_eq!(detect_image(b"GIF89a....").unwrap().1, "GIF");
        assert_eq!(
            detect_image(b"RIFF\x00\x00\x00\x00WEBPVP8 ").unwrap().1,
            "WebP"
        );
        assert!(detect_image(b"hello text").is_none());
    }

    #[test]
    fn reads_an_image_and_labels_it() {
        let dir = std::env::temp_dir().join(format!("st-image-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("shot.png"), ONE_PIXEL_PNG).unwrap();
        let mut cfg = config::defaults();
        cfg.shell = "/bin/sh".into();
        let r = Runner::new(dir.to_str().unwrap(), &cfg);
        let res = r
            .read_image(&json::parse(r#"{"path":"shot.png"}"#).unwrap())
            .unwrap();
        assert_eq!(res.output, "shot.png, PNG, 1 KB.");
        let img = res.image.unwrap();
        assert_eq!(img.mime, "image/png");
        assert_eq!(img.path, "shot.png");
        assert_eq!(img.bytes, ONE_PIXEL_PNG.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_non_images_and_missing_paths() {
        let dir = std::env::temp_dir().join(format!("st-image-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), "just text").unwrap();
        let mut cfg = config::defaults();
        cfg.shell = "/bin/sh".into();
        let r = Runner::new(dir.to_str().unwrap(), &cfg);
        assert_eq!(
            r.read_image(&json::parse(r#"{"path":"note.txt"}"#).unwrap())
                .unwrap_err(),
            "note.txt is not a PNG, JPEG, GIF or WebP image: use read for a text file"
        );
        assert_eq!(
            r.read_image(&json::parse(r#"{"path":"missing.png"}"#).unwrap())
                .unwrap_err(),
            "missing.png: no such file"
        );
        assert_eq!(
            r.read_image(&json::parse(r#"{}"#).unwrap()).unwrap_err(),
            "read_image needs a path"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
