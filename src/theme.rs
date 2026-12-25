//! System theme: light/dark (the *taskbar* setting, `SystemUsesLightTheme`)
//! and the user's accent colour. Palette values follow WinUI 3 / Fluent tokens.

use windows::core::w;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }
    pub const fn hex(rgb: u32) -> Self {
        Self {
            r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
            g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
            b: (rgb & 0xFF) as f32 / 255.0,
            a: 1.0,
        }
    }
    /// Multiply alpha.
    pub fn a(self, a: f32) -> Self {
        Self { a: self.a * a, ..self }
    }
    pub fn lerp(self, o: Color, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (o.r - self.r) * t,
            g: self.g + (o.g - self.g) * t,
            b: self.b + (o.b - self.b) * t,
            a: self.a + (o.a - self.a) * t,
        }
    }
    pub fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.r, g: self.g, b: self.b, a: self.a }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    pub dark: bool,
    /// Download series / arrow (system accent).
    pub dn: Color,
    /// Upload series / arrow (accent rotated round the colour wheel).
    pub up: Color,
    pub text: Color,
    pub text2: Color,
    pub text3: Color,
    pub panel: Color,
    pub border: Color,
    /// Hover / pressed fills on the taskbar, matching native taskbar buttons.
    pub tb_hover: Color,
    pub tb_press: Color,
    /// Subtle control fills inside the flyout.
    pub fill: Color,
    pub fill_hover: Color,
    pub pill: Color,
    pub pill_border: Color,
    pub grid: Color,
    pub shadow: f32,
    /// Settings › Personalisation › Colours › "Transparency effects".
    pub transparency: bool,
    /// Settings › Accessibility › Visual effects › "Animation effects".
    pub motion: bool,
}

const PERSONALIZE: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

pub fn load() -> Theme {
    let light = read_dword(PERSONALIZE, w!("SystemUsesLightTheme")).map(|v| v != 0).unwrap_or(false);
    let dark = !light;
    let transparency = read_dword(PERSONALIZE, w!("EnableTransparency")).map(|v| v != 0).unwrap_or(true);

    let motion = animations();

    // AccentPalette: 8 × RGBA — Light3, Light2, Light1, Base, Dark1, Dark2, Dark3, (unused).
    let palette = read_binary(w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"), w!("AccentPalette"));
    let pick = |i: usize, fallback: u32| -> Color {
        match &palette {
            Some(p) if p.len() >= 32 => Color::rgba(p[i * 4] as f32 / 255.0, p[i * 4 + 1] as f32 / 255.0, p[i * 4 + 2] as f32 / 255.0, 1.0),
            _ => Color::hex(fallback),
        }
    };
    // Same picks WinUI makes for AccentFillColorDefault.
    let dn = if dark { pick(1, 0x60CDFF) } else { pick(4, 0x005FB8) };
    let up = rotate_hue(dn, 140.0);

    if dark {
        Theme {
            dark,
            dn,
            up,
            text: Color::rgba(1.0, 1.0, 1.0, 1.0),
            text2: Color::rgba(1.0, 1.0, 1.0, 0.786),
            text3: Color::rgba(1.0, 1.0, 1.0, 0.544),
            panel: Color::hex(0x2C2C2C),
            border: Color::rgba(1.0, 1.0, 1.0, 0.09),
            tb_hover: Color::rgba(1.0, 1.0, 1.0, 0.075),
            tb_press: Color::rgba(1.0, 1.0, 1.0, 0.045),
            fill: Color::rgba(1.0, 1.0, 1.0, 0.055),
            fill_hover: Color::rgba(1.0, 1.0, 1.0, 0.08),
            pill: Color::rgba(1.0, 1.0, 1.0, 0.12),
            pill_border: Color::rgba(1.0, 1.0, 1.0, 0.05),
            grid: Color::rgba(1.0, 1.0, 1.0, 0.07),
            shadow: 0.30,
            transparency,
            motion,
        }
    } else {
        Theme {
            dark,
            dn,
            up,
            text: Color::rgba(0.0, 0.0, 0.0, 0.894),
            text2: Color::rgba(0.0, 0.0, 0.0, 0.62),
            text3: Color::rgba(0.0, 0.0, 0.0, 0.447),
            panel: Color::hex(0xF9F9F9),
            border: Color::rgba(0.0, 0.0, 0.0, 0.10),
            tb_hover: Color::rgba(1.0, 1.0, 1.0, 0.62),
            tb_press: Color::rgba(1.0, 1.0, 1.0, 0.36),
            fill: Color::rgba(0.0, 0.0, 0.0, 0.04),
            fill_hover: Color::rgba(0.0, 0.0, 0.0, 0.06),
            pill: Color::rgba(1.0, 1.0, 1.0, 1.0),
            pill_border: Color::rgba(0.0, 0.0, 0.0, 0.08),
            grid: Color::rgba(0.0, 0.0, 0.0, 0.07),
            shadow: 0.16,
            transparency,
            motion,
        }
    }
}

fn animations() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    on.as_bool()
}

fn read_dword(key: windows::core::PCWSTR, name: windows::core::PCWSTR) -> Option<u32> {
    let mut v: u32 = 0;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut size))
    };
    if r.is_ok() {
        Some(v)
    } else {
        None
    }
}

pub fn read_binary(key: windows::core::PCWSTR, name: windows::core::PCWSTR) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 64];
    let mut size = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size))
    };
    if r.is_ok() {
        buf.truncate(size as usize);
        Some(buf)
    } else {
        None
    }
}

fn rotate_hue(c: Color, deg: f32) -> Color {
    let (h, s, l) = rgb_to_hsl(c.r, c.g, c.b);
    let (r, g, b) = hsl_to_rgb((h + deg / 360.0).rem_euclid(1.0), s.max(0.45), l);
    Color::rgba(r, g, b, c.a)
}

fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < 1e-6 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } / 6.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    if s == 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        if t < 0.0 {
            t += 1.0
        }
        if t > 1.0 {
            t -= 1.0
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0))
}
