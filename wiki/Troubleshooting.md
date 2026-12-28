# Troubleshooting

## The app will not open

Run Setup again or extract the complete portable ZIP. Make sure `ZP control.exe`, `WebView2Loader.dll` and the `media` folder are together. Install or repair the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) if necessary. Check the system tray for another running copy.

From PowerShell in the extracted folder, run the offline check.

```powershell
& '.\ZP control.exe' --self-check
```

Read `%LOCALAPPDATA%\Zipline Desktop\Self-check.txt`. This check creates a sample clip, tests the media tools and generates a thumbnail. It skips your screen, microphone, app window and Zipline server.

## An update did not install

Check **Settings > Windows > About**. Make sure **Automatic updates** is on. The installed edition checks once per fresh launch. To run a new check, finish any recording or transfer, quit from the tray and reopen ZP control from Start. If GitHub is unavailable or verification fails, the current installation stays in place. The app retries on its next launch. You can also download the installer manually from [Releases](https://github.com/heavy333/ZP-control/releases/latest).

The portable edition needs a new ZIP for each update. [Choose a download](Getting-started.md#choose-a-download).

## Replay cannot find the game

If the banner shows a display instead of your game, replay is capturing the whole screen. Stop replay and focus the game window. If detection still misses it, open **Capture > Add game** and choose the game executable. You can also pick the window manually. Check **Settings > Shortcuts** for conflicts with other apps.

## Audio is missing

Play the clip and check the player volume, track checkboxes and mute buttons. Each track responds as you adjust it. In Capture, check that the correct microphone and output are selected, then choose **Refresh devices** and **Save changes**. If game audio is unavailable on your Windows version, system audio can include sounds from other apps.

## An upload needs attention

Open **Transfers > Needs attention**. Check the account, connection and file size before retrying. If verification fails after an upload, check Library for an existing copy first. A server that processes videos can change the bytes.

## Report a problem

[Open an issue](https://github.com/heavy333/ZP-control/issues/new/choose) with your Windows version, app version and steps to reproduce it. Remove tokens, private URLs, local paths and identifying details from any logs or images.

[Wiki](Home.md)
