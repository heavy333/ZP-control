<div align="center">

<img src="resources/mark.png" alt="ZP control logo" width="144" height="144">

# ZP control

[![Latest release](https://img.shields.io/github/v/release/HelpMePleasepls/ZP-control?label=Release&logo=github)](https://github.com/HelpMePleasepls/ZP-control/releases/latest)
[![Windows downloads](https://img.shields.io/github/downloads/HelpMePleasepls/ZP-control/total?label=Downloads&logo=github)](https://github.com/HelpMePleasepls/ZP-control/releases)
[![Last commit](https://img.shields.io/github/last-commit/HelpMePleasepls/ZP-control/main?label=Updated&logo=github)](https://github.com/HelpMePleasepls/ZP-control/commits/main)
[![MIT license](https://img.shields.io/badge/License-MIT-brightgreen)](LICENSE.txt)
[![Read the wiki](https://img.shields.io/badge/Read-Wiki-7058bf?logo=github)](wiki/Home.md)

**[Download for Windows x64](https://github.com/HelpMePleasepls/ZP-control/releases/latest/download/ZP-control-Windows-x64.zip)** · [Getting started](wiki/Getting-started.md) · [Release notes](https://github.com/HelpMePleasepls/ZP-control/releases/latest)

</div>

## Description

ZP control is a Windows app for recording gameplay and sharing clips through your own [Zipline](https://github.com/diced/zipline) server. Save the last few seconds with a shortcut, or record the whole session and drop bookmarks as you play.

![Six local clips in ZP control, with game names, durations and favorites](resources/Clips.png)

### Core features

- Start instant replay when a supported game opens. Set separate shortcuts for 15, 30 and 60 second clips.
- Record a game window or an entire display. Choose your microphone and audio output.
- Turn bookmarks into highlights without cutting up the full recording.
- Trim a clip, scrub through each waveform and adjust the volume of each track.
- Browse your Zipline library, filter by game and edit uploaded videos as new clips.
- Compress a video to a size limit and check upload progress in Transfers.

### Setting up

1. [Download the ZIP](https://github.com/HelpMePleasepls/ZP-control/releases/latest/download/ZP-control-Windows-x64.zip), extract the whole folder and open `ZP control.exe`.
2. Open **Capture** and check your audio settings. **Microphone is on by default.**
3. With a game in focus, press **Ctrl+Shift+F8** to start replay. Press **Ctrl+Shift+F10** to save a clip.

You can record and edit offline. To share, enter your Zipline server address and token in **Settings > Account**. By default, saved replays and exported highlights upload when you connect, including any queued clips. ZP control removes eligible local copies after verification. Review both options in **Settings > Sharing** before connecting.

### Compatibility

Windows 10 or 11 on x64 with the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). Capturing game audio separately requires Windows build 20348 or later. The portable ZIP includes FFmpeg and FFprobe. The executable is unsigned.

### Help and development

[Capture and shortcuts](wiki/Capture.md) · [Editing](wiki/Editing.md) · [Sharing and storage](wiki/Sharing.md) · [Troubleshooting](wiki/Troubleshooting.md) · [Build from source](wiki/Building.md)

ZP control is an independent client. Its code is covered by the [MIT license](LICENSE.txt). See [third-party notices](wiki/Third-party.md) for Zipline artwork, fonts, icons and bundled software.
