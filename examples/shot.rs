#![allow(clippy::all)]
//! Renders the TUI's own frame output for the README screenshots and hands
//! the styled cells to examples/shot.swift for crisp Retina PNG output.

use std::process::Command;

use stharness::json::{self, Value};
use stharness::tui::model::{Model, Overlay};
use stharness::tui::theme::parse_hex;
use stharness::tui::view::render_frame;

const COLS: usize = 92;
const ROWS: usize = 44;
const PROJECT: &str = "/Users/demo/workspace/stharness";
const HOME: &str = "~/.stharness";
const MODEL: &str = "qwen3-coder-30b";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Style {
    fg: (u8, u8, u8),
    bg: (u8, u8, u8),
    bold: bool,
    dim: bool,
    italic: bool,
}

impl Style {
    fn reset(fg: (u8, u8, u8), bg: (u8, u8, u8)) -> Style {
        Style {
            fg,
            bg,
            bold: false,
            dim: false,
            italic: false,
        }
    }
}

fn rgb_int(c: (u8, u8, u8)) -> i64 {
    ((c.0 as i64) << 16) | ((c.1 as i64) << 8) | c.2 as i64
}

fn fill(raw: &str, project: &str, model: &str, version: &str) -> String {
    raw.replace("__PROJECT__", project)
        .replace("__MODEL__", model)
        .replace("__VERSION__", version)
}

fn base_model(version: &str) -> Model {
    let mut m = Model::new(COLS, ROWS, version, HOME);
    m.project = PROJECT.to_string();
    let state = json::parse(&fill(
        r#"{
          "agent":"local",
          "agents":[{"id":"local","name":"local","model":"__MODEL__","url":"http://127.0.0.1:8080","effort":"auto"}],
          "config":{"permissions":"allowlist","compact_at":0.8,"toolset":"full"},
          "projects":["__PROJECT__"],
          "version":"__VERSION__"
        }"#,
        PROJECT,
        MODEL,
        version,
    ))
    .unwrap();
    m.apply_state(state);
    m
}

fn home_model(version: &str) -> Model {
    let mut m = base_model(version);
    m.tick = 0;
    m
}

fn chat_model(version: &str) -> Model {
    let mut m = base_model(version);
    let mcp = json::parse(
        r#"{"servers":[{"name":"docs","transport":"http","state":"running","enabled":true,"tools":[{"name":"search"},{"name":"fetch"}]}]}"#,
    )
    .unwrap();
    m.apply_mcp(mcp);
    let sess = json::parse(&fill(
        r#"{
          "id":"s1",
          "project":"__PROJECT__",
          "title":"Local search and post-edit diagnostics",
          "state":"final",
          "mode":"execute",
          "model":"__MODEL__",
          "fill":14200,
          "n_ctx":160000,
          "entries":[
            {"seq":1,"kind":"user","content":"Audit the searxng provider and add a local web_fetch tool."},
            {"seq":2,"kind":"assistant","reasoning":"The provider needs a local JSON endpoint and the page reader should stay in the crate.","tool_calls":[{"id":"c1","function":{"name":"web_fetch","arguments":"{\"url\":\"https://docs.searxng.org/dev/search_api.html\",\"chars\":4000}"}}]},
            {"seq":3,"kind":"tool","tool_call_id":"c1","content":"URL: https://docs.searxng.org/dev/search_api.html\nTitle: Search API - SearXNG Documentation\nGET /search?format=json&q=...\nStatus: 200 OK","exit_code":0},
            {"seq":4,"kind":"assistant","tool_calls":[{"id":"c2","function":{"name":"edit","arguments":"{\"path\":\"src/search/searxng.rs\"}"}}]},
            {"seq":5,"kind":"tool","tool_call_id":"c2","content":"@@ -1,3 +1,5 @@\n pub fn search(base: &str, query: &str) -> Result<String, String> {\n+    let url = format!(\"{}/search?format=json&q={}\", base, query);\n+    http::get(&url).map_err(|e| e.to_string())\n }","tool_name":"edit","exit_code":0},
            {"seq":6,"kind":"assistant","content":"Added the local `searxng` provider and the `web_fetch` tool with zero external dependencies.\n\n| Component | File | Behaviour |\n| --- | --- | --- |\n| Local search | `src/search/searxng.rs` | JSON `/search`, no API key |\n| Page reader | `src/tools/fetch.rs` | Stdlib HTML extraction, 8K to 32K cap |\n| Syntax gate | `src/tools/diag.rs` | In-process checks after edit |\n\nAll 18 packages pass `make check`.","meta":{"model":"__MODEL__","ms":4200,"tok_per_s":94.8,"requests":2},"at":"now"},
            {"seq":7,"kind":"user","content":"Great. Now update README.md and verify the release build."},
            {"seq":8,"kind":"assistant","reasoning":"Check the screenshots section and rerun make check before opening the PR.","content":"Updating `README.md` and verifying the release build now."}
          ]
        }"#,
        PROJECT,
        MODEL,
        version,
    ))
    .unwrap();
    m.apply_session(sess);
    m.tick = 8;
    m
}

fn commands_model(version: &str) -> Model {
    let mut m = chat_model(version);
    m.overlay = Overlay::Commands {
        filter: String::new(),
        index: 13,
    };
    m
}

fn themes_model(version: &str) -> Model {
    let mut m = chat_model(version);
    m.overlay = Overlay::Themes { index: 0 };
    m
}

fn apply_sgr(params: &str, st: &mut Style, default_fg: (u8, u8, u8), default_bg: (u8, u8, u8)) {
    let nums: Vec<u16> = params
        .split(';')
        .map(|p| p.parse::<u16>().unwrap_or(0))
        .collect();
    let mut i = 0;
    while i < nums.len() {
        match nums[i] {
            0 => *st = Style::reset(default_fg, default_bg),
            1 => st.bold = true,
            2 => st.dim = true,
            3 => st.italic = true,
            22 => st.bold = false,
            23 => st.italic = false,
            38 if i + 4 < nums.len() && nums[i + 1] == 2 => {
                st.fg = (nums[i + 2] as u8, nums[i + 3] as u8, nums[i + 4] as u8);
                i += 4;
            }
            48 if i + 4 < nums.len() && nums[i + 1] == 2 => {
                st.bg = (nums[i + 2] as u8, nums[i + 3] as u8, nums[i + 4] as u8);
                i += 4;
            }
            39 => st.fg = default_fg,
            49 => st.bg = default_bg,
            _ => {}
        }
        i += 1;
    }
}

fn parse_rows(frame: &str, default_fg: (u8, u8, u8), default_bg: (u8, u8, u8)) -> Vec<Value> {
    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    let mut style = Style::reset(default_fg, default_bg);
    let mut it = frame.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            if let Some(row) = rows.last_mut() {
                row.push((c, style));
            }
            continue;
        }
        if it.peek() != Some(&'[') {
            continue;
        }
        it.next();
        let mut params = String::new();
        let mut final_ch = '\0';
        for n in it.by_ref() {
            if ('@'..='~').contains(&n) {
                final_ch = n;
                break;
            }
            params.push(n);
        }
        match final_ch {
            'm' => apply_sgr(&params, &mut style, default_fg, default_bg),
            'H' => {
                // Row moves end in ;1H; the final cursor placement uses ;xH.
                let parts: Vec<&str> = params.split(';').collect();
                if parts.len() == 2 && parts[1] == "1" && parts[0].parse::<usize>().is_ok() {
                    rows.push(Vec::new());
                }
            }
            _ => {}
        }
    }
    rows.into_iter()
        .take(ROWS)
        .map(|cells| {
            let mut runs: Vec<(String, Style)> = Vec::new();
            for (ch, st) in cells {
                if let Some(last) = runs.last_mut() {
                    if last.1 == st {
                        last.0.push(ch);
                        continue;
                    }
                }
                runs.push((ch.to_string(), st));
            }
            Value::Arr(
                runs.into_iter()
                    .map(|(text, st)| {
                        json::obj(vec![
                            ("text", json::s(text)),
                            ("fg", json::i(rgb_int(st.fg))),
                            ("bg", json::i(rgb_int(st.bg))),
                            ("bold", Value::Bool(st.bold)),
                            ("dim", Value::Bool(st.dim)),
                            ("italic", Value::Bool(st.italic)),
                        ])
                    })
                    .collect(),
            )
        })
        .collect()
}

fn scene(name: &str, m: &Model) -> Value {
    let (frame, _) = render_frame(m);
    let default_bg = m
        .theme
        .raw
        .get("page")
        .and_then(|s| parse_hex(s))
        .unwrap_or((18, 16, 18));
    let default_fg = m
        .theme
        .raw
        .get("text")
        .and_then(|s| parse_hex(s))
        .unwrap_or((241, 232, 236));
    let rows = parse_rows(&frame, default_fg, default_bg);
    json::obj(vec![
        ("name", json::s(name)),
        ("cols", json::i(COLS as i64)),
        ("rows", json::i(ROWS as i64)),
        ("page", json::i(rgb_int(default_bg))),
        ("cells", Value::Arr(rows)),
    ])
}

fn main() {
    let version = env!("CARGO_PKG_VERSION");
    let jobs: [(&str, fn(&str) -> Model); 4] = [
        ("tui-home", home_model),
        ("tui-chat", chat_model),
        ("tui-commands", commands_model),
        ("tui-themes", themes_model),
    ];
    let scenes: Vec<Value> = jobs
        .iter()
        .map(|(name, build)| scene(name, &build(version)))
        .collect();

    let root = env!("CARGO_MANIFEST_DIR");
    let frames_path = format!("{}/target/screenshot-frames.json", root);
    let out_dir = format!("{}/docs/screenshots", root);
    let _ = std::fs::create_dir_all(format!("{}/target", root));
    let text = json::write_compact(&Value::Arr(scenes)) + "\n";
    std::fs::write(&frames_path, text).expect("write frame json");

    let status = Command::new("swift")
        .arg(format!("{}/examples/shot.swift", root))
        .arg(&frames_path)
        .arg(&out_dir)
        .status()
        .expect("run swift rasterizer; requires macOS with Swift installed");
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
}
