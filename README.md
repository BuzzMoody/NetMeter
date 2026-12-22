<div align="center">

<img src="docs/images/logo.png" width="80" alt="">

# NetMeter

**See your internet speed right in the Windows 11 taskbar.**

[**Download for Windows 11**](https://github.com/BuzzMoody/NetMeter/releases/latest/download/NetMeter.exe) · [Website and live demo](https://buzzmoody.au/netmeter/)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/taskbar-dark.png">
  <img src="docs/images/taskbar-light.png" width="320" alt="NetMeter in the taskbar, showing the current download and upload speed">
</picture>

</div>

NetMeter sits near your clock and shows how fast you're downloading and uploading right
now. Click it to see a chart of your speed and how much data you've used. It's free, small,
and there's nothing to install.

## Speeds, charts and totals

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/panel-dark.png">
  <img src="docs/images/panel-light.png" width="360" align="right" alt="The NetMeter panel, with live speeds, a chart and usage totals">
</picture>

Click the meter to open the panel.

- **Live speeds** for download and upload.
- **A chart** of the last minute, hour, 24 hours, 7 days or this month.
- **Usage totals** for this session, today, the last 24 hours, the last 7 days and this month.
- **Your theme.** It follows Windows' light or dark mode and your accent colour.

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
- make the chart smoother, or lighter on your processor
- turn the blurred background on or off

<br clear="right">

## Get started

1. [Download `NetMeter.exe`](https://github.com/BuzzMoody/NetMeter/releases/latest/download/NetMeter.exe)
   and put it in a folder you'll keep. You need 64-bit Windows 11.
2. Open it. The meter appears in your taskbar, and NetMeter is added to the Start menu.
3. To have it there every time you sign in, right-click the meter and tick **Start with Windows**.

> [!NOTE]
> Windows may warn you the first time, because the program isn't code-signed.
> Choose **More info**, then **Run anyway**.

## Questions

**Does it slow my PC down?**<br>
Hardly. In the taskbar it uses about 1% of one processor core and about 15 MB of memory.
The moving one-minute chart uses more while it's open.

**Does it send my data anywhere?**<br>
No. It reads the counters Windows already keeps for your network connections. It doesn't look
at what you're doing online, and your history stays on your PC.

**Can it show which app is using the internet?**<br>
No. It measures the whole connection, not each app.

**How do I update it?**<br>
Right-click the meter and choose **Exit NetMeter**, replace the old `NetMeter.exe` with the
[new one](https://github.com/BuzzMoody/NetMeter/releases/latest), and open it.

**How do I remove it?**<br>
Open **Settings › Apps › Installed apps**, find NetMeter and choose **Uninstall**. It asks
whether to keep your usage history and settings.

**Something isn't working?**<br>
[Report a problem](https://github.com/BuzzMoody/NetMeter/issues) and say what you saw.

## For developers

NetMeter is written in Rust. [How it works, how to build it and how to release it](docs/development.md).
