<div align="center">

<img src="resources/mark.png" alt="ZP control logo" width="144" height="144">

# ZP control

[![Latest release](https://img.shields.io/github/v/release/heavy333/ZP-control?label=Release&logo=github)](https://github.com/heavy333/ZP-control/releases/latest)
[![Windows downloads](https://img.shields.io/github/downloads/heavy333/ZP-control/total?label=Downloads&logo=github)](https://github.com/heavy333/ZP-control/releases)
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

- Start instant replay on your desktop or in a game. Optionally start it when a supported game opens. Set separate shortcuts for 15, 30 and 60 second clips.
- Buffer instant replay in [RAM](wiki/Performance.md) with automatic fallback to disk.
- Record a game window or an entire display with game/system audio, your microphone, and extra input and output devices simultaneously.
- Turn bookmarks into highlights without cutting up the full recording.
- Trim a clip and adjust each track as you listen. Mute a track or drag its volume line to hear the change immediately.
- Mix audio locally into one stereo soundtrack when sharing multitrack recordings on Zipline. Keep local multitrack originals until verified cleanup.
- Browse your Zipline library, filter by game and edit uploaded videos as new clips.
- Compress a video to a size limit and check upload progress in Transfers.

### Setting up

| Windows x64 | How to run it | Updates |
| --- | --- | --- |
| [Installer](https://github.com/heavy333/ZP-control/releases/latest/download/ZP-control-Setup.exe) | Run Setup and open ZP control from Start. | Checks at launch, installs verified updates immediately and restarts the app. |
| [Portable ZIP](https://github.com/heavy333/ZP-control/releases/latest/download/ZP-control-Windows-x64.zip) | Extract the whole folder and open `ZP control.exe`. | Manual. Download a new ZIP when you want to update. |

1. Choose one download. If you're switching editions, quit the running copy from the tray first.
2. Open **Capture** and check your audio settings. **Microphone is on by default.**
3. Press **Ctrl+Shift+F8** to start replay. If no game is detected, replay captures your entire active display. Press **Ctrl+Shift+F10** to save a clip.

Replays, recordings and exported highlights stay in **On this PC**. Open a clip to trim it or mute individual tracks, then choose **Share on Zipline**. Connect your server under **Settings > Account**. To keep the original after sharing, turn off **Remove local clips after verification** under **Settings > Sharing**.

### Compatibility

Windows 10 or 11 on x64 with the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). Capturing game audio separately requires Windows build 20348 or later. Both downloads include FFmpeg and FFprobe. Windows may show an unknown publisher warning. The installed app verifies updates with the project’s signing key. [How updates work](wiki/Getting-started.md#updates).

### Help and development

[Capture and shortcuts](wiki/Capture.md) · [Editing](wiki/Editing.md) · [Sharing and storage](wiki/Sharing.md) · [Troubleshooting](wiki/Troubleshooting.md) · [Build from source](wiki/Building.md)

ZP control is an independent client. Its code is covered by the [MIT license](LICENSE.txt). See [third-party notices](wiki/Third-party.md) for Zipline artwork, fonts, icons and bundled software.
