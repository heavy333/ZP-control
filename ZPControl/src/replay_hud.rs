use serde_json::Value;
use std::collections::VecDeque;

const DEFAULT_SECONDS: u64 = 30;

struct CaptureInfo {
    started: u64,
    label: String,
    seconds: u64,
}

impl CaptureInfo {
    fn from_capture(capture: &Value) -> Option<Self> {
        if capture["replay"].as_bool() != Some(true) {
            return None;
        }
        let config = &capture["config"];
        let mut label = clean(config["game"].as_str().unwrap_or_default());
        // A monitor can also be the source of a game-triggered replay. Prefer
        // the game in that case, and never put a private window title on the HUD.
        if label.is_empty() && config["source"].as_str().is_some_and(|id| id.starts_with("hmonitor:")) {
            if let Some(number) = config["sourceName"].as_str()
                .and_then(|name| name.strip_prefix("Display "))
                .and_then(|number| number.parse::<u32>().ok())
            {
                label = format!("Display {number}");
            }
        }
        Some(Self {
            started: capture["started"].as_u64()?,
            label,
            seconds: config["seconds"]
                .as_u64()
                .filter(|seconds| *seconds > 0)
                .unwrap_or(DEFAULT_SECONDS),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Notice {
    title: String,
    secondary: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Symbol {
    Saved,
    Game,
    Replay,
    Recording,
    Warning,
    Link,
    Info,
}

impl Notice {
    fn symbol(&self) -> Symbol {
        match self.title.as_str() {
            "Replay saved"
            | "Recording saved"
            | "Recording recovered"
            | "Export saved"
            | "Saved to Library"
            | "Saved on this PC and in Library" => Symbol::Saved,
            "Game window changed" => Symbol::Game,
            "Replay started" | "Automatic replay started" | "Replay on" => Symbol::Replay,
            "Recording started" => Symbol::Recording,
            "Replay didn't start"
            | "Replay couldn't be saved"
            | "Capture ended"
            | "Upload failed"
            | "Export failed"
            | "Upload needs attention"
            | "Preview failed · link available"
            | "Link ready · preview unavailable"
            | "Link ready · preview unconfirmed" => Symbol::Warning,
            title if title.starts_with("Replay on ") => Symbol::Replay,
            title if title.starts_with("Link ready") || title.ends_with(" ready") => Symbol::Link,
            _ => Symbol::Info,
        }
    }

    fn lifetime(&self) -> u32 {
        match self.symbol() {
            Symbol::Game | Symbol::Warning => 4_800,
            _ => 3_600,
        }
    }

    fn notification(value: &Value, settings: &Value, active_replay: bool) -> Option<Self> {
        if settings["notify"] == false {
            return None;
        }
        let title = clean(value["title"].as_str().unwrap_or_default());
        if active_replay
            && hud_enabled(settings)
            && matches!(
                title.as_str(),
                "Replay saved" | "Replay started" | "Automatic replay started"
            )
        {
            return None;
        }
        let secondary = clean(value["body"].as_str().unwrap_or_default());
        if title == "Replay didn't start" && secondary == super::GAME_CHANGED {
            return Some(Self {
                title: "Game window changed".to_owned(),
                secondary: "Try again or choose a source in Capture.".to_owned(),
            });
        }
        if title.is_empty() {
            return (!secondary.is_empty()).then_some(Self {
                title: secondary,
                secondary: String::new(),
            });
        }
        Some(Self { title, secondary })
    }

    fn start(info: &CaptureInfo, settings: &Value) -> Self {
        let title = if info.label.is_empty() {
            "Replay on".to_owned()
        } else {
            format!("Replay on {}", info.label)
        };
        let key = clean(settings["replayKey"].as_str().unwrap_or_default());
        let key = if key.is_empty() { "Shortcut off" } else { &key };
        Self {
            title,
            secondary: format!("{key} · last {} seconds", info.seconds),
        }
    }

    fn saved(info: &CaptureInfo) -> Self {
        Self {
            title: "Replay saved".to_owned(),
            secondary: info.label.clone(),
        }
    }
}

fn clean(value: &str) -> String {
    // DrawTextW uses plain text with DT_NOPREFIX. Preserve literal file names,
    // including ampersands, and bound the input before converting to UTF-16.
    let mut chars = value
        .trim()
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        });
    let mut text: String = chars.by_ref().take(256).collect();
    if chars.next().is_some() {
        text.pop();
        text.push('…');
    }
    text.trim().to_owned()
}

struct Entry {
    notice: Notice,
    source: String,
    // Only replay-specific feedback expires when the capture ends.
    replay: Option<u64>,
}

#[derive(Default)]
struct Queue(VecDeque<Entry>);

impl Queue {
    // The front entry owns the visible window and the running timer.
    fn push(&mut self, entry: Entry) -> bool {
        // Starting replay makes a stale game warning obsolete. Saving
        // replaces the tip immediately, even during the initial animation.
        let saved = entry.notice.title == "Replay saved";
        if saved || entry.notice.symbol() == Symbol::Replay {
            let stale = |other: &Entry| {
                other.notice.symbol() == Symbol::Game
                    || (saved
                        && other.replay == entry.replay
                        && (other.notice.symbol() == Symbol::Replay
                            || (entry.replay.is_some() && other.notice.title == "Replay saved")))
            };
            let replaced = self.0.front().is_some_and(stale);
            self.0.retain(|e| !stale(e));
            if replaced {
                self.0.push_front(entry);
                return true;
            }
        }
        if self
            .0
            .iter()
            .any(|e| e.notice == entry.notice && e.replay == entry.replay)
        {
            return false;
        }
        // Bound the delay during a burst, preserving the visible notice.
        if self.0.len() == 4 {
            self.0.remove(1);
        }
        self.0.push_back(entry);
        self.0.len() == 1
    }

    fn refresh(&mut self, replay: Option<u64>, notify: bool) -> bool {
        let keep = |e: &Entry| e.replay.map_or(notify, |id| Some(id) == replay);
        let changed = self.0.front().is_some_and(|entry| !keep(entry));
        self.0.retain(keep);
        changed
    }
}

fn hud_enabled(settings: &Value) -> bool {
    settings["replayHud"].as_bool() != Some(false)
}

fn visible_capture(capture: &Value, settings: &Value) -> Option<CaptureInfo> {
    if !hud_enabled(settings) {
        return None;
    }
    CaptureInfo::from_capture(capture)
}

fn should_show_start(last_started: Option<u64>, info: &CaptureInfo) -> bool {
    last_started != Some(info.started)
}

#[path = "hud_layer.rs"]
mod layer;

mod platform {
    use super::{
        layer::{Frame, Layer},
        Entry, Queue,
    };
    use std::{
        cell::{Cell, RefCell},
        mem::size_of,
        ptr,
        time::Instant,
    };
    use windows_sys::Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            MONITOR_DEFAULTTOPRIMARY,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow,
                GetWindowLongPtrW, IsWindow, KillTimer, RegisterClassExW, SetTimer,
                SetWindowDisplayAffinity, SetWindowLongPtrW, ShowWindow, SystemParametersInfoW,
                UnregisterClassW, GWLP_USERDATA, HTTRANSPARENT, SPI_GETCLIENTAREAANIMATION,
                SW_HIDE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_CLOSE, WM_DESTROY,
                WM_ERASEBKGND, WM_NCHITTEST, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW,
                WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    };

    const CLASS_NAME: &str = "ZiplineDesktopReplayHud";
    const TIMER_ID: usize = 0x5a50;

    fn animations_enabled() -> bool {
        let mut enabled = 0i32;
        unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                ptr::from_mut(&mut enabled).cast(),
                0,
            ) != 0
                && enabled != 0
        }
    }

    struct Active {
        layer: Layer,
        start: Instant,
        lifetime: u32,
        motion: bool,
        origin: Option<Frame>,
        last: Option<Frame>,
    }

    struct Window {
        hwnd: Cell<HWND>,
        timer: Cell<usize>,
        queue: RefCell<Queue>,
        active: RefCell<Option<Active>>,
    }

    impl Window {
        fn hide(&self) {
            let hwnd = self.hwnd.get();
            if !hwnd.is_null() {
                unsafe {
                    KillTimer(hwnd, self.timer.get());
                    ShowWindow(hwnd, SW_HIDE);
                }
            }
            self.active.borrow_mut().take();
            self.queue.borrow_mut().0.clear();
        }

        fn prepare(&self) -> Option<Active> {
            let queue = self.queue.borrow();
            let entry = queue.0.front()?;
            let (work, dpi) = monitor_work_area(&entry.source)?;
            let layer = Layer::new(&entry.notice, work, dpi)?;
            let motion = animations_enabled();
            Some(Active {
                layer,
                start: Instant::now(),
                lifetime: entry.notice.lifetime(),
                motion,
                origin: self.active.borrow().as_ref().and_then(|a| a.last),
                last: None,
            })
        }

        fn present(&self) -> bool {
            let hwnd = self.hwnd.get();
            if hwnd.is_null() {
                return false;
            }
            let Some(active) = self.prepare() else {
                self.hide();
                return false;
            };
            // Never expose the banner on a captured display, even for one frame.
            if unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } == 0 {
                self.hide();
                return false;
            }
            self.active.replace(Some(active));
            if !self.tick() {
                return false;
            }
            unsafe {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            true
        }

        fn tick(&self) -> bool {
            let hwnd = self.hwnd.get();
            unsafe {
                KillTimer(hwnd, self.timer.get());
            }
            // KillTimer doesn't retract a message already in the queue.
            let timer = self.timer.get().wrapping_add(1).max(TIMER_ID);
            self.timer.set(timer);
            let Some(mut active) = self.active.take() else {
                return false;
            };
            let elapsed = active.start.elapsed().as_millis().min(u32::MAX as u128) as u32;
            let Some(frame) = Frame::at(elapsed, active.lifetime, active.motion, active.origin)
            else {
                self.queue.borrow_mut().0.pop_front();
                return self.present();
            };
            active.last = Some(frame);
            if !active.layer.show(hwnd, frame)
                || unsafe { SetTimer(hwnd, timer, frame.next_ms, None) } == 0
            {
                self.hide();
                return false;
            }
            self.active.replace(Some(active));
            true
        }
    }

    pub(super) struct Platform {
        window: Option<Box<Window>>,
        instance: HINSTANCE,
        class_registered: bool,
    }

    impl Platform {
        pub(super) fn new() -> Self {
            Self {
                window: None,
                instance: unsafe { GetModuleHandleW(ptr::null()) as HINSTANCE },
                class_registered: false,
            }
        }

        pub(super) fn show(&mut self, entry: Entry) -> bool {
            let Some(window) = self.ensure_window() else {
                return false;
            };
            let first = window.queue.borrow_mut().push(entry);
            !first || window.present()
        }

        pub(super) fn refresh(&self, replay: Option<u64>, notify: bool) {
            let Some(window) = self.window.as_ref() else {
                return;
            };
            if window.queue.borrow_mut().refresh(replay, notify) {
                window.present();
            }
        }

        fn ensure_window(&mut self) -> Option<&Window> {
            if self
                .window
                .as_ref()
                .is_some_and(|window| !window.hwnd.get().is_null())
            {
                return self.window.as_deref();
            }
            unsafe {
                if self.instance.is_null() {
                    return None;
                }
                let class_name = wide(CLASS_NAME);
                if !self.class_registered {
                    let mut class: WNDCLASSEXW = std::mem::zeroed();
                    class.cbSize = size_of::<WNDCLASSEXW>() as u32;
                    class.lpfnWndProc = Some(window_proc);
                    class.hInstance = self.instance;
                    class.lpszClassName = class_name.as_ptr();
                    if RegisterClassExW(&class) == 0 {
                        return None;
                    }
                    self.class_registered = true;
                }
                let title = wide("ZP control");
                let hwnd = CreateWindowExW(
                    WS_EX_NOACTIVATE
                        | WS_EX_TOOLWINDOW
                        | WS_EX_TOPMOST
                        | WS_EX_TRANSPARENT
                        | WS_EX_LAYERED,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    self.instance,
                    ptr::null(),
                );
                if hwnd.is_null() {
                    return None;
                }
                self.window = Some(Box::new(Window {
                    hwnd: Cell::new(hwnd),
                    timer: Cell::new(TIMER_ID),
                    queue: RefCell::default(),
                    active: RefCell::default(),
                }));
                let state = ptr::from_ref(self.window.as_deref()?) as isize;
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, state);
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) != state {
                    let _ = DestroyWindow(hwnd);
                    self.window = None;
                    return None;
                }
                self.window.as_deref()
            }
        }
    }

    impl Drop for Platform {
        fn drop(&mut self) {
            if let Some(window) = self.window.take() {
                let hwnd = window.hwnd.get();
                if !hwnd.is_null() {
                    unsafe {
                        let _ = KillTimer(hwnd, window.timer.get());
                        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
            if self.class_registered {
                let class_name = wide(CLASS_NAME);
                unsafe {
                    let _ = UnregisterClassW(class_name.as_ptr(), self.instance);
                }
            }
        }
    }

    fn parse_id(value: &str) -> Option<usize> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value.parse().ok().filter(|id| *id != 0)
    }

    fn monitor_work_area(source: &str) -> Option<(RECT, u32)> {
        capture_work_area(source)
            .or_else(|| {
                work_area(unsafe {
                    MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY)
                })
            })
            .or_else(|| {
                work_area(unsafe { MonitorFromWindow(ptr::null_mut(), MONITOR_DEFAULTTOPRIMARY) })
            })
    }

    fn capture_work_area(source: &str) -> Option<(RECT, u32)> {
        let monitor = if let Some(id) = source.strip_prefix("hwnd:").and_then(parse_id) {
            let hwnd = id as HWND;
            if unsafe { IsWindow(hwnd) } == 0 {
                return None;
            }
            unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
        } else if let Some(id) = source.strip_prefix("hmonitor:").and_then(parse_id) {
            id as HMONITOR
        } else {
            return None;
        };
        work_area(monitor)
    }

    fn work_area(monitor: HMONITOR) -> Option<(RECT, u32)> {
        if monitor.is_null() {
            return None;
        }
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return None;
        }
        let work = info.rcWork;
        let (mut dpi_x, mut dpi_y) = (96, 96);
        if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } < 0 {
            dpi_x = 96;
        }
        Some((work, dpi_x))
    }

    unsafe fn with_window_state<T>(hwnd: HWND, read: impl FnOnce(&Window) -> T) -> Option<T> {
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Window;
        state.as_ref().map(read)
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_TIMER => {
                with_window_state(hwnd, |window| {
                    if wparam == window.timer.get() {
                        window.tick();
                    }
                });
                0
            }
            WM_NCHITTEST => HTTRANSPARENT as LRESULT,
            WM_ERASEBKGND => 1,
            WM_SETTINGCHANGE => {
                with_window_state(hwnd, |window| {
                    if !animations_enabled() && window.active.borrow().is_some() {
                        if let Some(active) = window.active.borrow_mut().as_mut() {
                            active.motion = false;
                        }
                        window.tick();
                    }
                });
                0
            }
            WM_CLOSE => {
                with_window_state(hwnd, Window::hide);
                0
            }
            WM_DESTROY => {
                unsafe {
                    with_window_state(hwnd, |window| {
                        let _ = KillTimer(hwnd, window.timer.get());
                        window.hwnd.set(ptr::null_mut());
                    });
                    let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(windows)]
use platform::Platform;

#[cfg(windows)]
pub(super) struct Hud {
    platform: Platform,
    current: Option<CaptureInfo>,
    source: String,
    last_started: Option<u64>,
}

#[cfg(windows)]
impl Hud {
    pub(super) fn new() -> Self {
        Self {
            platform: Platform::new(),
            current: None,
            source: String::new(),
            last_started: None,
        }
    }

    pub(super) fn update(&mut self, capture: &serde_json::Value, settings: &serde_json::Value) {
        // Notifications can follow a recording even with the replay HUD off.
        self.source = capture["config"]["source"]
            .as_str()
            .map(str::trim)
            .filter(|source| source.len() <= 32)
            .unwrap_or_default()
            .to_owned();
        self.current = visible_capture(capture, settings);
        self.platform.refresh(
            self.current.as_ref().map(|info| info.started),
            settings["notify"] != false,
        );
        let Some(info) = self.current.as_ref() else {
            return;
        };
        if !should_show_start(self.last_started, info) {
            return;
        }
        self.last_started = Some(info.started);
        self.platform.show(Entry {
            notice: Notice::start(info, settings),
            source: self.source.clone(),
            replay: Some(info.started),
        });
    }

    pub(super) fn notify(&mut self, value: &Value, settings: &Value) -> bool {
        Notice::notification(value, settings, self.current.is_some()).is_some_and(|notice| {
            self.platform.show(Entry {
                notice,
                source: self.source.clone(),
                replay: None,
            })
        })
    }

    pub(super) fn has_replay(&self) -> bool {
        self.current.is_some()
    }

    // Without a replay HUD the normal notification carries the receipt.
    // If both are off, still acknowledge the action inside the app.
    pub(super) fn saved(&mut self, settings: &Value) -> Option<bool> {
        if !hud_enabled(settings) {
            self.current = None;
            self.platform.refresh(None, settings["notify"] != false);
        }
        let Some(info) = self.current.as_ref() else {
            return (settings["notify"] == false).then_some(false);
        };
        Some(self.platform.show(Entry {
            notice: Notice::saved(info),
            source: self.source.clone(),
            replay: Some(info.started),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn capture(game: &str) -> Value {
        json!({
            "replay": true,
            "started": 41,
            "name": "Private window title",
            "config": {
                "game": game,
                "source": "hwnd:42",
                "sourceName": "Private window title",
                "seconds": 45
            }
        })
    }

    #[test]
    fn notifications_use_bounded_literal_text_and_independent_preferences() {
        let event = json!({"title":"  Upload\0 failed\r\n", "body":"A & B 🐾".repeat(90)});
        let settings = json!({"replayHud":false, "replaySound":false});
        let notice = Notice::notification(&event, &settings, false).unwrap();
        assert_eq!(notice.title, "Upload failed");
        assert!(notice.secondary.starts_with("A & B 🐾"));
        assert_eq!(notice.secondary.chars().count(), 256);
        assert!(notice.secondary.ends_with('…'));
        assert!(Notice::notification(&event, &json!({"notify":false}), true).is_none());
        assert!(Notice::notification(&json!({"title":42}), &settings, false).is_none());
    }

    #[test]
    fn only_a_matching_active_hud_suppresses_replay_notifications() {
        for title in ["Replay saved", "Replay started", "Automatic replay started"] {
            let event = json!({"title":title});
            assert!(Notice::notification(&event, &json!({}), true).is_none());
            assert!(Notice::notification(&event, &json!({}), false).is_some());
            assert!(Notice::notification(&event, &json!({"replayHud":false}), true).is_some());
        }
        let event = json!({"title":"Replay saved locally"});
        assert!(Notice::notification(&event, &json!({}), true).is_some());
    }

    #[test]
    fn repeated_capture_updates_preserve_other_notices_without_restarting_the_timer() {
        let entry = |title: &str, replay| Entry {
            notice: Notice {
                title: title.into(),
                secondary: String::new(),
            },
            source: String::new(),
            replay,
        };
        let mut queue = Queue::default();
        assert!(queue.push(entry("Upload failed", None)));
        assert!(!queue.push(entry("Upload failed", None)));
        assert!(!queue.push(entry("Replay on", Some(41))));
        assert!(!queue.push(entry("Link copied", None)));
        assert!(!queue.refresh(None, true));
        assert!(!queue.refresh(None, true));
        assert_eq!(queue.0.len(), 2);
        assert_eq!(queue.0[0].notice.title, "Upload failed");
        assert_eq!(queue.0[1].notice.title, "Link copied");
        assert!(queue.refresh(None, false));
        assert!(queue.0.is_empty());
    }

    #[test]
    fn start_text_uses_game_shortcut_and_configured_seconds() {
        let info = CaptureInfo::from_capture(&capture("  Hades  ")).unwrap();
        let notice = Notice::start(&info, &json!({"replayKey": "Ctrl+Shift+F10"}));
        assert_eq!(notice.title, "Replay on Hades");
        assert_eq!(notice.secondary, "Ctrl+Shift+F10 · last 45 seconds");
        assert!(!notice.title.contains("Private window title"));
    }

    #[test]
    fn desktop_banner_names_the_display_unless_a_game_is_known() {
        let mut value = capture("");
        value["config"]["source"] = json!("hmonitor:43");
        value["config"]["sourceName"] = json!("Display 2");
        let info = CaptureInfo::from_capture(&value).unwrap();
        let notice = Notice::start(&info, &json!({"replayKey":"Alt+V"}));
        assert_eq!(notice.title, "Replay on Display 2");
        assert_eq!(notice.symbol(), Symbol::Replay);
        assert_eq!(notice.secondary, "Alt+V · last 45 seconds");
        assert_eq!(Notice::saved(&info).secondary, "Display 2");
        value["config"]["game"] = json!("Sample game");
        let info = CaptureInfo::from_capture(&value).unwrap();
        assert_eq!(Notice::start(&info, &json!({})).title, "Replay on Sample game");
    }

    #[test]
    fn start_text_has_quiet_fallbacks() {
        let mut value = capture("");
        value["config"]["seconds"] = Value::Null;
        let info = CaptureInfo::from_capture(&value).unwrap();
        let notice = Notice::start(&info, &json!({"replayKey": "  "}));
        assert_eq!(notice.title, "Replay on");
        assert_eq!(notice.secondary, "Shortcut off · last 30 seconds");
    }

    #[test]
    fn replay_and_opt_out_gate_capture_text() {
        assert!(hud_enabled(&json!({})));
        assert!(hud_enabled(&json!({"replayHud": null})));
        assert!(!hud_enabled(&json!({"replayHud": false})));
        let settings = json!({});
        assert!(visible_capture(&capture("Hades"), &settings).is_some());
        let mut stopped = capture("Hades");
        stopped["replay"] = json!(false);
        assert!(visible_capture(&stopped, &settings).is_none());
        assert!(visible_capture(&Value::Null, &settings).is_none());
        assert!(visible_capture(&capture("Hades"), &json!({"replayHud": false})).is_none());
    }

    #[test]
    fn same_capture_start_is_not_repeated() {
        let info = CaptureInfo::from_capture(&capture("Hades")).unwrap();
        assert!(should_show_start(None, &info));
        assert!(!should_show_start(Some(41), &info));
        assert!(should_show_start(Some(40), &info));
    }

    #[test]
    fn saved_text_uses_only_the_known_game() {
        let info = CaptureInfo::from_capture(&capture("Hades")).unwrap();
        assert_eq!(
            Notice::saved(&info),
            Notice {
                title: "Replay saved".to_owned(),
                secondary: "Hades".to_owned(),
            }
        );
        let unknown = CaptureInfo::from_capture(&capture("")).unwrap();
        assert!(Notice::saved(&unknown).secondary.is_empty());
    }

    #[test]
    fn replay_error_keeps_the_action_and_other_failures_keep_their_reason() {
        let event = |s: &str| json!({"title":"Replay didn't start", "body":s});
        let missing =
            Notice::notification(&event(super::super::GAME_CHANGED), &json!({}), false).unwrap();
        assert_eq!(missing.title, "Game window changed");
        assert_eq!(missing.symbol(), Symbol::Game);
        assert!(missing.secondary.contains("Capture"));
        let issue = Notice::notification(&event("Device missing"), &json!({}), false).unwrap();
        assert_eq!(issue.symbol(), Symbol::Warning);
        assert_eq!(issue.secondary, "Device missing");
        assert!(
            missing.lifetime()
                > Notice::saved(&CaptureInfo::from_capture(&capture("")).unwrap()).lifetime()
        );
    }

    #[test]
    fn save_replaces_start_for_the_same_capture_without_losing_other_notices() {
        let info = CaptureInfo::from_capture(&capture("Game")).unwrap();
        let entry = |notice| Entry {
            notice,
            source: String::new(),
            replay: Some(info.started),
        };
        let mut queue = Queue::default();
        assert!(queue.push(entry(Notice::start(&info, &json!({})))));
        assert!(!queue.push(Entry {
            notice: Notice {
                title: "Link ready".into(),
                secondary: String::new()
            },
            source: String::new(),
            replay: None
        }));
        assert!(queue.push(entry(Notice::saved(&info))));
        assert!(queue.push(entry(Notice::saved(&info))));
        assert_eq!(queue.0.len(), 2);
        assert_eq!(queue.0[0].notice.symbol(), Symbol::Saved);
        assert!(queue.refresh(None, true));
        assert_eq!(queue.0.len(), 1);
        assert_eq!(queue.0[0].notice.symbol(), Symbol::Link);
    }
}
