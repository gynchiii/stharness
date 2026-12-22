//! The composer border animator: a 20 FPS colour pulse between theme edge and
//! accent, labelled with what the turn is doing or STHARNESS when idle.

use super::theme::{parse_hex, Theme};

fn lerp(a: (u8, u8, u8), b: (u8, u8, u8), t: f64) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    (
        (a.0 as f64 + (b.0 as f64 - a.0 as f64) * t).round() as u8,
        (a.1 as f64 + (b.1 as f64 - a.1 as f64) * t).round() as u8,
        (a.2 as f64 + (b.2 as f64 - a.2 as f64) * t).round() as u8,
    )
}

/// The RGB colour of the border at a tick, animating when the turn is busy.
pub fn border_rgb(th: &Theme, tick: u64, animating: bool) -> (u8, u8, u8) {
    let edge = parse_hex(th.raw.get("edge").map(|s| s.as_str()).unwrap_or("#d98fa6"))
        .unwrap_or((217, 143, 166));
    let accent = parse_hex(
        th.raw
            .get("accent")
            .map(|s| s.as_str())
            .unwrap_or("#ea9fb7"),
    )
    .unwrap_or(edge);
    let ok = parse_hex(th.raw.get("ok").map(|s| s.as_str()).unwrap_or("#8fd3a0")).unwrap_or(edge);
    if !animating {
        return edge;
    }
    let phase = (tick as f64 * 0.5) % 1.0;
    let t = 0.5 - 0.5 * (phase * std::f64::consts::TAU).cos();
    lerp(edge, lerp(accent, ok, 0.5), t)
}

/// The label the border carries: what the turn is doing, or STHARNESS.
pub fn border_label(status: &str) -> &'static str {
    match status {
        "loading" => "LOADING",
        "streaming" => "WRITING",
        "deciding" => "WAITING",
        "executing" => "CODING",
        "preflight" => "THINKING",
        "compacting" => "COMPACTING",
        _ => super::theme::BORDER_LABEL,
    }
}

pub fn fg_rgb(rgb: (u8, u8, u8)) -> String {
    format!("\x1b[38;2;{};{};{}m", rgb.0, rgb.1, rgb.2)
}

fn rgb_of(th: &Theme, key: &str, fallback: (u8, u8, u8)) -> (u8, u8, u8) {
    let default = match key {
        "muted" => "#756a70",
        "mid" => "#b57d8f",
        "teal" => "#7faeaa",
        "vivid" => "#f7dbe4",
        "ok" => "#8fd3a0",
        "edge" => "#d98fa6",
        _ => "#d98fa6",
    };
    parse_hex(th.raw.get(key).map(|s| s.as_str()).unwrap_or(default)).unwrap_or(fallback)
}

/// The pulse colour of one dashed border cell at a coordinate.
pub fn dash_color(th: &Theme, tick: u64, coord: f64, animating: bool) -> (u8, u8, u8) {
    let muted = rgb_of(th, "muted", (117, 106, 112));
    let mid = rgb_of(th, "mid", (181, 125, 143));
    if !animating {
        return mid;
    }
    let teal = rgb_of(th, "teal", (127, 174, 170));
    let edge = rgb_of(th, "edge", (217, 143, 166));
    let vivid = rgb_of(th, "vivid", (247, 219, 228));
    let ok = rgb_of(th, "ok", (143, 211, 160));
    let stride = 96.0;
    let travel = (tick as f64 * 1.15) % stride;
    let mut delta = (coord - travel) % stride;
    if delta > stride / 2.0 {
        delta -= stride;
    } else if delta < -stride / 2.0 {
        delta += stride;
    }
    let e = if delta.abs() <= 1.2 {
        1.0
    } else if delta > 0.0 {
        let d = delta - 1.2;
        (-(d * d) / 8.0).exp()
    } else {
        let d = -delta - 1.2;
        (-(d * d) / 60.5).exp()
    };
    if e < 0.02 {
        return muted;
    }
    if e < 0.25 {
        lerp(muted, teal, e / 0.25)
    } else if e < 0.55 {
        lerp(teal, edge, (e - 0.25) / 0.30)
    } else if e < 0.80 {
        lerp(edge, vivid, (e - 0.55) / 0.25)
    } else {
        lerp(vivid, ok, (e - 0.80) / 0.20)
    }
}

/// A run of thin border cells with a left-to-right travelling pulse.
pub fn dash_run(th: &Theme, tick: u64, width: usize, start: f64, animating: bool) -> String {
    if width == 0 {
        return String::new();
    }
    if !animating {
        let rgb = dash_color(th, tick, start, false);
        return format!("{}{}", fg_rgb(rgb), "─".repeat(width));
    }
    let mut out = String::new();
    let mut last = String::new();
    for i in 0..width {
        let col = fg_rgb(dash_color(th, tick, start + i as f64, true));
        if col != last {
            out.push_str(&col);
            last = col;
        }
        out.push('─');
    }
    out
}

/// Colour of the right-aligned composer label at a tick.
pub fn badge_color(th: &Theme, tick: u64, animating: bool) -> String {
    if !animating {
        return th.accent.clone();
    }
    let edge = rgb_of(th, "edge", (217, 143, 166));
    let vivid = rgb_of(th, "vivid", (247, 219, 228));
    let ok = rgb_of(th, "ok", (143, 211, 160));
    let phase = (tick as f64 * 0.13) % std::f64::consts::TAU;
    let t = 0.5 - 0.5 * phase.cos();
    fg_rgb(if t < 0.5 {
        lerp(edge, vivid, t * 2.0)
    } else {
        lerp(vivid, ok, (t - 0.5) * 2.0)
    })
}
