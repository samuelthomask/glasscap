//! Layout and painting. The parts that never change (background, glass panes,
//! header) are rendered once and copied for every following repaint.

use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{LoadImageW, IMAGE_ICON, LR_SHARED};

use crate::render::{mix, rgba, white, Canvas, Color, Rect};
use crate::ui::{Hit, State, Update, PRESETS, ROW, VISIBLE_ROWS};

/// Visible part of the window in logical (96 DPI) pixels.
pub const WIDTH: f32 = 360.0;
pub const HEIGHT: f32 = 574.0;
/// Transparent border around it that holds the shadow.
pub const MARGIN: f32 = 24.0;
pub const RADIUS: f32 = 30.0;
/// Height of the strip that drags the window.
pub const HEADER: f32 = 62.0;

const ACCENT: Color = rgba(92, 176, 255, 1.0);
const GOOD: Color = rgba(112, 232, 178, 0.96);
const INK: Color = rgba(10, 14, 32, 1.0);

fn scaled(s: f32) -> impl Fn(f32, f32, f32, f32) -> Rect {
    move |x, y, w, h| Rect { x: x * s, y: y * s, w: w * s, h: h * s }
}

fn faded(c: Color, k: f32) -> Color {
    Color { a: c.a * k, ..c }
}

fn chip_x(i: f32) -> f32 {
    28.0 + i * 51.2
}

/// Everything that stays the same between repaints, including all the glass
/// that bends the picture behind it.
fn background(state: &State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    canvas.wallpaper();
    let frosted = canvas.blurred((8.0 * s) as usize);

    for (y, h, radius) in [(68.0, 58.0, 22.0), (138.0, 164.0, 32.0), (314.0, 130.0, 30.0)] {
        let pane = r(16.0, y, 328.0, h);
        canvas.lens(pane, radius * s, 13.0 * s, &frosted, s);
        canvas.fill(pane, radius * s, rgba(8, 10, 20, 0.22), rgba(6, 8, 16, 0.38));
    }
    let button = r(16.0, 456.0, 328.0, 54.0);
    canvas.lens(button, 27.0 * s, 13.0 * s, &frosted, s);

    // Header controls: one flat style, so they stay quiet.
    for (x, w) in [(194.0, 74.0), (278.0, 28.0), (314.0, 28.0)] {
        let control = r(x, 20.0, w, 28.0);
        canvas.fill(control, 14.0 * s, white(0.075), white(0.04));
        canvas.rim(control, 14.0 * s, s, 0.30, 0.06);
    }
    let surface = canvas.save();
    let mut control = |rect: Rect, radius: f32| {
        canvas.lens(rect, radius, 8.0 * s, &surface, s);
        canvas.fill(rect, radius, rgba(20, 26, 48, 0.55), rgba(10, 13, 26, 0.65));
        canvas.rim(rect, radius, 1.2 * s, 0.34, 0.075);
    };
    for x in [30.0, 282.0] {
        control(r(x, 166.0, 48.0, 48.0), 24.0 * s);
    }
    for i in 0..PRESETS.len() {
        control(r(chip_x(i as f32), 252.0, 48.0, 34.0), 17.0 * s);
    }

    let size = (36.0 * s).round() as i32;
    // Resource 1 is the application icon, so window and taskbar always match.
    let icon = unsafe {
        LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            1 as *const u16,
            IMAGE_ICON,
            size,
            size,
            LR_SHARED,
        )
    };
    if !icon.is_null() {
        canvas.icon(r(17.0, 16.0, 36.0, 36.0), icon);
    }
    canvas.text(r(62.0, 8.0, 130.0, 32.0), "glasscap", state.fonts.title, white(0.97), -1);
    let subtitle = state.tr("Rovnoměrný limit FPS", "Even frame pacing");
    canvas.text(r(63.0, 40.0, 130.0, 16.0), subtitle, state.fonts.small, white(0.52), -1);

    // Edge of the window itself.
    canvas.rim(r(0.0, 0.0, WIDTH, HEIGHT), RADIUS * s, 1.2 * s, 0.34, 0.09);
}

/// The window frame without content: a soft shadow on transparency.
pub fn shadow(scale: f32, frame: &mut Canvas) {
    let r = scaled(scale);
    frame.clear();
    frame.shadow(
        r(MARGIN, MARGIN, WIDTH, HEIGHT),
        RADIUS * scale,
        // Spread plus drop must stay inside the margin.
        MARGIN * 0.75 * scale,
        5.0 * scale,
        0.50,
    );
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

    header(state, canvas);
    selector(state, canvas);
    frame_rate(state, canvas);
    graph(state, canvas);
    main_button(state, canvas);

    // Status.
    let (status, colour) = if !state.message.is_empty() {
        (state.message.clone(), rgba(255, 158, 140, 0.98))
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
        (state.tr("○  Vypnuto", "○  Off").into(), white(0.50))
    };
    // The update pill needs more room than the hint it replaces.
    let y = if state.update == Update::None { 520.0 } else { 514.0 };
    canvas.text(r(16.0, y, 328.0, 22.0), &status, state.fonts.body, colour, 0);
    let hint = state.tr(
        "Křížek schová okno k hodinám, limit běží dál.",
        "Close hides to the tray; the limit keeps running.",
    );
    if state.update == Update::None {
        canvas.text(r(16.0, 546.0, 328.0, 18.0), hint, state.fonts.small, white(0.40), 0);
    } else {
        update_offer(state, canvas);
    }

    let open = state.anim.list.value();
    if open > 0.001 {
        list(state, canvas, open);
    }
}

/// In place of the hint: a small pill that installs the newer version.
fn update_offer(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    let text = match &state.update {
        Update::None => return,
        Update::Offer(v) if state.czech => format!("Nová verze {v}  ·  Aktualizovat"),
        Update::Offer(v) => format!("Version {v} is out  ·  Update"),
        Update::CloseGame(_) => state
            .tr("Nejdřív zavřete limitovanou hru", "Close the limited game first")
            .into(),
        Update::Downloading(v) if state.czech => format!("Stahuji verzi {v}…"),
        Update::Downloading(v) => format!("Downloading {v}…"),
        Update::Failed(_) => state
            .tr("Stažení se nepovedlo  ·  Zkusit znovu", "Download failed  ·  Try again")
            .into(),
    };
    let pill = r(52.0, 539.0, 256.0, 26.0);
    let lit = state.hover_amount(Hit::Update);
    canvas.halo(pill, 13.0 * s, 8.0 * s, faded(ACCENT, 0.16 + 0.22 * lit));
    canvas.fill(pill, 13.0 * s, rgba(24, 40, 76, 0.96), rgba(12, 20, 42, 0.96));
    canvas.fill(pill, 13.0 * s, white(0.08 * lit), white(0.03 * lit));
    canvas.rim(pill, 13.0 * s, 1.0 * s, 0.50, 0.14);
    canvas.text(pill, &text, state.fonts.small, white(0.94), 0);
    if !matches!(state.update, Update::Downloading(_)) {
        state.zones.push((pill, Hit::Update));
    }
}

fn header(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);

    // Language switch with a sliding pill: CZ on the left, EN on the right.
    let position = state.anim.czech.value();
    let pill = r(230.0 - 34.0 * position, 22.0, 36.0, 24.0);
    canvas.fill(pill, 12.0 * s, white(0.92), rgba(214, 224, 244, 0.90));
    for (czech, x, label) in [(true, 196.0, "CZ"), (false, 230.0, "EN")] {
        let hit = Hit::Lang(czech);
        let under = if czech { position } else { 1.0 - position };
        let idle = white(0.55 + 0.4 * state.hover_amount(hit));
        let cell = r(x, 22.0, 36.0, 24.0);
        canvas.text(cell, label, state.fonts.small, mix(idle, INK, under), 0);
        state.zones.push((cell, hit));
    }

    for (hit, x) in [(Hit::Minimize, 278.0), (Hit::Close, 314.0)] {
        let button = r(x, 20.0, 28.0, 28.0);
        let hover = state.hover_amount(hit);
        if hover > 0.0 {
            let tint = if hit == Hit::Close {
                rgba(240, 72, 96, 0.92)
            } else {
                white(0.18)
            };
            canvas.fill(button, 14.0 * s, faded(tint, hover), faded(tint, hover));
        }
        let ink = white(0.68 + 0.32 * hover);
        let (cx, cy) = ((x + 14.0) * s, 34.0 * s);
        let d = 4.0 * s;
        if hit == Hit::Close {
            canvas.stroke(cx - d, cy - d, cx + d, cy + d, 1.4 * s, ink);
            canvas.stroke(cx + d, cy - d, cx - d, cy + d, 1.4 * s, ink);
        } else {
            canvas.stroke(cx - d * 1.2, cy, cx + d * 1.2, cy, 1.4 * s, ink);
        }
        state.zones.push((button, hit));
    }
}

fn selector(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    let selector = r(16.0, 68.0, 328.0, 58.0);
    let hover = state.hover_amount(Hit::Selector);
    if hover > 0.0 {
        canvas.fill(selector, 22.0 * s, white(0.075 * hover), white(0.035 * hover));
    }
    match &state.selected {
        Some(t) => {
            canvas.text(r(32.0, 77.0, 266.0, 20.0), &t.exe, state.fonts.strong, white(0.95), -1);
            let detail = format!("PID {}  ·  {}", t.pid, t.title);
            canvas.text(r(32.0, 98.0, 266.0, 18.0), &detail, state.fonts.small, white(0.52), -1);
        }
        None => {
            let text = state.tr("Vyberte hru…", "Choose a game…");
            canvas.text(r(32.0, 68.0, 266.0, 58.0), text, state.fonts.strong, white(0.82), -1);
        }
    }
    // The chevron flips as the list opens.
    let flip = 1.0 - 2.0 * state.anim.list.value();
    let (cx, cy) = (316.0 * s, 97.0 * s);
    let (dx, dy) = (5.0 * s, 2.5 * s * flip);
    let ink = white(0.55 + 0.35 * hover);
    canvas.stroke(cx - dx, cy - dy, cx, cy + dy, 1.6 * s, ink);
    canvas.stroke(cx, cy + dy, cx + dx, cy - dy, 1.6 * s, ink);
    state.zones.push((selector, Hit::Selector));
}

fn frame_rate(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    for (hit, x) in [(Hit::Minus, 30.0), (Hit::Plus, 282.0)] {
        let button = r(x, 166.0, 48.0, 48.0);
        let hover = state.hover_amount(hit);
        if hover > 0.0 {
            canvas.halo(button, 24.0 * s, 9.0 * s, faded(ACCENT, 0.30 * hover));
            canvas.fill(button, 24.0 * s, white(0.14 * hover), white(0.06 * hover));
        }
        let (cx, cy) = ((x + 24.0) * s, 190.0 * s);
        let arm = (6.5 + 1.0 * hover) * s;
        canvas.stroke(cx - arm, cy, cx + arm, cy, 1.9 * s, white(0.92));
        if hit == Hit::Plus {
            canvas.stroke(cx, cy - arm, cx, cy + arm, 1.9 * s, white(0.92));
        }
        state.zones.push((button, hit));
    }

    let active = state.anim.active.value();
    if active > 0.0 {
        canvas.glow(180.0 * s, 188.0 * s, 86.0 * s, faded(ACCENT, 0.20 * active));
    }
    let value = r(88.0, 146.0, 184.0, 78.0);
    let hover = state.hover_amount(Hit::Value);
    if let Some(t) = &state.typed {
        canvas.text(value, &format!("{t}|"), state.fonts.huge, ACCENT, 0);
    } else {
        // The previous number slides out while the new one slides in.
        let p = state.anim.number.value();
        let way = if state.anim.number_up { 1.0 } else { -1.0 };
        if p < 1.0 {
            let old = Rect { y: value.y - way * 16.0 * s * p, ..value };
            let colour = white(0.98 * (1.0 - p));
            canvas.text(old, &state.anim.number_old, state.fonts.huge, colour, 0);
        }
        let new = Rect { y: value.y + way * 16.0 * s * (1.0 - p), ..value };
        let colour = mix(white(0.98), ACCENT, hover * 0.5);
        canvas.text(new, &state.anim.number_now, state.fonts.huge, faded(colour, p), 0);
    }
    state.zones.push((value, Hit::Value));
    let frame_time = format!("FPS  ·  {:.2} ms", 1_000_000.0 / state.fps_milli as f64);
    canvas.text(r(40.0, 224.0, 280.0, 18.0), &frame_time, state.fonts.small, white(0.50), 0);

    // The selected pill slides between presets; labels turn dark under it.
    let (position, shown) = (state.anim.pill.value(), state.anim.pill_alpha.value());
    if shown > 0.0 {
        let pill = r(chip_x(position), 252.0, 48.0, 34.0);
        canvas.halo(pill, 17.0 * s, 10.0 * s, faded(ACCENT, 0.45 * shown));
        canvas.fill(
            pill,
            17.0 * s,
            white(0.97 * shown),
            rgba(210, 224, 250, 0.95 * shown),
        );
    }
    for (i, preset) in PRESETS.iter().enumerate() {
        let hit = Hit::Preset(i);
        let chip = r(chip_x(i as f32), 252.0, 48.0, 34.0);
        let under = (1.0 - (position - i as f32).abs() * 1.4).max(0.0) * shown;
        let hover = state.hover_amount(hit) * (1.0 - under);
        if hover > 0.0 {
            canvas.fill(chip, 17.0 * s, white(0.13 * hover), white(0.06 * hover));
        }
        let ink = mix(white(0.80 + 0.2 * hover), INK, under);
        canvas.text(chip, &preset.to_string(), state.fonts.strong, ink, 0);
        state.zones.push((chip, hit));
    }
}

/// Frame times of the last presents, with the target as a centre line.
fn graph(state: &State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    let title = state.tr("ČASY SNÍMKŮ", "FRAME TIMES");
    canvas.text(r(32.0, 322.0, 150.0, 18.0), title, state.fonts.small, white(0.55), -1);
    let plot = r(32.0, 346.0, 296.0, 68.0);

    let shown = state.anim.graph.value();
    if shown < 1.0 {
        let text = if state.active {
            state.tr("Čekám na snímky…", "Waiting for frames…")
        } else {
            state.tr("Graf se ukáže po zapnutí limitu", "Turn the limit on to see the graph")
        };
        canvas.text(plot, text, state.fonts.small, white(0.45 * (1.0 - shown)), 0);
    }
    let Some(stats) = state.stats.as_ref().filter(|_| shown > 0.0) else {
        return;
    };

    let target = 1_000_000.0 / state.fps_milli as f32;
    let deviation = format!("σ {:.2} ms", stats.deviation);
    canvas.text(r(178.0, 322.0, 150.0, 18.0), &deviation, state.fonts.small, faded(GOOD, shown), 1);

    // Centre = target, so even pacing is a flat line in the middle. The line
    // grows out of the middle when it appears.
    let y_of = |ms: f32| {
        let level = 0.5 + (ms / (target * 2.0) - 0.5) * shown;
        plot.y + plot.h * (1.0 - level.clamp(0.0, 1.0))
    };
    let middle = plot.y + plot.h / 2.0;
    let mut x = plot.x;
    while x < plot.x + plot.w {
        canvas.stroke(x, middle, x + 3.0 * s, middle, s, white(0.20 * shown));
        x += 8.0 * s;
    }
    canvas.graph(plot, &state.history, y_of, 1.6 * s, faded(ACCENT, shown));

    let summary = format!(
        "{} {:.2}  ·  p99 {:.2}  ·  max {:.2} ms",
        state.tr("průměr", "mean"),
        stats.mean,
        stats.p99,
        stats.max
    );
    canvas.text(r(32.0, 420.0, 296.0, 18.0), &summary, state.fonts.small, white(0.52 * shown), 0);
}

fn main_button(state: &mut State, canvas: &mut Canvas) {
    let s = state.scale;
    let r = scaled(s);
    let button = r(16.0, 456.0, 328.0, 54.0);
    let hover = state.hover_amount(Hit::Toggle);
    let active = state.anim.active.value();
    let off = 1.0 - active;
    // Off: a solid dark pill with a lit edge. On: back to clear glass.
    if off > 0.0 {
        canvas.shadow(button, 27.0 * s, 14.0 * s, 6.0 * s, 0.45 * off);
        if hover > 0.0 {
            canvas.halo(button, 27.0 * s, 12.0 * s, faded(ACCENT, 0.22 * hover * off));
        }
        canvas.fill(
            button,
            27.0 * s,
            rgba(24, 31, 50, 0.96 * off),
            rgba(10, 13, 24, 0.96 * off),
        );
        canvas.rim(button, 27.0 * s, 1.2 * s, 0.38 * off, 0.07 * off);
    }
    if active > 0.0 {
        canvas.fill(button, 27.0 * s, white(0.045 * active), white(0.015 * active));
    }
    if hover > 0.0 {
        canvas.fill(button, 27.0 * s, white(0.11 * hover), white(0.05 * hover));
    }
    let stop = state.tr("Vypnout limit", "Turn limit off");
    let start = state.tr("Zapnout limit", "Turn limit on");
    // The labels cross over vertically.
    if off > 0.0 {
        let rect = Rect { y: button.y - 10.0 * s * active, ..button };
        canvas.text(rect, start, state.fonts.strong, white(0.99 * off), 0);
    }
    if active > 0.0 {
        let rect = Rect { y: button.y + 10.0 * s * off, ..button };
        canvas.text(rect, stop, state.fonts.strong, white(0.94 * active), 0);
    }
    state.zones.push((button, Hit::Toggle));
}

/// The game list, fading and sliding in as `open` goes from 0 to 1.
fn list(state: &mut State, canvas: &mut Canvas, open: f32) {
    let s = state.scale;
    let r = scaled(s);
    // Clicks only reach the list while it is open, not while it fades away.
    if state.list_open {
        state.zones.clear();
    }
    let slide = (1.0 - open) * -10.0;
    let rows = state.targets.len().clamp(1, VISIBLE_ROWS);
    let panel = r(16.0, 68.0 + slide, 328.0, rows as f32 * ROW + 16.0);
    canvas.shadow(panel, 22.0 * s, 26.0 * s, 10.0 * s, 0.65 * open);
    canvas.fill(
        panel,
        22.0 * s,
        rgba(22, 28, 52, 0.985 * open),
        rgba(11, 14, 28, 0.99 * open),
    );
    canvas.rim(panel, 22.0 * s, 1.2 * s, 0.45 * open, 0.10 * open);
    if state.targets.is_empty() {
        let text = state.tr("Žádná okna", "No windows");
        canvas.text(r(16.0, 76.0 + slide, 328.0, ROW), text, state.fonts.body, white(0.7 * open), 0);
    }
    for (slot, i) in (state.scroll..state.targets.len()).take(VISIBLE_ROWS).enumerate() {
        let y = 76.0 + slide + slot as f32 * ROW;
        let row = r(24.0, y, 312.0, ROW);
        let hover = state.hover_amount(Hit::Row(i)) * open;
        if hover > 0.0 {
            canvas.fill(row, 12.0 * s, faded(ACCENT, 0.24 * hover), faded(ACCENT, 0.14 * hover));
        }
        let t = &state.targets[i];
        let (name, title) = (r(36.0, y + 4.0, 290.0, 18.0), r(36.0, y + 23.0, 290.0, 16.0));
        canvas.text(name, &t.exe, state.fonts.strong, white(0.95 * open), -1);
        canvas.text(title, &t.title, state.fonts.small, white(0.52 * open), -1);
        if state.list_open {
            state.zones.push((row, Hit::Row(i)));
        }
    }
}

/// Renders the window off screen with sample data, for checking the design and
/// for the README: `GLASSCAP_SNAPSHOT=dir cargo test -p glasscap`.
/// Writes raw RGBA files named `<state>-<width>x<height>.rgba`.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Stats, Target};

    #[test]
    fn snapshot() {
        let Some(dir) = std::env::var_os("GLASSCAP_SNAPSHOT") else {
            return;
        };
        const SCALE: f32 = 1.5;
        let (w, h) = ((WIDTH * SCALE) as i32, (HEIGHT * SCALE) as i32);
        let margin = (MARGIN * SCALE) as i32;
        for (name, czech, active, open) in [
            ("cs-update", true, false, false),
            ("en-on", false, true, false),
            ("en-off", false, false, false),
            ("cs-on", true, true, false),
            ("cs-off", true, false, false),
            ("en-list", false, false, true),
        ] {
            let fps = if active { 30_000 } else { 60_000 };
            let mut state = State::new(czech, SCALE, fps);
            state.selected = Some(Target {
                pid: 4242,
                exe: "game.exe".into(),
                title: "Sample game".into(),
            });
            if open {
                for i in 0..4 {
                    state.targets.push(Target {
                        pid: i,
                        exe: format!("app{i}.exe"),
                        title: "Sample window".into(),
                    });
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
            if name.ends_with("update") {
                state.update = Update::Offer("1.3.0".into());
            }
            state.settle();
            let mut content = Canvas::new(w, h);
            paint(&mut state, &mut content);
            // A second paint goes through the cached background.
            let first = content.save();
            paint(&mut state, &mut content);
            assert!(first == content.save(), "cached repaint differs");

            let mut frame = Canvas::new(w + margin * 2, h + margin * 2);
            shadow(SCALE, &mut frame);
            let empty = frame.save();
            let start = std::time::Instant::now();
            for _ in 0..50 {
                paint(&mut state, &mut content);
                frame.restore(&empty);
                frame.place(&mut content, margin, margin, RADIUS * SCALE);
            }
            println!("{name}: repaint {:.2} ms", start.elapsed().as_secs_f64() * 20.0);
            let file = format!("{name}-{}x{}.rgba", frame.w, frame.h);
            std::fs::write(std::path::Path::new(&dir).join(file), frame.rgba_bytes()).unwrap();
        }
    }
}
