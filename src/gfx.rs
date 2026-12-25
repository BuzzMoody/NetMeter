//! Drawing: Direct2D (software rasteriser) into a 32-bit premultiplied DIB that is
//! pushed to a layered window with `UpdateLayeredWindow`, or blitted into a DWM
//! window that has a system backdrop.
//!
//! Software D2D keeps the process free of the GPU driver stack (a few MB instead of
//! tens of MB of working set). Our surfaces are tiny, so it costs well under a
//! millisecond per frame.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::*;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::theme::Color;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub struct Font {
    pub size: f32,
    pub weight: i32,
    /// Use the "Display" optical size of Segoe UI Variable (for big numbers).
    pub display: bool,
}

pub const fn font(size: f32, weight: i32) -> Font {
    Font { size, weight, display: false }
}
pub const fn display(size: f32, weight: i32) -> Font {
    Font { size, weight, display: true }
}
pub const REGULAR: i32 = 400;
pub const SEMIBOLD: i32 = 600;

type FmtKey = (u32, i32, bool, Align, bool);

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    typo: IDWriteTypography,
    round: ID2D1StrokeStyle,
    fmts: RefCell<HashMap<FmtKey, IDWriteTextFormat>>,
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            // Tabular figures: every digit has the same advance, so numbers never wobble.
            let typo = dw.CreateTypography()?;
            typo.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
            let round = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                },
                None,
            )?;
            Ok(Self { d2d, dw, typo, round, fmts: RefCell::new(HashMap::new()) })
        }
    }

    fn format(&self, f: Font, align: Align, trim: bool) -> IDWriteTextFormat {
        let key = ((f.size * 100.0) as u32, f.weight, f.display, align, trim);
        if let Some(tf) = self.fmts.borrow().get(&key) {
            return tf.clone();
        }
        let tf = unsafe {
            let fam = if f.display { w!("Segoe UI Variable Display") } else { w!("Segoe UI Variable Text") };
            let tf = self
                .dw
                .CreateTextFormat(fam, None, DWRITE_FONT_WEIGHT(f.weight), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, f.size, w!("en-us"))
                .expect("text format");
            let _ = tf.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = tf.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = tf.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            if trim {
                if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&tf) {
                    let t = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                    let _ = tf.SetTrimming(&t, &sign);
                }
            }
            tf
        };
        self.fmts.borrow_mut().insert(key, tf.clone());
        tf
    }

    pub fn layout(&self, s: &str, f: Font, w: f32, h: f32, align: Align, trim: bool) -> IDWriteTextLayout {
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let l = self.dw.CreateTextLayout(&wide, &self.format(f, align, trim), w, h).expect("text layout");
            let _ = l.SetTypography(&self.typo, DWRITE_TEXT_RANGE { startPosition: 0, length: wide.len() as u32 });
            l
        }
    }

    pub fn measure(&self, s: &str, f: Font) -> f32 {
        let l = self.layout(s, f, 4096.0, 64.0, Align::Left, false);
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetMetrics(&mut m);
        }
        m.widthIncludingTrailingWhitespace
    }

    /// Distance from the top of a layout box to the first baseline.
    pub fn baseline(l: &IDWriteTextLayout) -> f32 {
        let mut lm = [DWRITE_LINE_METRICS::default(); 1];
        let mut count = 0u32;
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetLineMetrics(Some(&mut lm), &mut count);
            let _ = l.GetMetrics(&mut m);
        }
        m.top + lm[0].baseline
    }
}

pub fn pt(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

/// Average perceived lightness (CIE L*, 0..1) of a screen rectangle in physical px.
/// The region is box-filtered down to 16×16 by GDI, so this costs about a millisecond
/// even on a 4K desktop. Used to see what the acrylic will be blurring.
pub fn screen_lightness(x: i32, y: i32, w: i32, h: i32) -> Option<f32> {
    const N: i32 = 16;
    unsafe {
        let screen = GetDC(HWND::default());
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(screen);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: N,
                biHeight: -N,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let out = match CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) => {
                let old = SelectObject(mem, bmp);
                SetStretchBltMode(mem, HALFTONE);
                let _ = SetBrushOrgEx(mem, 0, 0, None);
                let ok = StretchBlt(mem, 0, 0, N, N, screen, x, y, w, h, SRCCOPY).as_bool();
                let r = if ok && !bits.is_null() {
                    let px = std::slice::from_raw_parts(bits as *const u8, (N * N * 4) as usize);
                    let lin = |c: u8| {
                        let c = c as f32 / 255.0;
                        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
                    };
                    let y_sum: f32 = px.chunks_exact(4).map(|p| 0.0722 * lin(p[0]) + 0.7152 * lin(p[1]) + 0.2126 * lin(p[2])).sum();
                    let y = y_sum / (N * N) as f32;
                    // CIE L* from relative luminance — perceptual, unlike the raw average.
                    let l = if y > 0.008856 { 1.16 * y.cbrt() - 0.16 } else { y * 9.033 };
                    Some(l.clamp(0.0, 1.0))
                } else {
                    None
                };
                SelectObject(mem, old);
                let _ = DeleteObject(bmp);
                r
            }
            Err(_) => None,
        };
        let _ = DeleteDC(mem);
        ReleaseDC(HWND::default(), screen);
        out
    }
}

/// A layered-window backing store: memory DC + DIB section + D2D DC render target.
pub struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pub w: i32,
    pub h: i32,
    scale: f32,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
}

impl Surface {
    pub fn new(g: &Gfx, w: i32, h: i32, scale: f32) -> Result<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(dc, bmp);
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                // Draw in DIPs; D2D scales to physical pixels for us.
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = g.d2d.CreateDCRenderTarget(&props)?;
            // ClearType needs an opaque background; on transparent pixels use greyscale AA.
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&Color::rgba(0.0, 0.0, 0.0, 1.0).d2d(), None)?;
            Ok(Self { dc, bmp, old, w, h, scale, rt, brush })
        }
    }

    pub fn draw(&self, g: &Gfx, f: impl FnOnce(&Canvas)) {
        self.draw_rows(g, (0, self.h), f)
    }

    /// Redraws only the pixel rows `[top, bottom)`; the rest of the bitmap keeps what it
    /// has. `f` draws in the usual coordinates and may skip what `Canvas::sees` says is
    /// outside.
    pub fn draw_rows(&self, g: &Gfx, (top, bottom): (i32, i32), f: impl FnOnce(&Canvas)) {
        unsafe {
            let rc = RECT { left: 0, top, right: self.w, bottom };
            if self.rt.BindDC(self.dc, &rc).is_err() {
                return;
            }
            let y0 = top as f32 / self.scale;
            self.rt.BeginDraw();
            self.rt.SetTransform(&Matrix3x2::translation(0.0, -y0));
            self.rt.Clear(Some(&Color::rgba(0.0, 0.0, 0.0, 0.0).d2d()));
            f(&Canvas { rt: &self.rt, brush: &self.brush, g, y0, y1: bottom as f32 / self.scale });
            let _ = self.rt.EndDraw(None, None);
        }
    }

    #[cfg(test)]
    pub fn pixels(&self) -> Vec<u32> {
        unsafe {
            let _ = GdiFlush();
            let mut b = BITMAP::default();
            GetObjectW(self.bmp, std::mem::size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as *mut _));
            std::slice::from_raw_parts(b.bmBits as *const u32, (self.w * self.h) as usize).to_vec()
        }
    }

    /// Push the bitmap to a layered window. `pos` is in screen coordinates for
    /// top-level windows; `None` keeps the current position (used for the child meter).
    pub fn present(&self, hwnd: HWND, pos: Option<POINT>, alpha: u8) {
        unsafe {
            let size = SIZE { cx: self.w, cy: self.h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                pos.as_ref().map(|p| p as *const POINT),
                Some(&size),
                self.dc,
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    /// Copy rows of the bitmap into a normal (DWM-composited) window. GDI's SRCCOPY keeps the
    /// alpha byte, and a window whose frame is extended over its client area is
    /// composited with premultiplied alpha — so transparent pixels show the system
    /// backdrop (acrylic) behind them.
    pub fn blit(&self, hwnd: HWND, (top, bottom): (i32, i32)) {
        unsafe {
            let hdc = GetDC(hwnd);
            if hdc.is_invalid() {
                return;
            }
            self.copy_to(hdc, (top, bottom));
            ReleaseDC(hwnd, hdc);
        }
    }

    /// Keeps only the bitmap, which the caller must delete.
    pub fn into_bitmap(mut self) -> HBITMAP {
        unsafe {
            let _ = GdiFlush();
            SelectObject(self.dc, self.old);
        }
        std::mem::take(&mut self.bmp)
    }

    pub fn copy_to(&self, hdc: HDC, (top, bottom): (i32, i32)) {
        unsafe {
            let _ = BitBlt(hdc, 0, top, self.w, bottom - top, self.dc, 0, top, SRCCOPY);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Canvas<'a> {
    pub rt: &'a ID2D1DCRenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    pub g: &'a Gfx,
    /// The rows being drawn, in DIPs.
    y0: f32,
    y1: f32,
}

impl Canvas<'_> {
    /// Whether anything between `y` and `y + h` lands on the rows being drawn.
    pub fn sees(&self, y: f32, h: f32) -> bool {
        y < self.y1 && y + h > self.y0
    }

    fn b(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c.d2d()) };
        self.brush
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        unsafe { self.rt.FillRectangle(&rect(x, y, w, h), self.b(c)) }
    }

    pub fn fill_rr(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
        if c.a <= 0.001 {
            return;
        }
        let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.b(c)) }
    }

    pub fn stroke_rr(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, sw: f32) {
        if c.a <= 0.001 {
            return;
        }
        let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
        unsafe { self.rt.DrawRoundedRectangle(&rr, self.b(c), sw, None) }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color, sw: f32) {
        unsafe { self.rt.DrawLine(pt(x0, y0), pt(x1, y1), self.b(c), sw, &self.g.round) }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: Color) {
        let e = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r };
        unsafe { self.rt.FillEllipse(&e, self.b(c)) }
    }

    pub fn text(&self, s: &str, f: Font, x: f32, y: f32, w: f32, h: f32, align: Align, c: Color) {
        let l = self.g.layout(s, f, w, h, align, false);
        self.draw_layout(&l, x, y, c);
    }

    pub fn text_trim(&self, s: &str, f: Font, x: f32, y: f32, w: f32, h: f32, c: Color) {
        let l = self.g.layout(s, f, w, h, Align::Left, true);
        self.draw_layout(&l, x, y, c);
    }

    pub fn draw_layout(&self, l: &IDWriteTextLayout, x: f32, y: f32, c: Color) {
        unsafe { self.rt.DrawTextLayout(pt(x, y), l, self.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE) }
    }

    /// A Fluent-style stroked arrow centred on (cx, cy). `size` is its height.
    pub fn arrow(&self, cx: f32, cy: f32, size: f32, down: bool, c: Color, sw: f32) {
        let h = size / 2.0;
        let s = if down { 1.0 } else { -1.0 };
        let tip = cy + h * s;
        let wing = size * 0.38;
        if let Ok(geo) = self.path(|sink| unsafe {
            sink.BeginFigure(pt(cx, cy - h * s), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(pt(cx, tip));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.BeginFigure(pt(cx - wing, tip - wing * s), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(pt(cx, tip));
            sink.AddLine(pt(cx + wing, tip - wing * s));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }) {
            // One geometry → overlapping strokes are not double-blended at the tip.
            unsafe { self.rt.DrawGeometry(&geo, self.b(c), sw, &self.g.round) }
        }
    }

    pub fn path(&self, build: impl FnOnce(&ID2D1GeometrySink)) -> Result<ID2D1PathGeometry> {
        unsafe {
            let geo = self.g.d2d.CreatePathGeometry()?;
            let sink = geo.Open()?;
            build(&sink);
            sink.Close()?;
            Ok(geo)
        }
    }

    pub fn stroke_geo(&self, geo: &ID2D1PathGeometry, c: Color, sw: f32) {
        unsafe { self.rt.DrawGeometry(geo, self.b(c), sw, &self.g.round) }
    }

    pub fn fill_geo(&self, geo: &ID2D1PathGeometry, c: Color) {
        unsafe { self.rt.FillGeometry(geo, self.b(c), None) }
    }

    /// The GitHub mark, `size` wide and high.
    pub fn github(&self, x: f32, y: f32, size: f32, c: Color) {
        let at = |px: f32, py: f32| pt(x + px * size / 16.0, y + py * size / 16.0);
        if let Ok(geo) = self.path(|sink| unsafe {
            sink.BeginFigure(at(GITHUB_START.0, GITHUB_START.1), D2D1_FIGURE_BEGIN_FILLED);
            for [x1, y1, x2, y2, x3, y3] in GITHUB {
                sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: at(x1, y1), point2: at(x2, y2), point3: at(x3, y3) });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }) {
            self.fill_geo(&geo, c);
        }
    }

    /// Fill with a vertical gradient from `top_c` at y0 to `bot_c` at y1.
    pub fn fill_geo_vgrad(&self, geo: &ID2D1PathGeometry, y0: f32, y1: f32, top_c: Color, bot_c: Color) {
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: top_c.d2d() },
                D2D1_GRADIENT_STOP { position: 1.0, color: bot_c.d2d() },
            ];
            let Ok(coll) = self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(0.0, y0), endPoint: pt(0.0, y1) };
            if let Ok(br) = self.rt.CreateLinearGradientBrush(&props, None, &coll) {
                self.rt.FillGeometry(geo, &br, None);
            }
        }
    }

    pub fn clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { self.rt.PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_ALIASED) }
    }
    pub fn unclip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() }
    }
}

/// The GitHub mark in a 16 × 16 box: Bézier curves, each starting where the last one ended.
const GITHUB_START: (f32, f32) = (6.77, 11.33);
#[rustfmt::skip]
const GITHUB: [[f32; 6]; 28] = [
    [4.7, 11.08, 3.25, 9.59, 3.25, 7.67],
    [3.25, 6.89, 3.53, 6.05, 4.0, 5.48],
    [3.8, 4.97, 3.83, 3.87, 4.06, 3.42],
    [4.69, 3.34, 5.53, 3.67, 6.03, 4.12],
    [6.62, 3.94, 7.25, 3.84, 8.02, 3.84],
    [8.78, 3.84, 9.41, 3.94, 9.97, 4.11],
    [10.45, 3.67, 11.31, 3.34, 11.94, 3.42],
    [12.16, 3.84, 12.19, 4.94, 11.98, 5.47],
    [12.48, 6.06, 12.75, 6.86, 12.75, 7.67],
    [12.75, 9.59, 11.3, 11.05, 9.2, 11.31],
    [9.73, 11.66, 10.09, 12.41, 10.09, 13.27],
    [10.09, 13.27, 10.09, 14.89, 10.09, 14.89],
    [10.09, 15.36, 10.48, 15.62, 10.95, 15.44],
    [13.78, 14.36, 16.0, 11.53, 16.0, 8.03],
    [16.0, 3.61, 12.41, 0.0, 7.98, 0.0],
    [3.56, 0.0, 0.0, 3.61, 0.0, 8.03],
    [0.01, 11.35, 2.06, 14.31, 5.17, 15.45],
    [5.59, 15.61, 6.0, 15.33, 6.0, 14.91],
    [6.0, 14.91, 6.0, 13.66, 6.0, 13.66],
    [5.78, 13.75, 5.5, 13.81, 5.25, 13.81],
    [4.22, 13.81, 3.61, 13.25, 3.17, 12.2],
    [3.0, 11.78, 2.81, 11.53, 2.45, 11.48],
    [2.27, 11.47, 2.2, 11.39, 2.2, 11.3],
    [2.2, 11.11, 2.52, 10.97, 2.83, 10.97],
    [3.28, 10.97, 3.67, 11.25, 4.08, 11.83],
    [4.39, 12.28, 4.72, 12.48, 5.11, 12.48],
    [5.5, 12.48, 5.75, 12.34, 6.11, 11.98],
    [6.38, 11.72, 6.58, 11.48, 6.77, 11.33],
];
