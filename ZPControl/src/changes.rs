//! Wait on directory changes instead of repeatedly listing unchanged folders.
use crate::core::Core;
use std::{os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{
        FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    },
    System::Threading::WaitForSingleObject,
};

pub(crate) struct Directory(HANDLE);

impl Directory {
    pub fn open(path: &Path) -> Option<Self> {
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let flags =
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
        // SAFETY: the terminated path remains alive across the call. A valid
        // change notification handle is owned by this thread until Drop.
        let handle = unsafe { FindFirstChangeNotificationW(path.as_ptr(), 0, flags) };
        (handle != INVALID_HANDLE_VALUE && !handle.is_null()).then(|| Self(handle))
    }

    pub fn wait(&self, millis: u32) -> Option<bool> {
        // SAFETY: the handle is live and exclusively owned by this watcher.
        // Rearm before scanning so changes during enumeration are not lost.
        unsafe {
            match WaitForSingleObject(self.0, millis) {
                WAIT_TIMEOUT => Some(false),
                WAIT_OBJECT_0 if FindNextChangeNotification(self.0) != 0 => Some(true),
                _ => None,
            }
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        // SAFETY: this is the one matching close for a successful open.
        unsafe {
            FindCloseChangeNotification(self.0);
        }
    }
}

#[derive(Default)]
pub(crate) struct MediaChanges {
    folders: Option<[Directory; 2]>,
    settle: bool,
}

impl MediaChanges {
    pub fn due(&mut self, app: &Core, reconcile: bool) -> bool {
        // Preserve the five-second polling path for a user's watch folder,
        // which may be on a device with unreliable filesystem events.
        let watch = app.data.lock().settings["watch"]
            .as_str()
            .is_some_and(|p| !p.is_empty());
        if watch {
            self.folders = None;
            return true;
        }

        // Recreate handles periodically in case a directory was replaced.
        if reconcile || self.folders.is_none() {
            self.folders = Directory::open(&app.clips)
                .zip(Directory::open(&app.exports))
                .map(|(a, b)| [a, b]);
            self.settle = true;
            return true;
        }
        let mut changed = false;
        for folder in self.folders.as_ref().unwrap() {
            match folder.wait(0) {
                Some(event) => changed |= event,
                None => {
                    self.folders = None;
                    return true;
                }
            }
        }
        // The importer only accepts a file after two identical observations.
        let previous = std::mem::replace(&mut self.settle, changed);
        previous || changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Tools;
    use serde_json::json;
    use std::{fs, sync::Arc};

    #[test]
    fn watches_changes_and_rearms_after_each_signal() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let watcher = Directory::open(tmp.path()).unwrap();
        assert_eq!(watcher.wait(0), Some(false));
        let path = tmp.path().join("incoming");
        fs::write(&path, "[]")?;
        assert_eq!(watcher.wait(2000), Some(true));
        fs::rename(&path, path.with_extension("json"))?;
        assert_eq!(watcher.wait(2000), Some(true));
        Ok(())
    }

    #[test]
    fn stable_folders_are_skipped_but_new_files_get_a_second_observation() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let app = Core::new(
            tmp.path().join("home"),
            tmp.path().join("clips"),
            Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )?;
        let mut changes = MediaChanges::default();
        assert!(changes.due(&app, true));
        assert!(changes.due(&app, false));
        assert!(!changes.due(&app, false));
        fs::write(app.clips.join("file.png"), "stub")?;
        assert!(changes.due(&app, false));
        app.scan()?;
        assert!(app.data.lock().library.is_empty());
        assert!(changes.due(&app, false));
        app.scan()?;
        assert_eq!(app.data.lock().library.len(), 1);
        assert!(changes.due(&app, true));
        app.data.lock().settings["watch"] = json!("extra");
        for _ in 0..3 {
            assert!(changes.due(&app, false));
        }
        Ok(())
    }
}
