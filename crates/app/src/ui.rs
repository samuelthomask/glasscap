//! The window. Everything is drawn by hand; the message loop blocks, and the
//! only timer runs while a limit is active and the window is not minimised.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::time::Instant;

use glasscap_common::{Mapping, STATUS_HOOKED};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Globalization::GetUserDefaultLangID;
use windows_sys::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::inject;
use crate::render::{font, rgba, white, Canvas, Rect};

/// Client area in logical (96 DPI) pixels.
const WIDTH: f32 = 360.0;
const HEIGHT: f32 = 468.0;
const PRESETS: [u32; 6] = [30, 60, 120, 144, 165, 240];
const MIN_FPS_MILLI: u32 = 10_000;
const MAX_FPS_MILLI: u32 = 1_000_000;
const TIMER_LIVE: usize = 1;
const TIMER_MS: u32 = 1000;
const ROW: f32 = 44.0;
const VISIBLE_ROWS: usize = 8;

/// Parses "30" or "29,97" into 1/1000 FPS, within the supported range.
pub fn parse_fps(text: &str) -> Option<u32> {
    let value: f64 = text.trim().replace(',', ".").parse().ok()?;
    let milli = (value * 1000.0).round();
    (milli >= MIN_FPS_MILLI as f64 && milli <= MAX_FPS_MILLI as f64).then_some(milli as u32)
}

pub fn format_fps(milli: u32) -> String {
    if milli == 0 {
        return "off".into();
    }
    let s = format!("{}.{:03}", milli / 1000, milli % 1000);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

struct Target {
    pid: u32,
    exe: String,
    title: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Selector,
    Row(usize),
    Minus,
    Plus,
    Value,
    Preset(usize),
    Toggle,
}

struct Fonts {
    title: HFONT,
    body: HFONT,
    strong: HFONT,
    small: HFONT,
    huge: HFONT,
}

struct State {
    czech: bool,
    scale: f32,
    glass: bool,
    canvas: Option<Canvas>,
    fonts: Fonts,
    targets: Vec<Target>,
    selected: Option<Target>,
    list_open: bool,
    scroll: usize,
    fps_milli: u32,
    /// Digits being typed, if any.
    typed: Option<String>,
    active: bool,
    message: String,
    live: Option<(Instant, u64)>,
    measured: Option<f64>,
    hover: Option<Hit>,
    zones: Vec<(Rect, Hit)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Skips the call if the state is already borrowed (a re-entrant window message).
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn make_fonts(scale: f32) -> Fonts {
    const DISPLAY: &str = "Segoe UI Variable Display";
    const TEXT: &str = "Segoe UI Variable Text";
    Fonts {
        title: font(24.0 * scale, FW_SEMIBOLD, DISPLAY),
        body: font(14.0 * scale, FW_NORMAL, TEXT),
        strong: font(15.0 * scale, FW_SEMIBOLD, TEXT),
        small: font(12.0 * scale, FW_NORMAL, TEXT),
        huge: font(62.0 * scale, FW_LIGHT, DISPLAY),
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.title, self.body, self.strong, self.small, self.huge] {
            unsafe { DeleteObject(f) };
        }
    }
}

// ----- settings ---------------------------------------------------------------

fn settings_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(std::path::PathBuf::from(base).join("glasscap").join("settings.txt"))
}

fn load_settings() -> (String, u32) {
    let text = settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    let mut lines = text.lines();
    let exe = lines.next().unwrap_or("").to_string();
    let fps = lines.next().and_then(parse_fps).unwrap_or(30_000);
    (exe, fps)
}

fn save_settings(exe: &str, fps_milli: u32) {
    if let Some(path) = settings_path() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format!("{exe}\n{}\n", format_fps(fps_milli)));
    }
}

// ----- processes --------------------------------------------------------------

fn exe_name(pid: u32) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    let ok = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
        CloseHandle(process);
        ok
    };
    if ok == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&buffer[..len as usize]);
    path.rsplit('\\').next().map(str::to_string)
}

unsafe extern "system" fn collect_window(window: HWND, list: LPARAM) -> i32 {
    let list = &mut *(list as *mut Vec<Target>);
    if IsWindowVisible(window) == 0 || !GetWindow(window, GW_OWNER).is_null() {
        return 1;
    }
    let mut title = [0u16; 128];
    let len = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
    let mut pid = 0;
    GetWindowThreadProcessId(window, &mut pid);
    if len == 0 || pid == GetCurrentProcessId() || list.iter().any(|t| t.pid == pid) {
        return 1;
    }
    const SHELL: [&str; 4] = [
        "explorer.exe",
        "ApplicationFrameHost.exe",
        "TextInputHost.exe",
        "SystemSettings.exe",
    ];
    if let Some(exe) = exe_name(pid) {
        if !SHELL.iter().any(|s| s.eq_ignore_ascii_case(&exe)) {
            let title = String::from_utf16_lossy(&title[..len as usize]);
            list.push(Target { pid, exe, title });
        }
    }
    1
}

/// Processes with a visible window, the remembered game first.
fn list_targets(preferred: &str) -> Vec<Target> {
    let mut list: Vec<Target> = Vec::new();
    unsafe { EnumWindows(Some(collect_window), &mut list as *mut _ as LPARAM) };
    list.sort_by_key(|t| (!t.exe.eq_ignore_ascii_case(preferred), t.exe.to_lowercase()));
    list
}

// ----- state changes ----------------------------------------------------------

impl State {
    fn tr(&self, cs: &'static str, en: &'static str) -> &'static str {
        if self.czech {
            cs
        } else {
            en
        }
    }

    fn select(&mut self, target: Target) {
        self.list_open = false;
        self.message.clear();
        self.live = None;
        self.measured = None;
        // The limit may still be running from an earlier run of this app.
        self.active = false;
        if let Some(mapping) = Mapping::open(target.pid) {
            let fps = mapping.fps_milli();
            if fps != 0 && mapping.shared().status.load(Ordering::Acquire) == STATUS_HOOKED {
                self.active = true;
                self.fps_milli = fps;
            }
        }
        self.selected = Some(target);
    }

    fn open_list(&mut self) {
        let preferred = self
            .selected
            .as_ref()
            .map_or_else(|| load_settings().0, |t| t.exe.clone());
        self.targets = list_targets(&preferred);
        self.scroll = 0;
        self.list_open = true;
    }

    fn set_fps(&mut self, milli: u32) {
        self.fps_milli = milli.clamp(MIN_FPS_MILLI, MAX_FPS_MILLI);
        self.typed = None;
        self.message.clear();
        if self.active {
            self.apply(self.fps_milli);
        }
    }

    fn step(&mut self, delta: i32) {
        self.commit_typed();
        let milli = self.fps_milli as i64 + delta as i64 * 1000;
        self.set_fps(milli.clamp(0, MAX_FPS_MILLI as i64) as u32);
    }

    fn commit_typed(&mut self) {
        if let Some(text) = self.typed.take() {
            if text.is_empty() {
                return;
            }
            match parse_fps(&text) {
                Some(milli) => self.set_fps(milli),
                None => self.message = self.tr("Zadejte 10 až 1000 FPS", "Enter 10 to 1000 FPS").into(),
            }
        }
    }

    fn apply(&mut self, fps_milli: u32) {
        let Some((pid, exe)) = self.selected.as_ref().map(|t| (t.pid, t.exe.clone())) else {
            return;
        };
        match inject::apply(pid, fps_milli) {
            Ok(()) => {
                self.active = fps_milli != 0;
                self.message.clear();
                save_settings(&exe, self.fps_milli);
            }
            Err(e) => {
                self.active = false;
                self.message = e.message(self.czech).into();
            }
        }
        self.live = None;
        self.measured = None;
    }

    /// Once a second while active: measure the real frame rate. Returns true if
    /// what the window shows has changed.
    fn tick(&mut self) -> bool {
        let before = (self.active, self.measured.map(|f| (f * 10.0).round() as i64));
        self.measure();
        before != (self.active, self.measured.map(|f| (f * 10.0).round() as i64))
    }

    fn measure(&mut self) {
        let Some(pid) = self.selected.as_ref().map(|t| t.pid) else {
            return;
        };
        if exe_name(pid).is_none() {
            self.active = false;
            self.selected = None;
            self.live = None;
            self.message = self.tr("Hra byla ukončena", "The game has exited").into();
            return;
        }
        if let Some(mapping) = Mapping::open(pid) {
            let frames = mapping.shared().frames.load(Ordering::Relaxed);
            let now = Instant::now();
            if let Some((then, before)) = self.live {
                let seconds = now.duration_since(then).as_secs_f64();
                // Repaints between ticks must not produce a tiny sample window.
                if seconds < 0.8 {
                    return;
                }
                self.measured = Some(frames.wrapping_sub(before) as f64 / seconds);
            }
            self.live = Some((now, frames));
        }
    }

    fn click(&mut self, hit: Option<Hit>) {
        if self.list_open {
            if let Some(Hit::Row(i)) = hit {
                if i < self.targets.len() {
                    let target = self.targets.swap_remove(i);
                    self.select(target);
                }
            }
            self.list_open = false;
            self.targets = Vec::new();
            return;
        }
        if hit != Some(Hit::Value) {
            self.commit_typed();
        }
        match hit {
            Some(Hit::Selector) => self.open_list(),
            Some(Hit::Minus) => self.step(-1),
            Some(Hit::Plus) => self.step(1),
            Some(Hit::Value) => self.typed = Some(String::new()),
            Some(Hit::Preset(i)) => self.set_fps(PRESETS[i] * 1000),
            Some(Hit::Toggle) => {
                if self.selected.is_none() {
                    self.open_list();
                } else if self.active {
                    self.apply(0);
                } else {
                    self.apply(self.fps_milli);
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, c: char) {
        match c {
            '0'..='9' | '.' | ',' => {
                let text = self.typed.get_or_insert_with(String::new);
                if text.len() < 7 {
                    text.push(c);
                }
            }
            '\u{8}' => {
                if let Some(text) = self.typed.as_mut() {
                    text.pop();
                }
            }
            '\r' => {
                if self.typed.is_some() {
                    self.commit_typed();
                } else {
                    self.click(Some(Hit::Toggle));
                }
            }
            _ => {}
        }
    }

    // ----- drawing ------------------------------------------------------------

    fn paint(&mut self, canvas: &mut Canvas) {
        let s = self.scale;
        let r = |x: f32, y: f32, w: f32, h: f32| Rect { x: x * s, y: y * s, w: w * s, h: h * s };
        self.zones.clear();

        // Without acrylic (Windows 10) the background has to be opaque.
        canvas.clear(if self.glass { rgba(16, 18, 28, 0.35) } else { rgba(24, 26, 36, 1.0) });
        canvas.glow(40.0 * s, 30.0 * s, 230.0 * s, rgba(70, 190, 255, 0.30));
        canvas.glow(350.0 * s, 250.0 * s, 240.0 * s, rgba(160, 100, 255, 0.28));
        canvas.glow(60.0 * s, 460.0 * s, 200.0 * s, rgba(255, 90, 160, 0.16));

        canvas.text(r(22.0, 10.0, 300.0, 34.0), "glasscap", self.fonts.title, white(0.96), -1);
        let subtitle = self.tr("Rovnoměrný limit FPS", "Even frame pacing");
        canvas.text(r(23.0, 42.0, 300.0, 18.0), subtitle, self.fonts.small, white(0.55), -1);

        // Game selector.
        let selector = r(16.0, 70.0, 328.0, 58.0);
        canvas.glass(selector, 18.0 * s, self.strength(Hit::Selector), s);
        match &self.selected {
            Some(t) => {
                canvas.text(r(32.0, 79.0, 266.0, 20.0), &t.exe, self.fonts.strong, white(0.95), -1);
                let detail = format!("PID {}  ·  {}", t.pid, t.title);
                canvas.text(r(32.0, 100.0, 266.0, 18.0), &detail, self.fonts.small, white(0.55), -1);
            }
            None => {
                let text = self.tr("Vyberte hru…", "Choose a game…");
                canvas.text(r(32.0, 70.0, 266.0, 58.0), text, self.fonts.strong, white(0.8), -1);
            }
        }
        canvas.text(r(302.0, 70.0, 28.0, 56.0), "▾", self.fonts.strong, white(0.6), 0);
        self.zones.push((selector, Hit::Selector));

        // Frame rate.
        canvas.glass(r(16.0, 140.0, 328.0, 176.0), 24.0 * s, 1.0, s);
        for (hit, x, label) in [(Hit::Minus, 32.0, "−"), (Hit::Plus, 280.0, "+")] {
            let button = r(x, 172.0, 48.0, 48.0);
            canvas.glass(button, 24.0 * s, self.strength(hit) * 1.2, s);
            canvas.text(r(x, 170.0, 48.0, 48.0), label, self.fonts.title, white(0.9), 0);
            self.zones.push((button, hit));
        }
        let value = r(88.0, 154.0, 184.0, 80.0);
        let (number, colour) = match &self.typed {
            Some(t) => (format!("{t}|"), rgba(140, 215, 255, 1.0)),
            None => (format_fps(self.fps_milli), white(0.98)),
        };
        canvas.text(value, &number, self.fonts.huge, colour, 0);
        self.zones.push((value, Hit::Value));
        let frame_time = format!("FPS  ·  {:.2} ms", 1_000_000.0 / self.fps_milli as f64);
        canvas.text(r(40.0, 234.0, 280.0, 20.0), &frame_time, self.fonts.small, white(0.55), 0);

        for (i, preset) in PRESETS.iter().enumerate() {
            let chip = r(28.0 + i as f32 * 51.2, 266.0, 48.0, 34.0);
            if self.fps_milli == preset * 1000 {
                canvas.fill(chip, 17.0 * s, rgba(120, 200, 255, 0.55), rgba(110, 130, 255, 0.40));
                canvas.rim(chip, 17.0 * s, s, 0.7, 0.2);
            } else {
                canvas.glass(chip, 17.0 * s, self.strength(Hit::Preset(i)), s);
            }
            canvas.text(chip, &preset.to_string(), self.fonts.strong, white(0.92), 0);
            self.zones.push((chip, Hit::Preset(i)));
        }

        // Main button.
        let button = r(16.0, 332.0, 328.0, 56.0);
        let lift = if self.hover == Some(Hit::Toggle) { 0.1 } else { 0.0 };
        let (top, bottom, label) = if self.active {
            (
                white(0.16 + lift),
                white(0.07 + lift),
                self.tr("Vypnout limit", "Turn limit off"),
            )
        } else {
            (
                rgba(80, 180, 255, 0.82 + lift),
                rgba(115, 90, 240, 0.82 + lift),
                self.tr("Zapnout limit", "Turn limit on"),
            )
        };
        canvas.fill(button, 28.0 * s, top, bottom);
        canvas.rim(button, 28.0 * s, s, 0.75, 0.18);
        canvas.text(button, label, self.fonts.strong, white(0.98), 0);
        self.zones.push((button, Hit::Toggle));

        // Status.
        let (status, colour) = if !self.message.is_empty() {
            (self.message.clone(), rgba(255, 170, 150, 0.98))
        } else if self.active {
            let text = match self.measured {
                Some(f) if f > 0.0 => format!("●  {}  ·  {f:.1} FPS", self.tr("Aktivní", "Active")),
                Some(_) => self
                    .tr("●  Aktivní · žádné DXGI snímky", "●  Active · no DXGI frames seen")
                    .into(),
                None => format!("●  {}", self.tr("Aktivní", "Active")),
            };
            (text, rgba(140, 240, 190, 0.95))
        } else {
            (self.tr("○  Vypnuto", "○  Off").into(), white(0.55))
        };
        canvas.text(r(16.0, 400.0, 328.0, 22.0), &status, self.fonts.body, colour, 0);
        let hint = if self.active {
            self.tr("Okno můžete zavřít, limit zůstane.", "You can close this window; the limit stays.")
        } else {
            self.tr("Jen pro hry bez anti-cheatu.", "Only for games without anti-cheat.")
        };
        canvas.text(r(16.0, 434.0, 328.0, 20.0), hint, self.fonts.small, white(0.42), 0);

        if self.list_open {
            self.paint_list(canvas);
        }
    }

    fn paint_list(&mut self, canvas: &mut Canvas) {
        let s = self.scale;
        let r = |x: f32, y: f32, w: f32, h: f32| Rect { x: x * s, y: y * s, w: w * s, h: h * s };
        self.zones.clear();
        let rows = self.targets.len().clamp(1, VISIBLE_ROWS);
        let panel = r(16.0, 70.0, 328.0, rows as f32 * ROW + 16.0);
        canvas.fill(panel, 18.0 * s, rgba(30, 33, 48, 0.97), rgba(22, 24, 36, 0.98));
        canvas.rim(panel, 18.0 * s, s, 0.5, 0.15);
        if self.targets.is_empty() {
            let text = self.tr("Žádná okna", "No windows");
            canvas.text(r(16.0, 78.0, 328.0, ROW), text, self.fonts.body, white(0.7), 0);
        }
        for (slot, i) in (self.scroll..self.targets.len()).take(VISIBLE_ROWS).enumerate() {
            let y = 78.0 + slot as f32 * ROW;
            let row = r(24.0, y, 312.0, ROW);
            if self.hover == Some(Hit::Row(i)) {
                canvas.fill(row, 12.0 * s, white(0.16), white(0.09));
            }
            let t = &self.targets[i];
            canvas.text(r(36.0, y + 4.0, 290.0, 18.0), &t.exe, self.fonts.strong, white(0.95), -1);
            canvas.text(r(36.0, y + 23.0, 290.0, 16.0), &t.title, self.fonts.small, white(0.55), -1);
            self.zones.push((row, Hit::Row(i)));
        }
    }

    fn strength(&self, hit: Hit) -> f32 {
        if self.hover == Some(hit) {
            1.7
        } else {
            1.0
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.zones.iter().find(|(r, _)| r.contains(x, y)).map(|&(_, h)| h)
    }
}

// ----- window -----------------------------------------------------------------

/// The live readout only runs while it can be watched: limit active and this
/// window in the foreground. While playing, the window costs nothing.
unsafe fn update_timer(window: HWND) {
    let wanted = with_state(|s| s.active).unwrap_or(false)
        && IsIconic(window) == 0
        && GetForegroundWindow() == window;
    if wanted {
        SetTimer(window, TIMER_LIVE, TIMER_MS, None);
    } else {
        KillTimer(window, TIMER_LIVE);
        // A later sample must not average over the pause.
        with_state(|s| s.live = None);
    }
}

/// Updates the timer to match the state, and repaints.
unsafe fn refresh(window: HWND) {
    update_timer(window);
    InvalidateRect(window, null(), 0);
}

fn point(lparam: LPARAM) -> (f32, f32) {
    ((lparam & 0xffff) as i16 as f32, ((lparam >> 16) & 0xffff) as i16 as f32)
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut paint: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(window, &mut paint);
            with_state(|state| {
                let mut client: RECT = std::mem::zeroed();
                GetClientRect(window, &mut client);
                let (w, h) = (client.right.max(1), client.bottom.max(1));
                let mut canvas = match state.canvas.take() {
                    Some(c) if c.w == w && c.h == h => c,
                    _ => Canvas::new(w, h),
                };
                state.paint(&mut canvas);
                BitBlt(dc, 0, 0, w, h, canvas.dc(), 0, 0, SRCCOPY);
                state.canvas = Some(canvas);
            });
            EndPaint(window, &paint);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let changed = with_state(|s| {
                let hit = s.hit(x, y);
                std::mem::replace(&mut s.hover, hit) != hit
            });
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
            if changed == Some(true) {
                InvalidateRect(window, null(), 0);
            }
            0
        }
        // WM_MOUSELEAVE
        0x02A3 => {
            if with_state(|s| s.hover.take().is_some()) == Some(true) {
                InvalidateRect(window, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lparam);
            // Injecting takes a moment; show the wait cursor meanwhile.
            let old = SetCursor(LoadCursorW(null_mut(), IDC_WAIT));
            with_state(|s| {
                let hit = s.hit(x, y);
                s.click(hit);
                s.hover = None;
            });
            SetCursor(old);
            refresh(window);
            0
        }
        WM_MOUSEWHEEL => {
            let up = ((wparam >> 16) & 0xffff) as u16 as i16 > 0;
            with_state(|s| {
                if s.list_open {
                    let max = s.targets.len().saturating_sub(VISIBLE_ROWS);
                    s.scroll = if up {
                        s.scroll.saturating_sub(1)
                    } else {
                        (s.scroll + 1).min(max)
                    };
                } else {
                    s.step(if up { 1 } else { -1 });
                }
            });
            refresh(window);
            0
        }
        WM_CHAR => {
            if let Some(c) = char::from_u32(wparam as u32) {
                with_state(|s| s.key(c));
                refresh(window);
            }
            0
        }
        WM_KEYDOWN => {
            let key = wparam as u16;
            with_state(|s| match key {
                VK_UP => s.step(1),
                VK_DOWN => s.step(-1),
                VK_ESCAPE => {
                    s.list_open = false;
                    s.typed = None;
                }
                _ => {}
            });
            refresh(window);
            0
        }
        WM_TIMER => {
            if with_state(State::tick) == Some(true) {
                refresh(window);
            }
            0
        }
        WM_ACTIVATE => {
            let result = DefWindowProcW(window, message, wparam, lparam);
            update_timer(window);
            result
        }
        WM_SIZE => {
            if wparam as u32 == SIZE_MINIMIZED {
                KillTimer(window, TIMER_LIVE);
                // Drop the back buffers while nothing is visible.
                with_state(|s| {
                    s.canvas = None;
                    s.live = None;
                });
            } else {
                refresh(window);
            }
            0
        }
        WM_DPICHANGED => {
            with_state(|s| {
                s.scale = GetDpiForWindow(window) as f32 / 96.0;
                s.fonts = make_fonts(s.scale);
            });
            let r = &*(lparam as *const RECT);
            SetWindowPos(
                window,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            refresh(window);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

unsafe fn set_attribute(window: HWND, attribute: i32, value: i32) -> bool {
    DwmSetWindowAttribute(
        window,
        attribute as u32,
        (&value as *const i32).cast::<c_void>(),
        size_of::<i32>() as u32,
    ) >= 0
}

pub fn run() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null());
        let class = wide("glasscap");

        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(BLACK_BRUSH) as HBRUSH;
        wc.lpszClassName = class.as_ptr();
        RegisterClassExW(&wc);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let dpi = GetDpiForSystem();
        let scale = dpi as f32 / 96.0;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: (WIDTH * scale).round() as i32,
            bottom: (HEIGHT * scale).round() as i32,
        };
        AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi);
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return;
        }

        set_attribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE as i32, 1);
        // 3 = DWMSBT_TRANSIENTWINDOW (acrylic).
        let glass = set_attribute(window, DWMWA_SYSTEMBACKDROP_TYPE as i32, 3);
        if glass {
            let margins = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            DwmExtendFrameIntoClientArea(window, &margins);
        }

        let (exe, fps_milli) = load_settings();
        let mut state = State {
            // Regional settings, not display language: primary language 0x05 = Czech.
            czech: GetUserDefaultLangID() & 0x3ff == 0x05,
            scale,
            glass,
            canvas: None,
            fonts: make_fonts(scale),
            targets: Vec::new(),
            selected: None,
            list_open: false,
            scroll: 0,
            fps_milli,
            typed: None,
            active: false,
            message: String::new(),
            live: None,
            measured: None,
            hover: None,
            zones: Vec::new(),
        };
        // Preselect the game used last time, if it is running.
        if !exe.is_empty() {
            if let Some(target) = list_targets(&exe)
                .into_iter()
                .find(|t| t.exe.eq_ignore_ascii_case(&exe))
            {
                state.select(target);
            }
        }
        STATE.with(|s| *s.borrow_mut() = Some(state));

        ShowWindow(window, SW_SHOWNORMAL);
        refresh(window);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
