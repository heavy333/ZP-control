use serde_json::Value;

const BINDINGS: [(&'static str, &'static str); 9] = [
    ("recordKey", "record"),
    ("replayKey", "replay"),
    ("libraryKey", "library"),
    ("pasteKey", "paste"),
    ("replay15Key", "replay15"),
    ("replay30Key", "replay30"),
    ("replay60Key", "replay60"),
    ("bookmarkKey", "bookmark"),
    ("startReplayKey", "startReplay"),
];

pub(super) fn is_side(key: &str) -> bool {
    side_index(key).is_some()
}

pub(super) struct Buttons {
    actions: [Option<&'static str>; 2],
    previous: [bool; 2],
    enabled: bool,
}

impl Buttons {
    pub(super) fn new() -> Self {
        Self {
            actions: [None, None],
            previous: [false; 2],
            enabled: false,
        }
    }

    pub(super) fn configure(&mut self, settings: &serde_json::Value) {
        let current = self.read();
        self.configure_with(settings, current);
    }

    fn configure_with(&mut self, settings: &Value, current: [bool; 2]) {
        self.actions = [None, None];
        for (setting, action) in BINDINGS {
            let Some(key) = settings[setting].as_str() else {
                continue;
            };
            let Some(button) = side_index(key) else {
                continue;
            };
            if self.actions[button].is_none() {
                self.actions[button] = Some(action);
            }
        }
        self.enabled = self.actions.iter().any(Option::is_some);
        self.previous = current;
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn poll(&mut self) -> Vec<&'static str> {
        let current = self.read();
        self.advance(current)
    }

    fn advance(&mut self, current: [bool; 2]) -> Vec<&'static str> {
        if !self.enabled {
            self.previous = current;
            return Vec::new();
        }
        let mut actions = Vec::new();
        for button in 0..2 {
            if current[button] && !self.previous[button] {
                if let Some(action) = self.actions[button] {
                    actions.push(action);
                }
            }
        }
        self.previous = current;
        actions
    }

    #[cfg(windows)]
    fn read(&self) -> [bool; 2] {
        unsafe {
            [
                GetAsyncKeyState(0x05) as u16 & 0x8000 != 0,
                GetAsyncKeyState(0x06) as u16 & 0x8000 != 0,
            ]
        }
    }

    #[cfg(not(windows))]
    fn read(&self) -> [bool; 2] {
        [false; 2]
    }
}

fn side_index(key: &str) -> Option<usize> {
    match key {
        "Mouse 4" => Some(0),
        "Mouse 5" => Some(1),
        _ => None,
    }
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(mouse4: &str, mouse5: &str) -> Value {
        json!({
            "recordKey": mouse4,
            "replayKey": mouse5,
            "libraryKey": "",
            "pasteKey": "",
            "replay15Key": "",
            "replay30Key": "",
            "replay60Key": "",
            "bookmarkKey": "",
            "startReplayKey": ""
        })
    }

    fn seeded(settings: &Value, held: [bool; 2]) -> Buttons {
        let mut buttons = Buttons::new();
        buttons.configure_with(settings, held);
        buttons
    }

    #[test]
    fn emits_once_per_fresh_press_and_supports_both_buttons() {
        let settings = settings("Mouse 4", "Mouse 5");
        let mut buttons = seeded(&settings, [false; 2]);

        assert_eq!(buttons.advance([true, false]), vec!["record"]);
        assert!(buttons.advance([true, false]).is_empty());
        assert_eq!(buttons.advance([true, true]), vec!["replay"]);
        assert!(buttons.advance([true, true]).is_empty());
        assert!(buttons.advance([false, false]).is_empty());
        assert_eq!(buttons.advance([true, true]), vec!["record", "replay"]);
    }

    #[test]
    fn held_buttons_do_not_activate_when_configured() {
        let settings = settings("Mouse 4", "Mouse 5");
        let mut buttons = seeded(&settings, [true, true]);

        assert!(buttons.advance([true, true]).is_empty());
        assert!(buttons.advance([false, true]).is_empty());
        assert_eq!(buttons.advance([true, true]), vec!["record"]);
    }

    #[test]
    fn release_rearms_only_that_button() {
        let settings = settings("Mouse 4", "Mouse 5");
        let mut buttons = seeded(&settings, [false, false]);

        assert_eq!(buttons.advance([true, true]), vec!["record", "replay"]);
        assert!(buttons.advance([false, true]).is_empty());
        assert_eq!(buttons.advance([true, true]), vec!["record"]);
    }

    #[test]
    fn mappings_follow_settings_and_ignore_duplicates() {
        let settings = json!({
            "recordKey": "Ctrl+Shift+F9",
            "replayKey": "Mouse 5",
            "libraryKey": "Mouse 5",
            "pasteKey": "Mouse 4",
            "replay15Key": "mouse 4",
            "replay30Key": "Mouse 4 ",
            "replay60Key": "",
            "bookmarkKey": "Mouse 4",
            "startReplayKey": "Mouse 5"
        });
        let mut buttons = seeded(&settings, [false; 2]);

        assert!(buttons.enabled());
        assert_eq!(buttons.advance([true, true]), vec!["paste", "replay"]);
        assert!(!is_side("mouse 4"));
        assert!(!is_side("Mouse 4 "));
        assert!(is_side("Mouse 4"));
        assert!(is_side("Mouse 5"));
    }

    #[test]
    fn disabled_configuration_never_emits_and_reconfiguration_seeds_held_state() {
        let mut buttons = Buttons::new();
        buttons.configure_with(&json!({}), [false; 2]);
        assert!(!buttons.enabled());
        assert!(buttons.advance([true, true]).is_empty());

        buttons.configure_with(&settings("Mouse 4", "Mouse 5"), [true, true]);
        assert!(buttons.enabled());
        assert!(buttons.advance([true, true]).is_empty());
        assert!(buttons.advance([false, false]).is_empty());
        assert_eq!(buttons.advance([false, true]), vec!["replay"]);

        buttons.configure_with(&settings("", ""), [false; 2]);
        assert!(!buttons.enabled());
        assert!(buttons.advance([true, true]).is_empty());
    }
}
