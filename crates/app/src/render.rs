//! Tiny software renderer for the glass look: anti-aliased rounded rectangles
//! and text into a premultiplied BGRA bitmap that DWM composites over acrylic.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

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
    /// GDI cannot write alpha, so text is drawn white on black here and then
    /// used as a coverage mask.
    mask: Bitmap,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        unsafe { Canvas { w, h, target: Bitmap::new(w, h), mask: Bitmap::new(w, h) } }
    }

    pub fn dc(&self) -> HDC {
        self.target.dc
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.target.bits, (self.w * self.h) as usize) }
    }

    pub fn clear(&mut self, c: Color) {
        let value = blend(0, c, 1.0);
        self.pixels().fill(value);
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

    /// Outline, brighter at the top like light catching the edge of glass.
    pub fn rim(&mut self, r: Rect, radius: f32, width: f32, top: f32, bottom: f32) {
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
                let t = ((y - r.y) / r.h).clamp(0.0, 1.0);
                // Fade quickly from the top, with a faint reflection at the bottom.
                let a = bottom + (top - bottom) * (1.0 - t).powi(3) + bottom * t.powi(4);
                *p = blend(*p, white(a), outer - inner);
            }
        });
    }

    /// A pane of glass: translucent body plus rim.
    pub fn glass(&mut self, r: Rect, radius: f32, strength: f32, scale: f32) {
        self.fill(r, radius, white(0.11 * strength), white(0.045 * strength));
        self.rim(r, radius, scale.max(1.0), 0.42 * strength, 0.09 * strength);
    }

    /// Draws one line of text, vertically centred in `r`. `align`: -1 left, 0 centre, 1 right.
    pub fn text(&mut self, r: Rect, text: &str, font: HFONT, c: Color, align: i32) {
        let mut rect = RECT {
            left: (r.x as i32).clamp(0, self.w),
            top: (r.y as i32).clamp(0, self.h),
            right: ((r.x + r.w) as i32).clamp(0, self.w),
            bottom: ((r.y + r.h) as i32).clamp(0, self.h),
        };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let flags = DT_SINGLELINE
            | DT_VCENTER
            | DT_NOPREFIX
            | DT_END_ELLIPSIS
            | match align {
                -1 => DT_LEFT,
                0 => DT_CENTER,
                _ => DT_RIGHT,
            };
        let bounds = rect;
        unsafe {
            PatBlt(
                self.mask.dc,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                BLACKNESS,
            );
            let old = SelectObject(self.mask.dc, font);
            SetBkMode(self.mask.dc, TRANSPARENT as i32);
            SetTextColor(self.mask.dc, 0x00ff_ffff);
            DrawTextW(self.mask.dc, wide.as_ptr(), wide.len() as i32, &mut rect, flags);
            SelectObject(self.mask.dc, old);
            GdiFlush();
        }
        let (w, mask) = (self.w, self.mask.bits);
        let pixels = self.pixels();
        for y in bounds.top..bounds.bottom {
            for x in bounds.left..bounds.right {
                let i = (y * w + x) as usize;
                // Inside the bitmap: `bounds` is clamped to its size.
                let cover = unsafe { (*mask.add(i) >> 8) & 0xff } as f32 / 255.0;
                if cover > 0.0 {
                    pixels[i] = blend(pixels[i], c, cover);
                }
            }
        }
    }
}

pub fn font(pixel_height: f32, weight: u32, face: &str) -> HFONT {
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
}

/// Signed distance to the edge of a rounded rectangle (negative inside).
fn distance(r: Rect, radius: f32, x: f32, y: f32) -> f32 {
    let qx = (x - (r.x + r.w / 2.0)).abs() - (r.w / 2.0 - radius);
    let qy = (y - (r.y + r.h / 2.0)).abs() - (r.h / 2.0 - radius);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius
}

fn mix(a: Color, b: Color, t: f32) -> Color {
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
