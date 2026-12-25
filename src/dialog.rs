//! Questions and messages on a small card that opens where the panel does and looks like it:
//! the same blur (or plain colour), slide and fade. Like the panel, it closes on Esc or a
//! click elsewhere.
//!
//! The buttons are native ones, so the keyboard and screen readers work, but they paint
//! nothing: the card draws everything itself, because Windows' own controls can't be
//! see-through.

use std::cell::Cell;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::INFINITE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetFocus, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{approach, ease_in_quad, ease_out_cubic, lerp};
use crate::gfx::{font, pt, screen_lightness, Align, Canvas, Font, Gfx, Surface, REGULAR, SEMIBOLD};
use crate::meter::{self, WM_MOUSELEAVE};
use crate::popup;
use crate::settings::Settings;
use crate::theme::{self, Color, Theme};

const CLASS: PCWSTR = w!("NetMeter.Dialog");
/// Buttons are numbered from here.
const ID0: usize = 100;

/// How soon after opening losing the focus closes the card.
const SETTLE: Duration = Duration::from_millis(500);

// Layout, in DIPs. The header is laid out like the panel's.
const W: f32 = 360.0;
const P: f32 = 18.0;
const Y_HEAD: f32 = 16.0;
const CLOSE: Area = Area { x: W - P - 32.0 + 6.0, y: Y_HEAD + 2.0, w: 32.0, h: 32.0 };
const GLYPH: f32 = 32.0;
/// Between the header and the buttons.
const SPACE: f32 = 16.0;
const BUTTON_H: f32 = 32.0;
const BUTTON_GAP: f32 = 8.0;
const ROW_H: f32 = 56.0;
const ROW_GAP: f32 = 6.0;

const HEADING: Font = font(14.0, SEMIBOLD);
const BODY: Font = font(14.0, REGULAR);
const SMALL: Font = font(12.0, REGULAR);

/// The picture next to the heading.
#[derive(Clone, Copy, PartialEq)]
pub enum Glyph {
    None,
    Logo,
    Tick,
    Caution,
}

#[derive(Clone, Copy)]
pub enum Button<'a> {
    /// Filled with the accent colour.
    Main(&'a str),
    Plain(&'a str),
    /// A full-width row that says what the choice means.
    Keep(&'a str, &'a str),
    Delete(&'a str, &'a str),
}

impl Button<'_> {
    fn is_row(&self) -> bool {
        matches!(self, Self::Keep(..) | Self::Delete(..))
    }

    /// What a screen reader says.
    fn name(&self) -> String {
        match self {
            Self::Main(label) | Self::Plain(label) => label.to_string(),
            Self::Keep(label, note) | Self::Delete(label, note) => format!("{label}. {note}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// What the window procedures tell the loop in `ask`.
#[derive(Default)]
struct Events {
    /// Something needs drawing.
    stale: Cell<bool>,
    /// The display, the theme or the scaling changed.
    changed: Cell<bool>,
    /// The keyboard has been used, so show which button has the focus.
    keys: Cell<bool>,
    /// The button under the mouse.
    hover: Cell<HWND>,
    /// The card is done, with this answer.
    answer: Cell<Option<Option<usize>>>,
    opened: Cell<Option<Instant>>,
}

thread_local! {
    static EVENTS: Events = Events::default();
}

/// Shows the card and waits. Returns the button chosen (the first is the default), or
/// `None` if the card was closed.
pub fn ask(glyph: Glyph, heading: &str, text: &str, buttons: &[Button]) -> Option<usize> {
    // Whatever the card before this one left.
    EVENTS.with(|e| (e.answer.take(), e.keys.take(), e.hover.take()));
    let g = Gfx::new().ok()?;
    let mut card = Card::new(&g, glyph, heading, text, buttons).ok()?;
    unsafe {
        card.arrange();
        let _ = ShowWindow(card.hwnd, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(card.hwnd);
        let _ = SetFocus(card.controls[0].hwnd);
        let mut last = Instant::now();
        EVENTS.with(|e| e.opened.set(Some(last)));
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_KEYDOWN {
                    EVENTS.with(|e| (e.keys.set(true), e.stale.set(true)));
                }
                if !IsDialogMessageW(card.hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if EVENTS.with(|e| e.changed.take()) {
                card.arrange();
            }
            let now = Instant::now();
            let moving = card.frame((now - last).as_secs_f32().min(0.05));
            last = now;
            if card.closed() {
                return EVENTS.with(|e| e.answer.take()).flatten();
            }
            if !moving {
                // Without the focus, nothing tells us about a click elsewhere: look for it.
                let front = GetForegroundWindow() == card.hwnd;
                MsgWaitForMultipleObjectsEx(None, if front { INFINITE } else { 100 }, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                last = Instant::now();
                if !front && clicked_outside(card.hwnd) && settled() {
                    end(None);
                }
            } else if DwmFlush().is_err() {
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }
}

/// One of the native buttons, and how lit up it is.
struct Control {
    hwnd: HWND,
    area: Area,
    hot: f32,
    down: f32,
}

struct Card<'a> {
    hwnd: HWND,
    g: &'a Gfx,
    glyph: Glyph,
    heading: &'a str,
    text: &'a str,
    buttons: &'a [Button<'a>],
    /// `buttons`, then the one that closes the card.
    controls: Vec<Control>,
    h: f32,
    th: Theme,
    blur: bool,
    /// Strength (0..1) of our own tint over the acrylic.
    tint: Option<f32>,
    surf: Option<Surface>,
    scale: f32,
    pos: (i32, i32),
    /// Direction of the taskbar, which it slides out from.
    toward: (i32, i32),
    /// Opening, or closing once there is an answer.
    vis: f32,
    closing: bool,
    start: Instant,
    shown: Option<(i32, i32, u8)>,
}

impl<'a> Card<'a> {
    fn new(g: &'a Gfx, glyph: Glyph, heading: &'a str, text: &'a str, buttons: &'a [Button<'a>]) -> Result<Self> {
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_CONTROLPARENT;
            let hwnd = CreateWindowExW(ex, CLASS, &HSTRING::from(heading), WS_POPUP, 0, 0, 1, 1, None, None, hinst, None)?;
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);

            let child = |class: PCWSTR, name: &str, style: u32, id: usize| -> Result<HWND> {
                let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style);
                let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, &HSTRING::from(name), style, 0, 0, 1, 1, hwnd, HMENU(id as *mut _), hinst, None)?;
                let native = SetWindowLongPtrW(h, GWLP_WNDPROC, childproc as *const () as isize);
                SetWindowLongPtrW(h, GWLP_USERDATA, native);
                Ok(h)
            };
            child(w!("STATIC"), text, 0, 0)?; // for screen readers
            let names = buttons.iter().enumerate().map(|(i, b)| (b.name(), ID0 + i));
            let (areas, h) = layout(g, glyph, text, buttons);
            let controls = (names.chain([("Close".into(), IDCANCEL.0 as usize)]).zip(areas))
                .map(|((name, id), area)| {
                    let hwnd = child(w!("BUTTON"), &name, BS_OWNERDRAW as u32 | WS_TABSTOP.0, id)?;
                    Ok(Control { hwnd, area, hot: 0.0, down: 0.0 })
                })
                .collect::<Result<_>>()?;
            Ok(Self {
                hwnd,
                g,
                glyph,
                heading,
                text,
                buttons,
                controls,
                h,
                th: theme::load(),
                blur: false,
                tint: None,
                surf: None,
                scale: 1.0,
                pos: (0, 0),
                toward: (0, 1),
                vis: 0.0,
                closing: false,
                start: Instant::now(),
                shown: None,
            })
        }
    }

    /// Fits the card to the theme, the settings and the display, and puts it at the meter.
    unsafe fn arrange(&mut self) {
        self.th = theme::load();
        self.blur = self.th.transparency && Settings::load().blur;
        popup::frame(self.hwnd, self.blur);
        popup::set_dark(self.hwnd, self.th.dark);

        // The meter belongs to another process, if NetMeter is running at all.
        let taskbar = meter::find_taskbar().map(|t| t.0).unwrap_or_default();
        let (tb, mon) = popup::surroundings(taskbar);
        let mut anchor = RECT { left: tb.right, ..tb };
        if let Ok(meter) = FindWindowExW(taskbar, None, meter::CLASS, None) {
            let _ = GetWindowRect(meter, &mut anchor);
        }
        let dpi = |hwnd| Some(GetDpiForWindow(hwnd)).filter(|&dpi| dpi != 0);
        self.scale = dpi(taskbar).or(dpi(self.hwnd)).unwrap_or(96) as f32 / 96.0;
        let px = |dip: f32| (dip * self.scale).round() as i32;
        let (w, h) = (px(W), px(self.h));
        (self.pos, self.toward) = popup::place(anchor, tb, mon, px(popup::GAP), (w, h));
        self.surf = Surface::new(self.g, w, h, self.scale).ok();
        // Look at what the acrylic is about to blur, while we are still hidden.
        if self.blur && self.tint.is_none() {
            self.tint = screen_lightness(self.pos.0, self.pos.1, w, h).map(popup::tint_strength);
        }
        let _ = SetWindowPos(self.hwnd, None, self.pos.0, self.pos.1, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        for c in &self.controls {
            let (x, y) = (px(c.area.x), px(c.area.y));
            let _ = SetWindowPos(c.hwnd, None, x, y, px(c.area.x + c.area.w) - x, px(c.area.y + c.area.h) - y, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        self.shown = None;
        EVENTS.with(|e| e.stale.set(true));
    }

    /// Draws what changed. True while something still moves.
    unsafe fn frame(&mut self, dt: f32) -> bool {
        if !self.closing && EVENTS.with(|e| e.answer.get().is_some()) {
            (self.closing, self.start) = (true, Instant::now());
        }
        let (mut dt, mut p) = (dt, (self.start.elapsed().as_secs_f32() / if self.closing { 0.14 } else { 0.24 }).min(1.0));
        if !self.th.motion {
            (dt, p) = (f32::MAX, 1.0);
        }
        self.vis = if self.closing { 1.0 - ease_in_quad(p) } else { ease_out_cubic(p) };

        let (stale, hover) = EVENTS.with(|e| (e.stale.take(), e.hover.get()));
        let mut lit = false;
        for c in &mut self.controls {
            let pushed = SendMessageW(c.hwnd, BM_GETSTATE, None, None).0 as u32 & BST_PUSHED != 0;
            lit |= approach(&mut c.hot, if c.hwnd == hover { 1.0 } else { 0.0 }, dt, 0.05);
            lit |= approach(&mut c.down, if pushed { 1.0 } else { 0.0 }, dt, 0.03);
        }
        // Once more after the last step, to show where it came to rest.
        if lit {
            EVENTS.with(|e| e.stale.set(true));
        }
        if let (true, Some(surf)) = (stale || lit, &self.surf) {
            surf.draw(self.g, |c| self.draw(c));
            surf.blit(self.hwnd, (0, surf.h));
        }

        let slide = (lerp(10.0, 0.0, self.vis) * self.scale).round() as i32;
        let now = (self.pos.0 + self.toward.0 * slide, self.pos.1 + self.toward.1 * slide, (self.vis * 255.0).round() as u8);
        if self.shown != Some(now) {
            let _ = SetWindowPos(self.hwnd, None, now.0, now.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), now.2, LWA_ALPHA);
            self.shown = Some(now);
        }
        lit || p < 1.0
    }

    fn closed(&self) -> bool {
        self.closing && self.vis <= 0.0
    }

    fn draw(&self, c: &Canvas) {
        let th = &self.th;
        if self.blur {
            c.fill_rect(0.0, 0.0, W, self.h, popup::tint(th).a(self.tint.unwrap_or(0.0)));
        } else {
            c.fill_rect(0.0, 0.0, W, self.h, th.panel);
        }

        let x = text_x(self.glyph);
        draw_glyph(c, self.glyph, P, Y_HEAD + 2.0, th);
        c.text_trim(self.heading, HEADING, x, Y_HEAD, text_w(self.glyph), 20.0, th.text);
        c.draw_layout(&wrapped(self.g, self.text, text_w(self.glyph)), x, Y_HEAD + 20.0, th.text2);

        let focus = unsafe { GetFocus() };
        for (i, control) in self.controls.iter().enumerate() {
            let Area { x, y, w, h } = control.area;
            let (hot, down) = (control.hot, control.down);
            match self.buttons.get(i) {
                None => {
                    c.fill_rr(x, y, w, h, 4.0, th.fill_hover.lerp(th.fill, down).a(hot.max(down)));
                    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
                    strokes(c, (cx - 4.0, cy - 4.0), &[&[(0.0, 0.0), (8.0, 8.0)], &[(8.0, 0.0), (0.0, 8.0)]], th.text2, 1.2);
                }
                Some(Button::Main(label)) => {
                    c.fill_rr(x, y, w, h, 4.0, th.dn.a(1.0 - 0.1 * hot - 0.1 * down));
                    let ink = if th.dark { Color::hex(0x000000) } else { Color::hex(0xFFFFFF) };
                    c.text(label, BODY, x, y, w, h, Align::Center, ink.a(1.0 - 0.3 * down));
                }
                Some(&button) => {
                    let r = if button.is_row() { 6.0 } else { 4.0 };
                    self.plate(c, control.area, r, hot, down);
                    let ink = th.text.lerp(th.text2, down);
                    let (label, note, icon): (_, _, fn(&Canvas, f32, f32, Color)) = match button {
                        Button::Main(label) | Button::Plain(label) => {
                            c.text(label, BODY, x, y, w, h, Align::Center, ink);
                            continue;
                        }
                        Button::Keep(label, note) => (label, note, draw_history),
                        Button::Delete(label, note) => (label, note, draw_bin),
                    };
                    let tone = if matches!(button, Button::Keep(..)) { th.dn } else { danger(th) };
                    icon(c, x + 15.0, y + (h - 20.0) / 2.0, tone);
                    let (tx, ty) = (x + 49.0, y + (h - 36.0) / 2.0);
                    c.text_trim(label, BODY, tx, ty, w - 49.0 - 12.0, 20.0, ink);
                    c.text_trim(note, SMALL, tx, ty + 20.0, w - 49.0 - 12.0, 16.0, th.text2);
                }
            }
            if control.hwnd == focus && EVENTS.with(|e| e.keys.get()) {
                c.stroke_rr(x - 2.5, y - 2.5, w + 5.0, h + 5.0, 7.0, th.text, 1.5);
            }
        }
    }

    /// The look of a button that isn't the main one.
    fn plate(&self, c: &Canvas, a: Area, r: f32, hot: f32, down: f32) {
        let th = &self.th;
        let (fill, edge) = if th.dark { (th.text.a(0.06), th.text.a(0.08)) } else { (Color::hex(0xFFFFFF).a(0.7), Color::hex(0x000000).a(0.1)) };
        let px1 = 1.0 / self.scale; // one physical pixel, in DIPs
        c.fill_rr(a.x, a.y, a.w, a.h, r, fill);
        c.fill_rr(a.x, a.y, a.w, a.h, r, th.fill.a(hot * (1.0 - 0.6 * down)));
        c.stroke_rr(a.x + px1 / 2.0, a.y + px1 / 2.0, a.w - px1, a.h - px1, r, edge, px1);
    }
}

impl Drop for Card<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn text_x(glyph: Glyph) -> f32 {
    if glyph == Glyph::None { P } else { P + GLYPH + 14.0 }
}

fn text_w(glyph: Glyph) -> f32 {
    CLOSE.x - 8.0 - text_x(glyph)
}

/// The text under the heading: as many lines as it needs, 16 DIPs each.
fn wrapped(g: &Gfx, text: &str, w: f32) -> IDWriteTextLayout {
    let l = g.layout(text, SMALL, w, 16.0, Align::Left, false);
    unsafe {
        let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        let _ = l.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, 16.0, 12.5);
    }
    l
}

/// Where the buttons and the closing cross go, and the height of the card.
fn layout(g: &Gfx, glyph: Glyph, text: &str, buttons: &[Button]) -> (Vec<Area>, f32) {
    let mut m = DWRITE_TEXT_METRICS::default();
    unsafe {
        let _ = wrapped(g, text, text_w(glyph)).GetMetrics(&mut m);
    }
    let mut y = Y_HEAD + 20.0 + 16.0 * m.lineCount.max(1) as f32;
    let mut areas = Vec::new();
    if !buttons.is_empty() {
        y += SPACE;
        if buttons.iter().any(Button::is_row) {
            for _ in buttons {
                areas.push(Area { x: P, y, w: W - 2.0 * P, h: ROW_H });
                y += ROW_H + ROW_GAP;
            }
            y -= ROW_GAP;
        } else {
            let step = (W - 2.0 * P + BUTTON_GAP) / buttons.len() as f32;
            areas.extend((0..buttons.len()).map(|i| Area { x: P + i as f32 * step, y, w: step - BUTTON_GAP, h: BUTTON_H }));
            y += BUTTON_H;
        }
    }
    areas.push(CLOSE);
    (areas, y + P)
}

fn danger(th: &Theme) -> Color {
    Color::hex(if th.dark { 0xFF8A8A } else { 0xC42B1C })
}

/// Draws connected lines, with points relative to `(x, y)`.
fn strokes(c: &Canvas, (x, y): (f32, f32), lines: &[&[(f32, f32)]], color: Color, sw: f32) {
    let geo = c.path(|sink| unsafe {
        for line in lines {
            sink.BeginFigure(pt(x + line[0].0, y + line[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
            for p in &line[1..] {
                sink.AddLine(pt(x + p.0, y + p.1));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
    });
    if let Ok(geo) = geo {
        c.stroke_geo(&geo, color, sw);
    }
}

fn draw_glyph(c: &Canvas, glyph: Glyph, x: f32, y: f32, th: &Theme) {
    match glyph {
        Glyph::None => {}
        Glyph::Logo => draw_logo(c, x, y),
        Glyph::Tick => {
            c.circle(x + 16.0, y + 16.0, 14.0, th.dn);
            let ink = Color::hex(if th.dark { 0x000000 } else { 0xFFFFFF });
            strokes(c, (x, y), &[&[(10.0, 16.5), (14.2, 20.7), (22.2, 12.3)]], ink, 2.0);
        }
        Glyph::Caution => {
            let ink = Color::hex(if th.dark { 0xFCE100 } else { 0x8A5200 });
            let (top, left, right) = ((16.0, 4.5), (3.0, 27.0), (29.0, 27.0));
            strokes(c, (x, y), &[&[(16.0, 27.0), left, top, right, (16.0, 27.0)], &[(16.0, 13.0), (16.0, 19.5)]], ink, 2.0);
            c.circle(x + 16.0, y + 23.3, 1.2, ink);
        }
    }
}

/// The app's icon, `GLYPH` wide and high.
fn draw_logo(c: &Canvas, x: f32, y: f32) {
    let k = GLYPH / 56.0;
    let at = |px: f32, py: f32| pt(x + px * k, y + py * k);
    let wave = |sink: &ID2D1GeometrySink| unsafe {
        for [x1, y1, x2, y2, x3, y3] in [[11.0, 41.0, 12.0, 21.0, 21.0, 21.0], [30.0, 21.0, 31.0, 36.0, 38.0, 36.0], [45.0, 36.0, 45.0, 15.0, 56.0, 15.0]] {
            sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: at(x1, y1), point2: at(x2, y2), point3: at(x3, y3) });
        }
    };
    let corner = |sink: &ID2D1GeometrySink, px, py| unsafe {
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: at(px, py),
            size: D2D_SIZE_F { width: 13.0 * k, height: 13.0 * k },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
    };
    let bottom = |sink: &ID2D1GeometrySink| unsafe {
        sink.AddLine(at(56.0, 43.0));
        corner(sink, 43.0, 56.0);
        sink.AddLine(at(13.0, 56.0));
        corner(sink, 0.0, 43.0);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    };
    let tile = c.path(|sink| unsafe {
        sink.BeginFigure(at(0.0, 13.0), D2D1_FIGURE_BEGIN_FILLED);
        corner(sink, 13.0, 0.0);
        sink.AddLine(at(43.0, 0.0));
        corner(sink, 56.0, 13.0);
        bottom(sink);
    });
    let below = c.path(|sink| unsafe {
        sink.BeginFigure(at(0.0, 41.0), D2D1_FIGURE_BEGIN_FILLED);
        wave(sink);
        bottom(sink);
    });
    let line = c.path(|sink| unsafe {
        sink.BeginFigure(at(0.0, 41.0), D2D1_FIGURE_BEGIN_HOLLOW);
        wave(sink);
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
    });
    if let (Ok(tile), Ok(below), Ok(line)) = (tile, below, line) {
        let white = Color::hex(0xFFFFFF);
        c.fill_geo_vgrad(&tile, y, y + GLYPH, Color::hex(0x35A0F4), Color::hex(0x0063BA));
        c.fill_geo(&below, white.a(0.24));
        c.clip(x, y, GLYPH, GLYPH); // the line's round ends
        c.stroke_geo(&line, white, 4.8 * k);
        c.unclip();
    }
}

/// A clock with an arrow running backwards, 20 DIPs wide and high.
fn draw_history(c: &Canvas, x: f32, y: f32, color: Color) {
    let ring = c.path(|sink| unsafe {
        sink.BeginFigure(pt(x + 3.2, y + 10.0), D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: pt(x + 5.2, y + 5.2),
            size: D2D_SIZE_F { width: 6.8, height: 6.8 },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_LARGE,
        });
        sink.AddLine(pt(x + 3.2, y + 7.2));
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
    });
    if let Ok(ring) = ring {
        c.stroke_geo(&ring, color, 1.4);
    }
    strokes(c, (x, y), &[&[(3.2, 3.6), (3.2, 7.2), (6.8, 7.2)], &[(10.0, 6.5), (10.0, 10.0), (12.4, 11.6)]], color, 1.4);
}

/// A dustbin, 20 DIPs wide and high.
fn draw_bin(c: &Canvas, x: f32, y: f32, color: Color) {
    let lines: [&[(f32, f32)]; 5] = [
        &[(3.5, 5.2), (16.5, 5.2)],
        &[(8.0, 5.2), (8.0, 3.4), (12.0, 3.4), (12.0, 5.2)],
        &[(5.0, 5.2), (5.8, 16.6), (14.2, 16.6), (15.0, 5.2)],
        &[(8.4, 8.4), (8.4, 13.4)],
        &[(11.6, 8.4), (11.6, 13.4)],
    ];
    strokes(c, (x, y), &lines, color, 1.4);
}

/// Closes the card with this answer, unless it has one already.
fn end(answer: Option<usize>) {
    EVENTS.with(|e| {
        if e.answer.get().is_none() {
            e.answer.set(Some(answer));
        }
    });
}

/// Whether the card has been open for a moment.
fn settled() -> bool {
    EVENTS.with(|e| e.opened.get()).is_some_and(|t| t.elapsed() > SETTLE)
}

/// Whether a mouse button went down since the last call, away from the card.
unsafe fn clicked_outside(hwnd: HWND) -> bool {
    let mut pressed = false;
    for button in [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON] {
        pressed |= GetAsyncKeyState(button.0 as i32) != 0;
    }
    let (mut p, mut r) = (POINT::default(), RECT::default());
    let _ = GetCursorPos(&mut p);
    let _ = GetWindowRect(hwnd, &mut r);
    pressed && !((r.left..r.right).contains(&p.x) && (r.top..r.bottom).contains(&p.y))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND if wp.0 >> 16 == BN_CLICKED as usize => {
            match wp.0 & 0xFFFF {
                id if id >= ID0 => end(Some(id - ID0)),
                id if id == IDCANCEL.0 as usize => end(None),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            end(None);
            LRESULT(0)
        }
        // A click elsewhere closes the card. Not right away: whatever started NetMeter can
        // take the focus back for a moment.
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && settled() {
                end(None);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // The acrylic turns into a flat fill on inactive windows: see the panel.
        WM_NCACTIVATE => DefWindowProcW(hwnd, msg, WPARAM(1), lp),
        // Enter presses the focused button.
        DM_GETDEFID => LRESULT((DC_HASDEFID << 16 | GetDlgCtrlID(GetFocus()) as u32 & 0xFFFF) as isize),
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            EVENTS.with(|e| e.changed.set(true));
            LRESULT(0)
        }
        // A button wants to be drawn, and `frame` does that.
        WM_DRAWITEM => {
            EVENTS.with(|e| e.stale.set(true));
            LRESULT(1)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            EVENTS.with(|e| e.stale.set(true));
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Keeps a native control from painting, and notices the mouse.
unsafe extern "system" fn childproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            EVENTS.with(|e| e.stale.set(true));
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut tme);
            EVENTS.with(|e| e.hover.set(hwnd));
        }
        WM_MOUSELEAVE => EVENTS.with(|e| {
            if e.hover.get() == hwnd {
                e.hover.set(HWND::default());
            }
        }),
        _ => {}
    }
    let native = std::mem::transmute::<isize, WNDPROC>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    CallWindowProcW(native, hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_fits_on_the_card() {
        let g = Gfx::new().unwrap();
        let rows = [Button::Keep("Keep", "a"), Button::Delete("Delete", "b")];
        let pair = [Button::Main("Now"), Button::Plain("Later")];
        for buttons in [&rows[..], &pair, &pair[..1], &[]] {
            let (areas, h) = layout(&g, Glyph::Logo, "One line.", buttons);
            assert_eq!(areas.len(), buttons.len() + 1);
            for (i, a) in areas.iter().enumerate() {
                assert!(a.x >= P && a.x + a.w <= W - P + 6.0 && a.y + a.h <= h - P + 6.0, "{a:?} on {h}");
                for b in &areas[..i] {
                    assert!(a.x >= b.x + b.w || b.x >= a.x + a.w || a.y >= b.y + b.h || b.y >= a.y + a.h, "{a:?} covers {b:?}");
                }
            }
            // A longer text pushes the buttons down.
            assert_eq!(layout(&g, Glyph::Logo, &"many words ".repeat(6), buttons).1, h + 16.0);
        }
    }
}
