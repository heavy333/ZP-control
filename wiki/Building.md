# Build ZP control

## Windows x64

Install [Rust](https://rustup.rs/) and the Visual Studio C++ desktop build tools with a Windows SDK. The standard x64 MSVC toolchain is the easiest starting point. The x64 GNU target also works with a matching MinGW toolchain, GCC and windres. Install WebView2 to run the app.

Run these commands in PowerShell.

```powershell
git clone https://github.com/heavy333/ZP-control.git
Set-Location ZP-control
.\tools\build.ps1 -Test
& '.\build\ZP control\ZP control.exe' --self-check
```

The build uses `Cargo.lock`, copies the x64 WebView2 loader from the locked dependency and downloads Gyan's FFmpeg 9.1 essentials ZIP into `build`. It checks the archive's SHA-256 before extracting the two tools and their notices. You can supply a downloaded archive with `-FFmpegArchive 'C:\Downloads\ffmpeg-9.1-essentials_build.zip'`.

The output folder is `build\ZP control`. Copy the whole folder to run it elsewhere. Omit `-Test` to skip the native tests.

## Windows installer

Install [Inno Setup 7](https://jrsoftware.org/isdl.php). Add its compiler to your PATH or pass the path to `ISCC.exe` as `-InnoCompiler`. The release build uses Inno Setup 7.1.1.

```powershell
.\tools\build.ps1 -Installer -Test
```

This builds the `installed` Cargo feature into `build\installed\ZP control` and produces `build\ZP-control-Setup.exe`. The default build omits the update client. A loose copy of the installed binary will only update when its path and version match the per-user installation registered by Setup.

See [releasing updates](Releasing.md) for the signed manifest format and verification steps. Forks distributing their own installer should use a different app ID, mutex names, project URL and update key.

## UI and tests

The app embeds the interface at compile time. Rebuild after changing `ZPC-ui`. Node.js is optional for building the Windows app. For the JavaScript tests and asset tools, use Node.js 22.13 or later.

```sh
npm ci
npm test
```

`npm run assets` regenerates the Lucide icons, notification artwork, Inter font and Windows icon files from the pinned packages and `resources/mark.svg`.

The desktop integration suite runs on Linux using a debug Rust bridge, a loopback Zipline fixture, Chromium, FFmpeg and FFprobe. Set `CHROMIUM` if the browser is outside `/usr/bin/chromium`. Use an isolated test environment with synthetic media.

```sh
cargo build --locked
npm ci
npm run test:desktop
```

## Repository layout

| Path | Contents |
| --- | --- |
| [ZPControl](../ZPControl) | Rust application, Windows capture, media processing and Zipline API |
| [ZPControl.Setup](../ZPControl.Setup) | Per-user Windows installer and uninstaller |
| [ZPC-ui](../ZPC-ui) | WebView2 interface, editor and media library |
| [ZPControl.Tests](../ZPControl.Tests) | JavaScript tests, generated video and desktop fixtures |
| [resources](../resources) | Icon, screenshots, download instructions and notices |
| [tools](../tools) | Windows build and asset scripts |
| [wiki](Home.md) | Guides distributed with the source |

[Wiki](Home.md)
