#![allow(clippy::all)]
#![allow(deprecated)]
#![allow(unused)]
//! Renders the NEKOPARA identity into PNG screenshots without external
//! dependencies: a raw RGBA canvas and a stored-deflate PNG writer.

use std::io::Write;

const W: usize = 800;
const H: usize = 420;

struct Canvas {
    px: Vec<(u8, u8, u8)>,
}

impl Canvas {
    fn new(rgb: (u8, u8, u8)) -> Canvas {
        Canvas {
            px: vec![rgb; W * H],
        }
    }
    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: (u8, u8, u8)) {
        for yy in y..(y + h).min(H) {
            for xx in x..(x + w).min(W) {
                self.px[yy * W + xx] = rgb;
            }
        }
    }
    fn outline(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: (u8, u8, u8)) {
        self.rect(x, y, w, 1, rgb);
        self.rect(x, y + h - 1, w, 1, rgb);
        self.rect(x, y, 1, h, rgb);
        self.rect(x + w - 1, y, 1, h, rgb);
    }
}

fn hex(s: &str) -> (u8, u8, u8) {
    stharness::tui::theme::parse_hex(s).unwrap_or((0, 0, 0))
}

fn emblem(c: &mut Canvas, ox: usize, oy: usize, cell: usize) {
    for (row_i, row) in stharness::tui::theme::STAR_LOGO_PIXELS.iter().enumerate() {
        for (col_i, ch) in row.chars().enumerate() {
            let rgb = match ch {
                'G' => hex("#cfa6b4"),
                'P' => hex("#ebe3e7"),
                'W' => hex("#d6b07d"),
                'R' => hex("#cc7287"),
                'T' => hex("#7fa7a5"),
                'C' => hex("#86b894"),
                _ => continue,
            };
            c.rect(ox + col_i * cell, oy + row_i * cell, cell, cell, rgb);
        }
    }
}

fn palette(c: &mut Canvas, y: usize) {
    let colors = ["#555154", "#3c3c41", "#b3a8ad", "#cfa6b4", "#ebe3e7"];
    for (i, col) in colors.iter().enumerate() {
        c.rect(60 + i * 135, y, 120, 26, hex(col));
    }
}

fn home(c: &mut Canvas) {
    emblem(c, 334, 48, 12);
    c.rect(300, 180, 200, 10, hex("#ebe3e7"));
    c.rect(320, 200, 160, 8, hex("#b3a8ad"));
    palette(c, 238);
    c.outline(240, 294, 320, 68, hex("#cfa6b4"));
    c.rect(256, 322, 180, 10, hex("#b3a8ad"));
    c.rect(0, 390, W, 30, hex("#555154"));
}

fn chat(c: &mut Canvas) {
    emblem(c, 30, 14, 3);
    c.rect(90, 24, 160, 12, hex("#ebe3e7"));
    c.rect(40, 80, 360, 26, hex("#646169"));
    c.rect(40, 120, 520, 60, hex("#45454a"));
    c.rect(40, 190, 380, 60, hex("#4b4b50"));
    palette(c, 280);
    c.outline(220, 330, 360, 60, hex("#cfa6b4"));
    c.rect(0, 400, W, 20, hex("#555154"));
}

fn commands(c: &mut Canvas) {
    c.rect(0, 0, W, H, hex("#3c3c41"));
    c.outline(210, 80, 380, 260, hex("#cfa6b4"));
    c.rect(210, 80, 380, 30, hex("#6b6871"));
    for i in 0..5 {
        let col = if i == 1 { "#6b6871" } else { "#414146" };
        c.rect(226, 124 + i * 40, 348, 26, hex(col));
        c.rect(240, 132 + i * 40, 120, 10, hex("#ebe3e7"));
    }
    palette(c, 360);
}

fn themes(c: &mut Canvas) {
    c.rect(0, 0, W, H, hex("#3c3c41"));
    c.outline(150, 60, 500, 300, hex("#cfa6b4"));
    let names = [
        "stharness",
        "quecto",
        "basalt",
        "cyberdeck",
        "ghost",
        "amber-crt",
        "tokyo-night",
        "synth-slate",
        "catppuccin",
    ];
    let pages = [
        "#555154", "#0b1120", "#0a0a0a", "#080c14", "#050607", "#0b0804", "#10131d", "#0d0a14",
        "#11111b",
    ];
    for (i, name) in names.iter().enumerate() {
        let y = 76 + i * 31;
        if i == 0 {
            c.rect(162, y - 4, 476, 28, hex("#6b6871"));
        }
        c.rect(172, y, 20, 20, hex(pages[i]));
        c.rect(
            204,
            y + 4,
            180,
            12,
            hex(if i == 0 { "#ebe3e7" } else { "#b3a8ad" }),
        );
        let _ = name;
    }
}

fn png(c: &Canvas) -> Vec<u8> {
    let mut raw = Vec::with_capacity(H * (1 + W * 3));
    for y in 0..H {
        raw.push(0);
        for x in 0..W {
            let (r, g, b) = c.px[y * W + x];
            raw.extend_from_slice(&[r, g, b]);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(W as u32).to_be_bytes());
    ihdr.extend_from_slice(&(H as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib_store(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

fn zlib_store(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut i = 0usize;
    while i < data.len() {
        let chunk_len = (data.len() - i).min(65535);
        out.push(if i + chunk_len == data.len() { 1 } else { 0 });
        out.extend_from_slice(&(chunk_len as u16).to_le_bytes());
        out.extend_from_slice(&(!(chunk_len as u16)).to_le_bytes());
        out.extend_from_slice(&data[i..i + chunk_len]);
        i += chunk_len;
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn main() {
    let dir = std::path::Path::new("docs/screenshots");
    let _ = std::fs::create_dir_all(dir);
    let jobs: [(&str, fn(&mut Canvas)); 4] = [
        ("tui-home.png", home),
        ("tui-chat.png", chat),
        ("tui-commands.png", commands),
        ("tui-themes.png", themes),
    ];
    for (name, draw) in jobs {
        let mut c = Canvas::new(hex("#555154"));
        draw(&mut c);
        let path = dir.join(name);
        let mut f = std::fs::File::create(&path).unwrap();
        let bytes = png(&c);
        f.write_all(&bytes).unwrap();
        println!("wrote {} ({} bytes)", path.display(), bytes.len());
    }
}
