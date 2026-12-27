use serde_json::Value;
use std::collections::VecDeque;

const DEFAULT_SECONDS: u64 = 30;

struct CaptureInfo {
    started: u64,
    game: String,
    seconds: u64,
}

impl CaptureInfo {
    fn from_capture(capture: &Value) -> Option<Self> {
        if capture["replay"].as_bool() != Some(true) {
            return None;
        }
        let config = &capture["config"];
        Some(Self {
            started: capture["started"].as_u64()?,
            game: clean(config["game"].as_str().unwrap_or_default()),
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

impl Notice {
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
        if title.is_empty() {
            return (!secondary.is_empty()).then_some(Self {
                title: secondary,
                secondary: String::new(),
            });
        }
        Some(Self { title, secondary })
    }

    fn start(info: &CaptureInfo, settings: &Value) -> Self {
        let title = if info.game.is_empty() {
            "Replay on".to_owned()
        } else {
            format!("Replay on {}", info.game)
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
            secondary: info.game.clone(),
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

#[cfg(windows)]
mod platform {
    use super::{Entry, Queue};
    use std::{
        cell::{Cell, RefCell},
        mem::size_of,
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, DrawTextW,
            EndPaint, FillRect, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, SelectObject,
            SetBkMode, SetTextColor, SetWindowRgn, UpdateWindow, ValidateRect, DT_END_ELLIPSIS,
            DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HGDIOBJ, HMONITOR,
            MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT, TRANSPARENT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, IsWindow, KillTimer,
            GetForegroundWindow, RegisterClassExW, SetLayeredWindowAttributes, SetTimer,
            SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
            UnregisterClassW, GWLP_USERDATA, HWND_TOPMOST, HTTRANSPARENT, LWA_ALPHA,
            SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE,
            WDA_EXCLUDEFROMCAPTURE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_NCHITTEST, WM_PAINT,
            WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_EX_TRANSPARENT, WS_POPUP, WNDCLASSEXW,
        },
    };

    const CLASS_NAME: &str = "ZiplineDesktopReplayHud";
    const WIDTH: i32 = 396;
    const HEIGHT: i32 = 98;
    const MARGIN: i32 = 18;
    const TIMER_ID: usize = 0x5a50;
    const HIDE_MS: u32 = 3_600;

    struct Window {
        hwnd: Cell<HWND>,
        timer: Cell<usize>,
        queue: RefCell<Queue>,
    }

    impl Window {
        fn hide(&self) {
            let hwnd = self.hwnd.get();
            if !hwnd.is_null() {
                unsafe {
                    let _ = KillTimer(hwnd, self.timer.get());
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            self.queue.borrow_mut().0.clear();
        }

        fn present(&self) {
            let hwnd = self.hwnd.get();
            if hwnd.is_null() {
                return;
            }
            // KillTimer doesn't remove an already posted WM_TIMER. Change the
            // identifier so a late message can't dismiss the next notice.
            unsafe { KillTimer(hwnd, self.timer.get()) };
            let timer = self.timer.get().wrapping_add(1).max(TIMER_ID);
            self.timer.set(timer);
            let source = self.queue.borrow().0.front().map(|e| e.source.clone());
            let work = source.as_deref().and_then(monitor_work_area);
            let Some(work) = work else {
                self.hide();
                return;
            };
            unsafe {
                if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0
                    || SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        work.right - WIDTH - MARGIN,
                        work.top + MARGIN,
                        WIDTH,
                        HEIGHT,
                        SWP_NOACTIVATE,
                    ) == 0
                    || SetTimer(hwnd, timer, HIDE_MS, None) == 0
                {
                    self.hide();
                    return;
                }
                let _ = InvalidateRect(hwnd, ptr::null(), 0);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = UpdateWindow(hwnd);
            }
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

        pub(super) fn show(&mut self, entry: Entry) {
            let Some(window) = self.ensure_window() else {
                return;
            };
            if window.queue.borrow_mut().push(entry) {
                window.present();
            }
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
                    WIDTH,
                    HEIGHT,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    self.instance,
                    ptr::null(),
                );
                if hwnd.is_null() {
                    return None;
                }
                if SetLayeredWindowAttributes(hwnd, 0, 250, LWA_ALPHA) == 0 {
                    let _ = DestroyWindow(hwnd);
                    return None;
                }
                // Windows owns the region only when the call succeeds.
                let region = CreateRoundRectRgn(0, 0, WIDTH + 1, HEIGHT + 1, 24, 24);
                if !region.is_null() && SetWindowRgn(hwnd, region, 0) == 0 {
                    let _ = DeleteObject(region);
                }
                self.window = Some(Box::new(Window {
                    hwnd: Cell::new(hwnd),
                    timer: Cell::new(TIMER_ID),
                    queue: RefCell::default(),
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

    fn monitor_work_area(source: &str) -> Option<RECT> {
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

    fn capture_work_area(source: &str) -> Option<RECT> {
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

    fn work_area(monitor: HMONITOR) -> Option<RECT> {
        if monitor.is_null() {
            return None;
        }
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return None;
        }
        let work = info.rcWork;
        (work.right - work.left >= WIDTH + MARGIN && work.bottom - work.top >= HEIGHT + MARGIN)
            .then_some(work)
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
                        window.queue.borrow_mut().0.pop_front();
                        window.present();
                    }
                });
                0
            }
            WM_NCHITTEST => HTTRANSPARENT as LRESULT,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint(hwnd);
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

    struct GdiObject(HGDIOBJ);

    impl Drop for GdiObject {
        fn drop(&mut self) {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }

    struct Selection {
        dc: HDC,
        previous: HGDIOBJ,
    }

    impl Selection {
        fn new(dc: HDC, object: HGDIOBJ) -> Self {
            Self {
                dc,
                previous: unsafe { SelectObject(dc, object) },
            }
        }
    }

    impl Drop for Selection {
        fn drop(&mut self) {
            unsafe {
                let _ = SelectObject(self.dc, self.previous);
            }
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn color(red: u8, green: u8, blue: u8) -> u32 {
        red as u32 | (green as u32) << 8 | (blue as u32) << 16
    }

    fn fill(dc: HDC, bounds: &RECT, rgb: u32) {
        let brush = GdiObject(unsafe { CreateSolidBrush(rgb) } as HGDIOBJ);
        if !brush.0.is_null() {
            unsafe {
                FillRect(dc, bounds, brush.0 as HBRUSH);
            }
        }
    }

    fn draw_line(dc: HDC, text: &str, top: i32, size: i32, weight: i32, text_color: u32) {
        if text.is_empty() {
            return;
        }
        let value = wide(text);
        let mut bounds = RECT {
            left: 21,
            top,
            right: WIDTH - 17,
            bottom: top + size + 8,
        };
        let face = wide("Segoe UI");
        let font = GdiObject(unsafe {
            CreateFontW(
                -size,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                4,
                0,
                face.as_ptr(),
            )
        } as HGDIOBJ);
        if font.0.is_null() {
            return;
        }
        let _selection = Selection::new(dc, font.0);
        unsafe {
            let _ = SetTextColor(dc, text_color);
            let _ = DrawTextW(
                dc,
                value.as_ptr(),
                value.len() as i32 - 1,
                &mut bounds,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }

    fn paint(hwnd: HWND) {
        unsafe {
            let mut paint: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut paint);
            if dc.is_null() {
                return;
            }
            let painted = with_window_state(hwnd, |window| {
                let bounds = RECT {
                    left: 0,
                    top: 0,
                    right: WIDTH,
                    bottom: HEIGHT,
                };
                fill(dc, &bounds, color(17, 26, 45));
                fill(
                    dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: WIDTH,
                        bottom: 1,
                    },
                    color(59, 90, 136),
                );
                fill(
                    dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: 4,
                        bottom: HEIGHT,
                    },
                    color(115, 177, 255),
                );
                let _ = SetBkMode(dc, TRANSPARENT as i32);
                let queue = window.queue.borrow();
                if let Some(entry) = queue.0.front() {
                    let notice = &entry.notice;
                    let offset = if notice.secondary.is_empty() { 12 } else { 0 };
                    draw_line(dc, "ZP control", 9 + offset, 14, 600, color(139, 195, 255));
                    draw_line(dc, &notice.title, 31 + offset, 19, 600, color(248, 251, 255));
                    draw_line(dc, &notice.secondary, 59, 15, 400, color(202, 217, 240));
                }
            });
            if painted.is_none() {
                let _ = ValidateRect(hwnd, ptr::null());
            }
            let _ = EndPaint(hwnd, &paint);
        }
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

    pub(super) fn notify(&mut self, value: &serde_json::Value, settings: &serde_json::Value) {
        if let Some(notice) = Notice::notification(value, settings, self.current.is_some()) {
            self.platform.show(Entry {
                notice,
                source: self.source.clone(),
                replay: None,
            });
        }
    }

    pub(super) fn saved(&mut self, settings: &serde_json::Value) {
        if !hud_enabled(settings) {
            self.current = None;
            self.platform.refresh(None, settings["notify"] != false);
            return;
        }
        let Some(info) = self.current.as_ref() else {
            return;
        };
        self.platform.show(Entry {
            notice: Notice::saved(info),
            source: self.source.clone(),
            replay: Some(info.started),
        });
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
            notice: Notice { title: title.into(), secondary: String::new() },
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
        // The permanent brand line already identifies ZP control.
        assert!(Notice::saved(&unknown).secondary.is_empty());
    }
}
