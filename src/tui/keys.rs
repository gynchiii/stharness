//! Key parsing from the raw terminal byte stream: runes, named keys, SGR mouse
//! and bracketed paste.

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub name: String,
    pub rune: Option<char>,
    pub paste: String,
    pub x: usize,
    pub y: usize,
    pub button: i32,
    pub down: bool,
}

impl Key {
    pub fn named(name: &str) -> Key {
        Key {
            name: name.to_string(),
            rune: None,
            paste: String::new(),
            x: 0,
            y: 0,
            button: 0,
            down: false,
        }
    }
    pub fn ch(c: char) -> Key {
        Key {
            name: if c.is_control() {
                format!("ctrl-{}", (c as u8 + 96) as char)
            } else {
                c.to_string()
            },
            rune: Some(c),
            paste: String::new(),
            x: 0,
            y: 0,
            button: 0,
            down: false,
        }
    }
    pub fn is(&self, name: &str) -> bool {
        if self.name == name {
            return true;
        }
        if name.len() == 1 {
            return self.rune == name.chars().next();
        }
        false
    }
}

/// Builds a key from a CSI-u / modifyOtherKeys codepoint and xterm modifier
/// value. Both protocols encode modifiers as 1 + bitmask: shift 1, alt 2,
/// ctrl 4. This is how modern terminals send Ctrl+C after `>1u`/`>4;2m`.
fn modified_key(code: u32, mods: u32) -> Key {
    let bits = mods.saturating_sub(1);
    let shift = bits & 1 != 0;
    let alt = bits & 2 != 0;
    let ctrl = bits & 4 != 0;
    let sup = bits & 8 != 0;
    if (sup && !ctrl && !alt) || (ctrl && shift && !alt) {
        match code {
            86 | 118 => return Key::named("ctrl-v"),
            67 | 99 => return Key::named("copy-sel"),
            _ => {}
        }
    }
    if alt && !ctrl {
        match code {
            98 | 66 => return Key::named("word-left"),
            102 | 70 => return Key::named("word-right"),
            _ => {}
        }
    }
    let make = |name: String, rune: Option<char>| Key {
        name,
        rune,
        paste: String::new(),
        x: 0,
        y: 0,
        button: 0,
        down: false,
    };
    match code {
        13 | 10 => {
            let name = match (ctrl, alt, shift) {
                (false, false, true) => "shift-enter",
                (false, true, false) => "alt-enter",
                (true, false, false) => "ctrl-enter",
                (false, false, false) => "enter",
                _ => "enter",
            };
            make(name.into(), None)
        }
        9 => {
            let name = if shift {
                "shift-tab"
            } else if alt {
                "alt-tab"
            } else {
                "tab"
            };
            make(name.into(), None)
        }
        27 => make("esc".into(), None),
        127 | 8 => make("backspace".into(), None),
        32 => {
            if ctrl {
                make("ctrl-space".into(), Some(' '))
            } else {
                Key::ch(' ')
            }
        }
        _ => {
            let mut ch = char::from_u32(code).unwrap_or('?');
            if shift && !ctrl && ch.is_ascii_lowercase() {
                ch = ch.to_ascii_uppercase();
            }
            if ctrl && ch.is_ascii_alphabetic() {
                let letter = ch.to_ascii_lowercase();
                if alt {
                    make(format!("ctrl-alt-{}", letter), Some(letter))
                } else {
                    make(format!("ctrl-{}", letter), Some(letter))
                }
            } else if alt {
                let base = Key::ch(ch);
                make(format!("alt-{}", base.name), base.rune)
            } else {
                Key::ch(ch)
            }
        }
    }
}

fn parse_csi_u(body: &str) -> Option<Key> {
    let mut parts = body.split(';');
    let code: u32 = parts.next()?.parse().ok()?;
    let mod_field = parts.next().unwrap_or("1");
    let mods: u32 = mod_field
        .split(':')
        .next()
        .unwrap_or("1")
        .parse()
        .unwrap_or(1);
    Some(modified_key(code, mods))
}

fn parse_modify_other_keys(body: &str) -> Option<Key> {
    let rest = body.strip_prefix("27;")?;
    let mut parts = rest.split(';');
    let mods: u32 = parts.next()?.parse().ok()?;
    let code: u32 = parts.next()?.parse().ok()?;
    Some(modified_key(code, mods))
}

/// Parse one byte stream buffer into keys. Returns (keys, bytes consumed).
pub fn parse(data: &[u8]) -> (Vec<Key>, usize) {
    let mut keys = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        let b = data[i];
        match b {
            0x1b => {
                if data.len() >= i + 2 && data[i + 1] == b'[' {
                    // CSI sequence: find the final byte.
                    let mut j = i + 2;
                    while j < data.len() && !(0x40..=0x7e).contains(&data[j]) {
                        j += 1;
                    }
                    if j >= data.len() {
                        break; // incomplete: wait for more
                    }
                    let seq = String::from_utf8_lossy(&data[i + 2..=j]).to_string();
                    let fin = data[j] as char;
                    let params = seq
                        .char_indices()
                        .next_back()
                        .map(|(idx, _)| seq[..idx].to_string())
                        .unwrap_or_default();
                    match fin {
                        'A' => {
                            if params == "1;2" {
                                keys.push(Key::named("shift-up"));
                            } else {
                                keys.push(Key::named("up"));
                            }
                        }
                        'B' => {
                            if params == "1;2" {
                                keys.push(Key::named("shift-down"));
                            } else {
                                keys.push(Key::named("down"));
                            }
                        }
                        'C' => match params.as_str() {
                            "1;2" => keys.push(Key::named("shift-right")),
                            "1;3" | "1;5" | "1;9" => keys.push(Key::named("word-right")),
                            _ => keys.push(Key::named("right")),
                        },
                        'D' => match params.as_str() {
                            "1;2" => keys.push(Key::named("shift-left")),
                            "1;3" | "1;5" | "1;9" => keys.push(Key::named("word-left")),
                            _ => keys.push(Key::named("left")),
                        },
                        'H' => keys.push(Key::named("home")),
                        'F' => keys.push(Key::named("end")),
                        'Z' => keys.push(Key::named("shift-tab")),
                        '~' => {
                            let num = seq.trim_start_matches('[').trim_end_matches('~');
                            if num.starts_with("27;") {
                                if let Some(k) = parse_modify_other_keys(num) {
                                    keys.push(k);
                                }
                            } else {
                                match num {
                                    "1" | "7" => keys.push(Key::named("home")),
                                    "4" | "8" => keys.push(Key::named("end")),
                                    "5" => keys.push(Key::named("pageup")),
                                    "6" => keys.push(Key::named("pagedown")),
                                    "3" => keys.push(Key::named("delete")),
                                    "200" => {
                                        // Bracketed paste start: read until end marker.
                                        let rest = &data[j + 1..];
                                        let end = rest.windows(6).position(|w| w == b"\x1b[201~");
                                        if let Some(pos) = end {
                                            let text =
                                                String::from_utf8_lossy(&rest[..pos]).to_string();
                                            let name = if text.is_empty() {
                                                "empty-paste"
                                            } else {
                                                "paste"
                                            };
                                            keys.push(Key {
                                                name: name.into(),
                                                rune: None,
                                                paste: text,
                                                x: 0,
                                                y: 0,
                                                button: 0,
                                                down: false,
                                            });
                                            i = j + 1 + pos + 6;
                                            continue;
                                        } else {
                                            break;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        'u' => {
                            let body = seq
                                .trim_start_matches('[')
                                .strip_suffix('u')
                                .unwrap_or(seq.as_str());
                            if let Some(k) = parse_csi_u(body) {
                                keys.push(k);
                            }
                        }
                        'M' | 'm' => {
                            // SGR mouse: \x1b[<btn;x;y M/m
                            let body = seq.trim_start_matches('[').trim_start_matches('<');
                            let body = body.strip_suffix(fin).unwrap_or(body);
                            let parts: Vec<&str> = body.split(';').collect();
                            if parts.len() == 3 {
                                let btn = parts[0].parse().unwrap_or(0);
                                let x = parts[1].parse().unwrap_or(0);
                                let y = parts[2].parse().unwrap_or(0);
                                let mut k =
                                    Key::named(if (btn & 64) != 0 { "wheel" } else { "mouse" });
                                k.button = btn;
                                k.x = x;
                                k.y = y;
                                k.down = fin == 'M';
                                keys.push(k);
                            }
                        }
                        _ => {}
                    }
                    i = j + 1;
                } else if data.len() >= i + 2 && (data[i + 1] == b'r' || data[i + 1] == b'x') {
                    keys.push(Key::named("esc"));
                    i += 1;
                } else if i + 1 == data.len() {
                    // A lone ESC: leave it pending so the caller decides on timeout.
                    break;
                } else if data[i + 1] == 0x1b {
                    keys.push(Key::named("esc"));
                    i += 1;
                } else {
                    // Alt+key.
                    let ch = data[i + 1] as char;
                    let k = Key::ch(ch);
                    keys.push(Key {
                        name: format!("alt-{}", k.name),
                        ..k
                    });
                    i += 2;
                }
            }
            0x0d | 0x0a => {
                keys.push(Key::named("enter"));
                i += 1;
            }
            0x7f | 0x08 => {
                keys.push(Key::named("backspace"));
                i += 1;
            }
            b'\t' => {
                keys.push(Key::named("tab"));
                i += 1;
            }
            0x01..=0x1a => {
                let letter = (b + 96) as char;
                keys.push(Key {
                    name: format!("ctrl-{}", letter),
                    rune: Some(letter),
                    paste: String::new(),
                    x: 0,
                    y: 0,
                    button: 0,
                    down: false,
                });
                i += 1;
            }
            b' ' => {
                keys.push(Key::ch(' '));
                i += 1;
            }
            _ => {
                let rest = &data[i..];
                if let Ok(text) = std::str::from_utf8(rest) {
                    let ch = text.chars().next().unwrap_or(' ');
                    keys.push(Key::ch(ch));
                    i += ch.len_utf8();
                } else {
                    // Consume one complete rune when the first char is valid but
                    // something later is not. If the bytes end in the middle of
                    // a multibyte rune, consume nothing and wait for the next
                    // read so the caller never drains past the buffer length.
                    let mut taken = 0usize;
                    for width in 1..=4usize {
                        if i + width > data.len() {
                            break;
                        }
                        if let Ok(t) = std::str::from_utf8(&data[i..i + width]) {
                            if let Some(ch) = t.chars().next() {
                                if ch.len_utf8() == width {
                                    keys.push(Key::ch(ch));
                                    taken = width;
                                }
                            }
                            break;
                        }
                    }
                    if taken > 0 {
                        i += taken;
                    } else {
                        let lead = data[i];
                        let need = match lead {
                            0x00..=0x7f => 1,
                            0xc2..=0xdf => 2,
                            0xe0..=0xef => 3,
                            0xf0..=0xf4 => 4,
                            _ => 0,
                        };
                        let rem = data.len() - i;
                        if need > 0 && rem < need {
                            break;
                        }
                        i += 1;
                    }
                }
            }
        }
        if keys.len() > 64 {
            break;
        }
    }
    (keys, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arrows_and_runes() {
        let (keys, used) = parse(b"\x1b[A\x1b[Bhi");
        assert_eq!(used, 8);
        assert_eq!(keys[0].name, "up");
        assert_eq!(keys[1].name, "down");
        assert_eq!(keys[2].rune, Some('h'));
        assert_eq!(keys[3].rune, Some('i'));
    }

    #[test]
    fn parses_ctrl_keys_and_enter() {
        let (keys, _) = parse(b"\x03\r");
        assert_eq!(keys[0].name, "ctrl-c");
        assert_eq!(keys[1].name, "enter");
        let (keys, _) = parse(b"\t\x1b[Z");
        assert_eq!(keys[0].name, "tab");
        assert_eq!(keys[1].name, "shift-tab");
    }

    #[test]
    fn parses_bracketed_paste() {
        let (keys, used) = parse(b"\x1b[200~hello world\x1b[201~x");
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].paste, "hello world");
        assert_eq!(keys[1].rune, Some('x'));
        assert_eq!(used, 24);
        let (keys, used) = parse(b"\x1b[200~\x1b[201~");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].name, "empty-paste");
        assert_eq!(used, 12);
    }

    #[test]
    fn parses_sgr_mouse_wheel() {
        let (keys, _) = parse(b"\x1b[<64;10;5M");
        assert_eq!(keys[0].name, "wheel");
        assert_eq!(keys[0].button, 64);
        assert_eq!(keys[0].x, 10);
        assert_eq!(keys[0].y, 5);
    }

    #[test]
    fn parses_kitty_and_modify_other_keys_ctrl_c() {
        let (keys, used) = parse(b"\x1b[99;5u\x1b[99;5u");
        assert_eq!(used, 14);
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].name, "ctrl-c");
        assert!(keys[0].is("ctrl-c"));
        assert_eq!(keys[1].name, "ctrl-c");
        let (keys, _) = parse(b"\x1b[27;5;99~");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].name, "ctrl-c");
        let (keys, _) = parse(b"\x1b[13;2u");
        assert_eq!(keys[0].name, "shift-enter");
        let (keys, _) = parse(b"\x1b[115;5u");
        assert_eq!(keys[0].name, "ctrl-s");
    }

    #[test]
    fn incomplete_multibyte_rune_stays_pending() {
        // A split "é" (C3 A9) at the end of a read must not consume past the
        // buffer: draining pending[..used] used to panic the TUI thread.
        let (keys, used) = parse(&[0xc3]);
        assert!(keys.is_empty());
        assert_eq!(used, 0);
        let (keys, used) = parse(&[0xf0, 0x9f, 0x98]);
        assert!(keys.is_empty());
        assert_eq!(used, 0);
        let whole = "olá 🚀".as_bytes();
        let (keys, used) = parse(whole);
        assert_eq!(used, whole.len());
        assert_eq!(keys.len(), 5);
        assert_eq!(keys[2].rune, Some('á'));
        assert_eq!(keys[4].rune, Some('🚀'));
    }

    #[test]
    fn parses_sgr_mouse_click_press_and_release() {
        let (keys, _) = parse(b"\x1b[<0;37;15M\x1b[<0;37;15m");
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].name, "mouse");
        assert_eq!((keys[0].x, keys[0].y, keys[0].button), (37, 15, 0));
        assert!(keys[0].down);
        assert_eq!(keys[1].name, "mouse");
        assert_eq!((keys[1].x, keys[1].y), (37, 15));
        assert!(!keys[1].down);
    }
}
