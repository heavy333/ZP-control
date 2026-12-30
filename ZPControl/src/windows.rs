use crate::{
    api::text,
    core::{safe_name, uid, Core, Events},
    media::{copy_unique, unique_file, Cancel, Temp, Tools},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use clipboard_win::{formats, get_clipboard, set_clipboard_string};
use global_hotkey::{hotkey::HotKey, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Weak,
    },
    thread,
    time::{Duration, Instant},
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Theme, Window, WindowBuilder},
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
};
use windows_sys::Win32::{
    Foundation::{LocalFree, HWND, LPARAM, RECT},
    Graphics::Gdi::{EnumDisplayMonitors, MonitorFromWindow, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY},
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible,
    },
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};
use wry::{
    DragDropEvent, MemoryUsageLevel, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
};

// Keep a private job handle per tool. If the app exits unexpectedly, Windows stops
// the encoder too, even when it is recording without an audio input pipe.
pub fn guard_process(child: &mut std::process::Child) -> Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    let result = (|| -> Result<OwnedHandle> {
        unsafe {
            let handle = CreateJobObjectW(ptr::null(), ptr::null());
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let job = OwnedHandle::from_raw_handle(handle);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || (AssignProcessToJobObject(handle, child.as_raw_handle()) == 0
                    && child.try_wait()?.is_none())
            {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(job)
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result.context("Could not start a supervised media process")
}
pub fn alert(message: &str) {
    MessageDialog::new()
        .set_title("ZP control")
        .set_description(message)
        .set_level(MessageLevel::Error)
        .show();
}
fn confirm(message: &str, yes: &str) -> bool {
    match MessageDialog::new()
        .set_title("ZP control")
        .set_level(MessageLevel::Warning)
        .set_buttons(MessageButtons::OkCancelCustom(yes.into(), "Cancel".into()))
        .set_description(message)
        .show()
    {
        MessageDialogResult::Ok => true,
        MessageDialogResult::Custom(label) => label == yes,
        _ => false,
    }
}
fn dpapi(mut data: Vec<u8>, encrypt: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // DPAPI allocates the output with LocalAlloc. Only copy it on success.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}
pub fn protect(token: &str, server: &str) -> Result<String> {
    Ok(STANDARD.encode(dpapi(serde_json::to_vec(&(server, token))?, true)?))
}
pub fn unprotect(secret: &str, server: &str) -> Result<String> {
    let (url, token): (String, String) =
        serde_json::from_slice(&dpapi(STANDARD.decode(secret)?, false)?)?;
    ensure!(url == server, "Reconnect to your server.");
    Ok(token)
}
pub fn explorer(enable: bool) -> Result<()> {
    let reg = RegKey::predef(HKEY_CURRENT_USER);
    let key = r"Software\Classes\*\shell\ZiplineDesktop";
    if enable {
        let exe = std::env::current_exe()?.to_string_lossy().to_string();
        let (k, _) = reg.create_subkey(key)?;
        k.set_value("", &"Upload to Zipline")?;
        k.set_value("Icon", &exe)?;
        let (sub, _) = k.create_subkey("command")?;
        sub.set_value("", &format!("\"{exe}\" --zipline-file \"%1\""))?;
    } else if reg.open_subkey(key).is_ok() {
        reg.delete_subkey_all(key)?;
    }
    Ok(())
}
fn explorer_exe() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
        .join("explorer.exe")
}
pub fn reveal(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && path.exists(),
        "The file was moved or deleted."
    );
    std::process::Command::new(explorer_exe())
        .arg("/select,")
        .arg(path)
        .spawn()?;
    Ok(())
}
unsafe extern "system" fn window_cb(hwnd: HWND, p: LPARAM) -> i32 {
    let items = &mut *(p as *mut Vec<Value>);
    if IsWindowVisible(hwnd) != 0 {
        let mut process_id = 0;
        GetWindowThreadProcessId(hwnd, &mut process_id);
        if process_id == std::process::id() {
            return 1;
        }
        let mut buf = [0u16; 512];
        let mut r = RECT::default();
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), 512);
        if n > 0 && GetClientRect(hwnd, &mut r) != 0 && r.right >= 160 && r.bottom >= 90 {
            let name = String::from_utf16_lossy(&buf[..n as usize]);
            if name != "Program Manager" {
                items.push(json!({"id":format!("hwnd:{}",hwnd as usize),"name":name,"width":r.right,"height":r.bottom,"kind":"Window"}))
            }
        }
    }
    1
}
unsafe extern "system" fn monitor_cb(m: HMONITOR, _: HDC, r: *mut RECT, p: LPARAM) -> i32 {
    let items = &mut *(p as *mut Vec<Value>);
    let region = *r;
    items.push(json!({"id":format!("hmonitor:{}",m as usize),"name":format!("Display {}",items.len()+1),"width":region.right-region.left,"height":region.bottom-region.top,"kind":"Monitor"}));
    1
}
pub fn sources() -> Value {
    let mut list = Vec::<Value>::new();
    // Both callbacks are synchronous and only borrow this vector for the call.
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(monitor_cb),
            &mut list as *mut _ as isize,
        );
        EnumWindows(Some(window_cb), &mut list as *mut _ as isize);
    }
    json!(list)
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct GameWindow {
    source: String,
    title: String,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct GameProfile {
    name: String,
    matcher: String,
}

#[cfg(test)]
impl GameProfile {
    fn new(name: &str, matcher: &str) -> Option<Self> {
        let name = name.trim();
        let matcher = matcher.trim().to_lowercase();
        (!name.is_empty() && !matcher.is_empty()).then(|| Self {
            name: name.to_owned(),
            matcher,
        })
    }
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct MatchedWindow {
    title: String,
    profile: String,
}

#[cfg(test)]
fn replay_profiles(settings: &Value) -> Vec<GameProfile> {
    let global = settings["offerReplay"].as_bool();
    if global == Some(false) {
        return Vec::new();
    }
    settings["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|profile| profile["offerReplay"] == true && profile["enabled"] != false)
        .filter_map(|profile| {
            GameProfile::new(
                profile["name"].as_str()?,
                profile["match"].as_str()?,
            )
        })
        .collect()
}

#[cfg(test)]
fn matching_profile<'a>(title: &str, profiles: &'a [GameProfile]) -> Option<&'a GameProfile> {
    let title = title.trim().to_lowercase();
    profiles
        .iter()
        .find(|profile| title.contains(&profile.matcher))
}

#[cfg(test)]
#[derive(Default)]
struct ReplayOffers {
    // source id -> profile name; entries live only while that opening matches.
    seen: HashMap<String, String>,
    offered: Option<String>,
}

#[cfg(test)]
impl ReplayOffers {
    fn tracking(&self) -> bool {
        self.offered.is_some() || !self.seen.is_empty()
    }

    fn update(
        &mut self,
        enabled: bool,
        capturing: bool,
        windows: &[GameWindow],
        profiles: &[GameProfile],
    ) -> Vec<Value> {
        let mut events = Vec::new();
        let current: HashMap<String, MatchedWindow> = if enabled {
            windows
                .iter()
                .filter_map(|window| {
                    let profile = matching_profile(&window.title, profiles)?;
                    Some((
                        window.source.clone(),
                        MatchedWindow {
                            title: window.title.clone(),
                            profile: profile.name.clone(),
                        },
                    ))
                })
                .collect()
        } else {
            HashMap::new()
        };
        let offered_valid = self.offered.as_ref().is_some_and(|source| {
            current.get(source).is_some_and(|window| {
                self.seen
                    .get(source)
                    .is_some_and(|profile| profile == &window.profile)
            })
        });
        if !offered_valid && self.offered.take().is_some() {
            events.push(Value::Null);
        }
        self.seen.retain(|source, profile| {
            current.get(source).is_some_and(|window| {
                window.profile.as_str() == profile.as_str()
            })
        });
        if capturing {
            if self.offered.take().is_some() {
                events.push(Value::Null);
            }
            // A capture claims every matching opening until that window closes.
            for (source, window) in &current {
                self.seen.insert(source.clone(), window.profile.clone());
            }
            return events;
        }
        if self.offered.is_some() {
            return events;
        }
        let next = windows.iter().find_map(|window| {
            let matched = current.get(&window.source)?;
            (!self.seen.contains_key(&window.source)).then_some((window, matched))
        });
        if let Some((window, matched)) = next {
            self.seen
                .insert(window.source.clone(), matched.profile.clone());
            self.offered = Some(window.source.clone());
            events.push(json!({
                "source": window.source.clone(),
                "sourceName": matched.title.clone(),
                "profile": matched.profile.clone(),
            }));
        }
        events
    }
}

#[path = "autogame.rs"]
mod autogame;
#[path = "replay_hud.rs"]
mod replay_hud;
#[path = "side_buttons.rs"]
mod side_buttons;
use autogame::DetectedGame;
use replay_hud::Hud;
use side_buttons::Buttons;

fn custom_games(auto: &Value) -> Vec<String> {
    auto["games"].as_array().into_iter().flatten()
        .filter_map(Value::as_str).map(str::to_owned).collect()
}

pub(crate) fn name_selected_game(
    mut cfg: crate::capture::Config,
    settings: &Value,
) -> crate::capture::Config {
    if cfg.game.trim().is_empty() {
        if let Some(hwnd) = cfg.source.strip_prefix("hwnd:").and_then(|id| id.parse().ok()) {
            cfg.game = autogame::GameScanner::selected(hwnd, &custom_games(&settings["autoReplay"]))
                .unwrap_or_default();
        }
    }
    cfg
}

fn automatic_config(settings: &Value, game: &DetectedGame, available: &Value) -> Result<crate::capture::Config> {
    let auto = &settings["autoReplay"];
    ensure!(auto["enabled"] == true, "Automatic replay is off.");
    let source = match auto["mode"].as_str() {
        Some("game") if game.hwnd != 0 => format!("hwnd:{}", game.hwnd),
        Some("desktop") if game.monitor != 0 => format!("hmonitor:{}", game.monitor),
        _ => bail!("Open the game window or choose another display."),
    };
    let selected = available.as_array()
        .and_then(|list| list.iter().find(|item| item["id"] == source))
        .context("The game window or display is no longer available. Choose it again in Capture.")?;
    let mut cfg: crate::capture::Config = serde_json::from_value(settings["capture"].clone())?;
    cfg.source = source;
    cfg.source_name = if auto["mode"] == "game" {
        game.name.clone()
    } else {
        selected["name"].as_str().context("Windows couldn't identify the display.")?.into()
    };
    cfg.game = game.name.clone();
    cfg.replay = true;
    cfg.system = auto["sound"] == true;
    cfg.game_only = cfg.system && auto["mode"] == "game";
    cfg.mic = auto["mic"] == true;
    crate::capture::validate_extra_audio(&cfg.extra_audio)?;
    Ok(cfg)
}

const GAME_CHANGED: &str = "The game window changed. Try again or choose a source in Capture.";
const DISPLAY_CHANGED: &str = "The display is unavailable. Choose a display in Capture and try again.";
const SCAN_FAILED: &str = "Windows couldn't check for games. Try again or choose a source in Capture.";

#[derive(Clone, Copy)]
enum ManualReplayTarget<'a> {
    Game(&'a DetectedGame),
    Desktop(usize),
}

fn manual_replay_target(
    games: &[DetectedGame],
    foreground: usize,
    display: impl FnOnce() -> usize,
) -> Result<ManualReplayTarget<'_>> {
    // Desktop capture is only a manual choice after a successful, empty scan.
    // Never widen capture when a game is ambiguous or has just disappeared.
    if games.is_empty() {
        let monitor = display();
        ensure!(monitor != 0, "{DISPLAY_CHANGED}");
        return Ok(ManualReplayTarget::Desktop(monitor));
    }
    ensure!(
        foreground != 0 && games.iter().all(|game| {
            game.hwnd != 0 && game.foreground == (game.hwnd == foreground)
        }),
        "{GAME_CHANGED}"
    );
    if let Some(game) = games.iter().find(|game| game.foreground) {
        return Ok(ManualReplayTarget::Game(game));
    }
    ensure!(
        games.len() == 1,
        "Several games are open. Switch to the game you want or select it in Capture."
    );
    Ok(ManualReplayTarget::Game(&games[0]))
}

fn manual_replay_config(
    settings: &Value,
    target: ManualReplayTarget<'_>,
    available: &Value,
) -> Result<crate::capture::Config> {
    let (source, game, missing) = match target {
        ManualReplayTarget::Game(game) => (format!("hwnd:{}", game.hwnd), game.name.as_str(), GAME_CHANGED),
        ManualReplayTarget::Desktop(monitor) => (format!("hmonitor:{monitor}"), "", DISPLAY_CHANGED),
    };
    let selected = available
        .as_array()
        .and_then(|list| list.iter().find(|item| item["id"] == source))
        .context(missing)?;
    let mut cfg: crate::capture::Config = serde_json::from_value(settings["capture"].clone())?;
    cfg.source = source;
    cfg.source_name = selected["name"].as_str().filter(|s| !s.is_empty()).context(missing)?.into();
    cfg.game = game.into();
    cfg.replay = true;
    let auto = &settings["autoReplay"];
    cfg.system = auto["sound"] == true;
    cfg.game_only = cfg.system && matches!(target, ManualReplayTarget::Game(_));
    cfg.mic = auto["mic"] == true;
    crate::capture::validate_extra_audio(&cfg.extra_audio)?;
    Ok(cfg)
}

fn valid_target(game: &DetectedGame, auto: &Value) -> bool {
    autogame::still_running(game)
        && (auto["mode"] == "game"
            || (auto["mode"] == "desktop" && autogame::display_present(game.monitor)))
}

// Claim each process opening once, including when a manual recording is in progress.
// A focus change, a stopped replay or a failed encoder must never trigger another start.
#[derive(Default)]
struct AutomaticReplay {
    scanner: Option<autogame::GameScanner>,
    seen: HashMap<(u32, u64), DetectedGame>,
    active: Option<(String, DetectedGame, Value)>,
}

impl AutomaticReplay {
    fn claim(&mut self, games: Vec<DetectedGame>, idle: bool) -> Option<DetectedGame> {
        let mut next = None;
        for game in games {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                self.seen.entry((game.pid, game.started))
            {
                if idle && next.is_none() {
                    next = Some(game.clone());
                }
                slot.insert(game);
            }
        }
        next
    }

    fn poll(&mut self, app: &Arc<Core>, settings: &Value) {
        let auto = &settings["autoReplay"];
        let mut manually_stopped = false;
        if let Some((token, game, expected)) = &self.active {
            if app.auto_replay_token().as_ref() == Some(token) {
                if auto == expected && valid_target(game, auto) {
                    return;
                }
                if let Err(e) = app.stop_auto_replay(token) {
                    app.note(&format!("Could not stop automatic replay. {e}"));
                    return;
                }
            } else {
                manually_stopped = true;
            }
            self.active = None;
        }
        if auto["enabled"] != true {
            self.seen.clear();
            self.scanner = None;
            return;
        }
        let custom = custom_games(auto);
        let Some(games) = self.scanner.get_or_insert_with(Default::default).scan(&custom) else {
            return;
        };
        self.seen.retain(|key, game| {
            games.iter().any(|g| (g.pid, g.started) == *key) || autogame::still_running(game)
        });
        let idle = !manually_stopped && app.capture.lock().is_none();
        let Some(game) = self.claim(games, idle) else { return };
        let start = automatic_config(settings, &game, &sources()).and_then(|cfg| {
            app.start_auto_replay(cfg, auto, || {
                !app.closing.load(Ordering::Acquire) && valid_target(&game, auto)
            })
        });
        match start {
            Ok(token) => self.active = Some((token, game, auto.clone())),
            Err(e) => app.note(&format!("Automatic replay could not start. {e}")),
        }
    }
}

fn poll_replay_offers(app: &Arc<Core>) -> thread::JoinHandle<()> {
    let weak: Weak<Core> = Arc::downgrade(app);
    thread::spawn(move || {
        let mut automatic = AutomaticReplay::default();
        let mut enabled = true;
        loop {
            if enabled {
                thread::park_timeout(Duration::from_secs(2));
            } else {
                // Saving preferences unparks this worker. No timer is needed
                // while automatic replay is disabled.
                thread::park();
                enabled = true;
            }
            let Some(app) = weak.upgrade() else { break };
            if app.closing.load(Ordering::Acquire) {
                continue;
            }
            let settings = {
                let Some(data) = app.data.try_lock() else { continue };
                data.settings.clone()
            };
            automatic.poll(&app, &settings);
            enabled = automatic.active.is_some() || settings["autoReplay"]["enabled"] == true;
        }
    })
}

fn paste(app: &Core) -> Result<Vec<Value>> {
    if let Ok(files) = get_clipboard::<Vec<String>, _>(formats::FileList) {
        if !files.is_empty() {
            return app.ingest(files.into_iter().map(PathBuf::from).collect(), false, "");
        }
    }
    let bytes = get_clipboard::<Vec<u8>, _>(formats::Bitmap)
        .map_err(|_| anyhow!("Copy an image or file first, or drop files into your library."))?;
    let key = uid();
    let tmp = Temp(app.cache.join(format!(".zipline-{key}.bmp")));
    fs::write(&tmp.0, bytes)?;
    let out = app.clips.join(format!("Clipboard {}.png", &key[..10]));
    let mut c = app.tools.ffmpeg();
    c.arg("-i")
        .arg(&tmp.0)
        .args(["-frames:v", "1", "-n"])
        .arg(&out);
    crate::media::run(c, 30, &Cancel::default(), |_| {})?;
    app.ingest(vec![out], false, "")
}
fn replay_shortcut_config(app: &Core, v: &Value) -> Result<Value> {
    ensure!(v.is_object(), "Start replay expects a capture config or null.");
    let mut cfg = v.clone();
    if cfg.get("extraAudio").is_none() {
        cfg["extraAudio"] = app.data.lock().settings["capture"]
            .get("extraAudio")
            .cloned()
            .unwrap_or_else(|| json!([]));
    }
    let extras: Vec<crate::capture::AudioDevice> =
        serde_json::from_value(cfg["extraAudio"].clone())?;
    crate::capture::validate_extra_audio(&extras)?;
    cfg["replay"] = json!(true);
    Ok(cfg)
}
fn start_replay_shortcut(app: &Arc<Core>, v: &Value) -> Result<Value> {
    ensure!(app.capture.lock().is_none(), "Stop the current capture first.");
    if v.is_object() {
        let cfg = replay_shortcut_config(app, v)?;
        return app.capture_action("record", &cfg);
    }
    ensure!(v.is_null(), "Start replay expects a capture config or null.");
    let settings = app.data.lock().settings.clone();
    let custom = custom_games(&settings["autoReplay"]);
    let mut scanner = autogame::GameScanner::default();
    let games = scanner.scan(&custom).context(SCAN_FAILED)?;
    let foreground = unsafe { GetForegroundWindow() };
    let target = manual_replay_target(&games, foreground as usize, || unsafe {
        // With no foreground window Windows returns the primary monitor.
        MonitorFromWindow(foreground, MONITOR_DEFAULTTOPRIMARY) as usize
    })?;
    let cfg = manual_replay_config(&settings, target, &sources())?;
    // Pin the original target through startup. The record path also verifies
    // the source ID and name against a fresh enumeration under the capture lock.
    let current_games = scanner.scan(&custom).context(SCAN_FAILED)?;
    match target {
        ManualReplayTarget::Game(game) => ensure!(
            current_games.iter().any(|current| {
                current.hwnd == game.hwnd
                    && current.pid == game.pid
                    && current.started == game.started
                    && current.exe == game.exe
            }) && autogame::still_running(game),
            "{GAME_CHANGED}"
        ),
        ManualReplayTarget::Desktop(monitor) => {
            ensure!(current_games.is_empty(), "{GAME_CHANGED}");
            ensure!(autogame::display_present(monitor), "{DISPLAY_CHANGED}");
        }
    }
    app.capture_action("record", &serde_json::to_value(&cfg)?)
}

pub fn handle(app: &Arc<Core>, op: &str, v: Value) -> Result<Value> {
    let id = v.as_str().unwrap_or_default();
    match op {
        "startReplayShortcut" => return start_replay_shortcut(app, &v),
        "import" => {
            let files = FileDialog::new()
                .set_title("Add to your library")
                .pick_files()
                .unwrap_or_default();
            return Ok(json!(app.ingest(files, false, "")?));
        }
        "paste" => return Ok(json!(paste(app)?)),
        "pickGame" => {
            let Some(path) = FileDialog::new()
                .set_title("Choose the game's .exe file")
                .add_filter("Windows game", &["exe"])
                .pick_file()
            else {
                return Ok(Value::Null);
            };
            ensure!(
                path.is_absolute()
                    && matches!(path.components().next(), Some(std::path::Component::Prefix(p))
                        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
                    && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                    && path.is_file(),
                "Choose a local .exe file."
            );
            return Ok(json!(path.to_str().context("ZP control couldn't read the name of this file or folder.")?));
        }
        "chooseWatch" => {
            return Ok(json!(FileDialog::new()
                .set_title("Watch a recordings folder")
                .pick_folder()))
        }
        "folder" => {
            let path = match id {
                "export" => &app.exports,
                "cache" => &app.cache,
                _ => &app.clips,
            };
            std::process::Command::new(explorer_exe())
                .arg(path)
                .spawn()?;
        }
        "reveal" => reveal(&app.local(id)?.file)?,
        "copy" => {
            ensure!(
                (id.starts_with("https://") || id.starts_with("http://")) && id.len() < 8192,
                "Choose a valid web link to copy."
            );
            set_clipboard_string(id).map_err(|_| anyhow!("The clipboard is busy. Try copying the link again."))?;
        }
        "download" => {
            let _guard = app.config_lock.lock();
            let f = app.remote(id)?;
            let Some(dest) = FileDialog::new()
                .set_title("Save from Zipline")
                .set_file_name(safe_name(text(&f, "name")?))
                .save_file()
            else {
                return Ok(Value::Null);
            };
            ensure!(
                !dest.exists(),
                "Choose a new file to avoid overwriting an original."
            );
            let tmp = Temp(dest.with_file_name(format!(".zipline-{}.part", uid())));
            let mut file = unique_file(&tmp.0)?;
            let mut response = app.connection()?.raw(text(&f, "remoteId")?, None)?;
            std::io::copy(&mut response, &mut file)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            if fs::hard_link(&tmp.0, &dest).is_err() {
                copy_unique(&tmp.0, &dest)?
            }
            reveal(&dest)?;
        }
        _ => bail!("Unknown command."),
    }
    Ok(Value::Null)
}
fn png() -> Result<(Vec<u8>, u32, u32)> {
    let d = png::Decoder::new(Cursor::new(include_bytes!("../../resources/mark.png")));
    let mut r = d.read_info()?;
    let mut img = vec![0; r.output_buffer_size().context("Icon too large")?];
    let info = r.next_frame(&mut img)?;
    Ok((img, info.width, info.height))
}
fn allowed(url: &str) -> bool {
    matches!(
        url,
        "http://zipline.localhost/"
            | "http://zipline.localhost"
            | "zipline://localhost/"
            | "zipline://localhost"
    )
}
fn web_request(
    app: &Core,
    req: wry::http::Request<Vec<u8>>,
) -> Result<wry::http::Response<Vec<u8>>> {
    let route = req.uri().path();
    let mut b = wry::http::Response::builder()
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store")
        .header("Referrer-Policy", "no-referrer");
    let body = if route.starts_with("/media/") {
        let res = app.serve(
            route,
            req.headers().get("range").and_then(|v| v.to_str().ok()),
        )?;
        for (k, v) in res.headers {
            b = b.header(k, v)
        }
        b = b
            .status(res.status)
            .header("Content-Security-Policy", "default-src 'none'");
        res.body
    } else {
        let (mime, bytes): (&str, &[u8]) = match route {
            "/" => (
                "text/html; charset=utf-8",
                include_bytes!("../../ZPC-ui/index.html"),
            ),
            "/app.css" => ("text/css", include_bytes!("../../ZPC-ui/app.css")),
            "/limiter.js" => ("text/javascript", include_bytes!("../../ZPC-ui/limiter.js")),
            "/mixer.js" => ("text/javascript", include_bytes!("../../ZPC-ui/mixer.js")),
            "/sequence.js" => ("text/javascript", include_bytes!("../../ZPC-ui/sequence.js")),
            "/merge-tray.js" => ("text/javascript", include_bytes!("../../ZPC-ui/merge-tray.js")),
            "/sequence-editor.js" => ("text/javascript", include_bytes!("../../ZPC-ui/sequence-editor.js")),
            "/sequence-bridge.js" => ("text/javascript", include_bytes!("../../ZPC-ui/sequence-bridge.js")),
            "/microphone.js" => ("text/javascript", include_bytes!("../../ZPC-ui/microphone.js")),
            "/selection.js" => ("text/javascript", include_bytes!("../../ZPC-ui/selection.js")),
            "/app.js" => ("text/javascript", include_bytes!("../../ZPC-ui/app.js")),
            "/plan.js" => ("text/javascript", include_bytes!("../../ZPC-ui/plan.js")),
            "/icons.js" => ("text/javascript", include_bytes!("../../ZPC-ui/icons.js")),
            "/inter.woff2" => ("font/woff2", include_bytes!("../../ZPC-ui/inter.woff2")),
            "/banners.png" => ("image/png", include_bytes!("../../ZPC-ui/banners.png")),
            "/mark.svg" => ("image/svg+xml", include_bytes!("../../resources/mark.svg")),
            "/dusk.svg" => ("image/svg+xml", include_bytes!("../../ZPC-ui/dusk.svg")),
            _ => bail!("Unknown asset."),
        };
        b = b.header("Content-Type", mime);
        bytes.to_vec()
    };
    Ok(b.header("Content-Length", body.len())
        .body(if req.method() == "HEAD" { vec![] } else { body })?)
}
fn webview(
    window: &Window,
    context: &mut WebContext,
    core: Arc<Core>,
    started: Arc<AtomicBool>,
) -> Result<WebView> {
    let files = core.clone();
    let events = core.clone();
    let view=WebViewBuilder::new_with_web_context(context)
        .with_asynchronous_custom_protocol("zipline".into(),move|_,req,responder|{
            let app=files.clone();
            thread::spawn(move||{
                let response=web_request(&app,req).unwrap_or_else(|_|wry::http::Response::builder().status(404).body(Vec::new()).unwrap());
                responder.respond(response)
            });
        })
        .with_url("zipline://localhost/")
        .with_navigation_handler(|url|allowed(&url))
        .with_new_window_req_handler(|_,_|wry::NewWindowResponse::Deny)
        .with_background_color((14,17,24,255))
        .with_devtools(false).with_browser_accelerator_keys(false).with_default_context_menus(false)
        .with_drag_drop_handler(move|event|{
            match event{
                DragDropEvent::Enter{..}=>(events.event)("drag",json!(true)),
                DragDropEvent::Leave=>(events.event)("drag",json!(false)),
                DragDropEvent::Drop{paths,..}=>{
                    (events.event)("drag",json!(false));
                    if !started.load(Ordering::Acquire) {
                        let _ = incoming(&events.home, paths);
                        return true;
                    }
                    let app=events.clone();
                    thread::spawn(move||pick(&app,paths));
                }
                _=>{}
            }
            true
        })
        .with_ipc_handler(move|request|{
            if !allowed(&request.uri().to_string())||request.body().len()>256*1024{return}
            let Ok(msg)=serde_json::from_str::<Value>(request.body())else{return};
            let Some(id)=msg["id"].as_u64()else{return};
            let Some(op)=msg["op"].as_str().map(str::to_string)else{return};
            // Preserve focus/blur ordering. Only the event loop owns the hotkey manager.
            if op=="shortcutCapture" {
                (core.event)("shortcutCapture",json!({"id":id,"active":msg["value"]["active"]==true}));
                return;
            }
            // Register and cancel in WebView message order. The worker can
            // then open the microphone without blocking the UI thread.
            if op == "cancelMicrophoneTest" {
                let response = match core.handle(&op, msg["value"].clone()) {
                    Ok(data) => json!({"id":id,"data":data}),
                    Err(e) => json!({"id":id,"error":format!("{e:#}")}),
                };
                (core.event)("reply", response);
                return;
            }
            let mic = (op == "testMicrophone").then(|| core.reserve_mic_test(&msg["value"]));
            let app=core.clone();
            thread::spawn(move||{
                let result = match mic {
                    Some(test) => test.and_then(|t| app.run_mic_test(t)),
                    None => app.handle(&op, msg["value"].clone()),
                };
                let response = match result {
                    Ok(data) => json!({"id":id,"data":data}),
                    Err(e) if op=="startReplayShortcut" || op=="replay" => {
                        let title = if op=="replay" { "Replay couldn't be saved" } else { "Replay didn't start" };
                        json!({"id":id,"error":format!("{e:#}"),"replayError":title})
                    }
                    Err(e) => json!({"id":id,"error":format!("{e:#}")}),
                };
                (app.event)("reply",response);
            });
        }).build(window).map_err(|e|anyhow!("Cannot open the WebView2 window. Install Microsoft Edge WebView2 Runtime and retry. {e}"))?;
    Ok(view)
}
fn pick(app: &Core, files: Vec<PathBuf>) {
    match app.ingest(files, false, "") {
        Ok(added) if !added.is_empty() => (app.event)("picked", json!(added)),
        Ok(_) => app.note("Drop files or select a watch folder in Settings."),
        Err(e) => app.note(&e.to_string()),
    }
}
fn app_in_foreground() -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(
            windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow(),
            &mut pid,
        );
        pid == std::process::id()
    }
}

fn register(
    app: &Core,
    manager: &GlobalHotKeyManager,
    keys: &mut Vec<(HotKey, String)>,
    buttons: &mut Buttons,
) {
    for (k, _) in keys.drain(..) {
        let _ = manager.unregister(k);
    }
    let prefs = app.data.lock().settings.clone();
    buttons.configure(&prefs);
    let mut errors = Vec::new();
    for (name, cmd) in [
        ("recordKey", "record"),
        ("replayKey", "replay"),
        ("libraryKey", "library"),
        ("pasteKey", "paste"),
        ("replay15Key", "replay15"),
        ("replay30Key", "replay30"),
        ("replay60Key", "replay60"),
        ("bookmarkKey", "bookmark"),
        ("startReplayKey", "startReplay"),
    ] {
        let Some(key) = prefs[name].as_str().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        if side_buttons::is_side(key) {
            continue;
        }
        if let Ok(hot) = key.parse::<HotKey>() {
            if manager.register(hot).is_ok() {
                keys.push((hot, cmd.into()));
                continue;
            }
        }
        errors.push(key.to_string());
    }
    let warning = if errors.is_empty() {
        String::new()
    } else {
        format!("ZP control couldn't use {}. Choose another shortcut in Settings.", errors.join(", "))
    };
    *app.key_error.lock() = warning.clone();
    if !warning.is_empty() {
        app.note(&warning)
    }
}
fn show(window: &Window, view: &WebView) {
    let _ = view.set_memory_usage_level(MemoryUsageLevel::Normal);
    window.set_minimized(false);
    window.set_visible(true);
    let _ = view.set_visible(true);
    window.set_focus();
    deliver(view, "shown", &Value::Null);
}
fn deliver(view: &WebView, kind: &str, value: &Value) {
    let code = format!("window.receiveZipline?.({},{})", json!(kind), value);
    let _ = view.evaluate_script(&code);
}
fn shortcut_length(action: &str) -> Option<Value> {
    match action {
        "replay" => Some(Value::Null),
        "replay15" => Some(json!({"seconds":15})),
        "replay30" => Some(json!({"seconds":30})),
        "replay60" => Some(json!({"seconds":60})),
        _ => None,
    }
}

fn dispatch_shortcut(core: &Arc<Core>, window: &Window, view: &WebView, action: &str) {
    // The WebView can be throttled or paged out while gaming. A replay
    // shortcut can go straight to the same worker used by the visible UI.
    if !window.is_visible() || window.is_minimized() {
        if let Some(request) = shortcut_length(action) {
            let app = core.clone();
            thread::spawn(move || {
                if let Err(e) = app.handle("replay", request) {
                    app.notify("Replay couldn't be saved", &e.to_string());
                    app.note(&e.to_string());
                }
            });
            return;
        }
    }
    if matches!(
        action,
        "replay" | "replay15" | "replay30" | "replay60" | "bookmark" | "startReplay"
    ) {
        deliver(view, "action", &json!(action));
    } else {
        (core.event)("action", json!(action));
    }
}

fn incoming(home: &Path, files: Vec<PathBuf>) -> Result<()> {
    let boxdir = home.join("inbox");
    fs::create_dir_all(&boxdir)?;
    let tmp = boxdir.join(uid());
    fs::write(&tmp, serde_json::to_vec(&files)?)?;
    fs::rename(&tmp, tmp.with_extension("json"))?;
    Ok(())
}
fn poll_inbox(app: &Arc<Core>) {
    let weak = Arc::downgrade(app);
    let path = app.home.join("inbox");
    thread::spawn(move || {
        loop {
            let _ = fs::create_dir_all(&path);
            // Subscribe first so a second launch cannot race the initial scan.
            let watcher = crate::changes::Directory::open(&path);
            loop {
                let Some(app) = weak.upgrade() else { return };
                if let Ok(files) = fs::read_dir(&path) {
                    for entry in files.flatten() {
                        let file = entry.path();
                        if file.extension().is_none_or(|e| e != "json")
                            || !entry
                                .metadata()
                                .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
                        {
                            continue;
                        }
                        let Ok(bytes) = fs::read(&file) else { continue };
                        let _ = fs::remove_file(file);
                        if let Ok(paths) = serde_json::from_slice::<Vec<PathBuf>>(&bytes) {
                            (app.event)("show", Value::Null);
                            if !paths.is_empty() {
                                pick(&app, paths)
                            }
                        }
                    }
                }
                drop(app);
                match watcher.as_ref().and_then(|watch| watch.wait(30_000)) {
                    Some(true) => continue,
                    Some(false) => break,
                    None => {
                        thread::sleep(Duration::from_millis(650));
                        break;
                    }
                }
            }
        }
    });
}
fn record_label(capture: &Value) -> &'static str {
    if capture.is_null() {
        "Start recording"
    } else if capture["replay"] == true {
        "Stop replay"
    } else {
        "Stop and save recording"
    }
}

fn tray_capture_action(capture: &Value) -> Option<&'static str> {
    match capture["replay"].as_bool() {
        Some(true) => Some("replay"),
        Some(false) => Some("bookmark"),
        None => None,
    }
}

pub fn start() -> Result<()> {
    let base = directories::BaseDirs::new().context("Windows local data folder unavailable.")?;
    let home = base.data_local_dir().join("Zipline Desktop");
    fs::create_dir_all(&home)?;
    let videos = directories::UserDirs::new()
        .and_then(|d| d.video_dir().map(Path::to_path_buf))
        .unwrap_or_else(|| base.home_dir().join("Videos"))
        .join("Zipline");
    let exe = std::env::current_exe()?
        .parent()
        .context("Executable path unavailable.")?
        .to_owned();
    let tools = Tools::from_dir(&exe.join("media"));
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--self-check")
    {
        return crate::diagnostics::run_checks(&tools, &home);
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("open.lock"))?;
    let files = if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--zipline-file")
    {
        std::env::args_os()
            .skip(2)
            .map(PathBuf::from)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if let Err(e) = file.try_lock() {
        match e {
            fs::TryLockError::WouldBlock => return incoming(&home, files),
            _ => bail!("Cannot open the local library. {e}"),
        }
    }
    #[cfg(feature = "installed")]
    let running_guard = crate::updates::running_guard()?;
    // A verified update restarts the process. Preserve the initial Explorer request.
    #[cfg(feature = "installed")]
    let files = if !files.is_empty() {
        incoming(&home, files)?;
        Vec::<PathBuf>::new()
    } else {
        files
    };
    let mut context = WebContext::new(Some(home.join("WebView2")));
    let event_loop = EventLoopBuilder::<(String, Value)>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let events: Events = Arc::new(move |name, data| {
        let _ = proxy.send_event((name.to_owned(), data));
    });
    let core = Core::new(home.clone(), videos, tools, events.clone())?;
    if core.data.lock().settings["context"] == true {
        let _ = explorer(true);
    }
    let (rgba, w, h) = png()?;
    let icon = tao::window::Icon::from_rgba(rgba.clone(), w, h).map_err(|e| anyhow!("{e}"))?;
    let window = WindowBuilder::new()
        .with_title("ZP control")
        .with_theme(Some(Theme::Dark))
        .with_window_icon(Some(icon))
        .with_min_inner_size(LogicalSize::new(920., 620.))
        .with_inner_size(LogicalSize::new(1360., 850.))
        .build(&event_loop)
        .map_err(|e| anyhow!("Could not open a window. {e}"))?;
    let started = Arc::new(AtomicBool::new(false));
    let view = webview(&window, &mut context, core.clone(), started.clone())?;
    let manager = GlobalHotKeyManager::new().map_err(|e| anyhow!("{e}"))?;
    let mut hud = Hud::new();
    let mut buttons = Buttons::new();
    let mut keys = Vec::new();
    let hp = events.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        if e.state == HotKeyState::Pressed {
            hp("shortcut", json!(e.id))
        }
    }));
    let menu = Menu::new();
    let record_item = MenuItem::with_id("record", record_label(&Value::Null), true, None);
    let start_replay_item = MenuItem::with_id("startReplay", "Start replay", true, None);
    let save_replay_item = MenuItem::with_id("replay", "Save replay", false, None);
    let bookmark_item = MenuItem::with_id("bookmark", "Add bookmark", false, None);
    let mut capture_menu_action: Option<&'static str> = Some("startReplay");
    for item in [
        MenuItem::with_id("library", "Open library", true, None),
        MenuItem::with_id("import", "Import files…", true, None),
        MenuItem::with_id("paste", "Paste from clipboard", true, None),
        MenuItem::with_id("capture", "Capture studio", true, None),
        record_item.clone(),
        start_replay_item.clone(),
        MenuItem::with_id("settings", "Settings", true, None),
        MenuItem::with_id("quit", "Quit ZP control", true, None),
    ] {
        menu.append(&item)
            .map_err(|e| anyhow!("Couldn't create the tray menu. {e}"))?;
    }
    let mut active_icon = rgba.clone();
    for px in active_icon.chunks_exact_mut(4) {
        if px[1] > 88 {
            px[0] = 255;
            px[1] = 80;
            px[2] = 108;
        }
    }
    let live_icon = tray_icon::Icon::from_rgba(active_icon, w, h).map_err(|e| anyhow!("{e}"))?;
    let ti = tray_icon::Icon::from_rgba(rgba, w, h).map_err(|e| anyhow!("{e}"))?;
    let tray = TrayIconBuilder::new()
        .with_icon(ti.clone())
        .with_menu(Box::new(menu.clone()))
        .with_tooltip("ZP control")
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| anyhow!("Couldn't add ZP control to the system tray. {e}"))?;
    let mp = events.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        mp("action", json!(e.id.0))
    })));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if matches!(
            e,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            events("show", Value::Null)
        }
    }));
    #[cfg(feature = "installed")]
    let mut startup = crate::updates::Startup::default();
    let mut ready = false;
    let mut files = Some(files);
    let mut tray_tip = false;
    let mut shortcut_deadline: Option<Instant> = None;
    let mut side_button_deadline = Instant::now() + Duration::from_millis(10);
    let mut replay_monitor = None;
    event_loop.run(move|event,_,control|{
        let _keep=(&file,&context);
        #[cfg(feature = "installed")]
        let _running = &running_guard;
        let now = Instant::now();
        let lost_focus = matches!(&event, Event::WindowEvent {
            event: WindowEvent::Focused(false) | WindowEvent::CloseRequested, ..
        });
        if shortcut_deadline.is_some_and(|end| lost_focus || now >= end) {
            shortcut_deadline = None;
            register(&core,&manager,&mut keys,&mut buttons);
            side_button_deadline=now+Duration::from_millis(10);
        }
        *control=match shortcut_deadline{
            Some(end)=>ControlFlow::WaitUntil(end),
            None if buttons.enabled()=>ControlFlow::WaitUntil(side_button_deadline),
            None=>ControlFlow::Wait,
        };
        match event{
            Event::WindowEvent{event:WindowEvent::CloseRequested,..}=>{
                if !ready {
                    core.closing.store(true,Ordering::Release);
                    *control=ControlFlow::Exit;
                    return;
                }
                let close_to_tray = core.data.lock().settings["tray"] == true;
                let capturing = core.capture.lock().is_some();
                if close_to_tray || capturing || core.replay_save.is_locked() || !core.workers.lock().is_empty(){
                    core.cancel_mic_test();
                    deliver(&view,"hidden",&Value::Null);window.set_visible(false);let _=view.set_visible(false);let _=view.set_memory_usage_level(MemoryUsageLevel::Low);
                    if !tray_tip{core.notify("ZP control is still running","Use the tray menu to reopen or quit.");tray_tip=true;}
                }else{(core.event)("action",json!("quit"))}
            }
            Event::UserEvent((topic,value))=>match topic.as_str(){
                #[cfg(feature = "installed")]
                "startupFinished"=>{
                    if !ready && startup.finish(&core, &exe, &value) {
                        core.closing.store(true, Ordering::Release);
                        *control=ControlFlow::Exit;
                    }
                }
                "startupProgress" if ready=>{}
                "action" if !ready=>{
                    if value=="quit"{
                        core.closing.store(true,Ordering::Release);
                        *control=ControlFlow::Exit;
                    }else{show(&window,&view)}
                }
                "reply"=>{
                    let initial = !ready && value["data"]["library"].is_array();
                    #[cfg(feature = "installed")]
                    if initial && startup.begin(&core, &exe, &value) {return}
                    if initial {
                        let mut model=value;
                        ready=true;
                        started.store(true,Ordering::Release);
                        register(&core,&manager,&mut keys,&mut buttons);
                        model["data"]["hotkeyError"]=json!(*core.key_error.lock());
                        deliver(&view,"reply",&model);
                        core.start_background();
                        poll_inbox(&core);
                        replay_monitor=Some(poll_replay_offers(&core));
                        if let Some(paths)=files.take().filter(|v|!v.is_empty()){let app=core.clone();thread::spawn(move||pick(&app,paths));}
                        if !core.tools.ff.exists()||!core.tools.probe.exists(){core.note("The media folder is missing. Run Setup again or extract the complete ZIP.");}
                    } else if let Some(title) = value["replayError"].as_str() {
                        // Only suppress the in-app error if the overlay accepted it.
                        let settings = core.data.lock().settings.clone();
                        let shown = hud.notify(&json!({"title":title,"body":value["error"]}), &settings);
                        let mut reply = value;
                        reply["notified"] = json!(shown);
                        deliver(&view,"reply",&reply);
                    } else {
                        deliver(&view,"reply",&value);
                    }
                }
                "shortcutCapture"=>{
                    if value["active"]==true && app_in_foreground() {
                        for (key,_) in keys.drain(..) {
                            let _=manager.unregister(key);
                        }
                        let end=Instant::now()+Duration::from_secs(30);
                        shortcut_deadline=Some(end);
                        *control=ControlFlow::WaitUntil(end);
                    } else if shortcut_deadline.take().is_some() {
                        register(&core,&manager,&mut keys,&mut buttons);
                        side_button_deadline=Instant::now()+Duration::from_millis(10);
                        *control=if buttons.enabled(){ControlFlow::WaitUntil(side_button_deadline)}else{ControlFlow::Wait};
                    }
                    deliver(&view,"reply",&json!({"id":value["id"],"data":shortcut_deadline.is_some()}));
                }
                "preferences"=>{
                    if let Some(worker)=&replay_monitor { worker.thread().unpark(); }
                    let settings_value=core.data.lock().settings.clone();
                    let capture_value={
                        let capture=core.capture.lock();
                        capture.as_ref().map(|c|c.status()).unwrap_or(Value::Null)
                    };
                    hud.update(&capture_value,&settings_value);
                    if shortcut_deadline.is_none(){
                        register(&core,&manager,&mut keys,&mut buttons);
                        side_button_deadline=Instant::now()+Duration::from_millis(10);
                        *control=if buttons.enabled(){ControlFlow::WaitUntil(side_button_deadline)}else{ControlFlow::Wait};
                    }else{
                        buttons.configure(&settings_value);
                    }
                },
                "shortcut"=>if let Some((_,action))=keys.iter().find(|(k,_)|Some(k.id() as u64)==value.as_u64()){
                    dispatch_shortcut(&core,&window,&view,action);
                },
                "show"=>show(&window,&view),
                "action" if value=="startReplay"=>{
                    let enabled=core.capture.lock().is_none();
                    start_replay_item.set_enabled(enabled);
                    if enabled{deliver(&view,"action",&value);}
                }
                "action" if value=="replay" || value=="bookmark"=>{
                    // Capture may have changed while the tray menu was open.
                    let allowed=core.capture.lock().as_ref().and_then(|c|tray_capture_action(&c.status()));
                    if let Some(action) = allowed.filter(|a| Some(*a)==value.as_str()) {
                        dispatch_shortcut(&core,&window,&view,action);
                    }
                }
                "action" if value=="quit"=>{
                    if core.closing.load(Ordering::Acquire){return}
                    let current=core.capture.lock().as_ref().map(|c|c.status()["replay"]==true);
                    let warning=match current{
                        Some(true)=>"You'll lose any replay footage you haven't saved. Active transfers will stop.",
                        Some(false)=>"ZP control will save your recording on this PC. Active transfers will stop.",
                        None=>"Active transfers will stop. Check Cloud before retrying interrupted uploads."
                    };
                    if (current.is_some()||!core.workers.lock().is_empty())&&!confirm(&format!("Quit ZP control? {warning}"),"Quit"){return}
                    core.closing.store(true,Ordering::Release);
                    let app=core.clone();
                    window.set_title("ZP control · Finishing up…");
                    thread::spawn(move||{
                        for cancel in app.workers.lock().values(){cancel.store(true,Ordering::Relaxed)}
                        app.cancel_mic_test();
                        app.drop_playback(None);
                        if app.capture.lock().is_some(){
                            if let Err(e)=app.capture_action("stopCapture",&Value::Null){
                                (app.event)("shutdownError",json!(format!("Could not finish saving. {e:#}")));return
                            }
                        }
                        // An in-flight replay owns its packets even after capture stops.
                        // Let the save finish before flushing state and exiting.
                        let _saved = app.replay_save.lock();
                        for _ in 0..20{if app.workers.lock().is_empty(){break}thread::sleep(Duration::from_millis(100));}
                        match app.save(){
                            Ok(())=>(app.event)("exit",Value::Null),
                            Err(e)=>(app.event)("shutdownError",json!(format!("Could not save your library. {e:#}")))
                        }
                    });
                }
                "shutdownError"=>{
                    alert(value.as_str().unwrap_or("Could not save."));
                    show(&window,&view);window.set_title("ZP control");
                    core.closing.store(false,Ordering::Release);
                }
                "exit"=>{
                    *control=ControlFlow::Exit;
                }
                "action"=>{
                    if value!="record" || core.capture.lock().is_none(){show(&window,&view)}
                    deliver(&view,"action",&value);
                }
                "replaySaved"=>{
                    let settings_value=core.data.lock().settings.clone();
                    if let Some(shown) = hud.saved(&settings_value) {
                        deliver(&view, "replayFeedback", &json!(shown));
                    }
                    if replay_sound_enabled(&settings_value) {
                        play_replay_sound();
                    }
                }
                "notify"=>{
                    let settings_value=core.data.lock().settings.clone();
                    let fallback = value["title"] == "Replay saved" && !hud.has_replay();
                    let shown = hud.notify(&value,&settings_value);
                    if fallback {
                        deliver(&view, "replayFeedback", &json!(shown));
                    }
                }
                "clipboard"=>if set_clipboard_string(value.as_str().unwrap_or_default()).is_err(){core.note("The clipboard is busy. Copy your link from Transfers.")},
                "capture"=>{
                    let settings_value=core.data.lock().settings.clone();
                    hud.update(&value,&settings_value);
                    record_item.set_text(record_label(&value));
                    let action=tray_capture_action(&value);
                    let visible_action=if value.is_null(){Some("startReplay")}else{action};
                    start_replay_item.set_enabled(visible_action==Some("startReplay"));
                    save_replay_item.set_enabled(visible_action==Some("replay"));
                    bookmark_item.set_enabled(visible_action==Some("bookmark"));
                    if capture_menu_action!=visible_action{
                        let item_for=|action|match action{
                            Some("startReplay")=>Some(&start_replay_item),
                            Some("replay")=>Some(&save_replay_item),
                            Some("bookmark")=>Some(&bookmark_item),
                            _=>None,
                        };
                        if item_for(capture_menu_action).map_or(true,|item|menu.remove(item).is_ok()){
                            capture_menu_action=None;
                            if item_for(visible_action).map_or(true,|item|menu.insert(item,5).is_ok()){
                                capture_menu_action=visible_action;
                            }
                        }
                        if capture_menu_action!=visible_action{
                            start_replay_item.set_enabled(false);
                            save_replay_item.set_enabled(false);
                            bookmark_item.set_enabled(false);
                        }
                    }
                    let label=if value.is_null(){"ZP control"}else if value["replay"]==true{"ZP control · Replay active"}else{"ZP control · Recording"};
                    let _=tray.set_icon(Some(if value.is_null(){ti.clone()}else{live_icon.clone()}));
                    let _=tray.set_tooltip(Some(label));deliver(&view,"capture",&value);
                }
                _=>deliver(&view,&topic,&value),
            },
            Event::MainEventsCleared=>{
                if shortcut_deadline.is_none()&&buttons.enabled()&&Instant::now()>=side_button_deadline{
                    for action in buttons.poll(){
                        dispatch_shortcut(&core,&window,&view,action);
                    }
                    side_button_deadline=Instant::now()+Duration::from_millis(10);
                    *control=ControlFlow::WaitUntil(side_button_deadline);
                }
            }
            _=>{}
        }
    })
}
fn replay_sound_enabled(settings: &Value) -> bool {
    settings["replaySound"] != false
}

fn play_replay_sound() {
    use win_api::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT, SND_SYSTEM};
    // Use the system sounds volume and respect a disabled Windows sound scheme.
    unsafe {
        let _ = PlaySoundW(
            windows_core::w!("SystemAsterisk"),
            None,
            SND_ALIAS | SND_ASYNC | SND_SYSTEM | SND_NODEFAULT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_sound_is_independent_of_notifications() {
        for notify in [true, false] {
            assert!(replay_sound_enabled(&json!({"notify": notify})));
            assert!(replay_sound_enabled(&json!({"notify": notify, "replaySound": true})));
            assert!(!replay_sound_enabled(&json!({"notify": notify, "replaySound": false})));
        }
    }

    #[test]
    fn background_save_uses_the_same_replay_requests_as_the_editor() {
        assert_eq!(shortcut_length("replay"), Some(Value::Null));
        for n in [15, 30, 60] {
            assert_eq!(
                shortcut_length(&format!("replay{n}")),
                Some(json!({"seconds":n}))
            );
        }
        for action in ["replay90", "startReplay", "bookmark", "record", "paste"] {
            assert!(shortcut_length(action).is_none());
        }
    }

    #[test]
    fn tray_capture_action_requires_the_matching_mode() {
        assert_eq!(tray_capture_action(&Value::Null), None);
        assert_eq!(tray_capture_action(&json!({})), None);
        assert_eq!(tray_capture_action(&json!({"replay":true})), Some("replay"));
        assert_eq!(tray_capture_action(&json!({"replay":false})), Some("bookmark"));
    }

    #[test]
    fn tray_record_button_describes_what_will_happen() {
        assert_eq!(record_label(&Value::Null), "Start recording");
        assert_eq!(record_label(&json!({"replay":true})), "Stop replay");
        assert_eq!(record_label(&json!({"replay":false})), "Stop and save recording");
    }

    fn fake_game() -> DetectedGame {
        DetectedGame {
            hwnd: 12, monitor: 43, pid: 3, started: 100, foreground: true,
            exe: "sample.exe".into(), name: "Sample".into(),
        }
    }

    #[test]
    fn replay_shortcut_preserves_saved_audio_only_when_omitted() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )?;
        let saved = json!([{"kind":"input","name":"Aux Mic"}]);
        core.data.lock().settings["capture"]["extraAudio"] = saved.clone();
        let omitted = replay_shortcut_config(&core, &json!({"source":"hwnd:12"}))?;
        assert_eq!(omitted["extraAudio"], saved);
        assert_eq!(omitted["replay"], json!(true));
        let explicit = replay_shortcut_config(
            &core,
            &json!({"source":"hwnd:12","extraAudio":[]}),
        )?;
        assert_eq!(explicit["extraAudio"], json!([]));
        assert!(replay_shortcut_config(
            &core,
            &json!({"source":"hwnd:12","extraAudio":[{"kind":"input","name":""}]}),
        )
        .is_err());
        Ok(())
    }

    fn select_manual_replay(
        settings: &Value,
        games: &[DetectedGame],
        foreground: usize,
        available: &Value,
    ) -> Result<crate::capture::Config> {
        let target = manual_replay_target(games, foreground, || 43)?;
        manual_replay_config(settings, target, available)
    }

    #[test]
    fn manual_replay_without_games_uses_the_active_display_and_replay_audio() -> Result<()> {
        let settings = json!({
            "capture":{"source":"hwnd:99","sourceName":"Old","game":"Previous game","fps":30,
                       "seconds":120,"height":1080,"outputDevice":"Speakers","micDevice":"Chat Mix",
                       "extraAudio":[{"kind":"output","name":"Discord"}]},
            "autoReplay":{"enabled":false,"mode":"game","sound":true,"mic":false}
        });
        let available = json!([
            {"id":"hmonitor:17","name":"Display 1"},
            {"id":"hwnd:99","name":"Browser"},
            {"id":"hmonitor:43","name":"Display 2"}
        ]);
        let cfg = select_manual_replay(&settings, &[], 99, &available)?;
        assert_eq!(cfg.source, "hmonitor:43");
        assert_eq!(cfg.source_name, "Display 2");
        assert!(cfg.game.is_empty() && cfg.replay && cfg.system && !cfg.game_only && !cfg.mic);
        assert_eq!((cfg.seconds, cfg.fps, cfg.height), (120, 30, 1080));
        assert_eq!(cfg.output_device, "Speakers");
        assert_eq!(cfg.mic_device, "Chat Mix");
        assert_eq!(cfg.extra_audio[0].name, "Discord");
        assert_eq!(settings["autoReplay"]["enabled"], false);
        assert_eq!(settings["capture"]["source"], "hwnd:99");
        Ok(())
    }

    #[test]
    fn desktop_shortcut_handles_no_focus_and_respects_disabled_audio() -> Result<()> {
        let settings = json!({
            "capture":{"system":true,"mic":true,"gameOnly":true},
            "autoReplay":{"enabled":true,"mode":"desktop","sound":false,"mic":false}
        });
        let available = json!([{"id":"hmonitor:43","name":"Display 1"}]);
        let cfg = select_manual_replay(&settings, &[], 0, &available)?;
        assert!(cfg.replay && !cfg.game_only && !cfg.system && !cfg.mic);
        assert_eq!(cfg.source, "hmonitor:43");
        let mut mic_only = settings.clone();
        mic_only["autoReplay"]["mic"] = json!(true);
        let cfg = select_manual_replay(&mic_only, &[], 0, &available)?;
        assert!(cfg.mic && !cfg.system);
        Ok(())
    }

    #[test]
    fn desktop_replay_never_substitutes_another_monitor_or_window() {
        let settings = json!({"capture":{}, "autoReplay":{"sound":false,"mic":false}});
        let wrong = json!([{"id":"hwnd:43","name":"Mail"},{"id":"hmonitor:17","name":"Display 1"}]);
        let err = select_manual_replay(&settings, &[], 43, &wrong).unwrap_err();
        assert_eq!(err.to_string(), DISPLAY_CHANGED);
        assert!(manual_replay_target(&[], 0, || 0).is_err());
        assert!(select_manual_replay(&settings, &[], 0, &json!([])).is_err());
    }

    #[test]
    fn manual_replay_selects_only_the_foreground_game() {
        let settings = json!({
            "capture":{"source":"hwnd:99","sourceName":"Old","fps":30,"seconds":45,"extraAudio":[{"kind":"input","name":"Aux Mic"}]},
            "autoReplay":{"enabled":false,"mode":"desktop","sound":true,"mic":true}
        });
        let available = json!([
            {"id":"hwnd:11","name":"Background"},
            {"id":"hwnd:12","name":"Sample window"},
            {"id":"hmonitor:43","name":"Display 2"}
        ]);
        let mut background = fake_game();
        background.hwnd = 11;
        background.foreground = false;
        background.name = "Background".into();
        let game = fake_game();
        let cfg = select_manual_replay(
            &settings,
            &[background.clone(), game.clone()],
            12,
            &available,
        )
        .unwrap();
        assert_eq!(cfg.source, "hwnd:12");
        assert_eq!(cfg.source_name, "Sample window");
        assert_eq!(cfg.game, "Sample");
        assert!(cfg.replay && cfg.system && cfg.game_only && cfg.mic);
        assert_eq!(cfg.extra_audio.len(), 1);
        assert_eq!(cfg.extra_audio[0].kind, "input");
        assert_eq!(cfg.extra_audio[0].name, "Aux Mic");
        let mut invalid = settings.clone();
        invalid["capture"]["extraAudio"] = json!([{"kind":"input","name":""}]);
        assert!(select_manual_replay(
            &invalid,
            &[background.clone(), game.clone()],
            12,
            &available,
        )
        .is_err());
        assert!(select_manual_replay(&settings, &[background, game], 11, &available).is_err());
    }

    #[test]
    fn manual_replay_never_switches_a_stale_game_to_desktop() {
        let settings = json!({
            "capture":{},
            "autoReplay":{"enabled":true,"mode":"desktop","sound":true,"mic":false}
        });
        let available = json!([{"id":"hmonitor:43","name":"Display 2"}]);
        let game = fake_game();
        // A foreground detection and an available monitor must not select desktop capture.
        assert!(select_manual_replay(&settings, &[game.clone()], 12, &available).is_err());
        assert!(select_manual_replay(&settings, &[game.clone()], 0, &available).is_err());
        assert!(select_manual_replay(&settings, &[game], 11, &available).is_err());
    }

    #[test]
    fn manual_replay_selects_sole_background_game() {
        let settings = json!({
            "capture":{"source":"hwnd:99","sourceName":"Old","fps":30,"seconds":45},
            "autoReplay":{"enabled":false,"mode":"desktop","sound":true,"mic":true}
        });
        let available = json!([
            {"id":"hwnd:99","name":"Settings"},
            {"id":"hwnd:12","name":"Sample window"}
        ]);
        let mut game = fake_game();
        game.foreground = false;
        let cfg = select_manual_replay(&settings, &[game.clone()], 99, &available).unwrap();
        assert_eq!(cfg.source, "hwnd:12");
        assert_eq!(cfg.game, "Sample");
        assert!(cfg.replay && cfg.system && cfg.game_only && cfg.mic);
        assert!(select_manual_replay(&settings, &[game.clone()], 0, &available).is_err());
        game.hwnd = 0;
        assert!(select_manual_replay(&settings, &[game], 99, &available).is_err());
    }

    #[test]
    fn manual_replay_rejects_competing_background_games() {
        let settings = json!({
            "capture":{"source":"hwnd:99","sourceName":"Old","fps":30,"seconds":45},
            "autoReplay":{"sound":true,"mic":false}
        });
        let available = json!([
            {"id":"hwnd:11","name":"Background"},
            {"id":"hwnd:12","name":"Sample window"}
        ]);
        let mut background = fake_game();
        background.hwnd = 11;
        background.foreground = false;
        let mut game = fake_game();
        game.foreground = false;
        let error = select_manual_replay(
            &settings,
            &[background.clone(), game.clone()],
            99,
            &available,
        )
        .err()
        .unwrap();
        assert_eq!(
            error.to_string(),
            "Several games are open. Switch to the game you want or select it in Capture."
        );
        let only_one_source = json!([{"id":"hwnd:12","name":"Sample window"}]);
        assert!(
            select_manual_replay(&settings, &[background, game], 99, &only_one_source).is_err()
        );
    }

    #[test]
    fn manual_replay_prefers_foreground_and_rejects_stale_sources() {
        let settings = json!({
            "capture":{"source":"hwnd:99","sourceName":"Old","fps":30,"seconds":45},
            "autoReplay":{"sound":true,"mic":false}
        });
        let available = json!([
            {"id":"hwnd:11","name":"Background"},
            {"id":"hwnd:12","name":"Sample window"}
        ]);
        let mut background = fake_game();
        background.hwnd = 11;
        background.foreground = false;
        let game = fake_game();
        let cfg = select_manual_replay(
            &settings,
            &[background.clone(), game.clone()],
            12,
            &available,
        )
        .unwrap();
        assert_eq!(cfg.source, "hwnd:12");
        let missing_foreground = json!([{"id":"hwnd:11","name":"Background"}]);
        assert!(select_manual_replay(
            &settings,
            &[background, game.clone()],
            12,
            &missing_foreground,
        )
        .is_err());
        let mut stale = game.clone();
        stale.foreground = false;
        assert!(select_manual_replay(&settings, &[stale], 12, &available).is_err());
        assert!(select_manual_replay(&settings, &[game], 11, &available).is_err());
    }

    #[test]
    fn automatic_source_and_audio_never_fall_back() {
        let mut settings = json!({
            "capture":{"source":"hwnd:99","fps":30,"seconds":45,"cursor":false,"mic":true,"game":"Other","extraAudio":[{"kind":"output","name":"Aux Mix"}]},
            "autoReplay":{"enabled":true,"mode":"game","sound":true,"mic":false}
        });
        let sources = json!([
            {"id":"hwnd:99","name":"Other app"},
            {"id":"hmonitor:43","name":"Display 2"},
            {"id":"hwnd:12","name":"Sample window"}
        ]);
        let mut game = fake_game();
        let cfg = automatic_config(&settings, &game, &sources).unwrap();
        assert_eq!(cfg.source, "hwnd:12");
        assert_eq!(cfg.source_name, "Sample");
        assert_eq!(cfg.game, "Sample");
        assert_eq!((cfg.fps, cfg.seconds), (30, 45));
        assert!(cfg.replay && cfg.system && cfg.game_only && !cfg.mic && !cfg.cursor);
        assert_eq!(cfg.extra_audio.len(), 1);
        assert_eq!(cfg.extra_audio[0].kind, "output");
        assert_eq!(cfg.extra_audio[0].name, "Aux Mix");
        let mut invalid = settings.clone();
        invalid["capture"]["extraAudio"] = json!([{"kind":"output","name":"Aux Mix"},{"kind":"output","name":"Aux Mix"}]);
        assert!(automatic_config(&invalid, &game, &sources).is_err());
        game.foreground = false;
        settings["autoReplay"]["mode"] = json!("desktop");
        let cfg = automatic_config(&settings, &game, &sources).unwrap();
        assert_eq!(cfg.source, "hmonitor:43");
        assert_eq!(cfg.game, "Sample");
        assert_eq!(cfg.source_name, "Display 2");
        assert!(cfg.system && !cfg.game_only && !cfg.mic);
        game.monitor = 44;
        assert!(automatic_config(&settings, &game, &sources).is_err());
        settings["autoReplay"]["mode"] = json!("game");
        settings["autoReplay"]["sound"] = json!(false);
        let cfg = automatic_config(&settings, &game, &sources).unwrap();
        assert!(!cfg.system && !cfg.game_only && !cfg.mic);
        game.hwnd = 13;
        assert!(automatic_config(&settings, &game, &sources).is_err());
        settings["autoReplay"]["enabled"] = json!(false);
        assert!(automatic_config(&settings, &fake_game(), &sources).is_err());
    }

    #[test]
    fn manual_capture_or_one_attempt_claims_the_opening() {
        let mut state = AutomaticReplay::default();
        let mut game = fake_game();
        assert!(state.claim(vec![game.clone()], false).is_none());
        game.foreground = false;
        assert!(state.claim(vec![game.clone()], true).is_none());
        game.started += 1;
        assert_eq!(state.claim(vec![game.clone()], true), Some(game.clone()));
        game.foreground = true;
        game.monitor = 99;
        assert!(state.claim(vec![game], true).is_none());
    }

    fn profile(name: &str, matcher: &str) -> GameProfile {
        GameProfile::new(name, matcher).unwrap()
    }

    fn window(source: &str, title: &str) -> GameWindow {
        GameWindow {
            source: source.into(),
            title: title.into(),
        }
    }

    fn settings() -> Value {
        json!({"offerReplay":true,"profiles":[{"name":"Racing","match":"racing","offerReplay":true}]})
    }

    #[test]
    fn offer_replay_false_is_ignored() {
        let mut config = settings();
        config["offerReplay"] = json!(false);
        assert!(replay_profiles(&config).is_empty());
        config["offerReplay"] = json!(true);
        config["profiles"][0]["offerReplay"] = json!(false);
        assert!(replay_profiles(&config).is_empty());
        let mut offers = ReplayOffers::default();
        assert!(offers
            .update(false, false, &[window("hwnd:1", "Racing")], &[])
            .is_empty());
        config["profiles"][0]["offerReplay"] = json!(true);
        config["profiles"][0]["match"] = json!("  ");
        assert!(replay_profiles(&config).is_empty());
    }

    #[test]
    fn global_opt_in_alone_does_not_trigger_a_scan_or_offer() {
        let config = json!({"offerReplay":true,"profiles":[{"name":"Racing","match":"racing"}]});
        let profiles = replay_profiles(&config);
        // The poller skips window enumeration when no profiles are eligible.
        assert!(profiles.is_empty());
        let mut offers = ReplayOffers::default();
        let windows = [window("hwnd:1", "Racing game")];
        assert!(offers.update(true, false, &windows, &profiles).is_empty());
        assert!(!offers.tracking());
    }

    #[test]
    fn disabled_profile_cannot_opt_in() {
        let mut config = settings();
        config["profiles"][0]["enabled"] = json!(false);
        assert!(replay_profiles(&config).is_empty());
    }

    #[test]
    fn matching_is_case_insensitive_and_trimmed() {
        let mut config = settings();
        config["profiles"][0]["match"] = json!("  RaCiNg  ");
        let profiles = replay_profiles(&config);
        let windows = [window("hwnd:1", "  My RACING game  ")];
        let mut offers = ReplayOffers::default();
        assert_eq!(
            offers.update(true, false, &windows, &profiles),
            vec![json!({"source":"hwnd:1","sourceName":"  My RACING game  ","profile":"Racing"})]
        );
    }

    #[test]
    fn one_offer_per_opening_and_no_repeat_while_open() {
        let profiles = vec![profile("Racing", "racing")];
        let windows = [window("hwnd:1", "Racing game")];
        let mut offers = ReplayOffers::default();
        assert_eq!(offers.update(true, false, &windows, &profiles).len(), 1);
        assert!(offers.update(true, false, &windows, &profiles).is_empty());
        // Dismissal is UI-side; an unchanged opening remains deduplicated.
        assert!(offers.update(true, false, &windows, &profiles).is_empty());
    }

    #[test]
    fn close_and_profile_disable_clear_the_offer() {
        let profiles = vec![profile("Racing", "racing")];
        let windows = [window("hwnd:1", "Racing game")];
        let mut offers = ReplayOffers::default();
        offers.update(true, false, &windows, &profiles);
        assert_eq!(
            offers.update(true, false, &[], &profiles),
            vec![Value::Null]
        );
        offers.update(true, false, &windows, &profiles);
        let disabled = json!({"offerReplay":true,"profiles":[{"name":"Racing","match":"racing","offerReplay":false}]});
        let profiles = replay_profiles(&disabled);
        assert_eq!(
            offers.update(true, false, &windows, &profiles),
            vec![Value::Null]
        );
    }

    #[test]
    fn reoffer_after_close_and_reopen() {
        let profiles = vec![profile("Racing", "racing")];
        let windows = [window("hwnd:1", "Racing game")];
        let mut offers = ReplayOffers::default();
        offers.update(true, false, &windows, &profiles);
        assert_eq!(
            offers.update(true, false, &[], &profiles),
            vec![Value::Null]
        );
        assert_eq!(offers.update(true, false, &windows, &profiles).len(), 1);
    }

    #[test]
    fn capture_suppresses_and_marks_openings_seen() {
        let profiles = vec![profile("Racing", "racing")];
        let windows = [window("hwnd:1", "Racing game")];
        let mut offers = ReplayOffers::default();
        assert!(offers.update(true, true, &windows, &profiles).is_empty());
        assert!(offers.update(true, false, &windows, &profiles).is_empty());
        assert!(offers.update(true, false, &[], &profiles).is_empty());
        assert_eq!(offers.update(true, false, &windows, &profiles).len(), 1);

        let mut offers = ReplayOffers::default();
        offers.update(true, false, &windows, &profiles);
        assert_eq!(
            offers.update(true, true, &windows, &profiles),
            vec![Value::Null]
        );
        assert!(offers.update(true, false, &windows, &profiles).is_empty());
    }
}
