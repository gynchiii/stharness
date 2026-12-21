//! Themes: the default stharness palette from NEKOPARA, eight more built-ins,
//! custom JSON themes under the state directory, the compact 11x6 pixel star emblem
//! and the wordmark badge.

use std::collections::BTreeMap;

use crate::json;

fn fg(r: u8, g: u8, b: u8) -> String {
    format!("\x1b[38;2;{};{};{}m", r, g, b)
}

fn bg(r: u8, g: u8, b: u8) -> String {
    format!("\x1b[48;2;{};{};{}m", r, g, b)
}

pub fn parse_hex(s: &str) -> Option<(u8, u8, u8)> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

fn hex_fg(s: &str) -> String {
    match parse_hex(s) {
        Some((r, g, b)) => fg(r, g, b),
        None => String::new(),
    }
}

fn hex_bg(s: &str) -> String {
    match parse_hex(s) {
        Some((r, g, b)) => bg(r, g, b),
        None => String::new(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Theme {
    pub name: String,
    pub desc: String,
    pub edge: String,
    pub teal: String,
    pub vivid: String,
    pub mid: String,
    pub muted: String,
    pub warn: String,
    pub red: String,
    pub ok: String,
    pub accent: String,
    pub text: String,
    pub subtle: String,
    pub page: String,
    pub bg_code: String,
    pub bg_think: String,
    pub bg_user: String,
    pub bg_card: String,
    pub bg_modal: String,
    pub bg_select: String,
    pub raw: BTreeMap<String, String>,
}

pub const RESET: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";
pub const BOLD_OFF: &str = "\x1b[22m";

fn make_theme(name: &str, desc: &str, c: &[(&str, &str)]) -> Theme {
    let mut raw = BTreeMap::new();
    for (k, v) in c {
        raw.insert(k.to_string(), v.to_string());
    }
    let g = |k: &str| hex_fg(raw.get(k).map(|s| s.as_str()).unwrap_or(""));
    let b = |k: &str| hex_bg(raw.get(k).map(|s| s.as_str()).unwrap_or(""));
    Theme {
        name: name.to_string(),
        desc: desc.to_string(),
        edge: g("edge"),
        teal: g("teal"),
        vivid: g("vivid"),
        mid: g("mid"),
        muted: g("muted"),
        warn: g("warn"),
        red: g("red"),
        ok: g("ok"),
        accent: g("accent"),
        text: g("text"),
        subtle: g("subtle"),
        page: b("page"),
        bg_code: b("bg_code"),
        bg_think: b("bg_think"),
        bg_user: b("bg_user"),
        bg_card: b("bg_card"),
        bg_modal: b("bg_modal"),
        bg_select: b("bg_select"),
        raw,
    }
}

/// The built-in themes, the NEKOPARA default first.
pub fn builtin_themes() -> Vec<Theme> {
    vec![
        make_theme(
            "stharness",
            "Default Stharness dark Nekopara rose on near-black",
            &[
                ("edge", "#d98fa6"),
                ("teal", "#7faeaa"),
                ("vivid", "#f7dbe4"),
                ("mid", "#b57d8f"),
                ("muted", "#756a70"),
                ("warn", "#e6ba78"),
                ("red", "#ef7389"),
                ("ok", "#8fd3a0"),
                ("accent", "#ea9fb7"),
                ("text", "#f1e8ec"),
                ("subtle", "#b8abb1"),
                ("page", "#121012"),
                ("bg_code", "#191619"),
                ("bg_think", "#161316"),
                ("bg_user", "#1e1a1e"),
                ("bg_card", "#1a171a"),
                ("bg_modal", "#171517"),
                ("bg_select", "#2a2328"),
            ],
        ),
        make_theme(
            "quecto",
            "Tribute to Quecto dark slate, teal and operator gold",
            &[
                ("edge", "#2dd4bf"),
                ("teal", "#0d9488"),
                ("vivid", "#5eead4"),
                ("mid", "#14b8a6"),
                ("muted", "#2e3b50"),
                ("warn", "#fcd34d"),
                ("red", "#f87171"),
                ("ok", "#48b878"),
                ("accent", "#2dd4bf"),
                ("text", "#f1f5f9"),
                ("subtle", "#94a3b8"),
                ("page", "#0b1120"),
                ("bg_code", "#121c22"),
                ("bg_think", "#11192b"),
                ("bg_user", "#103033"),
                ("bg_card", "#172235"),
                ("bg_modal", "#141d2e"),
                ("bg_select", "#10403c"),
            ],
        ),
        make_theme(
            "basalt",
            "Warm obsidian charcoal and volcanic sand",
            &[
                ("edge", "#d7ba8a"),
                ("teal", "#b5b083"),
                ("vivid", "#f5c542"),
                ("mid", "#d4a64a"),
                ("muted", "#7d6856"),
                ("warn", "#f59e0b"),
                ("red", "#e06c75"),
                ("ok", "#98c379"),
                ("accent", "#d7ba8a"),
                ("text", "#e6e1d6"),
                ("subtle", "#8a8275"),
                ("page", "#0a0a0a"),
                ("bg_code", "#151514"),
                ("bg_think", "#111110"),
                ("bg_user", "#1b1a18"),
                ("bg_card", "#191816"),
                ("bg_modal", "#161514"),
                ("bg_select", "#2a2620"),
            ],
        ),
        make_theme(
            "cyberdeck",
            "Deep midnight navy, electric cyan and phosphor amber",
            &[
                ("edge", "#38bdf8"),
                ("teal", "#22d3ee"),
                ("vivid", "#7dd3fc"),
                ("mid", "#0ea5e9"),
                ("muted", "#475569"),
                ("warn", "#f59e0b"),
                ("red", "#f43f5e"),
                ("ok", "#34d399"),
                ("accent", "#38bdf8"),
                ("text", "#e2e8f0"),
                ("subtle", "#64748b"),
                ("page", "#080c14"),
                ("bg_code", "#0e1523"),
                ("bg_think", "#0b111d"),
                ("bg_user", "#121c2e"),
                ("bg_card", "#111a2b"),
                ("bg_modal", "#0f172a"),
                ("bg_select", "#1e293b"),
            ],
        ),
        make_theme(
            "ghost",
            "OLED stealth black with bone white and emerald",
            &[
                ("edge", "#4ade80"),
                ("teal", "#22c55e"),
                ("vivid", "#86efac"),
                ("mid", "#16a34a"),
                ("muted", "#3f4f46"),
                ("warn", "#facc15"),
                ("red", "#f87171"),
                ("ok", "#4ade80"),
                ("accent", "#34d399"),
                ("text", "#e8ece9"),
                ("subtle", "#6e7a73"),
                ("page", "#050607"),
                ("bg_code", "#0e1112"),
                ("bg_think", "#0a0c0d"),
                ("bg_user", "#121716"),
                ("bg_card", "#111615"),
                ("bg_modal", "#0d1110"),
                ("bg_select", "#18261f"),
            ],
        ),
        make_theme(
            "amber-crt",
            "Vintage phosphor P3 amber workstation",
            &[
                ("edge", "#ffb000"),
                ("teal", "#e59400"),
                ("vivid", "#ffd166"),
                ("mid", "#cc7a00"),
                ("muted", "#6e4b1f"),
                ("warn", "#ffbe0b"),
                ("red", "#ff595e"),
                ("ok", "#c7d44e"),
                ("accent", "#ffa600"),
                ("text", "#f5deb3"),
                ("subtle", "#8c6d46"),
                ("page", "#0b0804"),
                ("bg_code", "#171108"),
                ("bg_think", "#120d06"),
                ("bg_user", "#1e160a"),
                ("bg_card", "#1b1409"),
                ("bg_modal", "#161007"),
                ("bg_select", "#2e210d"),
            ],
        ),
        make_theme(
            "tokyo-night",
            "Deep indigo dusk with cobalt blue and violet",
            &[
                ("edge", "#7aa2f7"),
                ("teal", "#73daca"),
                ("vivid", "#bb9af7"),
                ("mid", "#7dcfff"),
                ("muted", "#565f89"),
                ("warn", "#e0af68"),
                ("red", "#f7768e"),
                ("ok", "#9ece6a"),
                ("accent", "#7aa2f7"),
                ("text", "#c0caf5"),
                ("subtle", "#6c749c"),
                ("page", "#10131d"),
                ("bg_code", "#181d2c"),
                ("bg_think", "#141825"),
                ("bg_user", "#1d2336"),
                ("bg_card", "#1b2030"),
                ("bg_modal", "#161b29"),
                ("bg_select", "#28304a"),
            ],
        ),
        make_theme(
            "synth-slate",
            "Dark plum slate with laser magenta and sky",
            &[
                ("edge", "#e879f9"),
                ("teal", "#38bdf8"),
                ("vivid", "#f0abfc"),
                ("mid", "#c084fc"),
                ("muted", "#5b4d6e"),
                ("warn", "#fbbf24"),
                ("red", "#fb7185"),
                ("ok", "#4ade80"),
                ("accent", "#e879f9"),
                ("text", "#ede9fe"),
                ("subtle", "#8b7da1"),
                ("page", "#0d0a14"),
                ("bg_code", "#171224"),
                ("bg_think", "#130f1e"),
                ("bg_user", "#1e172e"),
                ("bg_card", "#1c162b"),
                ("bg_modal", "#161122"),
                ("bg_select", "#2c2042"),
            ],
        ),
        make_theme(
            "catppuccin",
            "Catppuccin Mocha dark surface with pastel accents",
            &[
                ("edge", "#89b4fa"),
                ("teal", "#94e2d5"),
                ("vivid", "#cba6f7"),
                ("mid", "#74c7ec"),
                ("muted", "#585b70"),
                ("warn", "#f9e2af"),
                ("red", "#f38ba8"),
                ("ok", "#a6e3a1"),
                ("accent", "#cba6f7"),
                ("text", "#cdd6f4"),
                ("subtle", "#7f849c"),
                ("page", "#11111b"),
                ("bg_code", "#181825"),
                ("bg_think", "#141420"),
                ("bg_user", "#1e1e2e"),
                ("bg_card", "#1d1d2c"),
                ("bg_modal", "#181825"),
                ("bg_select", "#313244"),
            ],
        ),
    ]
}

pub fn theme_by_name(list: &[Theme], name: &str) -> Theme {
    list.iter()
        .find(|t| t.name == name)
        .cloned()
        .unwrap_or_else(|| list[0].clone())
}

/// Load built-ins plus custom JSON themes from a folder, later files winning.
pub fn load_themes(dir: &str) -> Vec<Theme> {
    let mut out = builtin_themes();
    if dir.is_empty() {
        return out;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut names: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    names.sort();
    for path in names {
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = json::parse(&raw) else {
            continue;
        };
        let fallback = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let name = v.str_or("name", "").trim().to_string();
        let name = if name.is_empty() { fallback } else { name };
        if name.is_empty() {
            continue;
        }
        let mut merged: BTreeMap<String, String> = out[0].raw.clone();
        for key in [
            "edge",
            "teal",
            "vivid",
            "mid",
            "muted",
            "warn",
            "red",
            "ok",
            "accent",
            "text",
            "subtle",
            "page",
            "bg_code",
            "bg_think",
            "bg_user",
            "bg_card",
            "bg_modal",
            "bg_select",
        ] {
            if let Some(val) = v.opt_str(key) {
                if parse_hex(&val).is_some() {
                    merged.insert(key.to_string(), val);
                }
            }
        }
        let desc = v.str_or("description", "Custom theme");
        let pairs: Vec<(&str, &str)> = merged
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let th = make_theme(&name, &desc, &pairs);
        if let Some(existing) = out.iter_mut().find(|t| t.name == th.name) {
            *existing = th;
        } else {
            out.push(th);
        }
    }
    out
}

/// Write a ready-to-edit JSON theme template based on th into dir.
pub fn export_theme_template(dir: &str, th: &Theme) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Create {}: {}", dir, e))?;
    let name = format!("custom-{}", th.name);
    let path = std::path::Path::new(dir).join(format!("{}.json", name));
    let c = &th.raw;
    let fields = vec![
        ("name", json::s(&name)),
        (
            "description",
            json::s(&format!("Custom theme based on {}", th.name)),
        ),
        (
            "edge",
            json::s(c.get("edge").map(|s| s.as_str()).unwrap_or("#d98fa6")),
        ),
        (
            "teal",
            json::s(c.get("teal").map(|s| s.as_str()).unwrap_or("#7faeaa")),
        ),
        (
            "vivid",
            json::s(c.get("vivid").map(|s| s.as_str()).unwrap_or("#f1e8ec")),
        ),
        (
            "mid",
            json::s(c.get("mid").map(|s| s.as_str()).unwrap_or("#b57d8f")),
        ),
        (
            "muted",
            json::s(c.get("muted").map(|s| s.as_str()).unwrap_or("#756a70")),
        ),
        (
            "warn",
            json::s(c.get("warn").map(|s| s.as_str()).unwrap_or("#e6ba78")),
        ),
        (
            "red",
            json::s(c.get("red").map(|s| s.as_str()).unwrap_or("#ef7389")),
        ),
        (
            "ok",
            json::s(c.get("ok").map(|s| s.as_str()).unwrap_or("#8fd3a0")),
        ),
        (
            "accent",
            json::s(c.get("accent").map(|s| s.as_str()).unwrap_or("#ea9fb7")),
        ),
        (
            "text",
            json::s(c.get("text").map(|s| s.as_str()).unwrap_or("#f1e8ec")),
        ),
        (
            "subtle",
            json::s(c.get("subtle").map(|s| s.as_str()).unwrap_or("#b8abb1")),
        ),
        (
            "page",
            json::s(c.get("page").map(|s| s.as_str()).unwrap_or("#121012")),
        ),
        (
            "bg_code",
            json::s(c.get("bg_code").map(|s| s.as_str()).unwrap_or("#191619")),
        ),
        (
            "bg_think",
            json::s(c.get("bg_think").map(|s| s.as_str()).unwrap_or("#161316")),
        ),
        (
            "bg_user",
            json::s(c.get("bg_user").map(|s| s.as_str()).unwrap_or("#1e1a1e")),
        ),
        (
            "bg_card",
            json::s(c.get("bg_card").map(|s| s.as_str()).unwrap_or("#1a171a")),
        ),
        (
            "bg_modal",
            json::s(c.get("bg_modal").map(|s| s.as_str()).unwrap_or("#171517")),
        ),
        (
            "bg_select",
            json::s(c.get("bg_select").map(|s| s.as_str()).unwrap_or("#2a2328")),
        ),
    ];
    let out = json::write_indent(&json::obj(fields)) + "\n";
    std::fs::write(&path, out).map_err(|e| format!("Write {}: {}", path.display(), e))?;
    Ok(path.to_string_lossy().to_string())
}

/// The compact 11x6 full-cell grid of the NEKOPARA pixel star emblem. Terminal
/// cells are twice as tall as wide, so six rows keep the silhouette compact.
/// The shape is a five-point star: centered top point, tapered shoulders,
/// horizontal arms, body and two separated bottom legs. `G` is the rose body
/// and the left half border walks through soft blush, amber, rose, teal and
/// mint tones in `P W R T C` order.
pub const STAR_LOGO_PIXELS: [&str; 6] = [
    ".....P.....",
    "....WGG....",
    "WWWWGGGGGGG",
    ".RGGGGGGGG.",
    ".TGG...GGG.",
    ".CG.....GG.",
];

fn star_colour(th: &Theme, code: char) -> String {
    let (key, fallback) = match code {
        'G' => ("accent", "#ea9fb7"),
        'P' => ("vivid", "#f7dbe4"),
        'W' => ("warn", "#e6ba78"),
        'R' => ("red", "#ef7389"),
        'T' => ("teal", "#7faeaa"),
        'C' => ("ok", "#8fd3a0"),
        _ => ("accent", "#ea9fb7"),
    };
    th.raw
        .get(key)
        .filter(|v| parse_hex(v).is_some())
        .cloned()
        .unwrap_or_else(|| fallback.to_string())
}

/// Paint the pixel star with solid full-block cells, matching fg and bg.
pub fn render_st_logo(th: &Theme) -> Vec<String> {
    let mut cells: BTreeMap<char, String> = BTreeMap::new();
    for code in ['G', 'P', 'W', 'R', 'T', 'C'] {
        let hex = star_colour(th, code);
        cells.insert(code, format!("{}{}\u{2588}", hex_fg(&hex), hex_bg(&hex)));
    }
    STAR_LOGO_PIXELS
        .iter()
        .map(|row| {
            let mut out = String::new();
            for ch in row.chars() {
                match cells.get(&ch) {
                    Some(cell) => out.push_str(cell),
                    None => {
                        out.push_str(&th.page);
                        out.push(' ');
                    }
                }
            }
            out.push_str(RESET);
            out
        })
        .collect()
}

pub const WORDMARK: &str = "S T H A R N E S S";
pub const BADGE: &str = " HARNESS ";
pub const BORDER_LABEL: &str = "STHARNESS";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_is_nekopara() {
        let list = builtin_themes();
        assert_eq!(list.len(), 9);
        let th = &list[0];
        assert_eq!(th.name, "stharness");
        assert_eq!(th.raw["page"], "#121012");
        assert_eq!(th.raw["edge"], "#d98fa6");
        assert_eq!(th.raw["accent"], "#ea9fb7");
        assert_eq!(th.raw["text"], "#f1e8ec");
        assert_eq!(th.raw["muted"], "#756a70");
        assert_eq!(th.raw["subtle"], "#b8abb1");
        // Every builtin theme resolves its 19 fields.
        for t in &list {
            assert!(!t.page.is_empty() && !t.text.is_empty());
        }
    }

    #[test]
    fn emblem_is_a_compact_11_by_6_star_with_multitone_half_border() {
        let th = builtin_themes()[0].clone();
        for row in STAR_LOGO_PIXELS {
            assert_eq!(row.chars().count(), 11);
        }
        // Five-point star silhouette: tip, shoulders, arms, body, split legs.
        let solid: Vec<usize> = STAR_LOGO_PIXELS
            .iter()
            .map(|r| r.chars().filter(|c| *c != '.').count())
            .collect();
        assert_eq!(solid, vec![1, 3, 11, 9, 6, 4]);
        assert!(STAR_LOGO_PIXELS[5].starts_with(".CG"));
        assert!(STAR_LOGO_PIXELS[5].ends_with("GG."));
        let lines = render_st_logo(&th);
        assert_eq!(lines.len(), 6);
        assert!(lines[0].contains('\u{2588}'));
        assert!(lines[0].contains("\x1b[38;2;247;219;228m"));
        assert!(lines[1].contains("\x1b[38;2;230;186;120m"));
        assert!(lines[2].contains("\x1b[38;2;234;159;183m"));
        assert!(lines[3].contains("\x1b[38;2;239;115;137m"));
        assert!(lines[4].contains("\x1b[38;2;127;174;170m"));
        assert!(lines[5].contains("\x1b[38;2;143;211;160m"));
        assert!(WORDMARK.contains("S T H A R N E S S"));
        assert_eq!(BADGE.trim(), "HARNESS");
        assert_eq!(BORDER_LABEL, "STHARNESS");
    }

    #[test]
    fn custom_theme_inherits_and_overrides() {
        let dir = std::env::temp_dir().join(format!("st-themes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("mine.json"),
            r##"{"name":"mine","edge":"#112233","page":"#445566"}"##,
        )
        .unwrap();
        let list = load_themes(dir.to_str().unwrap());
        let th = theme_by_name(&list, "mine");
        assert_eq!(th.raw["edge"], "#112233");
        assert_eq!(th.raw["page"], "#445566");
        assert_eq!(th.raw["text"], "#f1e8ec");
        let path = export_theme_template(dir.to_str().unwrap(), &th).unwrap();
        assert!(path.ends_with("custom-mine.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
