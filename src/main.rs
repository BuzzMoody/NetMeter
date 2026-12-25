//! NetMeter — a network speed meter that lives *inside* the Windows 11 taskbar.
//!
//! Architecture (single UI thread, no async runtime, no allocator-heavy frameworks):
//!
//!   app      — owns all state, runs the message loop and the frame clock
//!   meter    — the two-line readout, a layered child window of `Shell_TrayWnd`
//!   flyout   — the click-to-open panel with live chart and totals
//!   popup    — where the panel and the dialogs open, and the blur behind them
//!   net      — samples interface counters via GetIfTable2
//!   history  — 1-second / 1-minute / 15-minute / 1-day ring buffers, persisted to disk
//!   disk     — saves files safely, in the background
//!   clock    — local calendar boundaries and locale date/time formatting
//!   gfx      — Direct2D/DirectWrite helpers drawing into layered-window bitmaps
//!   theme    — light/dark + accent colour from the system
//!   settings — tiny key=value config + "start with Windows"
//!   shortcut — the Start menu entry, which also makes the app searchable
//!   installed — installing itself, the Installed apps entry and uninstalling
//!   update   — finds, checks and installs new versions
//!   dialog   — questions and messages, on a small card that looks like the panel
//!   menu     — native (dark-mode aware) context menu
//!   system32 — loads Windows' DLLs from System32, never from next to the exe
#![windows_subsystem = "windows"]

mod anim;
mod app;
mod clock;
mod curve;
mod dialog;
mod disk;
mod flyout;
mod fmt;
mod gfx;
mod history;
mod installed;
mod menu;
mod meter;
mod net;
mod popup;
mod settings;
mod shortcut;
mod system32;
mod theme;
mod tray;
mod update;

fn main() {
    system32::only();
    app::run();
}
