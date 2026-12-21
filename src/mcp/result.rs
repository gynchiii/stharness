//! Turns a tool result into text and pictures the model reads.

use super::client::CallResult;
use crate::json;
use crate::json::Value;

/// How many pictures one result passes to the model. The rest are named in the
/// text.
pub const MAX_IMAGES: usize = 4;

fn image_type(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct Rendered {
    pub text: String,
    pub images: Vec<Image>,
    pub is_error: bool,
}

fn or_unknown(s: &str) -> &str {
    if s.is_empty() {
        "unknown type"
    } else {
        s
    }
}

fn join(fields: &[&str]) -> String {
    fields
        .iter()
        .filter(|f| !f.is_empty())
        .cloned()
        .collect::<Vec<&str>>()
        .join(", ")
}

impl Rendered {
    fn add_image(&mut self, mime: &str, data: &str) -> Vec<String> {
        if !image_type(mime) {
            return vec![format!(
                "[image, {}, not shown: the model takes PNG, JPEG, GIF or WebP]",
                or_unknown(mime)
            )];
        }
        if self.images.len() == MAX_IMAGES {
            return vec![format!(
                "[image, {}, not shown: a result carries at most {}]",
                mime, MAX_IMAGES
            )];
        }
        match crate::base64::decode(data) {
            Some(raw) if !raw.is_empty() => {
                self.images.push(Image {
                    mime: mime.to_string(),
                    data: raw,
                });
                Vec::new()
            }
            _ => vec![format!(
                "[image, {}, not shown: the data is not valid base64]",
                mime
            )],
        }
    }
}

/// Turns a result into text and pictures. Structured content is shown only
/// when no block carries text, since a server that sends both puts the same
/// data in each.
pub fn render(r: &CallResult) -> Rendered {
    let mut out = Rendered {
        is_error: r.is_error,
        ..Default::default()
    };
    let mut parts: Vec<String> = Vec::new();
    let mut has_text = false;
    for b in &r.content {
        match b.kind.as_str() {
            "text" => {
                has_text = true;
                parts.push(b.text.clone());
            }
            "image" => {
                parts.extend(out.add_image(&b.mime_type, &b.data));
            }
            "audio" => {
                parts.push(format!("[audio, {}, not shown]", or_unknown(&b.mime_type)));
            }
            "resource_link" => {
                parts.push(format!(
                    "[resource link: {}]",
                    join(&[&b.name, &b.uri, &b.mime_type])
                ));
            }
            "resource" => {
                let Some(res) = &b.resource else {
                    continue;
                };
                if !res.text.is_empty() {
                    has_text = true;
                    parts.push(format!(
                        "[resource: {}]\n{}",
                        join(&[&res.uri, &res.mime_type]),
                        res.text
                    ));
                } else {
                    parts.push(format!(
                        "[resource: {}, binary, not shown]",
                        join(&[&res.uri, &res.mime_type])
                    ));
                }
            }
            other => {
                parts.push(format!("[{} content, not shown]", other));
            }
        }
    }
    if !has_text {
        if let Some(st) = &r.structured {
            if !matches!(st, Value::Null) {
                parts.push(json::write_indent(st));
            }
        }
    }
    out.text = parts.join("\n\n");
    if out.text.trim().is_empty() && out.images.is_empty() {
        out.text = "(the tool returned nothing)".into();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::client::{Content, ResourceContents};

    #[test]
    fn renders_text_images_and_errors() {
        let mut r = CallResult::default();
        r.content.push(Content {
            kind: "text".into(),
            text: "hello".into(),
            ..Default::default()
        });
        let out = render(&r);
        assert_eq!(out.text, "hello");
        assert!(!out.is_error);

        let mut r = CallResult::default();
        r.content.push(Content {
            kind: "resource".into(),
            resource: Some(ResourceContents {
                uri: "file:///x".into(),
                text: "body".into(),
                ..Default::default()
            }),
            ..Default::default()
        });
        let out = render(&r);
        assert!(out.text.contains("[resource: file:///x]"));
        assert!(out.text.contains("body"));

        let mut r = CallResult::default();
        r.content.push(Content {
            kind: "image".into(),
            mime_type: "image/png".into(),
            data: "aGVsbG8=".into(),
            ..Default::default()
        });
        let out = render(&r);
        assert_eq!(out.images.len(), 1);
        assert_eq!(out.images[0].data, b"hello");

        let empty = render(&CallResult::default());
        assert_eq!(empty.text, "(the tool returned nothing)");
    }
}
