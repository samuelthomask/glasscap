//! What the window shows and what its controls do. No window handling here.

use std::sync::atomic::Ordering;
use std::time::Instant;

use glasscap_common::{Mapping, Shared, HISTORY, STATUS_HOOKED};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::anim::Tween;
use crate::inject;
use crate::render::{font, Canvas, Rect};

pub const PRESETS: [u32; 6] = [30, 60, 120, 144, 165, 240];
const MIN_FPS_MILLI: u32 = 10_000;
const MAX_FPS_MILLI: u32 = 1_000_000;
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
    /// Language switch: true = Czech.
    Lang(bool),
    Minimize,
    Close,
    Selector,
    Row(usize),
    Minus,
    Plus,
    Value,
    Preset(usize),
    Toggle,
    Update,
}

pub struct Fonts {
    pub title: HFONT,
    pub body: HFONT,
    pub strong: HFONT,
    pub small: HFONT,
    pub huge: HFONT,
}

/// Moving parts of the picture.
pub struct Anims {
    /// Highlight strength per control.
    pub hover: Vec<(Hit, Tween)>,
    /// Position of the selected preset pill (index) and its visibility.
    pub pill: Tween,
    pub pill_alpha: Tween,
    pub active: Tween,
    pub list: Tween,
    pub czech: Tween,
    pub graph: Tween,
    /// The big number: the previous text slides out while the new one slides in.
    pub number: Tween,
    pub number_old: String,
    pub number_now: String,
    pub number_up: bool,
}

pub struct State {
    pub czech: bool,
    pub scale: f32,
    pub canvas: Option<Canvas>,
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
    pub anim: Anims,
    pub update: Update,
}

/// The offer of a newer version, shown at the bottom of the window.
#[derive(Clone, PartialEq)]
pub enum Update {
    None,
    Offer(String),
    /// The limited game still holds the DLL.
    CloseGame(String),
    Downloading(String),
    Failed(String),
}

pub fn make_fonts(scale: f32) -> Fonts {
    const DISPLAY: &str = "Segoe UI Variable Display";
    const TEXT: &str = "Segoe UI Variable Text";
    Fonts {
        title: font(24.0 * scale, FW_SEMIBOLD, "Segoe UI Variable Display Semib"),
        body: font(14.0 * scale, FW_NORMAL, TEXT),
        strong: font(15.0 * scale, FW_SEMIBOLD, "Segoe UI Variable Text Semibold"),
        small: font(12.0 * scale, FW_NORMAL, TEXT),
        huge: font(62.0 * scale, FW_LIGHT, DISPLAY),
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.title, self.body, self.strong, self.small, self.huge] {
            unsafe { DeleteObject(f) };
        }
        crate::render::forget_text();
    }
}

// ----- settings ---------------------------------------------------------------

fn settings_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(std::path::PathBuf::from(base).join("glasscap").join("settings.txt"))
}

pub struct Settings {
    pub exe: String,
    pub fps_milli: u32,
    /// None until the user picks a language.
    pub czech: Option<bool>,
}

pub fn load_settings() -> Settings {
    let text = settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    let mut lines = text.lines();
    Settings {
        exe: lines.next().unwrap_or("").to_string(),
        fps_milli: lines.next().and_then(parse_fps).unwrap_or(30_000),
        czech: match lines.next() {
            Some("cs") => Some(true),
            Some("en") => Some(false),
            _ => None,
        },
    }
}

fn save_settings(settings: &Settings) {
    if let Some(path) = settings_path() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let language = match settings.czech {
            Some(true) => "cs",
            Some(false) => "en",
            None => "",
        };
        let text = format!(
            "{}\n{}\n{language}\n",
            settings.exe,
            format_fps(settings.fps_milli)
        );
        let _ = std::fs::write(path, text);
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
pub fn list_targets(preferred: &str) -> Vec<Target> {
    let mut list: Vec<Target> = Vec::new();
    unsafe { EnumWindows(Some(collect_window), &mut list as *mut _ as LPARAM) };
    list.sort_by_key(|t| (!t.exe.eq_ignore_ascii_case(preferred), t.exe.to_lowercase()));
    list
}

// ----- state changes ----------------------------------------------------------

impl State {
    pub fn new(czech: bool, scale: f32, fps_milli: u32) -> State {
        let number = format_fps(fps_milli);
        let mut state = State {
            czech,
            scale,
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
            update: Update::None,
            anim: Anims {
                hover: Vec::new(),
                pill: Tween::at(0.0),
                pill_alpha: Tween::at(0.0),
                active: Tween::at(0.0),
                list: Tween::at(0.0),
                czech: Tween::at(0.0),
                graph: Tween::at(0.0),
                number: Tween::at(1.0),
                number_old: String::new(),
                number_now: number,
                number_up: true,
            },
        };
        state.settle();
        state
    }

    /// Points every tween at what the state says now. Call after any change.
    pub fn sync(&mut self) {
        if let Some(hit) = self.hover {
            if !self.anim.hover.iter().any(|(h, _)| *h == hit) {
                self.anim.hover.push((hit, Tween::at(0.0)));
            }
        }
        for (hit, tween) in &mut self.anim.hover {
            let on = self.hover == Some(*hit);
            tween.go(if on { 1.0 } else { 0.0 }, if on { 0.14 } else { 0.24 });
        }
        self.anim
            .hover
            .retain(|(_, t)| t.target() > 0.0 || t.moving());

        match PRESETS.iter().position(|p| p * 1000 == self.fps_milli) {
            Some(i) => {
                // Appearing from nothing, the pill does not travel.
                if self.anim.pill_alpha.value() <= 0.0 {
                    self.anim.pill.jump(i as f32);
                }
                self.anim.pill.go(i as f32, 0.30);
                self.anim.pill_alpha.go(1.0, 0.18);
            }
            None => self.anim.pill_alpha.go(0.0, 0.18),
        }
        let flag = |on: bool| if on { 1.0 } else { 0.0 };
        self.anim.active.go(flag(self.active), 0.32);
        self.anim.list.go(flag(self.list_open), 0.22);
        self.anim.czech.go(flag(self.czech), 0.26);
        self.anim.graph.go(flag(self.active && self.stats.is_some()), 0.40);

        let number = format_fps(self.fps_milli);
        if number != self.anim.number_now {
            let value = |t: &str| t.parse::<f32>().unwrap_or(0.0);
            self.anim.number_up = value(&number) >= value(&self.anim.number_now);
            self.anim.number_old = std::mem::replace(&mut self.anim.number_now, number);
            self.anim.number.jump(0.0);
            self.anim.number.go(1.0, 0.22);
        }
        if !self.list_open && !self.anim.list.moving() {
            self.targets = Vec::new();
        }
    }

    /// Everything at its final position, without moving.
    pub fn settle(&mut self) {
        self.sync();
        let a = &mut self.anim;
        for tween in [
            &mut a.pill,
            &mut a.pill_alpha,
            &mut a.active,
            &mut a.list,
            &mut a.czech,
            &mut a.graph,
            &mut a.number,
        ] {
            let target = tween.target();
            tween.jump(target);
        }
        for (_, tween) in &mut a.hover {
            let target = tween.target();
            tween.jump(target);
        }
    }

    pub fn animating(&self) -> bool {
        let a = &self.anim;
        [a.pill, a.pill_alpha, a.active, a.list, a.czech, a.graph, a.number]
            .iter()
            .chain(a.hover.iter().map(|(_, t)| t))
            .any(Tween::moving)
    }

    pub fn hover_amount(&self, hit: Hit) -> f32 {
        self.anim
            .hover
            .iter()
            .find(|(h, _)| *h == hit)
            .map_or(0.0, |(_, t)| t.value())
    }

    fn set_language(&mut self, czech: bool) {
        if self.czech == czech {
            return;
        }
        self.czech = czech;
        // The subtitle is part of the cached picture.
        self.backdrop = None;
        self.message.clear();
        let mut settings = load_settings();
        settings.czech = Some(czech);
        save_settings(&settings);
    }

    /// Stops averaging across a pause of the live readout.
    pub fn pause_readout(&mut self) {
        self.live = None;
    }

    /// Looks the chosen game up again, in case it has been restarted or closed.
    pub fn reselect(&mut self) {
        let wanted = match &self.selected {
            Some(t) => t.exe.clone(),
            None => load_settings().exe,
        };
        if wanted.is_empty() {
            return;
        }
        match list_targets(&wanted)
            .into_iter()
            .find(|t| t.exe.eq_ignore_ascii_case(&wanted))
        {
            Some(target) => self.select(target),
            None => {
                self.selected = None;
                self.active = false;
            }
        }
        self.settle();
    }

    pub fn turn_off(&mut self) {
        if self.active {
            self.apply(0);
        }
    }

    pub fn forget_measurements(&mut self) {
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

    pub fn select(&mut self, target: Target) {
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
            .map_or_else(|| load_settings().exe, |t| t.exe.clone());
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

    pub fn step(&mut self, delta: i32) {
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
                save_settings(&Settings {
                    exe,
                    fps_milli: self.fps_milli,
                    czech: load_settings().czech,
                });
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
    pub fn tick(&mut self) -> bool {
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

    pub fn click(&mut self, hit: Option<Hit>) {
        if self.list_open {
            if let Some(Hit::Row(i)) = hit {
                if i < self.targets.len() {
                    let t = &self.targets[i];
                    let target = Target { pid: t.pid, exe: t.exe.clone(), title: t.title.clone() };
                    self.select(target);
                }
            }
            self.list_open = false;
            return;
        }
        if hit != Some(Hit::Value) {
            self.commit_typed();
        }
        match hit {
            Some(Hit::Lang(czech)) => self.set_language(czech),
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

    pub fn key(&mut self, c: char) {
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

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.zones.iter().find(|(r, _)| r.contains(x, y)).map(|&(_, h)| h)
    }
}
