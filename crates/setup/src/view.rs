//! The pages: texts, layout and drawing. Coordinates are logical pixels of a
//! 720 x 460 content area.

use std::path::PathBuf;

use windows_sys::Win32::Graphics::Gdi::{DeleteObject, FW_NORMAL, FW_SEMIBOLD, HFONT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, LoadImageW, HICON, IMAGE_ICON};

use crate::anim::Tween;
use crate::install::{self, Error, VERSION};
use crate::render::{font, forget_text, mix, rgba, white, Canvas, Color, Rect};

pub const WIDTH: f32 = 720.0;
pub const HEIGHT: f32 = 460.0;
pub const MARGIN: f32 = 24.0;
pub const RADIUS: f32 = 28.0;

const ACCENT: Color = rgba(92, 176, 255, 1.0);
const WARN: Color = rgba(255, 196, 112, 1.0);
const ERROR: Color = rgba(255, 132, 132, 1.0);
const INK: Color = rgba(10, 14, 32, 1.0);

/// Left edge, width and button row of the page area.
const X0: f32 = 262.0;
const CW: f32 = 430.0;
const BY: f32 = 388.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Welcome,
    Location,
    Working,
    Done,
    Failed,
    Confirm,
    Removed,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    Czech(bool),
    Minimize,
    Close,
    GitHub,
    Next,
    Back,
    Browse,
    Install,
    Finish,
    Uninstall,
    Check(Choice),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Choice {
    StartMenu,
    Desktop,
    Launch,
    DeleteSettings,
}

struct Fonts {
    title: HFONT,
    body: HFONT,
    strong: HFONT,
    small: HFONT,
}

fn make_fonts(s: f32) -> Fonts {
    Fonts {
        title: font(27.0 * s, FW_SEMIBOLD, "Segoe UI Variable Display Semib"),
        body: font(14.0 * s, FW_NORMAL, "Segoe UI Variable Text"),
        strong: font(14.5 * s, FW_SEMIBOLD, "Segoe UI Variable Text Semibold"),
        small: font(12.0 * s, FW_NORMAL, "Segoe UI Variable Text"),
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.title, self.body, self.strong, self.small] {
            unsafe { DeleteObject(f) };
        }
        forget_text();
    }
}

pub struct View {
    pub czech: bool,
    pub scale: f32,
    pub page: Page,
    pub uninstalling: bool,
    /// Started by the app to replace itself.
    pub updating: bool,
    pub dir: PathBuf,
    /// glasscap is already installed in `dir`.
    pub update: bool,
    pub start_menu: bool,
    pub desktop: bool,
    pub launch: bool,
    pub delete_settings: bool,
    pub error: Option<Error>,
    pub hover: Option<Hit>,
    pub zones: Vec<(Rect, Hit)>,
    /// The page sliding in, 0 to 1.
    pub enter: Tween,
    pub glow: Tween,
    pub language: Tween,
    pub progress: Tween,
    fonts: Fonts,
    backdrop: Option<Vec<u32>>,
}

impl View {
    pub fn new(czech: bool, scale: f32, dir: PathBuf, uninstalling: bool) -> View {
        let update = dir.join("glasscap.exe").is_file();
        View {
            czech,
            scale,
            page: if uninstalling { Page::Confirm } else { Page::Welcome },
            uninstalling,
            updating: false,
            update,
            start_menu: true,
            desktop: false,
            launch: true,
            delete_settings: false,
            error: None,
            hover: None,
            zones: Vec::new(),
            enter: Tween::at(1.0),
            glow: Tween::at(0.0),
            language: Tween::at(if czech { 0.0 } else { 1.0 }),
            progress: Tween::at(0.0),
            fonts: make_fonts(scale),
            backdrop: None,
            dir,
        }
    }

    pub fn rescale(&mut self, scale: f32) {
        self.scale = scale;
        self.fonts = make_fonts(scale);
        self.backdrop = None;
    }

    pub fn tr(&self, cs: &'static str, en: &'static str) -> &'static str {
        if self.czech {
            cs
        } else {
            en
        }
    }

    pub fn go(&mut self, page: Page) {
        self.page = page;
        self.hover = None;
        self.zones.clear();
        self.enter.jump(0.0);
        self.enter.go(1.0, 0.34);
    }

    pub fn set_language(&mut self, czech: bool) {
        self.czech = czech;
        self.language.go(if czech { 0.0 } else { 1.0 }, 0.22);
        self.backdrop = None;
    }

    pub fn set_hover(&mut self, hit: Option<Hit>) -> bool {
        if hit == self.hover {
            return false;
        }
        self.hover = hit;
        self.glow.jump(0.0);
        self.glow.go(1.0, 0.16);
        true
    }

    pub fn toggle(&mut self, choice: Choice) {
        let value = match choice {
            Choice::StartMenu => &mut self.start_menu,
            Choice::Desktop => &mut self.desktop,
            Choice::Launch => &mut self.launch,
            Choice::DeleteSettings => &mut self.delete_settings,
        };
        *value = !*value;
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.zones.iter().rev().find(|(r, _)| r.contains(x, y)).map(|z| z.1)
    }

    /// What Enter does.
    pub fn primary(&self) -> Option<Hit> {
        match self.page {
            Page::Welcome => Some(Hit::Next),
            Page::Location => Some(Hit::Install),
            Page::Done | Page::Removed => Some(Hit::Finish),
            // Removing and retrying are never the default.
            Page::Confirm | Page::Working | Page::Failed => None,
        }
    }

    pub fn animating(&self) -> bool {
        self.enter.moving()
            || self.glow.moving()
            || self.language.moving()
            || self.progress.moving()
    }

    fn lit(&self, hit: Hit) -> f32 {
        if self.hover == Some(hit) {
            self.glow.value()
        } else {
            0.0
        }
    }

    /// A pill button. Primary: solid and dark with a lit edge.
    fn button(&mut self, canvas: &mut Canvas, at: Rect, label: &str, hit: Hit, primary: bool) {
        let (s, a) = (self.scale, self.enter.value());
        let lit = self.lit(hit);
        let radius = at.h / 2.0;
        if primary {
            canvas.shadow(at, radius, 14.0 * s, 6.0 * s, 0.45 * a);
            canvas.halo(at, radius, 11.0 * s, faded(ACCENT, (0.12 + 0.20 * lit) * a));
            canvas.fill(at, radius, rgba(26, 36, 62, 0.97 * a), rgba(10, 15, 30, 0.97 * a));
            canvas.fill(at, radius, white(0.07 * lit * a), white(0.02 * lit * a));
            canvas.rim(at, radius, 1.2 * s, 0.55 * a, 0.12 * a);
        } else {
            let (top, bottom) = ((0.07 + 0.07 * lit) * a, (0.03 + 0.04 * lit) * a);
            canvas.fill(at, radius, white(top), white(bottom));
            canvas.rim(at, radius, 1.0 * s, 0.30 * a, 0.06 * a);
        }
        canvas.text(at, label, self.fonts.strong, white(0.96 * a), 0);
        self.zones.push((at, hit));
    }

    fn checkbox(&mut self, canvas: &mut Canvas, y: f32, label: &str, choice: Choice, on: bool) {
        let (s, a) = (self.scale, self.enter.value());
        let r = scaled(s);
        let lit = self.lit(Hit::Check(choice));
        let boxed = r(X0, y, 22.0, 22.0);
        if on {
            canvas.fill(boxed, 7.0 * s, white(0.96 * a), rgba(208, 222, 250, 0.94 * a));
            let at = |px: f32, py: f32| (boxed.x + px * s, boxed.y + py * s);
            let (p, q, e) = (at(5.6, 11.4), at(9.4, 15.0), at(16.4, 7.4));
            canvas.stroke(p.0, p.1, q.0, q.1, 2.2 * s, faded(INK, a));
            canvas.stroke(q.0, q.1, e.0, e.1, 2.2 * s, faded(INK, a));
        } else {
            canvas.fill(boxed, 7.0 * s, white((0.06 + 0.06 * lit) * a), white(0.03 * a));
            canvas.rim(boxed, 7.0 * s, 1.0 * s, 0.40 * a, 0.14 * a);
        }
        let text = r(X0 + 34.0, y, CW - 34.0, 22.0);
        canvas.text(text, label, self.fonts.body, white((0.86 + 0.12 * lit) * a), -1);
        self.zones.push((r(X0, y - 4.0, CW, 30.0), Hit::Check(choice)));
    }

    /// Minimise, close and the language switch.
    fn header(&mut self, canvas: &mut Canvas) {
        let s = self.scale;
        let r = scaled(s);
        // Not offered while files are being written.
        if self.page != Page::Working {
            for (x, hit) in [(648.0, Hit::Minimize), (682.0, Hit::Close)] {
                let at = r(x, 18.0, 28.0, 28.0);
                let lit = self.lit(hit);
                canvas.fill(at, 14.0 * s, white(0.06), white(0.03));
                if lit > 0.0 {
                    let tint = if hit == Hit::Close {
                        rgba(232, 72, 86, 0.85 * lit)
                    } else {
                        white(0.12 * lit)
                    };
                    canvas.fill(at, 14.0 * s, tint, tint);
                }
                canvas.rim(at, 14.0 * s, 1.0 * s, 0.30, 0.06);
                let (cx, cy, d) = (at.x + at.w / 2.0, at.y + at.h / 2.0, 4.6 * s);
                let ink = white(0.75 + 0.25 * lit);
                if hit == Hit::Close {
                    canvas.stroke(cx - d, cy - d, cx + d, cy + d, 1.5 * s, ink);
                    canvas.stroke(cx - d, cy + d, cx + d, cy - d, 1.5 * s, ink);
                } else {
                    canvas.stroke(cx - d, cy, cx + d, cy, 1.5 * s, ink);
                }
                self.zones.push((at, hit));
            }
        }

        // Language switch with a sliding pill.
        let track = r(562.0, 20.0, 76.0, 24.0);
        canvas.fill(track, 12.0 * s, white(0.07), white(0.04));
        canvas.rim(track, 12.0 * s, 1.0 * s, 0.28, 0.06);
        let position = self.language.value();
        let pill = r(564.0 + 36.0 * position, 22.0, 36.0, 20.0);
        canvas.fill(pill, 10.0 * s, white(0.94), rgba(214, 224, 244, 0.92));
        for (i, label) in ["CZ", "EN"].into_iter().enumerate() {
            let cell = r(564.0 + 36.0 * i as f32, 22.0, 36.0, 20.0);
            let under = 1.0 - (position - i as f32).abs().min(1.0);
            let idle = white(0.60 + 0.30 * self.lit(Hit::Czech(i == 0)));
            canvas.text(cell, label, self.fonts.small, mix(idle, INK, under), 0);
            self.zones.push((cell, Hit::Czech(i == 0)));
        }
    }

    fn heading(&self) -> (&'static str, &'static str) {
        match self.page {
            Page::Welcome if self.update => (
                self.tr("Aktualizace glasscapu", "Update glasscap"),
                self.tr(
                    "Nová verze nahradí tu nainstalovanou.",
                    "The new version replaces the installed one.",
                ),
            ),
            Page::Welcome => (
                self.tr("Vítejte v glasscapu", "Welcome to glasscap"),
                self.tr(
                    "Malý omezovač FPS ve skleněném kabátu.",
                    "A tiny FPS limiter in a coat of glass.",
                ),
            ),
            Page::Location => (
                self.tr("Kam nainstalovat", "Where to install"),
                self.tr(
                    "Bez práv správce, jen pro váš účet.",
                    "No administrator rights, for your account only.",
                ),
            ),
            Page::Working if self.uninstalling => (
                self.tr("Odinstalovávám…", "Uninstalling…"),
                self.tr("Chvilku strpení.", "One moment."),
            ),
            Page::Working if self.updating => (
                self.tr("Aktualizuji…", "Updating…"),
                self.tr("glasscap se za chvilku znovu spustí.", "glasscap will start again shortly."),
            ),
            Page::Working => (
                self.tr("Instaluji…", "Installing…"),
                self.tr("Chvilku strpení.", "One moment."),
            ),
            Page::Done => (
                self.tr("Hotovo", "All done"),
                self.tr(
                    "glasscap je nainstalovaný a připravený.",
                    "glasscap is installed and ready.",
                ),
            ),
            Page::Failed => (
                self.tr("Něco se nepovedlo", "Something went wrong"),
                match self.error {
                    Some(Error::InUse) => {
                        self.tr("glasscap se právě používá.", "glasscap is still in use.")
                    }
                    _ if self.uninstalling => {
                        self.tr("Odinstalace se nezdařila.", "Uninstalling failed.")
                    }
                    _ => self.tr("Instalace se nezdařila.", "The installation failed."),
                },
            ),
            Page::Confirm => (
                self.tr("Odinstalovat glasscap", "Uninstall glasscap"),
                self.tr(
                    "Program se odstraní z tohoto počítače.",
                    "It will be removed from this computer.",
                ),
            ),
            Page::Removed => (
                self.tr("glasscap je pryč", "glasscap has been removed"),
                self.tr("Děkujeme, že jste ho používali.", "Thank you for using it."),
            ),
        }
    }
}

fn scaled(s: f32) -> impl Fn(f32, f32, f32, f32) -> Rect {
    move |x, y, w, h| Rect { x: x * s, y: y * s, w: w * s, h: h * s }
}

fn faded(c: Color, k: f32) -> Color {
    Color { a: c.a * k, ..c }
}

/// Everything that stays the same between pages.
fn background(view: &View, canvas: &mut Canvas) {
    let s = view.scale;
    let r = scaled(s);
    canvas.wallpaper();
    let behind = canvas.blurred((14.0 * s) as usize);
    canvas.lens(r(14.0, 14.0, 220.0, 432.0), 20.0 * s, 14.0 * s, &behind, s);

    unsafe {
        let size = (84.0 * s).round() as i32;
        let icon: HICON = LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            1 as *const u16,
            IMAGE_ICON,
            size,
            size,
            0,
        );
        if !icon.is_null() {
            canvas.icon(r(82.0, 62.0, 84.0, 84.0), icon);
            DestroyIcon(icon);
        }
    }
    let side = |y: f32, h: f32| r(14.0, y, 220.0, h);
    canvas.text(side(164.0, 38.0), "glasscap", view.fonts.title, white(0.97), 0);
    let version = format!("{} {VERSION}", view.tr("Verze", "Version"));
    canvas.text(side(202.0, 18.0), &version, view.fonts.small, white(0.58), 0);
    let tagline = view.tr("Rovnoměrný limit FPS", "Even frame pacing");
    canvas.text(side(222.0, 18.0), tagline, view.fonts.small, white(0.44), 0);
    let author = view.tr("Autor", "Author");
    canvas.text(side(342.0, 16.0), author, view.fonts.small, white(0.46), 0);
    canvas.text(side(360.0, 20.0), "samuelthomask", view.fonts.strong, white(0.90), 0);

    canvas.rim(r(0.0, 0.0, WIDTH, HEIGHT), RADIUS * s, 1.3 * s, 0.42, 0.07);
}

pub fn shadow(scale: f32, frame: &mut Canvas) {
    let m = MARGIN * scale;
    let shape = Rect { x: m, y: m, w: WIDTH * scale, h: HEIGHT * scale };
    frame.clear();
    frame.shadow(shape, RADIUS * scale, m * 0.75, 5.0 * scale, 0.50);
}

pub fn paint(view: &mut View, canvas: &mut Canvas) {
    let s = view.scale;
    let r = scaled(s);
    match &view.backdrop {
        Some(saved) if saved.len() == canvas.len() => canvas.restore(saved),
        _ => {
            background(view, canvas);
            view.backdrop = Some(canvas.save());
        }
    }
    view.zones.clear();
    view.header(canvas);

    let github = r(70.0, 394.0, 108.0, 30.0);
    let lit = view.lit(Hit::GitHub);
    canvas.fill(github, 15.0 * s, white(0.07 + 0.08 * lit), white(0.03 + 0.04 * lit));
    canvas.rim(github, 15.0 * s, 1.0 * s, 0.30, 0.06);
    canvas.text(github, "GitHub", view.fonts.strong, white(0.92), 0);
    view.zones.push((github, Hit::GitHub));

    // The page fades in while rising a little.
    let a = view.enter.value();
    let rise = (1.0 - a) * 14.0;
    let line = |y: f32, h: f32| r(X0, y + rise, CW, h);

    let (title, sub) = view.heading();
    canvas.text(line(76.0, 38.0), title, view.fonts.title, white(0.97 * a), -1);
    canvas.text(line(118.0, 22.0), sub, view.fonts.body, white(0.62 * a), -1);

    let path = view.dir.display().to_string();
    let left = r(X0, BY + rise, 112.0, 44.0);
    let right = r(X0 + CW - 160.0, BY + rise, 160.0, 44.0);

    match view.page {
        Page::Welcome => {
            let features = [
                view.tr(
                    "Rovnoměrné snímky ve hrách DirectX 10–12",
                    "Even frames in DirectX 10–12 games",
                ),
                view.tr(
                    "Schovaný u hodin nebere žádné CPU",
                    "No CPU while hidden next to the clock",
                ),
                view.tr(
                    "Open source, bez účtů a telemetrie",
                    "Open source, no accounts, no telemetry",
                ),
            ];
            for (i, feature) in features.into_iter().enumerate() {
                let y = 160.0 + 50.0 * i as f32 + rise;
                let row = r(X0, y, CW, 42.0);
                canvas.fill(row, 15.0 * s, white(0.065 * a), white(0.030 * a));
                canvas.rim(row, 15.0 * s, 1.0 * s, 0.26 * a, 0.05 * a);
                let dot = r(X0 + 18.0, y + 17.0, 8.0, 8.0);
                canvas.halo(dot, 4.0 * s, 6.0 * s, faded(ACCENT, 0.55 * a));
                canvas.fill(dot, 4.0 * s, faded(ACCENT, a), faded(ACCENT, a));
                let text = r(X0 + 40.0, y, CW - 52.0, 42.0);
                canvas.text(text, feature, view.fonts.body, white(0.90 * a), -1);
            }
            let warning = view.tr(
                "Nepoužívejte u her s anti-cheatem, hrozí ban.",
                "Do not use with anti-cheat games: you risk a ban.",
            );
            canvas.text(line(320.0, 20.0), warning, view.fonts.small, faded(WARN, 0.92 * a), -1);
            let next = view.tr("Pokračovat", "Continue");
            view.button(canvas, right, next, Hit::Next, true);
        }
        Page::Location => {
            let field = r(X0, 162.0 + rise, CW - 128.0, 44.0);
            canvas.fill(field, 14.0 * s, rgba(0, 0, 8, 0.34 * a), rgba(0, 0, 8, 0.26 * a));
            canvas.rim(field, 14.0 * s, 1.0 * s, 0.24 * a, 0.08 * a);
            let inside = r(X0 + 14.0, 162.0 + rise, CW - 152.0, 44.0);
            canvas.text(inside, &shorten(&path, 40), view.fonts.body, white(0.92 * a), -1);
            let browse = view.tr("Procházet…", "Browse…");
            let at = r(X0 + CW - 118.0, 162.0 + rise, 118.0, 44.0);
            view.button(canvas, at, browse, Hit::Browse, false);

            let megabytes = format!("{:.1}", install::required_bytes() as f32 / 1_048_576.0);
            let mut space = if view.czech {
                format!("Potřebné místo: asi {} MB", megabytes.replace('.', ","))
            } else {
                format!("Required space: about {megabytes} MB")
            };
            if view.update {
                space.push_str(view.tr("  ·  aktualizace na místě", "  ·  updating in place"));
            }
            canvas.text(line(216.0, 18.0), &space, view.fonts.small, white(0.50 * a), -1);

            let start = view.tr("Zástupce v nabídce Start", "Start menu shortcut");
            view.checkbox(canvas, 262.0 + rise, start, Choice::StartMenu, view.start_menu);
            let desk = view.tr("Zástupce na ploše", "Desktop shortcut");
            view.checkbox(canvas, 298.0 + rise, desk, Choice::Desktop, view.desktop);

            let back = view.tr("Zpět", "Back");
            view.button(canvas, left, back, Hit::Back, false);
            let go = if view.update {
                view.tr("Aktualizovat", "Update")
            } else {
                view.tr("Nainstalovat", "Install")
            };
            view.button(canvas, right, go, Hit::Install, true);
        }
        Page::Working => {
            let bar = r(X0, 190.0, CW, 8.0);
            canvas.fill(bar, 4.0 * s, white(0.09), white(0.07));
            let done = Rect { w: (bar.w * view.progress.value()).max(bar.h), ..bar };
            canvas.halo(done, 4.0 * s, 9.0 * s, faded(ACCENT, 0.40));
            canvas.fill(done, 4.0 * s, rgba(150, 208, 255, 1.0), ACCENT);
        }
        Page::Done => {
            let launch = view.tr("Spustit glasscap", "Start glasscap");
            view.checkbox(canvas, 170.0 + rise, launch, Choice::Launch, view.launch);
            let hint = view.tr(
                "Křížek ho schová k hodinám, tam nic nebere.",
                "The close button hides it next to the clock.",
            );
            canvas.text(line(214.0, 18.0), hint, view.fonts.small, white(0.50 * a), -1);
            let finish = view.tr("Dokončit", "Finish");
            view.button(canvas, right, finish, Hit::Finish, true);
        }
        Page::Failed => {
            let detail = match &view.error {
                Some(Error::InUse) => [
                    view.tr(
                        "Ukončete ho přes ikonu u hodin a zavřete hru,",
                        "Quit it from its icon next to the clock and close",
                    ),
                    view.tr(
                        "které limituje FPS. Potom to zkuste znovu.",
                        "any game it limits. Then try again.",
                    ),
                ]
                .map(str::to_owned),
                Some(Error::Failed(why)) => [why.clone(), shorten(&path, 52)],
                None => Default::default(),
            };
            for (i, text) in detail.iter().enumerate() {
                let colour = if i == 0 { faded(ERROR, a) } else { white(0.72 * a) };
                canvas.text(line(166.0 + 24.0 * i as f32, 20.0), text, view.fonts.body, colour, -1);
            }
            let close = view.tr("Zavřít", "Close");
            view.button(canvas, left, close, Hit::Close, false);
            let again = view.tr("Zkusit znovu", "Try again");
            let hit = if view.uninstalling { Hit::Uninstall } else { Hit::Install };
            view.button(canvas, right, again, hit, true);
        }
        Page::Confirm => {
            let folder = shorten(&path, 56);
            canvas.text(line(162.0, 20.0), &folder, view.fonts.small, white(0.50 * a), -1);
            let delete = view.tr("Smazat i nastavení", "Also delete my settings");
            view.checkbox(canvas, 204.0 + rise, delete, Choice::DeleteSettings, view.delete_settings);
            let cancel = view.tr("Zrušit", "Cancel");
            view.button(canvas, left, cancel, Hit::Close, false);
            let remove = view.tr("Odinstalovat", "Uninstall");
            view.button(canvas, right, remove, Hit::Uninstall, true);
        }
        Page::Removed => {
            let finish = view.tr("Dokončit", "Finish");
            view.button(canvas, right, finish, Hit::Finish, true);
        }
    }
}

/// Cuts the middle out of a long path: both ends say more than the middle.
fn shorten(path: &str, most: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= most {
        return path.to_owned();
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - (most - 4)..].iter().collect();
    format!("{head}…{tail}")
}

/// Renders every page to image files for a visual check:
/// `GLASSCAP_SNAPSHOT=dir cargo test -p glasscap-setup`.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot() {
        let Some(dir) = std::env::var_os("GLASSCAP_SNAPSHOT") else {
            return;
        };
        const SCALE: f32 = 1.5;
        let (w, h) = ((WIDTH * SCALE) as i32, (HEIGHT * SCALE) as i32);
        let margin = (MARGIN * SCALE) as i32;
        for (name, czech, page) in [
            ("setup-welcome", true, Page::Welcome),
            ("setup-location", true, Page::Location),
            ("setup-working", true, Page::Working),
            ("setup-done", true, Page::Done),
            ("setup-failed", true, Page::Failed),
            ("setup-confirm", true, Page::Confirm),
            ("setup-welcome-en", false, Page::Welcome),
            ("setup-location-en", false, Page::Location),
            ("setup-failed-en", false, Page::Failed),
        ] {
            let sample = PathBuf::from(r"C:\Users\you\AppData\Local\Programs\glasscap");
            let mut view = View::new(czech, SCALE, sample, page == Page::Confirm);
            view.page = page;
            view.error = Some(Error::InUse);
            view.progress.jump(0.62);
            let mut content = Canvas::new(w, h);
            paint(&mut view, &mut content);
            let mut frame = Canvas::new(w + margin * 2, h + margin * 2);
            shadow(SCALE, &mut frame);
            frame.place(&mut content, margin, margin, RADIUS * SCALE);
            let file = format!("{name}-{}x{}.rgba", frame.w, frame.h);
            std::fs::write(std::path::Path::new(&dir).join(file), frame.rgba_bytes()).unwrap();
        }
    }
}
