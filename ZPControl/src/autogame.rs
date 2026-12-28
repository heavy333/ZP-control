//! Opt-in, local game discovery. No window titles, process command lines or hooks.
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::Read,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{FILETIME, HWND, LPARAM, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONULL,
    },
    System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetForegroundWindow, GetWindow, GetWindowLongW,
        GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE, GWL_STYLE,
        GW_OWNER, WS_CHILD, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    },
};

// Two system calls outside the windows-sys features enabled by this application.
#[link(name = "dwmapi")]
extern "system" {
    fn DwmGetWindowAttribute(hwnd: HWND, attr: u32, data: *mut u32, bytes: u32) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetDriveTypeW(root: *const u16) -> u32;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DetectedGame {
    pub hwnd: usize,
    pub pid: u32,
    pub started: u64,
    pub exe: String,
    pub name: String,
    pub monitor: usize,
    pub foreground: bool,
}

fn image(pid: u32) -> Option<(String, u64)> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let process = OwnedHandle::from_raw_handle(handle);
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        let mut created = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut len) == 0
            || GetProcessTimes(
                process.as_raw_handle(),
                &mut created,
                &mut exit,
                &mut kernel,
                &mut user,
            ) == 0
        {
            return None;
        }
        let started = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
        Some((String::from_utf16(&path[..len as usize]).ok()?, started))
    }
}

fn owner_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    unsafe {
        if IsWindow(hwnd) == 0 || GetWindowThreadProcessId(hwnd, &mut pid) == 0 {
            return None;
        }
    }
    (pid != 0 && pid != std::process::id()).then_some(pid)
}

// A running session stays pinned even during alt-tab, minimization and title changes.
// Revalidate the HWND owner after looking up the process, which may have exited.
pub(super) fn still_running(game: &DetectedGame) -> bool {
    let hwnd = game.hwnd as HWND;
    owner_pid(hwnd) == Some(game.pid)
        && image(game.pid).is_some_and(|(path, start)| start == game.started && path == game.exe)
        && owner_pid(hwnd) == Some(game.pid)
}

pub(super) fn display_present(monitor: usize) -> bool {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    monitor != 0 && unsafe { GetMonitorInfoW(monitor as HMONITOR, &mut info) != 0 }
}

unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> i32 {
    const DWMWA_CLOAKED: u32 = 14;
    let mut rect = RECT::default();
    let mut cloaked = 0;
    if IsWindowVisible(hwnd) != 0
        && IsIconic(hwnd) == 0
        && GetWindow(hwnd, GW_OWNER).is_null()
        && GetWindowLongW(hwnd, GWL_STYLE) as u32 & (WS_CHILD | WS_DISABLED) == 0
        && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) == 0
        && GetClientRect(hwnd, &mut rect) != 0
        && rect.right >= 320
        && rect.bottom >= 180
        && DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked, size_of::<u32>() as u32) >= 0
        && cloaked == 0
    {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if !monitor.is_null() {
            if let Some(pid) = owner_pid(hwnd) {
                let windows = &mut *(param as *mut Vec<(usize, u32, usize)>);
                windows.push((hwnd as usize, pid, monitor as usize));
            }
        }
    }
    1
}

#[derive(Default)]
pub(super) struct GameScanner {
    refreshed: Option<Instant>,
    steam_libraries: HashSet<String>,
    installs: HashMap<String, String>,
}

impl GameScanner {
    pub(super) fn scan(&mut self, custom: &[String]) -> Option<Vec<DetectedGame>> {
        let mut windows = Vec::<(usize, u32, usize)>::new();
        // Synchronous enumeration. Perform all executable/manifest I/O outside the callback.
        // A failed enumeration must never look like an empty desktop.
        if unsafe { EnumWindows(Some(collect), &mut windows as *mut _ as LPARAM) } == 0 {
            return None;
        }
        Some(self.identify(windows, custom))
    }

    // A manual recording needs only the selected HWND. Never pick another
    // game simply because it's running or currently in the foreground.
    pub(super) fn selected(hwnd: usize, custom: &[String]) -> Option<String> {
        let pid = owner_pid(hwnd as HWND)?;
        Self::default().identify(vec![(hwnd, pid, 0)], custom).pop().map(|g| g.name)
    }

    fn identify(&mut self, windows: Vec<(usize, u32, usize)>, custom: &[String]) -> Vec<DetectedGame> {
        if windows.is_empty() {
            return Vec::new();
        }
        let custom: HashSet<_> = custom.iter().filter_map(|s| normalized(s)).collect();
        if self.refreshed.is_none_or(|t| t.elapsed() >= Duration::from_secs(180)) {
            self.installs.clear();
            self.steam_libraries.clear();
            if let Ok(data) = std::env::var("ProgramData") {
                let folder = Path::new(&data).join(r"Epic\EpicGamesLauncher\Data\Manifests");
                read_manifests(&folder, "item", |_, text| {
                    if let Some((root, name)) = epic_install(text) {
                        self.installs.insert(root, name);
                    }
                });
            }
            self.refreshed = Some(Instant::now());
        }
        let foreground = unsafe { GetForegroundWindow() } as usize;
        let mut games = Vec::new();
        let mut images = HashMap::new();
        for (hwnd, pid, monitor) in windows {
            let Some((exe, started)) = images.entry(pid).or_insert_with(|| image(pid)).as_ref()
            else {
                continue;
            };
            let Some(path) = normalized(exe) else {
                continue;
            };
            // Only inspect a Steam library if a visible executable lives in it.
            if let Some((base, _)) = path.split_once(r"\steamapps\common\") {
                if self.steam_libraries.len() < 16 && self.steam_libraries.insert(base.to_owned()) {
                    let folder = format!(r"{base}\steamapps");
                    read_manifests(Path::new(&folder), "acf", |file, text| {
                        if let Some((dir, name)) = steam_install(file, text) {
                            self.installs.insert(format!(r"{base}\steamapps\common\{dir}"), name);
                        }
                    });
                }
            }
            if let Some(name) = self.recognize(&path, exe, &custom) {
                if owner_pid(hwnd as HWND) == Some(pid) {
                    games.push(DetectedGame {
                        hwnd,
                        pid,
                        started: *started,
                        exe: exe.clone(),
                        name,
                        monitor,
                        foreground: hwnd == foreground,
                    });
                }
            }
        }
        // Preserve EnumWindows z-order among background games.
        games.sort_by_key(|game| !game.foreground);
        games
    }

    fn recognize(&self, path: &str, original: &str, custom: &HashSet<String>) -> Option<String> {
        let exe = Path::new(path);
        let stem = exe.file_name()?.to_str()?.strip_suffix(".exe")?;
        if stem.is_empty() || stem.eq_ignore_ascii_case("edlaunch") || excluded(stem) {
            return None;
        }
        let explicit = custom.contains(path);
        for parent in exe.ancestors().skip(1) {
            if let Some(name) = self.installs.get(parent.to_str()?) {
                return Some(name.clone());
            }
            if let Some(dir) = parent.file_name().and_then(|d| d.to_str()) {
                if !explicit && excluded(dir) {
                    return None;
                }
            }
        }
        if stem == "robloxplayerbeta" && roblox_player(path) {
            return Some("Roblox".into());
        }
        // A custom selection grants recognition, not precedence over a store's title.
        // Frontier's standalone launcher uses a versioned Products subdirectory.
        if stem == "elitedangerous64" && (explicit || path
            .rsplit_once(r"\products\elite-dangerous-")
            .and_then(|(_, tail)| tail.strip_suffix(r"\elitedangerous64.exe"))
            .is_some_and(|version| !version.is_empty()
                && version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')))
        {
            return Some("Elite Dangerous".into());
        }
        // Narrow publisher-specific signatures. No generic "Games" folder match.
        for (suffix, name) in [
            (r"\riot games\league of legends\game\league of legends.exe", "League of Legends"),
            (r"\valorant\live\shootergame\binaries\win64\valorant-win64-shipping.exe", "VALORANT"),
            (r"\world of warcraft\_retail_\wow.exe", "World of Warcraft"),
            (r"\world of warcraft\_classic_\wowclassic.exe", "World of Warcraft Classic"),
            (r"\genshin impact game\genshinimpact.exe", "Genshin Impact"),
        ] {
            if path.ends_with(suffix) {
                return Some(name.to_string());
            }
        }
        // Keep the installed folder's capitalization. The normalized path is
        // deliberately lowercase and is only suitable for comparisons.
        for (root, marker) in [("xboxgames", r"\content\"), ("gog games", r"\")] {
            if let Some((_, tail)) = path.split_once(&format!(r"\{root}\")) {
                if let Some((name, _)) = tail.split_once(marker) {
                    if !name.contains('\\') {
                        let folder = original.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".")
                            .skip_while(|p| !p.eq_ignore_ascii_case(root)).nth(1)?;
                        if let Some(title) = label(folder) {
                            return Some(title);
                        }
                    }
                }
            }
        }
        if explicit {
            return executable_title(Path::new(original).file_stem()?.to_str()?);
        }
        None
    }
}

// Only used for a user-selected executable with no known store/publisher title.
fn executable_title(stem: &str) -> Option<String> {
    let lower = stem.to_ascii_lowercase();
    let stem = ["-win64-shipping", "-win32-shipping", "-shipping", "-win64", "-win32", "_x64"]
        .iter().find_map(|suffix| lower.strip_suffix(*suffix).map(|s| &stem[..s.len()]))
        .unwrap_or(stem);
    let mut title = String::new();
    for word in stem.split([' ', '-', '_']).filter(|s| !s.is_empty()) {
        let mut chars = word.chars().peekable();
        let mut previous: Option<char> = None;
        while let Some(c) = chars.next() {
            let boundary = previous.is_none_or(|p| c.is_uppercase()
                && (p.is_lowercase() || p.is_ascii_digit()
                    || (p.is_uppercase() && chars.peek().is_some_and(|n| n.is_lowercase()))));
            if boundary && !title.is_empty() {
                title.push(' ');
            }
            if previous.is_none() {
                title.extend(c.to_uppercase());
            } else {
                title.push(c);
            }
            previous = Some(c);
        }
    }
    label(&title)
}

// Local, absolute Windows paths only. Never resolve a supplied path on disk.
fn normalized(raw: &str) -> Option<String> {
    let path = raw.trim().trim_matches('"').replace('/', r"\");
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    if !path.as_bytes().first()?.is_ascii_alphabetic() || path.get(1..3)? != r":\" {
        return None;
    }
    let mut result = path[..2].to_lowercase();
    for piece in path[3..].split('\\') {
        if piece.is_empty() || piece == "." {
            continue;
        }
        if piece.ends_with(['.', ' ']) || piece.contains([':', '"', '*', '?', '<', '>', '|'])
            || piece.chars().any(char::is_control)
        {
            return None;
        }
        result.push('\\');
        result.push_str(&piece.to_lowercase());
    }
    (result.len() > 2).then_some(result)
}

// Roblox player builds are direct children of a versioned bootstrapper folder.
fn roblox_player(path: &str) -> bool {
    let Some((parent, file)) = path.rsplit_once('\\') else {
        return false;
    };
    if file != "robloxplayerbeta.exe" {
        return false;
    }
    let Some((parent, version)) = parent.rsplit_once('\\') else {
        return false;
    };
    if version.len() != 24
        || !version.starts_with("version-")
        || !version[8..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return false;
    }
    let Some((root, versions)) = parent.rsplit_once('\\') else {
        return false;
    };
    if versions != "versions" {
        return false;
    }
    let Some((drive, tail)) = root.split_once('\\') else {
        return false;
    };
    if drive.len() != 2 || drive.as_bytes()[1] != b':' {
        return false;
    }
    if matches!(tail, r"program files\roblox" | r"program files (x86)\roblox") {
        return true;
    }
    let Some((user, tail)) = tail
        .strip_prefix(r"users\")
        .and_then(|tail| tail.split_once('\\'))
    else {
        return false;
    };
    if user.is_empty() {
        return false;
    }
    let Some(bootstrapper) = tail.strip_prefix(r"appdata\local\") else {
        return false;
    };
    !bootstrapper.contains('\\') && matches!(bootstrapper, "roblox" | "bloxstrap" | "fishstrap")
}

fn excluded(value: &str) -> bool {
    let key: String = value.chars().filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase()).collect();
    matches!(
        key.as_str(),
        "steam" | "steamservice" | "steamvr" | "galaxyclient" | "goggalaxy"
        | "eadesktop" | "eaapp" | "origin" | "ubisoftconnect" | "uplay" | "battlenet"
        | "riotclientservices" | "leagueclient" | "leagueclientux" | "epicgames"
        | "chrome" | "msedge" | "msedgewebview2" | "firefox" | "opera" | "brave"
        | "explorer" | "notepad" | "cmd" | "powershell" | "pwsh" | "discord"
        | "obs" | "obs32" | "obs64" | "blender" | "aseprite" | "krita"
        | "wallpaper32" | "wallpaper64" | "losslessscaling" | "we"
        | "tools" | "sdk" | "config" | "settings" | "update" | "install"
        | "zpcontrol" | "ffmpeg" | "ffprobe" | "rundll32" | "applicationframehost"
    ) || key.starts_with("zipline") || key.starts_with("unins")
        || [
            "launcher", "helper", "updater", "patcher", "crashreport", "crashpad",
            "crashhandler", "overlay", "anticheat", "battleye", "redist", "installer",
            "setup", "dedicatedserver", "wallpaperengine", "obsstudio", "benchmark",
            "configuration", "editor", "steamworks", "webview", "bootstrapper",
        ].iter().any(|word| key.contains(*word))
        || key.ends_with("server") || key.ends_with("utility")
}

fn label(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.contains(['/', '\\']) || value.chars().any(char::is_control)
        || excluded(value)
    {
        return None;
    }
    Some(value.chars().take(100).collect())
}

// Bound directory entries, file count and bytes. Never recurse, read from a UNC
// share or follow manifest files that are symlinks.
fn read_manifests(folder: &Path, extension: &str, mut visit: impl FnMut(&str, &str)) {
    let Some(path) = folder.to_str().and_then(normalized) else {
        return;
    };
    let root = [path.as_bytes()[0] as u16, b':' as u16, b'\\' as u16, 0];
    const DRIVE_FIXED: u32 = 3;
    if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
        return;
    }
    let Ok(files) = fs::read_dir(folder) else {
        return;
    };
    let mut budget = 8 * 1024 * 1024usize;
    for entry in files.take(2048).flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some(extension)
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut bytes = Vec::new();
        const LIMIT: usize = 256 * 1024;
        let result = file.take(budget.min(LIMIT + 1) as u64).read_to_end(&mut bytes);
        budget -= bytes.len();
        if budget == 0 {
            break;
        }
        if result.is_ok() && bytes.len() <= LIMIT {
            if let (Some(name), Ok(text)) = (
                path.file_name().and_then(|s| s.to_str()),
                std::str::from_utf8(&bytes),
            ) {
                visit(name, text.trim_start_matches('\u{feff}'));
            }
        }
    }
}

fn epic_install(text: &str) -> Option<(String, String)> {
    let doc: serde_json::Value = serde_json::from_str(text).ok()?;
    if doc["bIsIncompleteInstall"] == true || doc["bIsApplication"] == false {
        return None;
    }
    if let Some(categories) = doc["AppCategories"].as_array() {
        if !categories.iter().any(|c| c == "games" || c == "game") {
            return None;
        }
    }
    let launch = doc["LaunchExecutable"].as_str()?.to_lowercase();
    if !launch.ends_with(".exe") || launch.contains(':') || launch.contains("..") {
        return None;
    }
    let root = normalized(doc["InstallLocation"].as_str()?)?;
    let name = label(doc["DisplayName"].as_str()?)?;
    Some((root, name))
}

// Steam writes one quoted key/value pair per line. Only trust AppState's
// top-level fields, never an embedded dependency's install directory.
fn steam_install(file: &str, text: &str) -> Option<(String, String)> {
    let id = file.strip_prefix("appmanifest_")?.strip_suffix(".acf")?;
    if id.parse::<u32>().ok()? == 0 {
        return None;
    }
    let mut lines = text.lines().map(str::trim).filter(|s| !s.is_empty());
    if !lines.next()?.eq_ignore_ascii_case("\"AppState\"") || lines.next()? != "{" {
        return None;
    }
    let mut name = None;
    let mut dir = None;
    let mut app_id = None;
    for line in lines {
        if matches!(line, "{" | "}") {
            break;
        }
        let mut fields = line.split('"');
        let (Some(key), Some(value)) = (fields.nth(1), fields.nth(1)) else {
            continue;
        };
        match key.to_ascii_lowercase().as_str() {
            "appid" => app_id = Some(value),
            "installdir" => dir = Some(value),
            "name" => name = Some(value),
            _ => {}
        }
    }
    let dir = dir?;
    if app_id? != id || dir.contains(':') || dir == "." || dir == ".." {
        return None;
    }
    label(dir)?;
    Some((dir.to_lowercase(), label(name?)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recognize(scanner: &GameScanner, path: &str, paths: &[&str]) -> Option<String> {
        let custom = paths.iter().filter_map(|s| normalized(s)).collect();
        scanner.recognize(&normalized(path)?, path, &custom)
    }

    #[test]
    fn exact_custom_paths_ignore_case_and_separator_style() {
        let scanner = GameScanner::default();
        let custom = &[r"D:/Árcade/./MyGame.exe"];
        assert_eq!(
            recognize(&scanner, r"\\?\d:\árcade\MyGame.EXE", custom).as_deref(),
            Some("My Game")
        );
        for path in [
            r"D:\Other\MyGame.exe",
            r"D:\Árcade2\MyGame.exe",
            r"D:\Árcade\MyGame.exe.bak",
            r"D:\Árcade\..\MyGame.exe",
            r"MyGame.exe",
            r"D:MyGame.exe",
            r"\\server\games\MyGame.exe",
        ] {
            assert_eq!(recognize(&scanner, path, custom), None);
        }
    }

    #[test]
    fn titles_use_verified_layouts_and_custom_executable_fallbacks() {
        let scanner = GameScanner::default();
        for path in [
            r"D:\Frontier\Products\elite-dangerous-odyssey-64\EliteDangerous64.exe",
            r"E:\EDLaunch\Products\elite-dangerous-64\EliteDangerous64.exe",
        ] {
            assert_eq!(recognize(&scanner, path, &[]).as_deref(), Some("Elite Dangerous"));
        }
        for (path, title) in [
            (r"D:\Games\EliteDangerous64.exe", "Elite Dangerous"),
            (r"D:\Games\SkyRacer-Win64-Shipping.exe", "Sky Racer"),
            (r"D:\Games\VRKart_world.exe", "VR Kart World"),
        ] {
            assert_eq!(recognize(&scanner, path, &[]), None);
            assert_eq!(recognize(&scanner, path, &[path]).as_deref(), Some(title));
        }
        assert!(recognize(&scanner, r"D:\Products\elite-dangerous-64\tools\EliteDangerous64.exe", &[]).is_none());
        assert!(recognize(&scanner, r"D:\Products\elite-dangerous-64\Other.exe", &[]).is_none());
    }

    #[test]
    fn edlaunch_executable_is_excluded_but_edlaunch_folders_are_not() {
        let mut scanner = GameScanner::default();
        scanner.installs.insert(
            r"e:\steam\steamapps\common\elite dangerous".into(),
            "Elite Dangerous".into(),
        );
        let main = r"E:\Steam\steamapps\common\Elite Dangerous\Products\elite-dangerous-odyssey-64\EliteDangerous64.exe";
        assert_eq!(recognize(&scanner, main, &[]).as_deref(), Some("Elite Dangerous"));

        for path in [
            r"E:\Steam\steamapps\common\Elite Dangerous\EDLaunch.exe",
            r"E:\Steam\steamapps\common\Elite Dangerous\eDlAuNcH.ExE",
            r"D:\Games\EDLaunch.exe",
        ] {
            assert_eq!(recognize(&scanner, path, &[]), None, "{path}");
            assert_eq!(recognize(&scanner, path, &[path]), None, "{path}");
        }

        for path in [
            r"E:\Steam\steamapps\common\Elite Dangerous\EDLaunch\Products\elite-dangerous-64\EliteDangerous64.exe",
            r"E:\EDLaunch\Products\elite-dangerous-odyssey-64\EliteDangerous64.exe",
        ] {
            assert_eq!(recognize(&scanner, path, &[]).as_deref(), Some("Elite Dangerous"));
        }
    }

    #[test]
    fn helpers_and_tools_do_not_trigger_even_with_an_explicit_path() {
        let scanner = GameScanner::default();
        for stem in [
            "Zipline-Clips", "ZP control", "Launcher", "CrashReportClient", "GameUpdater", "steamwebhelper",
            "GameOverlayUI", "EasyAntiCheat", "chrome", "obs64", "Wallpaper64", "LosslessScaling",
        ] {
            let path = format!(r"C:\GOG Games\Title\{stem}.exe");
            assert_eq!(recognize(&scanner, &path, &[&path]), None, "{stem}");
        }
    }

    #[test]
    fn steam_requires_the_matching_app_and_excludes_utilities() {
        let manifest = "\"AppState\"\n{\n\"appid\" \"42\"\n\"name\" \"My Game\"\n\
            \"installdir\" \"MyGame\"\n\"InstalledDepots\"\n{\n\"installdir\" \"other\"\n}\n}";
        let parse = |text: &str| steam_install("appmanifest_42.acf", text);
        let (dir, name) = parse(manifest).unwrap();
        assert_eq!(dir, "mygame");
        assert!(parse(&manifest.replace("42", "43")).is_none());
        assert!(parse(&manifest.replace("MyGame", r"..\other")).is_none());
        assert!(parse(&manifest.replace("My Game", "Wallpaper Engine")).is_none());
        let mut scanner = GameScanner::default();
        let exe = r"E:\steamapps\common\MyGame\bin\game.exe";
        assert!(recognize(&scanner, exe, &[]).is_none());
        scanner.installs.insert(format!(r"e:\steamapps\common\{dir}"), name);
        assert_eq!(recognize(&scanner, exe, &[]).as_deref(), Some("My Game"));
        assert_eq!(recognize(&scanner, exe, &[exe]).as_deref(), Some("My Game"));
        assert!(recognize(&scanner, &exe.replace("MyGame", "MyGame2"), &[]).is_none());
        assert!(recognize(&scanner, &exe.replace("bin", "Tools"), &[]).is_none());
    }

    #[test]
    fn epic_manifest_matches_nested_game_in_a_custom_location() {
        let text = r#"{"InstallLocation":"D:/Custom/Island","DisplayName":"Island",
            "AppCategories":["games"],"LaunchExecutable":"bin/Island.exe"}"#;
        let (root, name) = epic_install(text).unwrap();
        let mut scanner = GameScanner::default();
        scanner.installs.insert(root, name);
        let exe = r"D:\Custom\Island\Bin\Win64\Island-Win64-Shipping.exe";
        assert_eq!(recognize(&scanner, exe, &[]).as_deref(), Some("Island"));
        assert!(recognize(&scanner, &exe.replace("Island", "Island2"), &[]).is_none());
        assert!(epic_install(&text.replace("games", "applications")).is_none());
        assert!(epic_install(&text.replace("D:/Custom/Island", "D:/")).is_none());
        assert!(epic_install("{}").is_none());
    }

    #[test]
    fn known_layouts_are_specific_to_the_game_store_or_publisher() {
        let scanner = GameScanner::default();
        for path in [
            r"C:\XboxGames\MyGame\Content\Game.exe",
            r"D:\GOG Games\MyGame\bin\Game.exe",
            r"E:\Riot Games\League of Legends\Game\League of Legends.exe",
        ] {
            assert!(recognize(&scanner, path, &[]).is_some(), "{path}");
        }
        for path in [
            r"C:\XboxGames\MyGame\Game.exe",
            r"C:\Games\MyGame\Game.exe",
            r"C:\not GOG Games\MyGame\Game.exe",
            r"C:\Downloads\League of Legends.exe",
        ] {
            assert!(recognize(&scanner, path, &[]).is_none(), "{path}");
        }
    }

    #[test]
    fn roblox_player_accepts_only_verified_install_layouts() {
        let scanner = GameScanner::default();
        for path in [
            r"C:\Users\Example\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\Bloxstrap\Versions\version-0123456789abcdef\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\Roblox\Versions\version-ffffffffffffffff\RobloxPlayerBeta.exe",
            r"C:\Program Files\Roblox\Versions\version-0123456789abcdef\RobloxPlayerBeta.exe",
            r"D:\Program Files (x86)\Roblox\Versions\version-fedcba9876543210\RobloxPlayerBeta.exe",
            r"\\?\C:/Users/Example/AppData/Local/Fishstrap/Versions/version-52CE6B53B208434F/RobloxPlayerBeta.exe",
        ] {
            assert_eq!(recognize(&scanner, path, &[]).as_deref(), Some("Roblox"), "{path}");
        }
    }

    #[test]
    fn roblox_player_rejects_other_executables_and_malformed_layouts() {
        let scanner = GameScanner::default();
        let root = r"C:\Users\Example\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434f";
        for exe in [
            "RobloxStudioBeta.exe",
            "RobloxPlayerLauncher.exe",
            "RobloxPlayerInstaller.exe",
            "RobloxCrashHandler.exe",
            "Fishstrap.exe",
            "Bloxstrap.exe",
        ] {
            let path = format!(r"{root}\{exe}");
            assert_eq!(recognize(&scanner, &path, &[]), None, "{path}");
        }
        for path in [
            r"C:\Users\Example\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434f0\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434g\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\Fishstrap\Versions\version52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434f\tools\RobloxPlayerBeta.exe",
            r"C:\Games\Fishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Games\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Users\Example\Other\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Downloads\Bloxstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\MyFishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\Fishstrap\Versions2\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Users\Example\AppData\Local\Fishstrap2\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Program Files\Roblox2\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:\Program Files (x86)2\Roblox\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"\\server\share\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"\\?\UNC\server\share\AppData\Local\Fishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"Fishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
            r"C:Fishstrap\Versions\version-52ce6b53b208434f\RobloxPlayerBeta.exe",
        ] {
            assert_eq!(recognize(&scanner, path, &[]), None, "{path}");
        }
    }
}
