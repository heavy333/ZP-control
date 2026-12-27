# Third-party notices

ZP control is distributed under the [MIT license](../LICENSE.txt). Third-party software, fonts and artwork retain their own licenses.

- The app icon adapts [Zipline](https://github.com/diced/zipline) artwork. The colors come from its [Dark Blue theme](https://github.com/diced/zipline/blob/trunk/src/lib/theme/builtins/dark_blue.theme.json). See [Zipline's MIT license](../resources/licenses/Zipline-LICENSE.txt).
- [Inter](../resources/licenses/Inter-LICENSE.txt) and [Lucide](../resources/licenses/Lucide-LICENSE.txt) provide the font and interface icons.
- The x64 WebView2 loader ships with its [license](../resources/licenses/WebView2-LICENSE.txt) and [notices](../resources/licenses/WebView2-NOTICE.txt).
- [Rust dependency notices](../resources/licenses/Rust-Components.txt) and the [option-ext files](../resources/licenses/option-ext) accompany both editions. The installed edition also uses the [update components](../resources/licenses/Update-Components.txt).
- The Windows installer is built with [Inno Setup](https://jrsoftware.org/isinfo.php) by Jordan Russell and Martijn Laan.

## FFmpeg and FFprobe

ZP control runs FFmpeg and FFprobe as separate programs. Each Windows package includes the unmodified executables from [Gyan's 9.1 essentials build](https://github.com/GyanD/codexffmpeg/releases/tag/9.1). The build uses GPLv3. Its license is in `media/LICENSE` and the build configuration and library versions are in `media/README.txt`.

[Download the FFmpeg source archive](https://github.com/heavy333/ZP-control/releases/download/v0.2.1/FFmpeg-9.1-source.tar.gz) or browse [the corresponding FFmpeg revision](https://github.com/FFmpeg/FFmpeg/tree/74e4393595cf2b5857f0da925c4e0dd74ea306e5). See [Gyan's build information](https://www.gyan.dev/ffmpeg/builds/) for upstream details.

[Wiki](Home.md)
