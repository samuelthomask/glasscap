//! The Win32 side: a layered window with its own rounded shape and shadow, the
//! notification area icon, and the timers. The message loop blocks; timers run
//! only while something moves or while the live readout is being watched.

use std::cell::RefCell;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows_sys::Win32::Globalization::GetUserDefaultLangID;
use windows_sys::Win32::Graphics::Gdi::{ScreenToClient, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetStartupInfoW, STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::anim::Tween;
use crate::render::Canvas;
use crate::ui::{list_targets, load_settings, make_fonts, Hit, State, Update, VISIBLE_ROWS};
use crate::update;
use crate::view::{self, HEADER, HEIGHT, MARGIN, RADIUS, WIDTH};

/// Also used by setup to find a running instance.
const CLASS: &str = "glasscap";
/// Notification area callback.
const WM_TRAY: u32 = WM_APP + 1;
/// Sent by a second instance: show yourself.
const WM_SHOW: u32 = WM_APP + 2;
/// Sent by setup: exit.
const WM_QUIT_APP: u32 = WM_APP + 3;
/// A helper thread has news about updates, see `NEWS`.
const WM_UPDATE: u32 = WM_APP + 4;

const TIMER_LIVE: usize = 1;
const TIMER_ANIM: usize = 2;
const LIVE_MS: u32 = 1000;
const FRAME_MS: u32 = 15;

const MENU_OPEN: usize = 1;
const MENU_OFF: usize = 2;
const MENU_QUIT: usize = 3;
const MENU_UPDATES: usize = 4;

/// What happens when the window has finished fading out.
#[derive(Clone, Copy, PartialEq)]
enum Leaving {
    No,
    Tray,
    Minimize,
}

struct Window {
    state: State,
    /// Content plus shadow margin, exactly what is on screen.
    frame: Option<Canvas>,
    shadow: Vec<u32>,
    /// 0 = invisible, 1 = fully shown.
    shown: Tween,
    leaving: Leaving,
    /// Resting position while fading and sliding.
    home: Option<POINT>,
    /// Last offset applied on top of `home`.
    offset: i32,
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

/// Skips the call if the state is already borrowed (a re-entrant window message).
fn with<R>(f: impl FnOnce(&mut Window) -> R) -> Option<R> {
    WINDOW.with(|w| w.try_borrow_mut().ok()?.as_mut().map(f))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn size_for(scale: f32) -> (i32, i32, i32) {
    let margin = (MARGIN * scale).round() as i32;
    (
        (WIDTH * scale).round() as i32 + margin * 2,
        (HEIGHT * scale).round() as i32 + margin * 2,
        margin,
    )
}

// ----- painting ---------------------------------------------------------------

/// Pushes the current frame to the screen with the current fade.
unsafe fn present(window: HWND, w: &mut Window) {
    let Some(frame) = &w.frame else {
        return;
    };
    let shown = w.shown.value();
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: (shown * 255.0).round() as u8,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let size = SIZE { cx: frame.w, cy: frame.h };
    let source = POINT { x: 0, y: 0 };
    // Slide a little while fading.
    let offset = ((1.0 - shown) * 16.0 * w.state.scale).round() as i32;
    let position = w.home.map(|home| POINT { x: home.x, y: home.y + offset });
    w.offset = offset;
    UpdateLayeredWindow(
        window,
        null_mut(),
        position.as_ref().map_or(null(), |p| p),
        &size,
        frame.dc(),
        &source,
        0,
        &blend,
        ULW_ALPHA,
    );
}

/// Repaints the content and presents it.
unsafe fn render(window: HWND) {
    if IsWindowVisible(window) == 0 && with(|w| w.shown.target()) == Some(0.0) {
        return;
    }
    with(|w| {
        let scale = w.state.scale;
        let (fw, fh, margin) = size_for(scale);
        let (cw, ch) = (fw - margin * 2, fh - margin * 2);
        let mut content = match w.state.canvas.take() {
            Some(c) if c.w == cw && c.h == ch => c,
            _ => Canvas::new(cw, ch),
        };
        view::paint(&mut w.state, &mut content);
        let mut frame = match w.frame.take() {
            Some(c) if c.w == fw && c.h == fh => c,
            _ => {
                w.shadow.clear();
                Canvas::new(fw, fh)
            }
        };
        if w.shadow.len() != frame.len() {
            view::shadow(scale, &mut frame);
            w.shadow = frame.save();
        } else {
            frame.restore(&w.shadow);
        }
        frame.place(&mut content, margin, margin, RADIUS * scale);
        w.state.canvas = Some(content);
        w.frame = Some(frame);
        present(window, w);
    });
}

/// The live readout only runs while it can be watched: limit active and this
/// window in the foreground.
unsafe fn update_live_timer(window: HWND) {
    let wanted = with(|w| w.state.active).unwrap_or(false)
        && IsWindowVisible(window) != 0
        && IsIconic(window) == 0
        && GetForegroundWindow() == window;
    if wanted {
        SetTimer(window, TIMER_LIVE, LIVE_MS, None);
    } else {
        KillTimer(window, TIMER_LIVE);
        // A later sample must not average over the pause.
        with(|w| w.state.pause_readout());
    }
}

/// After any change: point the animations at the new state, repaint, and run
/// the animation timer if something has to move.
unsafe fn refresh(window: HWND) {
    update_live_timer(window);
    let moving = with(|w| {
        w.state.sync();
        w.state.animating() || w.shown.moving()
    })
    .unwrap_or(false);
    render(window);
    if moving {
        SetTimer(window, TIMER_ANIM, FRAME_MS, None);
    }
}

unsafe fn animate(window: HWND) {
    let (content, window_moving, leaving) = with(|w| {
        let content = w.state.animating();
        (content, w.shown.moving(), w.leaving)
    })
    .unwrap_or((false, false, Leaving::No));
    if content {
        with(|w| w.state.sync());
        render(window);
    } else {
        // Only the window itself is fading: no need to repaint.
        with(|w| present(window, w));
    }
    if !content && !window_moving {
        KillTimer(window, TIMER_ANIM);
        // One last frame with everything at rest.
        with(|w| w.state.sync());
        render(window);
        match leaving {
            Leaving::Tray => hide_now(window),
            Leaving::Minimize => {
                // Minimise from the resting place, not from the end of the slide.
                rest(window);
                ShowWindow(window, SW_MINIMIZE);
            }
            Leaving::No => with(|w| w.home = None).unwrap_or(()),
        }
    }
}

// ----- showing and hiding -----------------------------------------------------

fn position(window: HWND) -> POINT {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetWindowRect(window, &mut r) };
    POINT { x: r.left, y: r.top }
}

unsafe fn fade(window: HWND, to: f32, seconds: f32, leaving: Leaving) {
    let here = position(window);
    with(|w| {
        // An interrupted fade keeps the original resting place.
        if w.home.is_none() {
            w.home = Some(POINT { x: here.x, y: here.y - w.offset });
        }
        w.leaving = leaving;
        w.shown.go(to, seconds);
    });
    SetTimer(window, TIMER_ANIM, FRAME_MS, None);
}

/// Puts a (by now invisible or finished) window back where it was before sliding.
unsafe fn rest(window: HWND) {
    let home = with(|w| {
        w.leaving = Leaving::No;
        w.offset = 0;
        w.home.take()
    })
    .flatten();
    if let Some(p) = home {
        SetWindowPos(window, null_mut(), p.x, p.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Frees everything that only matters while the window is visible.
unsafe fn release_buffers() {
    with(|w| {
        w.state.canvas = None;
        w.state.backdrop = None;
        w.state.forget_measurements();
        w.state.hover = None;
        w.state.list_open = false;
        w.state.settle();
        w.frame = None;
        w.shadow = Vec::new();
    });
    crate::render::forget_text();
    // Hand the pages back to the system while idle in the tray.
    SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0);
}

unsafe fn hide_now(window: HWND) {
    KillTimer(window, TIMER_ANIM);
    KillTimer(window, TIMER_LIVE);
    ShowWindow(window, SW_HIDE);
    with(|w| w.shown.jump(0.0));
    rest(window);
    release_buffers();
}

unsafe fn show(window: HWND) {
    if IsIconic(window) != 0 {
        ShowWindow(window, SW_RESTORE);
    }
    if IsWindowVisible(window) == 0 {
        // The game may have been restarted since the window was last open.
        with(|w| w.state.reselect());
        with(|w| w.shown.jump(0.0));
        let here = position(window);
        with(|w| {
            w.home = Some(here);
            w.offset = 0;
        });
        // A layered window needs its picture before it is shown.
        with(|w| w.shown.go(1.0, 0.24));
        render(window);
        ShowWindow(window, SW_SHOW);
        SetTimer(window, TIMER_ANIM, FRAME_MS, None);
    } else {
        fade(window, 1.0, 0.18, Leaving::No);
    }
    SetForegroundWindow(window);
    look_for_update(window);
    refresh(window);
}

// ----- updates ----------------------------------------------------------------

enum News {
    Checked(Result<Option<String>, ()>),
    Downloaded(String, Option<std::path::PathBuf>),
}

static NEWS: std::sync::Mutex<Option<News>> = std::sync::Mutex::new(None);

/// Runs `work` on its own thread and tells the window when it is done.
fn in_background(window: HWND, work: impl FnOnce() -> News + Send + 'static) {
    let window = window as usize;
    std::thread::spawn(move || {
        let news = work();
        if let Ok(mut slot) = NEWS.lock() {
            *slot = Some(news);
        }
        unsafe { PostMessageW(window as HWND, WM_UPDATE, 0, 0) };
    });
}

/// When the window opens, and at most once a day: is there a newer version?
fn look_for_update(window: HWND) {
    static ASKED: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    const RETRY: std::time::Duration = std::time::Duration::from_secs(60 * 60);
    let (found, due) = update::known();
    with(|w| {
        if let (Update::None, Some(version)) = (&w.state.update, found) {
            w.state.update = Update::Offer(version);
        }
    });
    // `due` follows the last answer. Without one (offline), wait a while before
    // asking again.
    let Ok(mut asked) = ASKED.lock() else {
        return;
    };
    if due && asked.is_none_or(|then| then.elapsed() >= RETRY) {
        *asked = Some(std::time::Instant::now());
        in_background(window, || News::Checked(update::check()));
    }
}

unsafe fn update_news(window: HWND) {
    let Some(news) = NEWS.lock().ok().and_then(|mut slot| slot.take()) else {
        return;
    };
    match news {
        News::Checked(Ok(found)) if update::enabled() => {
            update::remember(found.as_deref());
            if let Some(version) = found {
                with(|w| {
                    if !matches!(w.state.update, Update::Downloading(_)) {
                        w.state.update = Update::Offer(version);
                    }
                });
            }
        }
        News::Checked(_) => {}
        News::Downloaded(version, path) => {
            let started = path
                .zip(update::installed())
                .is_some_and(|(setup, dir)| update::run_setup(&setup, &dir));
            // On success setup closes this window in a moment.
            if !started {
                with(|w| w.state.update = Update::Failed(version));
            }
        }
    }
    refresh(window);
}

/// The pill was clicked.
unsafe fn take_update(window: HWND) {
    let version = with(|w| match &w.state.update {
        Update::Offer(v) | Update::CloseGame(v) | Update::Failed(v) => Some(v.clone()),
        _ => None,
    })
    .flatten();
    let Some(version) = version else {
        return;
    };
    let Some(dir) = update::installed() else {
        // A portable copy: the download page is the way.
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(update::PAGE).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
        return;
    };
    if update::hook_in_use(&dir) {
        with(|w| w.state.update = Update::CloseGame(version));
    } else {
        with(|w| w.state.update = Update::Downloading(version.clone()));
        in_background(window, move || {
            let path = update::fetch(&version);
            News::Downloaded(version, path)
        });
    }
    refresh(window);
}

// ----- notification area ------------------------------------------------------

unsafe fn tray_data(window: HWND) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = window;
    data.uID = 1;
    data
}

unsafe fn app_icon(window: HWND, metric: SYSTEM_METRICS_INDEX) -> HICON {
    let size = GetSystemMetricsForDpi(metric, GetDpiForWindow(window));
    // Resource 1; LR_SHARED: the system owns the handle, nothing to free.
    LoadImageW(
        GetModuleHandleW(null()),
        1 as *const u16,
        IMAGE_ICON,
        size,
        size,
        LR_SHARED,
    )
}

unsafe fn tray(window: HWND, action: u32) {
    let mut data = tray_data(window);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = app_icon(window, SM_CXSMICON);
    let tip = wide("glasscap");
    data.szTip[..tip.len()].copy_from_slice(&tip);
    Shell_NotifyIconW(action, &data);
    if action == NIM_ADD {
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &data);
    }
}

unsafe fn tray_menu(window: HWND, x: i32, y: i32) {
    let Some((czech, active)) = with(|w| (w.state.czech, w.state.active)) else {
        return;
    };
    let tr = |cs: &str, en: &str| wide(if czech { cs } else { en });
    let menu = CreatePopupMenu();
    AppendMenuW(menu, MF_STRING, MENU_OPEN, tr("Otevřít glasscap", "Open glasscap").as_ptr());
    if active {
        AppendMenuW(menu, MF_STRING, MENU_OFF, tr("Vypnout limit", "Turn limit off").as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    let checked = if update::enabled() { MF_CHECKED } else { MF_UNCHECKED };
    AppendMenuW(
        menu,
        MF_STRING | checked,
        MENU_UPDATES,
        tr("Kontrolovat aktualizace", "Check for updates").as_ptr(),
    );
    AppendMenuW(menu, MF_STRING, MENU_QUIT, tr("Ukončit", "Quit").as_ptr());
    // Without this the menu does not close when clicking elsewhere.
    SetForegroundWindow(window);
    let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, 0, window, null());
    DestroyMenu(menu);
    PostMessageW(window, WM_NULL, 0, 0);
    match choice as usize {
        MENU_OPEN => show(window),
        MENU_OFF => {
            with(|w| w.state.turn_off());
            refresh(window);
        }
        MENU_UPDATES => {
            let on = !update::enabled();
            update::set_enabled(on);
            if !on {
                with(|w| w.state.update = Update::None);
                refresh(window);
            }
        }
        MENU_QUIT => {
            DestroyWindow(window);
        }
        _ => {}
    }
}

// ----- messages ---------------------------------------------------------------

fn point(lparam: LPARAM) -> (i32, i32) {
    ((lparam & 0xffff) as i16 as i32, ((lparam >> 16) & 0xffff) as i16 as i32)
}

/// Client pixels to content pixels (without the shadow margin).
fn content_point(w: &Window, x: i32, y: i32) -> (f32, f32) {
    let margin = size_for(w.state.scale).2;
    ((x - margin) as f32, (y - margin) as f32)
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Explorer restarted: the icon has to be added again.
    static TASKBAR_CREATED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let taskbar_created =
        *TASKBAR_CREATED.get_or_init(|| RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
    if message == taskbar_created {
        tray(window, NIM_ADD);
        return 0;
    }

    match message {
        WM_NCHITTEST => {
            let (x, y) = point(lparam);
            let mut p = POINT { x, y };
            ScreenToClient(window, &mut p);
            let hit = with(|w| {
                let (x, y) = content_point(w, p.x, p.y);
                let s = w.state.scale;
                if x < 0.0 || y < 0.0 || x >= WIDTH * s || y >= HEIGHT * s {
                    HTNOWHERE
                } else if y < HEADER * s && !w.state.list_open && w.state.hit(x, y).is_none() {
                    HTCAPTION
                } else {
                    HTCLIENT
                }
            });
            hit.unwrap_or(HTCLIENT) as LRESULT
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let changed = with(|w| {
                let (x, y) = content_point(w, x, y);
                let hit = w.state.hit(x, y);
                std::mem::replace(&mut w.state.hover, hit) != hit
            });
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
            if changed == Some(true) {
                refresh(window);
            }
            0
        }
        // WM_MOUSELEAVE
        0x02A3 => {
            if with(|w| w.state.hover.take().is_some()) == Some(true) {
                refresh(window);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lparam);
            let hit = with(|w| {
                let (x, y) = content_point(w, x, y);
                w.state.hit(x, y)
            })
            .flatten();
            match hit {
                Some(Hit::Close) => fade(window, 0.0, 0.18, Leaving::Tray),
                Some(Hit::Minimize) => fade(window, 0.0, 0.16, Leaving::Minimize),
                Some(Hit::Update) if with(|w| !w.state.list_open) == Some(true) => {
                    take_update(window)
                }
                _ => {
                    // Injecting takes a moment; show the wait cursor meanwhile.
                    let old = SetCursor(LoadCursorW(null_mut(), IDC_WAIT));
                    with(|w| w.state.click(hit));
                    SetCursor(old);
                    refresh(window);
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let up = ((wparam >> 16) & 0xffff) as u16 as i16 > 0;
            with(|w| {
                let s = &mut w.state;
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
                with(|w| w.state.key(c));
                refresh(window);
            }
            0
        }
        WM_KEYDOWN => {
            let key = wparam as u16;
            with(|w| match key {
                VK_UP => w.state.step(1),
                VK_DOWN => w.state.step(-1),
                VK_ESCAPE => {
                    w.state.list_open = false;
                    w.state.typed = None;
                }
                _ => {}
            });
            refresh(window);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ANIM {
                animate(window);
            } else if with(|w| w.state.tick()) == Some(true) {
                refresh(window);
            }
            0
        }
        WM_ACTIVATE => {
            let result = DefWindowProcW(window, message, wparam, lparam);
            update_live_timer(window);
            result
        }
        WM_SIZE => {
            if wparam as u32 == SIZE_MINIMIZED {
                KillTimer(window, TIMER_LIVE);
                KillTimer(window, TIMER_ANIM);
                release_buffers();
            } else if wparam as u32 == SIZE_RESTORED && with(|w| w.shown.target()) == Some(0.0) {
                // Restored from the taskbar: fade back in.
                with(|w| {
                    w.leaving = Leaving::No;
                    w.shown.jump(0.0);
                    w.shown.go(1.0, 0.22);
                    w.home = None;
                    w.offset = 0;
                });
                refresh(window);
            }
            0
        }
        WM_DPICHANGED => {
            with(|w| {
                w.state.scale = GetDpiForWindow(window) as f32 / 96.0;
                w.state.fonts = make_fonts(w.state.scale);
                w.state.backdrop = None;
            });
            set_icons(window);
            let r = &*(lparam as *const RECT);
            let (fw, fh, _) = size_for(GetDpiForWindow(window) as f32 / 96.0);
            SetWindowPos(window, null_mut(), r.left, r.top, fw, fh, SWP_NOZORDER | SWP_NOACTIVATE);
            refresh(window);
            0
        }
        // Alt+F4, the taskbar menu and the close button all hide to the tray.
        WM_CLOSE => {
            if IsWindowVisible(window) != 0 && IsIconic(window) == 0 {
                fade(window, 0.0, 0.18, Leaving::Tray);
            } else {
                hide_now(window);
            }
            0
        }
        WM_TRAY => {
            // Version 4: the event is in the low word, the position in wparam.
            match (lparam & 0xffff) as u32 {
                // NIN_SELECT and NIN_KEYSELECT
                0x0400 | 0x0401 => show(window),
                WM_CONTEXTMENU => {
                    let (x, y) = point(wparam as LPARAM);
                    tray_menu(window, x, y);
                }
                _ => {}
            }
            0
        }
        WM_SHOW => {
            show(window);
            0
        }
        WM_UPDATE => {
            update_news(window);
            0
        }
        WM_QUIT_APP => {
            DestroyWindow(window);
            0
        }
        WM_DESTROY => {
            Shell_NotifyIconW(NIM_DELETE, &tray_data(window));
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

/// Taskbar and Alt+Tab icons.
unsafe fn set_icons(window: HWND) {
    for (kind, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
        let icon = app_icon(window, metric);
        if !icon.is_null() {
            SendMessageW(window, WM_SETICON, kind as WPARAM, icon as LPARAM);
        }
    }
    tray(window, NIM_MODIFY);
}

/// True if another instance of the window is running; it is asked to show itself.
unsafe fn already_running() -> bool {
    // Only the window uses this mutex: the helper and command line modes of the
    // same executable must not be affected. The handle lives until exit.
    CreateMutexW(null(), 0, wide("Local\\glasscap-window").as_ptr());
    if GetLastError() != ERROR_ALREADY_EXISTS {
        return false;
    }
    let other = FindWindowW(wide(CLASS).as_ptr(), null());
    if !other.is_null() {
        let mut pid = 0;
        GetWindowThreadProcessId(other, &mut pid);
        AllowSetForegroundWindow(pid);
        PostMessageW(other, WM_SHOW, 0, 0);
    }
    true
}

/// True if the shortcut or launcher asked for a hidden or minimised start: the
/// window then waits in the notification area.
unsafe fn start_hidden() -> bool {
    let mut info: STARTUPINFOW = std::mem::zeroed();
    GetStartupInfoW(&mut info);
    let command = info.wShowWindow as i32;
    info.dwFlags & STARTF_USESHOWWINDOW != 0
        && [SW_HIDE, SW_SHOWMINIMIZED, SW_MINIMIZE, SW_SHOWMINNOACTIVE].contains(&command)
}

pub fn run() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if already_running() {
            return;
        }
        let instance = GetModuleHandleW(null());
        let class = wide(CLASS);

        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpszClassName = class.as_ptr();
        wc.hIcon = LoadIconW(instance, 1 as *const u16);
        RegisterClassExW(&wc);

        let settings = load_settings();
        // Regional settings, not display language: primary language 0x05 = Czech.
        let czech = settings
            .czech
            .unwrap_or_else(|| GetUserDefaultLangID() & 0x3ff == 0x05);
        let scale = GetDpiForSystem() as f32 / 96.0;
        let (width, height, _) = size_for(scale);
        let mut work: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
        let x = work.left + (work.right - work.left - width).max(0) / 2;
        let y = work.top + (work.bottom - work.top - height).max(0) / 2;

        let mut state = State::new(czech, scale, settings.fps_milli);
        // Preselect the game used last time, if it is running.
        if !settings.exe.is_empty() {
            if let Some(target) = list_targets(&settings.exe)
                .into_iter()
                .find(|t| t.exe.eq_ignore_ascii_case(&settings.exe))
            {
                state.select(target);
            }
        }
        state.settle();
        WINDOW.with(|w| {
            *w.borrow_mut() = Some(Window {
                state,
                frame: None,
                shadow: Vec::new(),
                shown: Tween::at(0.0),
                leaving: Leaving::No,
                home: None,
                offset: 0,
            })
        });

        // Popup with a system menu: taskbar icon and minimise work, no frame is drawn.
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_APPWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return;
        }
        tray(window, NIM_ADD);
        set_icons(window);
        if !start_hidden() {
            show(window);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
