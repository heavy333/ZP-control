# Getting started

## Choose a download

If you already use ZP control, let recordings and transfers finish. Choose **Quit** in the tray before switching editions.

- **[Windows installer](https://github.com/heavy333/ZP-control/releases/latest/download/ZP-control-Setup.exe)** adds ZP control to your Start menu and checks for updates automatically. Setup installs for your Windows account.
- **[Portable ZIP](https://github.com/heavy333/ZP-control/releases/latest/download/ZP-control-Windows-x64.zip)** runs without installation. Extract the complete folder, then open `ZP control.exe`. Keep `WebView2Loader.dll` and the `media` folder next to it.

Both editions use the same local library and preferences in `%LOCALAPPDATA%\Zipline Desktop` on this PC. Switching editions keeps your settings and clips. Windows may show an unknown publisher warning on first launch because the downloads do not have a Windows publisher certificate.

## Updates

The installed edition checks [GitHub Releases](https://github.com/heavy333/ZP-control/releases/latest) once each time the app starts. Restoring the window from the system tray reuses the result. The check sends an ordinary request with the app version. It does not send your server address, access token or clips. The app verifies the release signature, version, file size and SHA-256 before applying an update. Nothing forces a recording or transfer to stop.

Check **Settings > Windows > About** to see your edition and update status. Turn off **Automatic updates** and save to opt out. When an update is available, ZP control downloads it, verifies it, installs it immediately and restarts. Recording and transfers start after this check. If GitHub is unavailable, the current version opens automatically.

The portable edition never checks for updates. To update manually, quit the app and extract the latest ZIP into a fresh folder.

## Uninstall

Quit from the tray. For the installed edition, use **Windows Settings > Apps > Installed apps**. For the portable edition, turn off the File Explorer integration in **Settings > Windows** before quitting, then remove the extracted program folder. Both options leave your recordings and local library in place.

## Save a first clip

Open **Capture**. Recording is off until you start it. The microphone is enabled by default for both replay and manual recording. Clear it in the section you use if you want to leave your voice out, then select **Save changes**.

In **Audio devices**, choose your input and click **Test mic**. Speak for five seconds. Select **Play test**, adjust the [microphone volume](Capture.md#audio-devices) as you listen, then save your changes.

Press **Ctrl+Shift+F8** to start replay. If no game is detected, ZP control captures the whole active display, including notifications. After a few seconds, press **Ctrl+Shift+F10** to save a clip. Press **Ctrl+Shift+F8** again to stop replay. Open **On this PC** to see your clip. If you’ve [changed your shortcuts](Capture.md#instant-replay), use those instead.

## Connect Zipline

Your clips stay on this PC when you connect. Open a clip to trim the video, mute tracks and adjust volume. Choose **Share on Zipline** when you’re ready. To keep the original after sharing, turn off **Remove local clips after verification** under **Settings > Sharing**.

Open **Settings > Account**, enter your server address and API token, then connect. Leave the optional public link address empty if you use the same domain for sharing. **Library** shows your Zipline files.

[Capture and shortcuts](Capture.md) · [Sharing and storage](Sharing.md) · [Wiki](Home.md)
