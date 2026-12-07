//! The setup window: the same kind of layered window as the app. The work runs
//! on a second thread; a timer runs only while there is something to wait for.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::thread::JoinHandle;

use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Globalization::GetUserDefaultLangID;
use windows_sys::Win32::Graphics::Gdi::{ScreenToClient, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::anim::Tween;
use crate::install::{self, Error, Options};
use crate::render::Canvas;
use crate::view::{self, Hit, Page, View, HEIGHT, MARGIN, RADIUS, WIDTH};

const TIMER: usize = 1;
const FRAME_MS: u32 = 15;
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Install,
    Update,
    Uninstall,
}

struct Window {
    view: View,
    register: bool,
    frame: Option<Canvas>,
    content: Option<Canvas>,
    shadow: Vec<u32>,
    /// 0 = invisible, 1 = fully shown.
    shown: Tween,
    worker: Option<JoinHandle<Result<(), Error>>>,
    /// Set once the program files are gone.
    removed: bool,
    /// Start glasscap when the window closes.
    relaunch: bool,
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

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

/// After an uninstall: the uninstaller removes itself, if it is the one in `dir`.
pub fn finish_uninstall(dir: &Path) {
    let inside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.canonicalize().ok())
        .zip(dir.join("uninstall.exe").canonicalize().ok())
        .is_some_and(|(a, b)| a == b);
    if inside {
        install::remove_uninstaller(dir);
    }
}

fn launch_app(dir: &Path) {
    let _ = std::process::Command::new(dir.join("glasscap.exe"))
        .current_dir(dir)
        .spawn();
}

unsafe fn render(window: HWND) {
    with(|w| {
        let scale = w.view.scale;
        let (fw, fh, margin) = size_for(scale);
        let (cw, ch) = (fw - margin * 2, fh - margin * 2);
        let mut content = match w.content.take() {
            Some(c) if c.w == cw && c.h == ch => c,
            _ => Canvas::new(cw, ch),
        };
        view::paint(&mut w.view, &mut content);
        let mut frame = match w.frame.take() {
            Some(f) if f.w == fw && f.h == fh => f,
            _ => Canvas::new(fw, fh),
        };
        if w.shadow.len() != frame.len() {
            view::shadow(scale, &mut frame);
            w.shadow = frame.save();
        } else {
            frame.restore(&w.shadow);
        }
        frame.place(&mut content, margin, margin, RADIUS * scale);
        w.content = Some(content);

        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (w.shown.value() * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = SIZE { cx: frame.w, cy: frame.h };
        let source = POINT { x: 0, y: 0 };
        UpdateLayeredWindow(
            window,
            null_mut(),
            null(),
            &size,
            frame.dc(),
            &source,
            0,
            &blend,
            ULW_ALPHA,
        );
        w.frame = Some(frame);
    });
}

/// Draws, and keeps the timer running while there is something to wait for.
unsafe fn refresh(window: HWND) {
    render(window);
    if with(|w| w.view.animating() || w.shown.moving() || w.worker.is_some()) == Some(true) {
        SetTimer(window, TIMER, FRAME_MS, None);
    } else {
        KillTimer(window, TIMER);
    }
}

fn start(w: &mut Window) {
    if w.worker.is_some() {
        return;
    }
    let dir = w.view.dir.clone();
    let uninstalling = w.view.uninstalling;
    // An update leaves the shortcuts as they are.
    let options = Options {
        start_menu: w.view.start_menu && !w.view.updating,
        desktop: w.view.desktop && !w.view.updating,
        register: w.register,
    };
    let delete_settings = w.view.delete_settings;
    w.view.error = None;
    w.view.progress.jump(0.0);
    // Long enough to be seen: the files themselves take a blink.
    w.view.progress.go(1.0, 0.9);
    w.view.go(Page::Working);
    w.worker = Some(std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        if uninstalling {
            install::uninstall(&dir, delete_settings, options.register)
        } else {
            install::install(&dir, options)
        }
    }));
}

/// Moves on once the work is done and the bar has filled.
fn poll(window: HWND, w: &mut Window) {
    let finished = w.worker.as_ref().is_some_and(|t| t.is_finished()) && !w.view.progress.moving();
    if !finished {
        return;
    }
    let result = w
        .worker
        .take()
        .and_then(|t| t.join().ok())
        .unwrap_or_else(|| Err(Error::Failed("setup".into())));
    match result {
        Ok(()) if w.view.uninstalling => {
            w.removed = true;
            w.view.go(Page::Removed);
        }
        Ok(()) if w.view.updating => unsafe {
            PostMessageW(window, WM_CLOSE, 0, 0);
        },
        Ok(()) => w.view.go(Page::Done),
        Err(e) => {
            w.view.error = Some(e);
            w.view.go(Page::Failed);
        }
    }
}

unsafe fn act(window: HWND, hit: Hit) {
    match hit {
        Hit::Czech(czech) => {
            with(|w| w.view.set_language(czech));
        }
        Hit::Check(choice) => {
            with(|w| w.view.toggle(choice));
        }
        Hit::Next => {
            with(|w| w.view.go(Page::Location));
        }
        Hit::Back => {
            with(|w| w.view.go(Page::Welcome));
        }
        Hit::Install | Hit::Uninstall => {
            with(start);
        }
        Hit::Browse => {
            let title = with(|w| {
                w.view.tr("Vyberte složku pro glasscap", "Choose a folder for glasscap")
            });
            // The dialog runs its own message loop: no borrow is held here.
            if let Some(folder) = title.and_then(|t| install::pick_folder(window, t)) {
                with(|w| {
                    w.view.dir = install::normalize(&folder);
                    w.view.update = w.view.dir.join("glasscap.exe").is_file();
                });
            }
        }
        Hit::GitHub => {
            ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide("https://github.com/samuelthomask/glasscap").as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
        Hit::Minimize => {
            ShowWindow(window, SW_MINIMIZE);
        }
        Hit::Finish => {
            let launch = with(|w| {
                (w.view.page == Page::Done && w.view.launch && w.register)
                    .then(|| w.view.dir.clone())
            })
            .flatten();
            if let Some(dir) = launch {
                launch_app(&dir);
            }
            DestroyWindow(window);
            return;
        }
        Hit::Close => {
            SendMessageW(window, WM_CLOSE, 0, 0);
            return;
        }
    }
    refresh(window);
}

fn point(lparam: LPARAM) -> (i32, i32) {
    ((lparam & 0xffff) as i16 as i32, ((lparam >> 16) & 0xffff) as i16 as i32)
}

/// Client pixels to what is under them.
fn under(x: i32, y: i32) -> Option<Hit> {
    with(|w| {
        let margin = size_for(w.view.scale).2;
        w.view.hit((x - margin) as f32, (y - margin) as f32)
    })
    .flatten()
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => {
            let (x, y) = point(lparam);
            let mut p = POINT { x, y };
            ScreenToClient(window, &mut p);
            let hit = with(|w| {
                let s = w.view.scale;
                let margin = size_for(s).2;
                let (x, y) = ((p.x - margin) as f32, (p.y - margin) as f32);
                if x < 0.0 || y < 0.0 || x >= WIDTH * s || y >= HEIGHT * s {
                    HTNOWHERE
                } else if (y < 64.0 * s || x < 248.0 * s) && w.view.hit(x, y).is_none() {
                    HTCAPTION
                } else {
                    HTCLIENT
                }
            });
            hit.unwrap_or(HTCLIENT) as LRESULT
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let hit = under(x, y);
            if with(|w| w.view.set_hover(hit)) == Some(true) {
                refresh(window);
            }
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
            0
        }
        WM_MOUSELEAVE => {
            if with(|w| w.view.set_hover(None)) == Some(true) {
                refresh(window);
            }
            0
        }
        WM_SETCURSOR if (lparam & 0xffff) as u32 == HTCLIENT => {
            let hand = with(|w| w.view.hover.is_some()) == Some(true);
            SetCursor(LoadCursorW(null_mut(), if hand { IDC_HAND } else { IDC_ARROW }));
            1
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lparam);
            if let Some(hit) = under(x, y) {
                act(window, hit);
            }
            0
        }
        WM_KEYDOWN => {
            // Ignore auto repeat: holding Enter must not run through the pages.
            if lparam & (1 << 30) == 0 {
                match wparam as u16 {
                    VK_RETURN => {
                        if let Some(hit) = with(|w| w.view.primary()).flatten() {
                            act(window, hit);
                        }
                    }
                    VK_ESCAPE => act(window, Hit::Close),
                    _ => {}
                }
            }
            0
        }
        WM_TIMER => {
            with(|w| poll(window, w));
            refresh(window);
            0
        }
        WM_SIZE => {
            if wparam as u32 == SIZE_RESTORED && IsWindowVisible(window) != 0 {
                refresh(window);
            }
            0
        }
        WM_DPICHANGED => {
            let scale = GetDpiForWindow(window) as f32 / 96.0;
            with(|w| w.view.rescale(scale));
            let r = &*(lparam as *const RECT);
            let (fw, fh, _) = size_for(scale);
            SetWindowPos(window, null_mut(), r.left, r.top, fw, fh, SWP_NOZORDER | SWP_NOACTIVATE);
            refresh(window);
            0
        }
        WM_CLOSE => {
            // Never in the middle of writing files.
            if with(|w| w.worker.is_none()) == Some(true) {
                DestroyWindow(window);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

pub fn run(dir: PathBuf, mode: Mode, register: bool) {
    let uninstalling = mode == Mode::Uninstall;
    unsafe {
        let instance = GetModuleHandleW(null());
        // Not "glasscap": that class names the app, which setup asks to quit.
        let class = wide("glasscap-setup");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hIcon = LoadIconW(instance, 1 as *const u16);
        wc.lpszClassName = class.as_ptr();
        RegisterClassExW(&wc);

        // Czech or Slovak regional settings start in Czech.
        let czech = [0x05, 0x1b].contains(&(GetUserDefaultLangID() & 0x3ff));
        let scale = GetDpiForSystem() as f32 / 96.0;
        let (width, height, _) = size_for(scale);
        let mut work: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
        let x = work.left + (work.right - work.left - width).max(0) / 2;
        let y = work.top + (work.bottom - work.top - height).max(0) / 2;

        let mut view = View::new(czech, scale, dir, uninstalling);
        view.desktop = install::desktop_link().is_some_and(|link| link.exists());
        if uninstalling && !install::is_installation(&view.dir) {
            view.error = Some(Error::Failed("uninstall.exe".into()));
            view.page = Page::Failed;
        }
        view.updating = mode == Mode::Update;
        view.enter.jump(0.0);
        view.enter.go(1.0, 0.45);
        let mut shown = Tween::at(0.0);
        shown.go(1.0, 0.24);
        WINDOW.with(|w| {
            *w.borrow_mut() = Some(Window {
                view,
                register,
                frame: None,
                content: None,
                shadow: Vec::new(),
                shown,
                worker: None,
                removed: false,
                // Also after a failed update: the old version comes back.
                relaunch: mode == Mode::Update && register,
            })
        });
        if mode == Mode::Update {
            with(start);
        }

        let title = wide(if uninstalling { "glasscap Uninstall" } else { "glasscap Setup" });
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_APPWINDOW,
            class.as_ptr(),
            title.as_ptr(),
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
        // A layered window needs its picture before it is shown.
        refresh(window);
        ShowWindow(window, SW_SHOWNORMAL);
        SetForegroundWindow(window);

        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if let Some(dir) = with(|w| w.relaunch.then(|| w.view.dir.clone())).flatten() {
            launch_app(&dir);
        }
        if let Some(dir) = with(|w| w.removed.then(|| w.view.dir.clone())).flatten() {
            finish_uninstall(&dir);
        }
    }
}
