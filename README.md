<div align="center">

<img src="docs/images/header.png" alt="NetMeter: see your internet speed right in the Windows 11 taskbar">

[**Download for Windows 11**](https://github.com/BuzzMoody/NetMeter/releases/latest/download/NetMeter.exe) · [Website and live demo](https://buzzmoody.au/netmeter/)

</div>

NetMeter sits near your clock and shows how fast you're downloading and uploading right
now. Click it to see a chart of your speed and how much data you've used. It's free and small,
and it keeps itself up to date.

## Speeds, charts and totals

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/panel-dark.png">
  <img src="docs/images/panel-light.png" width="360" align="right" alt="The NetMeter panel, with live speeds, a chart and usage totals">
</picture>

Click the meter to open the panel.

- **Live speeds** for download and upload.
- **A chart** of the last minute, hour, 24 hours, 7 days or this month.
- **Usage totals** for this session, today, the last 24 hours, the last 7 days, this month
  and last month.
- **Your theme.** It follows Windows' light or dark mode and your accent colour.
- **Your taskbar.** It fits the bottom, top, left or right of the screen, in the default or small
  size.
- **Your animations.** If Windows' "Animation effects" are off, NetMeter keeps still too.

<br clear="right">

## Look closer at any moment

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/select-dark.png">
  <img src="docs/images/select-light.png" width="360" align="right" alt="Part of the chart selected, with the totals for that stretch of time shown above it">
</picture>

- **Point at the chart** to read the speed at that time.
- **Drag across the chart** to add up a stretch of time, such as one big download.
  Press Esc to go back.
- **Point at a total** to see its average speed.

<br clear="right">

## Make it yours

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/menu-dark.png">
  <img src="docs/images/menu-light.png" width="193" align="right" alt="The NetMeter menu">
</picture>

Right-click the meter, or choose `⋯` in the panel, to:

- choose which network connection to measure
- switch between MB/s and Mbps
- start NetMeter with Windows
- check for updates, or turn automatic updates off
- make the chart smoother, or lighter on your processor
- turn the blurred background on or off

To move the meter, hold **Ctrl+Shift** and drag it along the taskbar. Double-click it with both
keys held to put it back.

<br clear="right">

## Get started

1. [Download `NetMeter.exe`](https://github.com/BuzzMoody/NetMeter/releases/latest/download/NetMeter.exe).
   You need 64-bit Windows 11.
2. Open it. NetMeter installs itself for your account, appears in your taskbar and is added
   to the Start menu. You can delete the download afterwards.
3. To have it there every time you sign in, right-click the meter and tick **Start with Windows**.

Prefer winget? Open Terminal and run this instead of steps 1 and 2:

```
winget install BuzzMoody.NetMeter
```

> [!NOTE]
> Windows may warn you the first time, because the program isn't code-signed.
> Choose **More info**, then **Run anyway**.
>
> If nothing happens when you open it, right-click the downloaded file and choose **Properties**.
> On the **General** tab, tick **Unblock** and choose **OK**, then open the file again.

## Questions

**Does it slow my PC down?**<br>
Hardly. In the taskbar it uses about 1% of one processor core and about 15 MB of memory.
The moving one-minute chart uses more while it's open.

**Does it send my data anywhere?**<br>
No. It reads the counters Windows already keeps for your network connections. It doesn't look
at what you're doing online, and your history stays on your PC. Once a day it asks GitHub
whether there's a new version; you can turn that off under **Updates** in the menu.

**Can it show which app is using the internet?**<br>
No. It measures the whole connection, not each app.

**How do I update it?**<br>
You don't need to. NetMeter downloads new versions by itself and switches to them while
you're away from your PC. To update right away, right-click the meter and choose
**Updates › Check for updates**. Versions 1.0.0 and 1.0.1 can't do this yet:
[download the new one](https://github.com/BuzzMoody/NetMeter/releases/latest/download/NetMeter.exe) once and open it.

**How do I remove it?**<br>
Open **Settings › Apps › Installed apps**, find NetMeter and choose **Uninstall**. It asks
whether to keep your usage history and settings.

**Something isn't working?**<br>
[Report a problem](https://github.com/BuzzMoody/NetMeter/issues/new?template=problem.yml) and say what you saw.

**Have an idea for NetMeter?**<br>
[Suggest a feature](https://github.com/BuzzMoody/NetMeter/issues/new?template=suggestion.yml). You need a free GitHub
account for this and for reporting a problem.

## For developers

NetMeter is written in Rust. [How it works, how to build it and how to release it](docs/development.md).
Want to help? Read [Contributing to NetMeter](CONTRIBUTING.md).

It's open source under the [MIT licence](LICENSE): use, change and share it as you like, as long as
you keep the copyright notice.
