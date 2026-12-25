# NetMeter for developers

[Back to the readme](../README.md)

NetMeter is pure Rust with Win32, Direct2D and DirectWrite: a ~690 KB exe and ~15 MB of
private memory.

## Behaviour in detail

It uses about 1 % of one core in the taskbar and 2–3 % while the panel is open. The
1-minute chart uses more, as shown below.

- **Taskbar:** two-line ↓/↑ readout that glides between values, or just updates once a second
  while nobody can see it (behind a full-screen app, say). Arrows brighten with activity.
  Hover/pressed states match native taskbar buttons. Follows light/dark mode and your accent
  colour live. On a taskbar at the side, each unit goes under its number, unless the taskbar
  is wide enough for whole lines; on a small one, the lines move closer together.
- **Ctrl+Shift+drag** moves the meter along the taskbar. Ctrl+Shift+double-click puts it back.
- **Animations** stop when Windows' "Animation effects" are off. The 1-minute chart then moves
  once a second.
- **Click:** flyout with live speeds, a chart (1 min / 1 hour / 24 hours / 7 days /
  this month) and totals for this session, today, the last 24 hours, the last 7 days,
  this month and last month, plus the peak for the chart's range.
  - **The 1-minute chart scrolls all the time.** The others are made of finished minutes:
    once a minute they glide to the new data, and in between they are completely still.
  - **Chart frame rate** (in the menu) sets how smoothly it moves. Share of one core with
    the 1-minute chart open, measured on a 144 Hz display at 150 % scaling: 30 fps ~7 %,
    60 fps (default) ~14 %, 120 fps ~25 %, 144 Hz ~40 %.
  - **Hover the chart** to read any point. **Drag across it** to select a span: the
    header switches to that span's download/upload totals and peak speeds. Click the
    chart or press Esc to clear it.
  - **Hover a total** for a tooltip with its average speed. Time the PC was off or
    asleep in that period doesn't count.

  The panel uses the Windows 11 acrylic backdrop (the same blur as the system's own
  flyouts); it falls back to a solid panel when Windows transparency effects are off.
  Over dark content the acrylic alone turns a flat grey, so NetMeter measures what is
  behind the panel as it opens and adds a matching tint (none over light content).
- **Right-click** (or `⋯` in the flyout): the version (click it to open the GitHub page), network
  adapter, units (bytes/bits), chart frame rate, blurred background on/off, start with
  Windows, updates, network settings, exit.

## Installing itself

There is no separate installer. Opened from anywhere else, `NetMeter.exe` copies itself to
`%LOCALAPPDATA%\Programs\NetMeter`, starts that copy and opens its panel. That needs no
administrator rights, which is also what lets updates happen without a prompt. An older
installed version is replaced; a newer one is kept and just opened. `NetMeter.exe --no-install`
runs it from where it is, and so do debug builds.

## Updates

Two minutes after starting, then once a day, the installed app runs a second copy of itself
(`--update`) that ends after a few seconds, so nothing for networking stays in memory:

1. It reads `update.txt` from the latest release: the version and a signature.
2. If the version is newer, it downloads that release's `NetMeter.exe` and checks the
   signature (ECDSA P-256) against the public key in `src/update-key.txt`. The signature
   covers the version too, so an old release can't pose as a new one.
3. It renames the running exe to `NetMeter.old` and puts the new one in its place.

The app restarts into the new version once the panel is closed and there has been no mouse or
keyboard input for five minutes. Otherwise it's used the next time NetMeter starts. This
session's totals carry over. If the new version ends with an error in its first ten seconds,
the old one is put back and that version isn't installed automatically again.

**Updates** in the menu checks right away or turns this off. Copies run with `--no-install`
don't update.

## Start menu shortcut

The first run adds NetMeter to the Start menu, so you can also find it by searching.
Starting it while it's running opens the panel. If you delete the shortcut, it stays deleted.

## How it sits in the taskbar

The meter window is a *child* of `Shell_TrayWnd` (Windows 11 removed deskbands, so
this is the only real "in the taskbar" option). Being a child means it is hidden,
covered and moved with the taskbar itself — full-screen apps cover it just like the
clock and it can never intercept their clicks. It positions itself against
`TrayNotifyWnd` and follows it when tray icons change; if Explorer restarts it
re-attaches automatically (`TaskbarCreated`). A taskbar that is taller than it is wide is at
the side: the meter then sits above the tray and the panel opens beside the taskbar.
After a move between a side and the top or bottom, Windows can report the old size of the tray, so
UI Automation is asked once where its icons really start (`src/tray.rs`).

## Reading the counters

Once a second, `GetIfEntry2` reads only the adapters in use. The whole list (`GetIfTable2`) is
read when Windows announces a change, when no adapter is in use, and every five seconds in case
an announcement was missed.

## Files

| What | Where |
|---|---|
| Settings | `%LOCALAPPDATA%\NetMeter\settings.ini` |
| History | `%LOCALAPPDATA%\NetMeter\history.bin` (per minute for 24 h, per 15 min for 32 days, per day for 400 days; up to ~160 KB) |

`settings.ini` keys: `units=bytes|bits`, `interface=auto|<LUID>`, `range=0…4`,
`offset=<DIPs>` (how far the meter has been moved from the tray), `blur=on|off`,
`fps=30|60|120|display` (chart frame rate), `updates=on|off`,
`skip=<version>` (an update that didn't start here),
`startmenu=added` (the Start menu shortcut was added; remove the line to add it again).

A save writes a new file next to the old one, flushes it to the disk and only then swaps it in,
so a power cut leaves either the old file or the new one in full. History is saved every five
minutes and on exit, settings when you change them. It happens on another thread, because
waiting for the disk on the main one would hold up the animations and the taskbar.

## Build

```powershell
rustup default stable-x86_64-pc-windows-gnu   # or the MSVC toolchain
cargo build --release
cargo test
```

`NetMeter.exe --exit` closes a running instance (handy for upgrades). Launching it a
second time opens the flyout of the running instance.

GitHub runs the tests on every pull request (`.github/workflows/test.yml`). That workflow can only
read the repository and doesn't get the signing key.

## Release

1. On GitHub, open **Actions › Release › Run workflow** and pick what to raise:
   **Patch** (1.0.0 → 1.0.1), **Minor** (→ 1.1.0) or **Major** (→ 2.0.0).
   **Keep current** releases the version as it stands.
2. Afterwards run `git pull`: the new version number was committed on GitHub.

The workflow raises the version in `Cargo.toml` and `Cargo.lock`, writes the release notes, runs
the tests, builds and signs `NetMeter.exe`, commits the new version and publishes release
`v<version>` from that commit.
If a test or the build fails, nothing is committed.

**The release notes** come from [`CHANGELOG.md`](../CHANGELOG.md). A pull request that changes
something people will notice adds a line under **Next**, written for them and not for developers:
say what's better, starting with a few words in bold. The release moves those lines to a section
for its version. If there are none, the notes say "Small fixes and improvements".

A published release is locked: its files can't be changed, and its version number can't be used
again even if you delete it. You can still edit its notes.

Tick **Create a draft** to check it before anyone else can see it. A draft raises the version
too; after deleting one, pick **Keep current** to use its number again. A version that already
has a release, a draft or a tag is refused.

Publishing a release sends it to everyone within about a day. Every release needs both
`NetMeter.exe` and `update.txt`; the workflow adds them.

**The signing key** is the repository secret `UPDATE_KEY`: a P-256 private key in PEM form.
Keep a copy somewhere safe, because GitHub never shows a secret again. If it's lost, installed
copies can't be updated any more and everyone has to download the next version by hand.

## Source map

Everything is in `src`.

| File | Role |
|---|---|
| `app.rs` | state, event queue, message loop + frame clock (only runs as fast as what is moving needs) |
| `meter.rs` | the taskbar child window |
| `flyout.rs` | popup panel (DWM acrylic or self-drawn), chart + selection, ranges, table, tooltips |
| `popup.rs` | where the panel and the dialogs open, and the blur behind them |
| `net.rs` | `GetIfTable2` sampling, automatic adapter selection |
| `curve.rs` | the chart's points and the window onto them: scrolling, gliding to new data |
| `history.rs` | 1 s / 1 min / 15 min / 1 day ring buffers, span totals and peaks, persistence |
| `disk.rs` | saving files so that a power cut can't lose them, in the background |
| `clock.rs` | local midnight / month start, locale date and time formatting |
| `gfx.rs` | D2D/DWrite into DIBs, shown via layered windows or blitted over acrylic |
| `theme.rs` | light/dark + accent palette |
| `menu.rs` | native dark-aware context menu |
| `system32.rs` | loads Windows' DLLs from System32, never from next to the exe |
| `settings.rs` | config file + autostart |
| `shortcut.rs` | the Start menu shortcut |
| `dialog.rs` | questions and messages, on a small card that looks like the panel |
| `installed.rs` | installing itself, the Installed apps entry, uninstalling |
| `update.rs` | finding, checking and installing new versions |
