//! The window. Everything is drawn by hand; the message loop blocks, and the
//! only timer runs while a limit is active and the window is not minimised.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::time::Instant;

use glasscap_common::{Mapping, Shared, HISTORY, STATUS_HOOKED};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Globalization::GetUserDefaultLangID;
use windows_sys::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetSystemMetricsForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_F4, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::inject;
use crate::render::{font, Canvas, Rect};
use crate::view::{self, HEADER, HEIGHT, WIDTH};

pub const PRESETS: [u32; 6] = [30, 60, 120, 144, 165, 240];
const MIN_FPS_MILLI: u32 = 10_000;
const MAX_FPS_MILLI: u32 = 1_000_000;
const TIMER_LIVE: usize = 1;
const TIMER_MS: u32 = 1000;
pub const ROW: f32 = 44.0;
pub const VISIBLE_ROWS: usize = 8;
/// Frames shown in the graph.
const GRAPH_FRAMES: usize = 240;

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

pub struct Target {
    pub pid: u32,
    pub exe: String,
    pub title: String,
}

/// Summary of the frame times in the graph, in milliseconds.
pub struct Stats {
    pub mean: f32,
    pub deviation: f32,
    pub p99: f32,
    pub max: f32,
}

impl Stats {
    pub fn of(times: &[f32]) -> Option<Stats> {
        if times.is_empty() {
            return None;
        }
        let n = times.len() as f32;
        let mean = times.iter().sum::<f32>() / n;
        let deviation = (times.iter().map(|t| (t - mean).powi(2)).sum::<f32>() / n).sqrt();
        let mut sorted = times.to_vec();
        sorted.sort_by(f32::total_cmp);
        Some(Stats {
            mean,
            deviation,
            p99: sorted[((n - 1.0) * 0.99) as usize],
            max: sorted[sorted.len() - 1],
        })
    }
}

/// Times between the most recent presents recorded by the hook.
fn frame_times(shared: &Shared) -> Vec<f32> {
    let frames = shared.frames.load(Ordering::Acquire);
    let freq = shared.qpc_freq.load(Ordering::Relaxed);
    // The oldest slots may be overwritten while reading, so stay clear of them.
    let count = (GRAPH_FRAMES.min(HISTORY / 2) as u64).min(frames.saturating_sub(1));
    if freq == 0 {
        return Vec::new();
    }
    let time = |n: u64| shared.times[n as usize % HISTORY].load(Ordering::Relaxed);
    (frames - count..frames)
        .map(|n| (time(n).saturating_sub(time(n - 1)) as f64 * 1000.0 / freq as f64) as f32)
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    Minimize,
    Close,
    Selector,
    Row(usize),
    Minus,
    Plus,
    Value,
    Preset(usize),
    Toggle,
}

pub struct Fonts {
    pub title: HFONT,
    pub body: HFONT,
    pub strong: HFONT,
    pub small: HFONT,
    pub huge: HFONT,
}

pub struct State {
    czech: bool,
    pub scale: f32,
    pub glass: bool,
    canvas: Option<Canvas>,
    /// Cached unchanging part of the picture.
    pub backdrop: Option<Vec<u32>>,
    pub fonts: Fonts,
    pub targets: Vec<Target>,
    pub selected: Option<Target>,
    pub list_open: bool,
    pub scroll: usize,
    pub fps_milli: u32,
    /// Digits being typed, if any.
    pub typed: Option<String>,
    pub active: bool,
    pub message: String,
    live: Option<(Instant, u64)>,
    pub measured: Option<f64>,
    pub history: Vec<f32>,
    pub stats: Option<Stats>,
    pub hover: Option<Hit>,
    pub zones: Vec<(Rect, Hit)>,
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
    pub fn new(czech: bool, scale: f32, glass: bool, fps_milli: u32) -> State {
        State {
            czech,
            scale,
            glass,
            canvas: None,
            backdrop: None,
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
            history: Vec::new(),
            stats: None,
            hover: None,
            zones: Vec::new(),
        }
    }

    fn forget_measurements(&mut self) {
        self.live = None;
        self.measured = None;
        self.history.clear();
        self.stats = None;
    }

    pub fn tr(&self, cs: &'static str, en: &'static str) -> &'static str {
        if self.czech {
            cs
        } else {
            en
        }
    }

    fn select(&mut self, target: Target) {
        self.list_open = false;
        self.message.clear();
        self.forget_measurements();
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
        self.forget_measurements();
    }

    /// Once a second while the readout runs: measure the real frame rate.
    /// Returns true if the window needs repainting.
    fn tick(&mut self) -> bool {
        let was_active = self.active;
        let had_graph = self.stats.is_some();
        self.measure();
        was_active != self.active || had_graph || self.stats.is_some()
    }

    fn measure(&mut self) {
        let Some(pid) = self.selected.as_ref().map(|t| t.pid) else {
            return;
        };
        if exe_name(pid).is_none() {
            self.active = false;
            self.selected = None;
            self.forget_measurements();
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
                let new = frames.wrapping_sub(before);
                self.measured = Some(new as f64 / seconds);
                // Without new frames the recorded times are stale.
                self.history = if new == 0 {
                    Vec::new()
                } else {
                    frame_times(mapping.shared())
                };
            } else {
                self.history = frame_times(mapping.shared());
            }
            self.stats = Stats::of(&self.history);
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
        // The whole window is client area: no system title bar.
        WM_NCCALCSIZE if wparam != 0 => 0,
        WM_NCHITTEST => {
            let (x, y) = point(lparam);
            let mut p = POINT { x: x as i32, y: y as i32 };
            ScreenToClient(window, &mut p);
            let (x, y) = (p.x as f32, p.y as f32);
            let drag = with_state(|s| y < HEADER * s.scale && !s.list_open && s.hit(x, y).is_none());
            if drag == Some(true) {
                HTCAPTION as LRESULT
            } else {
                HTCLIENT as LRESULT
            }
        }
        // Without a system menu Alt+F4 has to be handled here.
        WM_SYSKEYDOWN if wparam as u16 == VK_F4 => {
            DestroyWindow(window);
            0
        }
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
                view::paint(state, &mut canvas);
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
            // The window calls re-enter this procedure, so not under the borrow.
            match with_state(|s| s.hit(x, y)).flatten() {
                Some(Hit::Close) => {
                    DestroyWindow(window);
                }
                Some(Hit::Minimize) => {
                    with_state(|s| s.hover = None);
                    ShowWindow(window, SW_MINIMIZE);
                }
                hit => {
                    let old = SetCursor(LoadCursorW(null_mut(), IDC_WAIT));
                    with_state(|s| {
                        s.click(hit);
                        s.hover = None;
                    });
                    SetCursor(old);
                    refresh(window);
                }
            }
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
                    s.backdrop = None;
                    s.forget_measurements();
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
                s.backdrop = None;
            });
            set_icons(window);
            let r = &*(lparam as *const RECT);
            SetWindowPos(
                window,
                null_mut(),
                r.left,
                r.top,
                (WIDTH * GetDpiForWindow(window) as f32 / 96.0).round() as i32,
                (HEIGHT * GetDpiForWindow(window) as f32 / 96.0).round() as i32,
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

/// A window without a system menu shows a generic icon on the taskbar unless
/// the icons are set on the window itself.
unsafe fn set_icons(window: HWND) {
    let instance = GetModuleHandleW(null());
    let dpi = GetDpiForWindow(window);
    for (kind, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
        let size = GetSystemMetricsForDpi(metric, dpi);
        // LR_SHARED: the system owns the handle, nothing to free.
        let icon = LoadImageW(instance, 1 as *const u16, IMAGE_ICON, size, size, LR_SHARED);
        if !icon.is_null() {
            SendMessageW(window, WM_SETICON, kind as WPARAM, icon as LPARAM);
        }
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
        // Resource 1 is the application icon.
        wc.hIcon = LoadIconW(instance, 1 as *const u16);
        RegisterClassExW(&wc);

        // Caption style for rounded corners, shadow and animations; without a
        // system menu DWM draws no caption buttons of its own.
        let style = WS_OVERLAPPED | WS_CAPTION | WS_MINIMIZEBOX;
        let dpi = GetDpiForSystem();
        let scale = dpi as f32 / 96.0;
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            (WIDTH * scale).round() as i32,
            (HEIGHT * scale).round() as i32,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return;
        }

        set_icons(window);
        set_attribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE as i32, 1);
        // 2 = DWMWCP_ROUND.
        set_attribute(window, DWMWA_WINDOW_CORNER_PREFERENCE as i32, 2);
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
        // Regional settings, not display language: primary language 0x05 = Czech.
        let czech = GetUserDefaultLangID() & 0x3ff == 0x05;
        let mut state = State::new(czech, scale, glass, fps_milli);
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

        // Recompute the frame now that WM_NCCALCSIZE removes it.
        SetWindowPos(
            window,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        ShowWindow(window, SW_SHOWNORMAL);
        refresh(window);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
