<div align="center">

<img src="resources/mark.png" alt="ZP control logo" width="144" height="144">

# ZP control

[![Latest release](https://img.shields.io/github/v/release/heavy333/ZP-control?label=Release&logo=github)](https://github.com/heavy333/ZP-control/releases/latest)
[![Setup downloads](https://img.shields.io/github/downloads/heavy333/ZP-control/ZP-control-Setup.exe?displayAssetName=false&label=Setup)](https://github.com/heavy333/ZP-control/releases)
[![Portable downloads](https://img.shields.io/github/downloads/heavy333/ZP-control/ZP-control-Windows-x64.zip?displayAssetName=false&label=Portable)](https://github.com/heavy333/ZP-control/releases)
[![Last commit](https://img.shields.io/github/last-commit/heavy333/ZP-control/main?label=Updated&logo=github)](https://github.com/heavy333/ZP-control/commits/main)
[![MIT license](https://img.shields.io/badge/License-MIT-brightgreen)](LICENSE.txt)
[![Read the wiki](https://img.shields.io/badge/Read-Wiki-7058bf?logo=github)](wiki/Home.md)

**[Windows installer](https://github.com/heavy333/ZP-control/releases/latest/download/ZP-control-Setup.exe)** · **[Portable ZIP](https://github.com/heavy333/ZP-control/releases/latest/download/ZP-control-Windows-x64.zip)** · [Getting started](wiki/Getting-started.md) · [Release notes](https://github.com/heavy333/ZP-control/releases/latest)

</div>

---

## Donate

[![Donate on Ko-fi](https://img.shields.io/badge/Ko--fi-donate-FF5E5B.svg?logo=kofi&logoColor=white)](https://ko-fi.com/deggo)

---

## Description

ZP control is a Windows companion app for [Zipline](https://github.com/diced/zipline). Save an instant replay with a shortcut or record a full session and add bookmarks as you play. Trim your clips and share them through your own Zipline server.

![Six local clips in ZP control, with game names, durations and favorites](resources/Clips.png)

### Core features

- Start instant replay on your desktop or in a game.
- Instant replay is buffered in [RAM](wiki/Performance.md) with automatic fallback to disk.
- Record a game window or an entire display with game only/system wide audio, your microphone, and extra input and output devices simultaneously.
- Turn bookmarks placed on recordings into highlights without cutting up the full recording.
- Trim a clip and adjust each track as you listen. You can mute and change the volume of each track individually.
- [Split a recording into pieces or merge several clips into one video.](wiki/Editing.md#edit-a-sequence)
- Browse your Zipline library, filter by game and edit uploaded videos as new clips.
- Compress a video to a size limit

### Setting up

| Windows x64 | How to run it | Updates |
| --- | --- | --- |
| [Installer](https://github.com/heavy333/ZP-control/releases/latest/download/ZP-control-Setup.exe) | Run Setup and open ZP control from Start. | Checks for updates at launch, installs verified updates immediately and restarts the app. |
| [Portable ZIP](https://github.com/heavy333/ZP-control/releases/latest/download/ZP-control-Windows-x64.zip) | Extract the whole folder and open `ZP control.exe`. | Download a new ZIP when you want to update. |

1. Choose one download. If you're switching versions, quit the running copy from the tray first.
2. Open **Capture** and check your audio settings. Use **[Test mic](wiki/Capture.md#audio-devices)** to hear your microphone and adjust its volume.
3. Press **Ctrl+Shift+F8** (default keybind, may be different than yours) to start or stop replay. If no game is detected, replay captures your entire display. Press **Ctrl+Shift+F10** (default keybind, may be different than yours) to save a clip.

Replays, recordings and exported highlights stay in **On this PC**. Open a clip to edit it, then choose **Share on Zipline**. Connect your server under **Settings > Account**. To keep the original after sharing, turn off **Remove local clips after verification** under **Settings > Sharing**.

### Compatibility

Windows 10 or 11 on x64 with the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). Capturing game audio separately requires Windows build 20348 or later. Both downloads include FFmpeg and FFprobe. Windows may show an unknown publisher warning. The installed app verifies updates with the project’s signing key. [How updates work](wiki/Getting-started.md#updates).

### Downloads

[![Setup and portable ZIP downloads by release](resources/Downloads.svg)](https://github.com/heavy333/ZP-control/releases)

Each point counts Setup and portable ZIP downloads for that version, including updates and repeat downloads.

### Help and development

[Capture and shortcuts](wiki/Capture.md) · [Editing](wiki/Editing.md) · [Sharing and storage](wiki/Sharing.md) · [Troubleshooting](wiki/Troubleshooting.md) · [Build from source](wiki/Building.md)

ZP control is an independent client. Its code is covered by the [MIT license](LICENSE.txt). See [third-party notices](wiki/Third-party.md) for Zipline artwork, fonts, icons and bundled software.
