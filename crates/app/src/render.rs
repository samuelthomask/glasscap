//! Tiny software renderer for the glass look: anti-aliased rounded rectangles
//! and text into a premultiplied BGRA bitmap that DWM composites over acrylic.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL, HICON};

#[derive(Clone, Copy)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color { r, g, b, a }
}

pub const fn white(a: f32) -> Color {
    rgba(255, 255, 255, a)
}

/// Rectangle in pixels.
#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

struct Bitmap {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
}

impl Bitmap {
    unsafe fn new(w: i32, h: i32) -> Bitmap {
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h; // top-down
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let dc = CreateCompatibleDC(null_mut());
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        assert!(!bitmap.is_null());
        let old = SelectObject(dc, bitmap);
        Bitmap { dc, bitmap, old, bits: bits.cast() }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    target: Bitmap,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        unsafe { Canvas { w, h, target: Bitmap::new(w, h) } }
    }

    pub fn dc(&self) -> HDC {
        self.target.dc
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.target.bits, (self.w * self.h) as usize) }
    }

    /// Visits the pixels of `area`, clipped to the canvas.
    fn each(&mut self, area: Rect, mut f: impl FnMut(f32, f32, &mut u32)) {
        let (w, h) = (self.w, self.h);
        let x0 = (area.x.floor() as i32).clamp(0, w);
        let y0 = (area.y.floor() as i32).clamp(0, h);
        let x1 = ((area.x + area.w).ceil() as i32).clamp(0, w);
        let y1 = ((area.y + area.h).ceil() as i32).clamp(0, h);
        let pixels = self.pixels();
        for y in y0..y1 {
            for x in x0..x1 {
                f(x as f32 + 0.5, y as f32 + 0.5, &mut pixels[(y * w + x) as usize]);
            }
        }
    }

    pub fn len(&self) -> usize {
        (self.w * self.h) as usize
    }

    pub fn save(&mut self) -> Vec<u32> {
        self.pixels().to_vec()
    }

    /// Copies back what `save` returned for a canvas of the same size.
    pub fn restore(&mut self, saved: &[u32]) {
        self.pixels().copy_from_slice(saved);
    }

    /// Light or dark falling off outside a rounded rectangle, shifted down by `drop`.
    fn falloff(&mut self, r: Rect, radius: f32, spread: f32, drop: f32, c: Color) {
        let cast = Rect { y: r.y + drop, ..r };
        let area = Rect {
            x: cast.x - spread,
            y: cast.y - spread,
            w: cast.w + spread * 2.0,
            h: cast.h + spread * 2.0,
        };
        let across = r.x + radius..r.x + r.w - radius;
        let down = r.y + 1.0..r.y + r.h - 1.0;
        self.each(area, |x, y, p| {
            // Well inside the shape there is nothing to do; skip the maths.
            if across.contains(&x) && down.contains(&y) {
                return;
            }
            // Nothing under the shape itself: it is translucent glass.
            let outside = (distance(r, radius, x, y) + 0.5).clamp(0.0, 1.0);
            if outside > 0.0 {
                let d = distance(cast, radius, x, y).max(0.0) / spread;
                if d < 1.0 {
                    *p = blend(*p, c, outside * (1.0 - d) * (1.0 - d));
                }
            }
        });
    }

    pub fn shadow(&mut self, r: Rect, radius: f32, spread: f32, drop: f32, alpha: f32) {
        self.falloff(r, radius, spread, drop, rgba(0, 0, 8, alpha));
    }

    /// Coloured glow around a shape.
    pub fn halo(&mut self, r: Rect, radius: f32, spread: f32, c: Color) {
        self.falloff(r, radius, spread, 0.0, c);
    }

    /// Anti-aliased line segment with round ends.
    pub fn stroke(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Color) {
        let half = width / 2.0;
        let area = Rect {
            x: x0.min(x1) - half - 1.0,
            y: y0.min(y1) - half - 1.0,
            w: (x1 - x0).abs() + width + 2.0,
            h: (y1 - y0).abs() + width + 2.0,
        };
        let (dx, dy) = (x1 - x0, y1 - y0);
        let length2 = (dx * dx + dy * dy).max(1e-6);
        self.each(area, |x, y, p| {
            let t = (((x - x0) * dx + (y - y0) * dy) / length2).clamp(0.0, 1.0);
            let d = ((x - x0 - t * dx).powi(2) + (y - y0 - t * dy).powi(2)).sqrt();
            let cover = (half + 0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                *p = blend(*p, c, cover);
            }
        });
    }

    /// Area chart of `values` spread over the width of `r`. When there are more
    /// values than pixels, each column shows their full range, so spikes stay visible.
    pub fn graph(&mut self, r: Rect, values: &[f32], y_of: impl Fn(f32) -> f32, width: f32, c: Color) {
        let columns = r.w as usize;
        if values.len() < 2 || columns < 2 {
            return;
        }
        let last = (values.len() - 1) as f32;
        let at = |column: usize| column as f32 / (columns - 1) as f32 * last;
        let sample = |i: f32| {
            let low = i as usize;
            let high = (low + 1).min(values.len() - 1);
            values[low] + (values[high] - values[low]) * (i - low as f32)
        };
        let mut previous = y_of(values[0]);
        for column in 0..columns {
            let (from, to) = (at(column), at((column + 1).min(columns - 1)));
            let y = y_of(sample(from));
            let (mut top, mut bottom) = (previous.min(y), previous.max(y));
            for &v in &values[from.ceil() as usize..=(to as usize).min(values.len() - 1)] {
                top = top.min(y_of(v));
                bottom = bottom.max(y_of(v));
            }
            previous = y;
            let x = r.x + column as f32;
            let half = width / 2.0;
            let floor = r.y + r.h;
            let area = Rect { x, y: top - half - 1.0, w: 1.0, h: floor - top + width + 2.0 };
            self.each(area, |_, py, p| {
                if py > y && py < floor {
                    let fade = 1.0 - (py - y) / (floor - y);
                    *p = blend(*p, c, 0.26 * fade);
                }
                let cover = (py - (top - half) + 0.5)
                    .min(bottom + half - py + 0.5)
                    .clamp(0.0, 1.0);
                if cover > 0.0 {
                    *p = blend(*p, c, cover);
                }
            });
        }
    }

    pub fn clear(&mut self) {
        self.pixels().fill(0);
    }

    /// Soft round light, used for the coloured depth behind the glass.
    pub fn glow(&mut self, cx: f32, cy: f32, radius: f32, c: Color) {
        let area = Rect { x: cx - radius, y: cy - radius, w: radius * 2.0, h: radius * 2.0 };
        self.each(area, |x, y, p| {
            let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / radius;
            if d < 1.0 {
                let k = 1.0 - d;
                *p = blend(*p, c, k * k);
            }
        });
    }

    /// Rounded rectangle with a vertical gradient.
    pub fn fill(&mut self, r: Rect, radius: f32, top: Color, bottom: Color) {
        // The colour only changes between rows, and pixels away from the left
        // and right edges need no distance calculation.
        let (mut row, mut colour) = (f32::NAN, top);
        let inner = r.x + radius..r.x + r.w - radius;
        self.each(r, |x, y, p| {
            if y != row {
                row = y;
                colour = mix(top, bottom, (y - r.y) / r.h);
            }
            let cover = if inner.contains(&x) && y >= r.y + 0.5 && y <= r.y + r.h - 0.5 {
                1.0
            } else {
                (0.5 - distance(r, radius, x, y)).clamp(0.0, 1.0)
            };
            if cover > 0.0 {
                *p = blend(*p, colour, cover);
            }
        });
    }

    /// Edge of a glass shape: light catches it where it faces the top left, and
    /// leaves it again at the bottom right.
    pub fn rim(&mut self, r: Rect, radius: f32, width: f32, key: f32, base: f32) {
        let edge = radius.max(width) + 1.0;
        let (across, down) = (r.x + edge..r.x + r.w - edge, r.y + edge..r.y + r.h - edge);
        self.each(r, |x, y, p| {
            if across.contains(&x) && down.contains(&y) {
                return;
            }
            let d = distance(r, radius, x, y);
            let outer = (0.5 - d).clamp(0.0, 1.0);
            let inner = (0.5 - (d + width)).clamp(0.0, 1.0);
            if outer > inner {
                let (nx, ny) = normal(r, radius, x, y);
                *p = blend(*p, white(base + key * light(nx, ny)), outer - inner);
            }
        });
    }

    /// Dark scene with a few folds of deep colour for the glass to bend.
    pub fn wallpaper(&mut self) {
        let (w, h) = (self.w as f32, self.h as f32);
        // Centre line (height, slope, wave, frequency, phase), half width, colour, strength.
        const RIBBONS: [(f32, f32, f32, f32, f32, f32, [u8; 3], f32); 4] = [
            (0.04, 0.24, 0.060, 4.2, 0.4, 0.170, [22, 52, 128], 0.75),
            (0.33, -0.24, 0.075, 3.4, 2.3, 0.095, [36, 70, 190], 0.62),
            (0.62, 0.22, 0.060, 4.6, 4.1, 0.140, [58, 34, 128], 0.62),
            (0.95, -0.20, 0.050, 4.4, 3.1, 0.130, [16, 92, 126], 0.55),
        ];
        let pixels = self.pixels();
        for (i, p) in pixels.iter_mut().enumerate() {
            let u = (i % w as usize) as f32 / w;
            let v = (i / w as usize) as f32 / h;
            let mut c = [9.0 - 2.0 * v, 11.0 - 2.0 * v, 18.0 - 3.0 * v];
            for (y, slope, wave, freq, phase, half, colour, strength) in RIBBONS {
                let centre = y + slope * (u - 0.5) + wave * (u * freq + phase).sin();
                let t = (v - centre) / half;
                if t.abs() < 1.25 {
                    // Crisp upper edge, long soft tail: reads as a fold of silk.
                    let body = if t < 0.0 {
                        ((t + 1.0) / 0.16).clamp(0.0, 1.0) * (1.0 + t * 0.35)
                    } else {
                        (1.0 - t / 1.25).powi(2)
                    };
                    let crest = (1.0 - ((t + 0.92) / 0.035).abs()).max(0.0);
                    for k in 0..3 {
                        c[k] += (colour[k] as f32 - c[k]) * body * strength;
                        c[k] += (140.0 - c[k]) * crest * 0.20;
                    }
                }
            }
            // Dither away banding in the dark gradients.
            let noise = ((i as u32).wrapping_mul(2_654_435_761) >> 24) as f32 / 255.0 - 0.5;
            let channel = |v: f32| (v + noise).clamp(0.0, 255.0).round() as u32;
            *p = 0xff00_0000 | channel(c[0]) << 16 | channel(c[1]) << 8 | channel(c[2]);
        }
    }

    /// Draws an icon, alpha blended.
    pub fn icon(&mut self, r: Rect, icon: HICON) {
        unsafe {
            GdiFlush();
            DrawIconEx(
                self.target.dc,
                r.x as i32,
                r.y as i32,
                icon,
                r.w as i32,
                r.h as i32,
                0,
                null_mut(),
                DI_NORMAL,
            );
            GdiFlush();
        }
    }

    /// Copies `content` into this canvas at (`dx`, `dy`) through a rounded
    /// mask, over whatever is there (the window shadow).
    pub fn place(&mut self, content: &mut Canvas, dx: i32, dy: i32, radius: f32) {
        let (w, h) = (content.w, content.h);
        let outer = self.w;
        let shape = Rect { x: 0.0, y: 0.0, w: w as f32, h: h as f32 };
        let corner = radius.ceil() as i32 + 1;
        let source = content.pixels();
        let target = self.pixels();
        for y in 0..h {
            let from = (y * w) as usize;
            let to = ((y + dy) * outer + dx) as usize;
            let round = y < corner || y >= h - corner;
            // Rows and columns away from the corners are plain copies.
            let (left, right) = if round { (corner, w - corner) } else { (1, w - 1) };
            target[to + left as usize..to + right as usize]
                .copy_from_slice(&source[from + left as usize..from + right as usize]);
            for x in (0..left).chain(right..w) {
                let d = distance(shape, radius, x as f32 + 0.5, y as f32 + 0.5);
                let cover = (0.5 - d).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let i = to + x as usize;
                    target[i] = lerp_pixel(target[i], source[from + x as usize], cover);
                }
            }
        }
    }

    /// Straight (not premultiplied) RGBA bytes, for writing image files.
    #[cfg(test)]
    pub fn rgba_bytes(&mut self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len() * 4);
        for &p in self.pixels().iter() {
            let a = p >> 24;
            for shift in [16, 8, 0] {
                let v = (p >> shift) & 0xff;
                out.push(if a == 0 { 0 } else { (v * 255 / a).min(255) as u8 });
            }
            out.push(a as u8);
        }
        out
    }

    /// A blurred copy of the canvas (three box passes, close to a Gaussian).
    pub fn blurred(&mut self, radius: usize) -> Vec<u32> {
        let (w, h) = (self.w as usize, self.h as usize);
        let mut a = self.save();
        let mut b = a.clone();
        for _ in 0..3 {
            for y in 0..h {
                box_pass(&a, &mut b, y * w, 1, w, radius);
            }
            for x in 0..w {
                box_pass(&b, &mut a, x, w, h, radius);
            }
        }
        a
    }

    /// A thick pane of clear glass over `behind`: it shows what is behind it,
    /// bends it near the edge with a little colour fringing, and catches light
    /// on the rim. `bevel` is the width of the curved border.
    pub fn lens(&mut self, r: Rect, radius: f32, bevel: f32, behind: &[u32], scale: f32) {
        self.shadow(r, radius, 16.0 * scale, 7.0 * scale, 0.38);
        let (w, h) = (self.w, self.h);
        let sample = |x: f32, y: f32| {
            let x = (x as i32).clamp(0, w - 1);
            let y = (y as i32).clamp(0, h - 1);
            behind[(y * w + x) as usize]
        };
        self.each(r, |x, y, p| {
            let d = distance(r, radius, x, y);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            if cover <= 0.0 {
                return;
            }
            // 0 in the flat middle, 1 at the very edge.
            let curve = (1.0 + d / bevel).clamp(0.0, 1.0);
            let mut glass = sample(x, y);
            let (mut nx, mut ny) = (0.0, 0.0);
            if curve > 0.0 {
                (nx, ny) = normal(r, radius, x, y);
                let bend = curve * curve * bevel * 1.5;
                let take = |factor: f32, shift: u32| {
                    sample(x - nx * bend * factor, y - ny * bend * factor) & (0xff << shift)
                };
                glass = (sample(x - nx * bend, y - ny * bend) & 0xff00_0000)
                    | take(1.18, 16)
                    | take(1.0, 8)
                    | take(0.82, 0);
            }
            // Slight milkiness, brighter toward the top.
            let milk = 0.012 + 0.032 * (1.0 - (y - r.y) / r.h).powi(2);
            glass = blend(glass, white(milk + 0.065 * curve.powi(4)), 1.0);
            if curve > 0.55 {
                // Iridescence: cool toward one diagonal, violet toward the other.
                let side = nx * 0.7 - ny * 0.7;
                let tint = if side > 0.0 {
                    rgba(60, 200, 255, 0.17)
                } else {
                    rgba(150, 90, 255, 0.17)
                };
                glass = blend(glass, tint, side.abs() * ((curve - 0.55) / 0.45).powi(2));
            }
            let rim = (1.0 + (d + 0.25) / (1.4 * scale)).clamp(0.0, 1.0);
            if rim > 0.0 {
                glass = blend(glass, white(0.075 + 0.46 * light(nx, ny)), rim);
            }
            *p = lerp_pixel(*p, glass, cover);
        });
    }

    /// Draws one line of text, vertically centred in `r`. `align`: -1 left, 0 centre, 1 right.
    pub fn text(&mut self, r: Rect, text: &str, font: HFONT, c: Color, align: i32) {
        let (left, top) = (r.x.round() as i32, r.y.round() as i32);
        let (tw, th) = (r.w.round() as i32, r.h.round() as i32);
        if tw <= 0 || th <= 0 || text.is_empty() {
            return;
        }
        let cover = coverage(text, font, tw, th, align);
        let (w, h) = (self.w, self.h);
        let pixels = self.pixels();
        for y in top.max(0)..(top + th).min(h) {
            for x in left.max(0)..(left + tw).min(w) {
                let a = cover[((y - top) * tw + x - left) as usize];
                if a > 0 {
                    let i = (y * w + x) as usize;
                    pixels[i] = blend(pixels[i], c, a as f32 / 255.0);
                }
            }
        }
    }
}

// GDI fits small text to the pixel grid, which looks thin and jagged. Instead,
// text is drawn at several times the size and averaged down.
const SUPER: i32 = 4;

#[derive(Default)]
struct TextCache {
    /// The enlarged twin of each font.
    fonts: HashMap<usize, HFONT>,
    /// Coverage of a line of text: (text, font, width, height, align).
    lines: HashMap<(String, usize, i32, i32, i32), Rc<Vec<u8>>>,
}

thread_local! {
    static TEXT: RefCell<TextCache> = RefCell::default();
}

/// Frees the cached text. Call when fonts are deleted (handles get reused) and
/// when the window goes idle.
pub fn forget_text() {
    let _ = TEXT.try_with(|cache| {
        let mut cache = cache.borrow_mut();
        for (_, font) in cache.fonts.drain() {
            unsafe { DeleteObject(font) };
        }
        cache.lines = HashMap::new();
    });
}

fn coverage(text: &str, font: HFONT, w: i32, h: i32, align: i32) -> Rc<Vec<u8>> {
    TEXT.with(|cache| {
        let cache = &mut *cache.borrow_mut();
        let key = (text.to_owned(), font as usize, w, h, align);
        if let Some(line) = cache.lines.get(&key) {
            return line.clone();
        }
        let big = *cache.fonts.entry(font as usize).or_insert_with(|| unsafe {
            let mut spec: LOGFONTW = std::mem::zeroed();
            GetObjectW(font, size_of::<LOGFONTW>() as i32, (&raw mut spec).cast());
            spec.lfHeight *= SUPER;
            CreateFontIndirectW(&spec)
        });
        // The live readout makes new strings all the time.
        if cache.lines.len() >= 160 {
            cache.lines.clear();
        }
        let line = Rc::new(unsafe { rasterise(text, big, w, h, align) });
        cache.lines.insert(key, line.clone());
        line
    })
}

unsafe fn rasterise(text: &str, big: HFONT, w: i32, h: i32, align: i32) -> Vec<u8> {
    let (bw, bh) = (w * SUPER, h * SUPER);
    let scratch = Bitmap::new(bw, bh); // starts black
    let wide: Vec<u16> = text.encode_utf16().collect();
    let old = SelectObject(scratch.dc, big);
    SetBkMode(scratch.dc, TRANSPARENT as i32);
    SetTextColor(scratch.dc, 0x00ff_ffff);

    // Centre the line, then move it so the baseline lands on a pixel boundary:
    // that keeps the bottoms of letters sharp.
    let mut metrics: TEXTMETRICW = std::mem::zeroed();
    GetTextMetricsW(scratch.dc, &mut metrics);
    let mut size = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(scratch.dc, wide.as_ptr(), wide.len() as i32, &mut size);
    let baseline = (bh - metrics.tmHeight) / 2 + metrics.tmAscent;
    let snapped = (baseline + SUPER / 2).div_euclid(SUPER) * SUPER;
    let top = snapped - metrics.tmAscent;
    let mut rect = RECT { left: 0, top, right: bw, bottom: top + metrics.tmHeight };
    let align = match align {
        _ if size.cx > bw => DT_LEFT,
        -1 => DT_LEFT,
        0 => DT_CENTER,
        _ => DT_RIGHT,
    };
    DrawTextW(
        scratch.dc,
        wide.as_ptr(),
        wide.len() as i32,
        &mut rect,
        DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS | align,
    );
    SelectObject(scratch.dc, old);
    GdiFlush();

    let bits = std::slice::from_raw_parts(scratch.bits, (bw * bh) as usize);
    let mut sums = vec![0u32; (w * h) as usize];
    for (y, row) in bits.chunks_exact(bw as usize).enumerate() {
        let out = &mut sums[y / SUPER as usize * w as usize..][..w as usize];
        for (sum, block) in out.iter_mut().zip(row.chunks_exact(SUPER as usize)) {
            *sum += block.iter().map(|p| (p >> 8) & 0xff).sum::<u32>();
        }
    }
    let samples = (SUPER * SUPER) as u32;
    sums.iter().map(|s| ((s + samples / 2) / samples) as u8).collect()
}

/// A font of the given face. Windows 10 has no "Segoe UI Variable"; there the
/// weight picks the matching "Segoe UI".
pub fn font(pixel_height: f32, weight: u32, face: &str) -> HFONT {
    let create = |face: &str| {
        let face: Vec<u16> = face.encode_utf16().chain([0]).collect();
        unsafe {
            CreateFontW(
                -(pixel_height.round() as i32),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        }
    };
    let made = create(face);
    let mut got = [0u16; 32];
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let old = SelectObject(dc, made);
        GetTextFaceW(dc, got.len() as i32, got.as_mut_ptr());
        SelectObject(dc, old);
        DeleteDC(dc);
    }
    let got = String::from_utf16_lossy(&got);
    if got.trim_end_matches('\0').eq_ignore_ascii_case(face) {
        return made;
    }
    unsafe { DeleteObject(made) };
    create("Segoe UI")
}

/// Signed distance to the edge of a rounded rectangle (negative inside).
fn distance(r: Rect, radius: f32, x: f32, y: f32) -> f32 {
    let qx = (x - (r.x + r.w / 2.0)).abs() - (r.w / 2.0 - radius);
    let qy = (y - (r.y + r.h / 2.0)).abs() - (r.h / 2.0 - radius);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    Color { r: l(a.r, b.r), g: l(a.g, b.g), b: l(a.b, b.b), a: a.a + (b.a - a.a) * t }
}

/// Source-over onto a premultiplied BGRA pixel.
fn blend(dst: u32, c: Color, coverage: f32) -> u32 {
    let a = (c.a * coverage).clamp(0.0, 1.0);
    let keep = 1.0 - a;
    let channel = |shift: u32, src: f32| {
        let d = ((dst >> shift) & 0xff) as f32;
        ((src * a + d * keep + 0.5) as u32).min(255) << shift
    };
    channel(24, 255.0) | channel(16, c.r as f32) | channel(8, c.g as f32) | channel(0, c.b as f32)
}

/// Unit vector pointing out of the rounded rectangle at (x, y).
fn normal(r: Rect, radius: f32, x: f32, y: f32) -> (f32, f32) {
    let dx = distance(r, radius, x + 1.0, y) - distance(r, radius, x - 1.0, y);
    let dy = distance(r, radius, x, y + 1.0) - distance(r, radius, x, y - 1.0);
    let length = (dx * dx + dy * dy).sqrt().max(1e-6);
    (dx / length, dy / length)
}

/// How strongly an edge facing (nx, ny) catches the light.
fn light(nx: f32, ny: f32) -> f32 {
    let facing = -(nx * 0.6 + ny * 0.8);
    if facing > 0.0 {
        facing.powi(3)
    } else {
        0.65 * (-facing).powi(3)
    }
}

fn lerp_pixel(a: u32, b: u32, t: f32) -> u32 {
    if t >= 1.0 {
        return b;
    }
    let channel = |shift: u32| {
        let (a, b) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        ((a + (b - a) * t + 0.5) as u32) << shift
    };
    channel(24) | channel(16) | channel(8) | channel(0)
}

/// Sliding window average along one row or column of `len` pixels.
fn box_pass(src: &[u32], dst: &mut [u32], start: usize, step: usize, len: usize, radius: usize) {
    let at = |i: isize| src[start + i.clamp(0, len as isize - 1) as usize * step];
    let window = (radius * 2 + 1) as u32;
    let mut sum = [0u32; 4];
    for i in -(radius as isize)..=radius as isize {
        let p = at(i);
        for (k, total) in sum.iter_mut().enumerate() {
            *total += (p >> (k * 8)) & 0xff;
        }
    }
    for i in 0..len {
        dst[start + i * step] = (0..4).fold(0, |out, k| out | (sum[k] / window) << (k * 8));
        let (add, sub) = (at((i + radius + 1) as isize), at(i as isize - radius as isize));
        for (k, total) in sum.iter_mut().enumerate() {
            *total = *total + ((add >> (k * 8)) & 0xff) - ((sub >> (k * 8)) & 0xff);
        }
    }
}
