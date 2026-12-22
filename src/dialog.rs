//! A small question box in the panel's colours. Windows' own message boxes stay white
//! in dark mode. The buttons are native ones that we only paint, so the keyboard and
//! screen readers work.

use std::cell::Cell;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{font, Align, Gfx, Surface, REGULAR, SEMIBOLD};
use crate::menu::set_menu_theme;
use crate::theme::{self, Color, Theme};

const CLASS: PCWSTR = w!("NetMeter.Dialog");
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WS_EX_DLGMODALFRAME;
/// Buttons are numbered from here.
const ID0: usize = 100;

// Sizes in DIPs.
const WIDTH: f32 = 400.0;
const PAD: f32 = 24.0;
const GAP: f32 = 8.0;
const BUTTON_H: f32 = 32.0;
/// Room around a button for its keyboard focus ring.
const RING: f32 = 3.0;

#[derive(Clone, Copy)]
pub enum Tone {
    Accent,
    Danger,
    Plain,
}

struct Dialog {
    heading: HWND,
    text: HWND,
    buttons: Vec<(HWND, HSTRING, Tone)>,
    th: Theme,
    /// Paints the buttons; without it they keep their native look.
    g: Option<Gfx>,
    back: COLORREF,
    fore: COLORREF,
    brush: HBRUSH,
    fonts: Cell<[HFONT; 2]>,
    /// The keyboard has been used, so show which button has the focus.
    keys: Cell<bool>,
    answer: Cell<Option<usize>>,
}

/// Shows the question and waits. Returns the button chosen (the first is the default),
/// or `None` if the box was closed.
pub fn ask(title: PCWSTR, heading: &str, text: &str, buttons: &[(PCWSTR, Tone)]) -> Option<usize> {
    let th = theme::load();
    set_menu_theme(th.dark);
    unsafe {
        let (heading, text) = (HSTRING::from(heading), HSTRING::from(text));
        let hinst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(hinst, PCWSTR(1 as *const u16)).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(EX_STYLE, CLASS, title, STYLE, 0, 0, 0, 0, None, None, hinst, None).ok()?;

        let child = |class: PCWSTR, label: PCWSTR, style: u32, id: usize| {
            let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style);
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, label, style, 0, 0, 0, 0, hwnd, HMENU(id as *mut _), hinst, None).unwrap_or_default();
            let _ = SetWindowTheme(h, if th.dark { w!("DarkMode_Explorer") } else { w!("Explorer") }, None);
            h
        };
        let d = Dialog {
            heading: child(w!("STATIC"), PCWSTR(heading.as_ptr()), 0, 0),
            text: child(w!("STATIC"), PCWSTR(text.as_ptr()), 0, 0),
            buttons: (buttons.iter().enumerate())
                .map(|(i, &(label, tone))| {
                    let kind = if i == 0 { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON };
                    (child(w!("BUTTON"), label, kind as u32 | WS_TABSTOP.0, ID0 + i), HSTRING::from_wide(label.as_wide()).unwrap_or_default(), tone)
                })
                .collect(),
            th,
            g: Gfx::new().ok(),
            back: colorref(th.panel),
            fore: colorref(th.panel.lerp(Color { a: 1.0, ..th.text }, th.text.a)),
            brush: CreateSolidBrush(colorref(th.panel)),
            fonts: Cell::default(),
            keys: Cell::new(false),
            answer: Cell::new(None),
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &d as *const Dialog as isize);

        let dark = BOOL::from(th.dark);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &d.back as *const _ as *const _, 4);
        d.layout(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_KEYDOWN {
                d.keys.set(true);
            }
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for font in d.fonts.get() {
            let _ = DeleteObject(font);
        }
        let _ = DeleteObject(d.brush);
        d.answer.get()
    }
}

fn colorref(c: Color) -> COLORREF {
    let b = |v: f32| (v * 255.0).round() as u32;
    COLORREF(b(c.r) | b(c.g) << 8 | b(c.b) << 16)
}

impl Dialog {
    /// Sizes everything for the window's display and centres the box on it.
    unsafe fn layout(&self, hwnd: HWND) {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let px = |dip: f32| (dip * dpi as f32 / 96.0).round() as i32;
        let gdi_font = |size: f32, weight: i32| {
            CreateFontW(-px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, CLEARTYPE_QUALITY.0 as u32, 0, w!("Segoe UI Variable Text"))
        };
        let [big, normal] = [gdi_font(20.0, SEMIBOLD), gdi_font(14.0, REGULAR)];
        for old in self.fonts.replace([big, normal]) {
            let _ = DeleteObject(old);
        }
        SendMessageW(self.heading, WM_SETFONT, WPARAM(big.0 as usize), LPARAM(1));
        for h in self.buttons.iter().map(|b| b.0).chain([self.text]) {
            SendMessageW(h, WM_SETFONT, WPARAM(normal.0 as usize), LPARAM(1));
        }

        let dc = GetDC(hwnd);
        let height = |h: HWND, font: HFONT| {
            let old = SelectObject(dc, font);
            let mut label = [0u16; 256];
            let len = GetWindowTextW(h, &mut label) as usize;
            let mut r = RECT { right: px(WIDTH - 2.0 * PAD), ..Default::default() };
            DrawTextW(dc, &mut label[..len], &mut r, DT_CALCRECT | DT_WORDBREAK);
            SelectObject(dc, old);
            r.bottom
        };
        let place = |h: HWND, x: i32, y: i32, w: i32, h_: i32| {
            let _ = SetWindowPos(h, None, x, y, w, h_, SWP_NOZORDER | SWP_NOACTIVATE);
        };

        let mut y = px(GAP);
        for (h, font, after) in [(self.heading, big, GAP), (self.text, normal, PAD)] {
            let height = height(h, font);
            place(h, px(PAD), y, px(WIDTH - 2.0 * PAD), height);
            y += height + px(after);
        }
        // The buttons share the text's margins, equally wide. One alone sits on the right.
        let n = self.buttons.len();
        let step = if n > 1 { (WIDTH - 2.0 * PAD + GAP) / n as f32 } else { 100.0 + GAP };
        for (i, b) in self.buttons.iter().enumerate() {
            let right = WIDTH - PAD - (n - 1 - i) as f32 * step;
            let (x0, x1) = (px(right - step + GAP - RING), px(right + RING));
            place(b.0, x0, y - px(RING), x1 - x0, px(BUTTON_H + 2.0 * RING));
        }
        ReleaseDC(hwnd, dc);

        let mut r = RECT { left: 0, top: 0, right: px(WIDTH), bottom: y + px(BUTTON_H + PAD) };
        let _ = AdjustWindowRectExForDpi(&mut r, STYLE, false, EX_STYLE, dpi);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let area = mi.rcWork;
        place(hwnd, (area.left + area.right - w) / 2, (area.top + area.bottom - h) / 2, w, h);
        let _ = InvalidateRect(hwnd, None, true);
    }

    /// Paints a button over its native look. False if it couldn't.
    unsafe fn paint(&self, nm: &NMCUSTOMDRAW) -> bool {
        let Some(g) = &self.g else { return false };
        let Some((h, label, tone)) = self.buttons.iter().find(|b| b.0 == nm.hdr.hwndFrom) else { return false };
        let mut r = RECT::default();
        let _ = GetClientRect(*h, &mut r);
        let scale = GetDpiForWindow(*h).max(96) as f32 / 96.0;
        let Ok(surf) = Surface::new(g, r.right, r.bottom, scale) else { return false };

        let th = &self.th;
        let ink = match tone {
            Tone::Accent => th.dn,
            Tone::Danger => Color::hex(if th.dark { 0xFF7B7B } else { 0xC42B1C }),
            Tone::Plain => th.text,
        };
        let edge = if matches!(tone, Tone::Plain) { th.text3 } else { ink };
        let on = |state: NMCUSTOMDRAW_DRAW_STATE_FLAGS| nm.uItemState.0 & state.0 != 0;
        let fill = match (on(CDIS_SELECTED), on(CDIS_HOT)) {
            (true, _) => 0.06,
            (_, true) => 0.20,
            _ => 0.10,
        };
        let (w, h) = (r.right as f32 / scale, r.bottom as f32 / scale);
        surf.draw(g, |c| {
            c.fill_rect(0.0, 0.0, w, h, th.panel);
            c.fill_rr(RING, RING, w - 2.0 * RING, h - 2.0 * RING, 4.0, ink.a(if matches!(tone, Tone::Plain) { fill * 0.6 } else { fill }));
            c.stroke_rr(RING + 0.5, RING + 0.5, w - 2.0 * RING - 1.0, h - 2.0 * RING - 1.0, 3.5, edge, 1.0);
            if on(CDIS_FOCUS) && self.keys.get() {
                c.stroke_rr(0.75, 0.75, w - 1.5, h - 1.5, 6.0, th.text, 1.5);
            }
            c.text(&label.to_string_lossy(), font(14.0, REGULAR), 0.0, 0.0, w, h, Align::Center, ink);
        });
        surf.copy_to(nm.hdc, (0, r.bottom));
        true
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Set once the box is built, and it outlives the window: `ask` waits for WM_DESTROY.
    let Some(d) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Dialog).as_ref() else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        WM_COMMAND => {
            let id = wp.0 & 0xFFFF;
            if id >= ID0 && id < ID0 + d.buttons.len() {
                d.answer.set(Some(id - ID0));
            } else if id != IDCANCEL.0 as usize {
                return LRESULT(0);
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_SETFOCUS => {
            let _ = SetFocus(d.buttons[0].0);
            LRESULT(0)
        }
        WM_NOTIFY => {
            let hdr = &*(lp.0 as *const NMHDR);
            if hdr.code == NM_CUSTOMDRAW {
                let nm = &*(lp.0 as *const NMCUSTOMDRAW);
                if nm.dwDrawStage == CDDS_PREERASE || nm.dwDrawStage == CDDS_PREPAINT {
                    return LRESULT(if d.paint(nm) { CDRF_SKIPDEFAULT } else { CDRF_DODEFAULT } as isize);
                }
            }
            LRESULT(0)
        }
        // Enter presses the focused button.
        DM_GETDEFID => LRESULT((DC_HASDEFID << 16 | GetDlgCtrlID(GetFocus()) as u32 & 0xFFFF) as isize),
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let dc = HDC(wp.0 as *mut _);
            SetTextColor(dc, d.fore);
            SetBkColor(dc, d.back);
            LRESULT(d.brush.0 as isize)
        }
        WM_ERASEBKGND => {
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            FillRect(HDC(wp.0 as *mut _), &r, d.brush);
            LRESULT(1)
        }
        WM_DPICHANGED => {
            d.layout(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
