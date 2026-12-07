//! Layout and painting. The parts that never change (background light, glass
//! panes, header) are rendered once and copied for every following repaint.

use crate::render::{rgba, white, Canvas, Color, Rect};
use crate::ui::{format_fps, Hit, State, PRESETS, ROW, VISIBLE_ROWS};

/// Client area in logical (96 DPI) pixels.
pub const WIDTH: f32 = 360.0;
pub const HEIGHT: f32 = 574.0;
/// Height of the strip that drags the window.
pub const HEADER: f32 = 62.0;

const ACCENT: Color = rgba(150, 220, 255, 1.0);
const GOOD: Color = rgba(140, 240, 190, 0.95);

fn scaled(s: f32) -> impl Fn(f32, f32, f32, f32) -> Rect {
    move |x, y, w, h| Rect { x: x * s, y: y * s, w: w * s, h: h * s }
}

fn chip_rect(i: usize) -> (f32, f32, f32, f32) {
    (28.0 + i as f32 * 51.2, 252.0, 48.0, 34.0)
}

/// Everything that stays the same between repaints, including all the glass
/// that bends the picture behind it.
fn background(state: &State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    // Without acrylic (Windows 10) the background has to be opaque.
    canvas.wallpaper(if state.glass { 0.92 } else { 1.0 });
    let frosted = canvas.blurred((7.0 * s) as usize);

    for (y, h, radius) in [(68.0, 58.0, 22.0), (138.0, 164.0, 32.0), (314.0, 130.0, 30.0)] {
        canvas.lens(r(16.0, y, 328.0, h), radius * s, 15.0 * s, &frosted, s);
    }
    canvas.lens(r(16.0, 456.0, 328.0, 54.0), 27.0 * s, 15.0 * s, &frosted, s);
    for x in [280.0, 316.0] {
        canvas.lens(r(x, 18.0, 28.0, 28.0), 14.0 * s, 7.0 * s, &frosted, s);
    }
    // Controls sitting on a pane bend that pane.
    let surface = canvas.save();
    // A common tint evens out whatever ribbon happens to lie behind each one,
    // so none of them looks pressed.
    let mut control = |rect: Rect, radius: f32, bevel: f32| {
        canvas.lens(rect, radius, bevel, &surface, s);
        canvas.fill(rect, radius, rgba(12, 28, 82, 0.62), rgba(8, 18, 58, 0.66));
        canvas.rim(rect, radius, 1.3 * s, 0.70, 0.14);
    };
    for x in [30.0, 282.0] {
        control(r(x, 166.0, 48.0, 48.0), 24.0 * s, 11.0 * s);
    }
    for i in 0..PRESETS.len() {
        let (x, y, w, h) = chip_rect(i);
        control(r(x, y, w, h), 17.0 * s, 8.0 * s);
    }

    // Logo: three evenly spaced bars, like evenly paced frames.
    let logo = r(18.0, 16.0, 34.0, 34.0);
    canvas.halo(logo, 11.0 * s, 12.0 * s, rgba(80, 160, 255, 0.45));
    canvas.fill(logo, 11.0 * s, rgba(105, 205, 255, 0.95), rgba(45, 75, 230, 0.95));
    canvas.rim(logo, 11.0 * s, 1.3 * s, 0.85, 0.15);
    for i in 0..3 {
        let bar = r(26.0 + i as f32 * 7.0, 25.0, 4.0, 16.0);
        canvas.fill(bar, 2.0 * s, white(0.98), white(0.88));
    }
    canvas.text(r(62.0, 8.0, 200.0, 32.0), "glasscap", state.fonts.title, white(0.98), -1);
    let subtitle = state.tr("Rovnoměrný limit FPS", "Even frame pacing");
    canvas.text(r(63.0, 40.0, 200.0, 16.0), subtitle, state.fonts.small, white(0.70), -1);
}

pub fn paint(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    state.zones.clear();

    match &state.backdrop {
        Some(pixels) if pixels.len() == canvas.len() => canvas.restore(pixels),
        _ => {
            background(state, canvas);
            state.backdrop = Some(canvas.save());
        }
    }

    window_buttons(state, canvas);
    selector(state, canvas);
    frame_rate(state, canvas);
    graph(state, canvas);

    // Main button.
    let button = r(16.0, 456.0, 328.0, 54.0);
    let lift = if state.hover == Some(Hit::Toggle) { 0.10 } else { 0.0 };
    let label = if state.active {
        canvas.fill(button, 27.0 * s, white(0.06 + lift), white(0.02 + lift));
        state.tr("Vypnout limit", "Turn limit off")
    } else {
        canvas.halo(button, 27.0 * s, 16.0 * s, rgba(60, 140, 255, 0.40 + lift));
        canvas.fill(
            button,
            27.0 * s,
            rgba(80, 180, 255, 0.72 + lift),
            rgba(30, 75, 235, 0.78 + lift),
        );
        canvas.rim(button, 27.0 * s, 1.4 * s, 0.85, 0.16);
        state.tr("Zapnout limit", "Turn limit on")
    };
    canvas.text(button, label, state.fonts.strong, white(0.99), 0);
    state.zones.push((button, Hit::Toggle));

    // Status.
    let (status, colour) = if !state.message.is_empty() {
        (state.message.clone(), rgba(255, 170, 150, 0.98))
    } else if state.active {
        let word = state.tr("Aktivní", "Active");
        let text = match state.measured {
            Some(f) if f > 0.0 => format!("●  {word}  ·  {f:.1} FPS"),
            Some(_) => state
                .tr("●  Aktivní · žádné DXGI snímky", "●  Active · no DXGI frames seen")
                .into(),
            None => format!("●  {word}"),
        };
        (text, GOOD)
    } else {
        (state.tr("○  Vypnuto", "○  Off").into(), white(0.72))
    };
    canvas.text(r(16.0, 520.0, 328.0, 22.0), &status, state.fonts.body, colour, 0);
    let hint = if state.active {
        state.tr("Okno můžete zavřít, limit zůstane.", "You can close this window; the limit stays.")
    } else {
        state.tr("Jen pro hry bez anti-cheatu.", "Only for games without anti-cheat.")
    };
    canvas.text(r(16.0, 546.0, 328.0, 18.0), hint, state.fonts.small, white(0.62), 0);

    if state.list_open {
        list(state, canvas);
    }
}

fn window_buttons(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    for (hit, x) in [(Hit::Minimize, 280.0), (Hit::Close, 316.0)] {
        let button = r(x, 18.0, 28.0, 28.0);
        let hovered = state.hover == Some(hit);
        if hovered {
            let (top, bottom) = if hit == Hit::Close {
                (rgba(255, 95, 110, 0.85), rgba(220, 55, 90, 0.85))
            } else {
                (white(0.22), white(0.12))
            };
            canvas.fill(button, 14.0 * s, top, bottom);
        }
        let ink = white(if hovered { 1.0 } else { 0.85 });
        if hit == Hit::Close {
            canvas.stroke((x + 10.0) * s, 28.0 * s, (x + 18.0) * s, 36.0 * s, 1.4 * s, ink);
            canvas.stroke((x + 18.0) * s, 28.0 * s, (x + 10.0) * s, 36.0 * s, 1.4 * s, ink);
        } else {
            canvas.stroke((x + 9.0) * s, 32.0 * s, (x + 19.0) * s, 32.0 * s, 1.4 * s, ink);
        }
        state.zones.push((button, hit));
    }
}

fn selector(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    let selector = r(16.0, 68.0, 328.0, 58.0);
    if state.hover == Some(Hit::Selector) {
        canvas.fill(selector, 22.0 * s, white(0.10), white(0.05));
    }
    match &state.selected {
        Some(t) => {
            canvas.text(r(32.0, 77.0, 266.0, 20.0), &t.exe, state.fonts.strong, white(0.95), -1);
            let detail = format!("PID {}  ·  {}", t.pid, t.title);
            canvas.text(r(32.0, 98.0, 266.0, 18.0), &detail, state.fonts.small, white(0.72), -1);
        }
        None => {
            let text = state.tr("Vyberte hru…", "Choose a game…");
            canvas.text(r(32.0, 68.0, 266.0, 58.0), text, state.fonts.strong, white(0.85), -1);
        }
    }
    canvas.stroke(311.0 * s, 95.0 * s, 316.0 * s, 100.0 * s, 1.6 * s, white(0.65));
    canvas.stroke(316.0 * s, 100.0 * s, 321.0 * s, 95.0 * s, 1.6 * s, white(0.65));
    state.zones.push((selector, Hit::Selector));
}

fn frame_rate(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    for (hit, x) in [(Hit::Minus, 30.0), (Hit::Plus, 282.0)] {
        let button = r(x, 166.0, 48.0, 48.0);
        if state.hover == Some(hit) {
            canvas.fill(button, 24.0 * s, white(0.18), white(0.08));
        }
        let (cx, cy) = ((x + 24.0) * s, 190.0 * s);
        canvas.stroke(cx - 7.0 * s, cy, cx + 7.0 * s, cy, 2.0 * s, white(0.92));
        if hit == Hit::Plus {
            canvas.stroke(cx, cy - 7.0 * s, cx, cy + 7.0 * s, 2.0 * s, white(0.92));
        }
        state.zones.push((button, hit));
    }

    let value = r(88.0, 146.0, 184.0, 78.0);
    if state.active {
        canvas.glow(180.0 * s, 188.0 * s, 80.0 * s, rgba(90, 190, 255, 0.26));
    }
    let (number, colour) = match &state.typed {
        Some(t) => (format!("{t}|"), ACCENT),
        None => (format_fps(state.fps_milli), white(0.98)),
    };
    canvas.text(value, &number, state.fonts.huge, colour, 0);
    state.zones.push((value, Hit::Value));
    let frame_time = format!("FPS  ·  {:.2} ms", 1_000_000.0 / state.fps_milli as f64);
    canvas.text(r(40.0, 224.0, 280.0, 18.0), &frame_time, state.fonts.small, white(0.75), 0);

    for (i, preset) in PRESETS.iter().enumerate() {
        let (x, y, w, h) = chip_rect(i);
        let chip = r(x, y, w, h);
        let selected = state.fps_milli == preset * 1000;
        if selected {
            canvas.halo(chip, 17.0 * s, 10.0 * s, rgba(150, 205, 255, 0.55));
            canvas.fill(chip, 17.0 * s, white(0.97), rgba(222, 236, 255, 0.94));
        } else if state.hover == Some(Hit::Preset(i)) {
            canvas.fill(chip, 17.0 * s, white(0.18), white(0.09));
        }
        let ink = if selected { rgba(12, 40, 120, 1.0) } else { white(0.96) };
        canvas.text(chip, &preset.to_string(), state.fonts.strong, ink, 0);
        state.zones.push((chip, Hit::Preset(i)));
    }
}

/// Frame times of the last presents, with the target as a centre line.
fn graph(state: &State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    let title = state.tr("ČASY SNÍMKŮ", "FRAME TIMES");
    canvas.text(r(32.0, 322.0, 150.0, 18.0), title, state.fonts.small, white(0.70), -1);
    let plot = r(32.0, 346.0, 296.0, 68.0);

    let Some(stats) = state.stats.as_ref().filter(|_| state.active) else {
        let text = if state.active {
            state.tr("Čekám na snímky…", "Waiting for frames…")
        } else {
            state.tr("Graf se ukáže po zapnutí limitu", "Turn the limit on to see the graph")
        };
        canvas.text(plot, text, state.fonts.small, white(0.65), 0);
        return;
    };

    let target = 1_000_000.0 / state.fps_milli as f32;
    let deviation = format!("σ {:.2} ms", stats.deviation);
    canvas.text(r(178.0, 322.0, 150.0, 18.0), &deviation, state.fonts.small, GOOD, 1);

    // Centre = target, so even pacing is a flat line in the middle.
    let y_of = |ms: f32| plot.y + plot.h * (1.0 - (ms / (target * 2.0)).clamp(0.0, 1.0));
    let middle = y_of(target);
    let mut x = plot.x;
    while x < plot.x + plot.w {
        canvas.stroke(x, middle, x + 3.0 * s, middle, s, white(0.28));
        x += 8.0 * s;
    }
    canvas.graph(plot, &state.history, y_of, 1.7 * s, ACCENT);

    let summary = format!(
        "{} {:.2}  ·  p99 {:.2}  ·  max {:.2} ms",
        state.tr("průměr", "mean"),
        stats.mean,
        stats.p99,
        stats.max
    );
    canvas.text(r(32.0, 420.0, 296.0, 18.0), &summary, state.fonts.small, white(0.72), 0);
}

fn list(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    state.zones.clear();
    let rows = state.targets.len().clamp(1, VISIBLE_ROWS);
    let panel = r(16.0, 68.0, 328.0, rows as f32 * ROW + 16.0);
    canvas.shadow(panel, 22.0 * s, 24.0 * s, 8.0 * s, 0.55);
    canvas.fill(panel, 22.0 * s, rgba(20, 42, 100, 0.97), rgba(9, 18, 48, 0.98));
    canvas.rim(panel, 22.0 * s, 1.4 * s, 0.70, 0.14);
    if state.targets.is_empty() {
        let text = state.tr("Žádná okna", "No windows");
        canvas.text(r(16.0, 76.0, 328.0, ROW), text, state.fonts.body, white(0.7), 0);
    }
    for (slot, i) in (state.scroll..state.targets.len()).take(VISIBLE_ROWS).enumerate() {
        let y = 76.0 + slot as f32 * ROW;
        let row = r(24.0, y, 312.0, ROW);
        if state.hover == Some(Hit::Row(i)) {
            canvas.fill(row, 12.0 * s, rgba(110, 180, 255, 0.30), rgba(120, 110, 245, 0.20));
        }
        let t = &state.targets[i];
        canvas.text(r(36.0, y + 4.0, 290.0, 18.0), &t.exe, state.fonts.strong, white(0.95), -1);
        canvas.text(r(36.0, y + 23.0, 290.0, 16.0), &t.title, state.fonts.small, white(0.72), -1);
        state.zones.push((row, Hit::Row(i)));
    }
}

/// Renders the window off screen with sample data into a BMP, for checking the
/// design: `GLASSCAP_SNAPSHOT=dir cargo test -p glasscap`.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Stats, Target};

    #[test]
    fn snapshot() {
        let Some(dir) = std::env::var_os("GLASSCAP_SNAPSHOT") else {
            return;
        };
        for (name, active, open) in [("off", false, false), ("on", true, false), ("list", false, true)] {
            let mut state = State::new(true, 1.5, true, 30_000);
            state.selected = Some(Target { pid: 4242, exe: "game.exe".into(), title: "Sample game".into() });
            if open {
                for i in 0..4 {
                    state.targets.push(Target { pid: i, exe: format!("app{i}.exe"), title: "Sample window".into() });
                }
                state.list_open = true;
                state.hover = Some(Hit::Row(1));
            }
            if active {
                state.active = true;
                state.measured = Some(30.0);
                state.history = (0..240)
                    .map(|i| 33.33 + (i as f32 * 0.7).sin() * 0.12 + (i as f32 * 0.23).sin() * 0.08)
                    .collect();
                state.stats = Stats::of(&state.history);
            }
            let mut canvas = Canvas::new((WIDTH * 1.5) as i32, (HEIGHT * 1.5) as i32);
            paint(&mut state, &mut canvas);
            // A second paint goes through the cached background.
            let first = canvas.save();
            paint(&mut state, &mut canvas);
            assert!(first == canvas.save(), "cached repaint differs");
            let start = std::time::Instant::now();
            for _ in 0..50 {
                paint(&mut state, &mut canvas);
            }
            println!("{name}: repaint {:.2} ms", start.elapsed().as_secs_f64() * 20.0);
            let path = std::path::Path::new(&dir).join(format!("snapshot-{name}.bmp"));
            std::fs::write(path, canvas.to_bmp([52, 52, 58])).unwrap();
        }
    }
}
