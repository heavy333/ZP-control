use super::*;
use crate::media::{cancelled, unique_file};
use reqwest::{header::CONTENT_RANGE, StatusCode};

const MAX_SESSIONS: usize = 8;

#[derive(Default)]
pub(crate) struct Edits {
    sessions: Mutex<HashMap<String, Session>>,
}

struct Session {
    scope: String,
    generation: String,
    cancel: Cancel,
    item: Option<Item>,
    lease: Option<Arc<Temp>>,
}

impl Edits {
    fn insert(&self, key: String, session: Session) -> Result<()> {
        let mut sessions = self.sessions.lock();
        ensure!(!sessions.contains_key(&key), "Cloud editor session is already open.");
        ensure!(sessions.len() < MAX_SESSIONS, "Too many cloud editor sessions.");
        sessions.insert(key, session);
        Ok(())
    }

    fn remove(&self, key: &str, generation: Option<&str>) {
        let removed = {
            let mut sessions = self.sessions.lock();
            if generation.is_some_and(|expected| {
                sessions.get(key).is_none_or(|session| session.generation != expected)
            }) {
                return;
            }
            sessions.remove(key).map(|session| {
                // Mark cancellation before unlocking so a waiting completion cannot miss close.
                session.cancel.store(true, Ordering::Relaxed);
                session
            })
        };
        drop(removed);
    }

    fn clear(&self) {
        let removed = {
            let mut sessions = self.sessions.lock();
            for session in sessions.values() {
                session.cancel.store(true, Ordering::Relaxed);
            }
            std::mem::take(&mut *sessions)
        };
        drop(removed);
    }
}

struct CloudVideo {
    id: String,
    row: Value,
    key: String,
    size: u64,
    kind: String,
    extension: &'static str,
}

fn extension(kind: &str) -> Result<&'static str> {
    match kind.split(';').next().unwrap_or_default().trim() {
        "video/mp4" => Ok("mp4"),
        "video/quicktime" => Ok("mov"),
        "video/webm" => Ok("webm"),
        "video/x-matroska" => Ok("mkv"),
        "video/x-msvideo" => Ok("avi"),
        "video/mpeg" => Ok("mpeg"),
        "video/ogg" => Ok("ogv"),
        "video/3gpp" => Ok("3gp"),
        "video/3gpp2" => Ok("3g2"),
        _ => bail!("This cloud video format cannot be edited."),
    }
}

fn video_size(row: &Value) -> Result<u64> {
    let value = &row["size"];
    let size = value
        .as_u64()
        .or_else(|| value.as_str().and_then(|size| size.parse().ok()))
        .context("Cloud video size is unavailable. Refresh Library.")?;
    ensure!(size > 0, "Cloud video size is invalid. Refresh Library.");
    Ok(size)
}

fn cloud_video(core: &Core, id: &str) -> Result<CloudVideo> {
    let row = core.remote(id)?;
    ensure!(row["id"].as_str() == Some(id), "Refresh Library and choose a video.");
    let key = text(&row, "remoteId")?.to_owned();
    ensure!(
        !key.is_empty()
            && key != "."
            && key != ".."
            && id == format!("r-{key}")
            && !key.contains(['\\', '/'])
            && !key.chars().any(char::is_control),
        "Invalid Zipline file identifier. Refresh Library."
    );
    let kind = text(&row, "type")?.to_owned();
    ensure!(kind.starts_with("video/"), "Choose a cloud video.");
    let size = video_size(&row)?;
    let extension = extension(&kind)?;
    let name = text(&row, "name")?;
    ensure!(
        !name.trim().is_empty() && !name.chars().any(char::is_control),
        "Rename the cloud video before editing it."
    );
    Ok(CloudVideo { id: id.into(), row, key, size, kind, extension })
}

fn still_listed(core: &Core, video: &CloudVideo) -> Result<()> {
    let current = core.remote(&video.id)?;
    ensure!(
        current == video.row
            && current["id"].as_str() == Some(video.id.as_str())
            && text(&current, "remoteId")? == video.key
            && video_size(&current)? == video.size
            && text(&current, "type")? == video.kind,
        "Cloud video changed. Refresh Library and try again."
    );
    Ok(())
}

fn active(core: &Core, cancel: &Cancel) -> Result<()> {
    cancelled(cancel)?;
    ensure!(!core.closing.load(Ordering::Acquire), "ZP control is closing.");
    Ok(())
}

fn scope_and_api(core: &Core, expected: Option<&str>) -> Result<(String, Api)> {
    // Do not hold data while taking api: connect takes api then data.
    let (scope, account) = {
        let state = core.data.lock();
        (
            state.scope(),
            state.user.as_ref().map(|user| user.id.clone()),
        )
    };
    ensure!(!scope.is_empty(), "Connect a Zipline account in Settings.");
    if let Some(expected) = expected {
        ensure!(scope == expected, "Account changed. Reopen the video in Library.");
    }
    let api = core.connection()?;
    let current = core.data.lock();
    let account = account.context("Connect a Zipline account in Settings.")?;
    ensure!(
        current.scope() == scope && scope == format!("{}|{}", api.server, account),
        "Account changed. Reopen the video in Library."
    );
    drop(current);
    Ok((scope, api))
}

fn read_response(
    core: &Core,
    mut response: reqwest::blocking::Response,
    output: &mut fs::File,
    expected: u64,
    cancel: &Cancel,
) -> Result<()> {
    ensure!(
        response.status() == StatusCode::OK
            && !response.headers().contains_key(CONTENT_RANGE)
            && response.content_length().is_none_or(|length| length == expected),
        "Zipline did not return the complete cloud video. Refresh Library and try again."
    );
    let mut remaining = expected;
    // Include one extra byte so an overlong response is detected at every boundary.
    let mut buffer = [0u8; 128 * 1024 + 1];
    loop {
        active(core, cancel)?;
        let wanted = remaining.saturating_add(1).min(buffer.len() as u64) as usize;
        let read = response.read(&mut buffer[..wanted])?;
        active(core, cancel)?;
        if read == 0 {
            ensure!(remaining == 0, "Cloud video download ended early. Try again.");
            return Ok(());
        }
        ensure!(read as u64 <= remaining, "Cloud video is longer than expected.");
        output.write_all(&buffer[..read])?;
        remaining -= read as u64;
    }
}

impl Core {
    pub(crate) fn begin_edit(&self, v: &Value) -> Result<Value> {
        let key = text(v, "key")?;
        ensure!(
            (1..=96).contains(&key.len())
                && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
            "Invalid cloud editor session."
        );
        let id = text(v, "id")?;
        let generation = uid();
        let cancel = Cancel::default();
        // Register first so every later error has one cleanup path.
        self.edits.insert(key.to_owned(), Session {
            scope: String::new(),
            generation: generation.clone(),
            cancel: cancel.clone(),
            item: None,
            lease: None,
        })?;

        let result = (|| -> Result<Value> {
            let (video, api, scope) = {
                // Scope and listed metadata are atomic with account changes here only.
                let _config = self.config_lock.lock();
                active(self, &cancel)?;
                let (scope, api) = scope_and_api(self, None)?;
                let video = cloud_video(self, id)?;
                ensure!(self.data.lock().scope() == scope,
                    "Account changed. Reopen the video in Library.");
                let mut sessions = self.edits.sessions.lock();
                let session = sessions.get_mut(key).context("Cloud editor session was closed.")?;
                ensure!(session.generation == generation && !session.cancel.load(Ordering::Relaxed),
                    "Cloud editor session was closed.");
                session.scope = scope.clone();
                (video, api, scope)
            };

            active(self, &cancel)?;
            let (current_scope, current_api) = scope_and_api(self, Some(&scope))?;
            ensure!(current_api.server == api.server, "Account changed. Reopen the video in Library.");
            ensure!(current_scope == scope, "Account changed. Reopen the video in Library.");
            still_listed(self, &video)?;
            active(self, &cancel)?;
            let response = api.raw(&video.key, None).context("Could not download the cloud video.")?;
            active(self, &cancel)?;
            fs::create_dir_all(&self.cache)?;
            let path = self.cache.join(format!(".zipline-edit-{}.{}", uid(), video.extension));
            // Temp owns cleanup immediately after exclusive creation, including later errors.
            let mut output = unique_file(&path)?;
            let lease = Arc::new(Temp(path.clone()));
            {
                let mut sessions = self.edits.sessions.lock();
                let session = sessions.get_mut(key).context("Cloud editor session was closed.")?;
                ensure!(
                    session.generation == generation && !session.cancel.load(Ordering::Relaxed),
                    "Cloud editor session was closed."
                );
                session.lease = Some(lease);
            }
            let download = (|| -> Result<()> {
                read_response(self, response, &mut output, video.size, &cancel)?;
                output.sync_all()?;
                let metadata = output.metadata()?;
                ensure!(metadata.is_file() && metadata.len() == video.size,
                    "Downloaded cloud video has the wrong size.");
                Ok(())
            })();
            drop(output);
            if let Err(error) = download {
                return Err(error);
            }
            let lease = {
                let sessions = self.edits.sessions.lock();
                let session = sessions.get(key).context("Cloud editor session was closed.")?;
                ensure!(
                    session.generation == generation && !session.cancel.load(Ordering::Relaxed),
                    "Cloud editor session was closed."
                );
                session.lease.clone().context("Cloud editor file is unavailable.")?
            };
            let metadata = fs::symlink_metadata(&lease.0)?;
            ensure!(metadata.is_file() && metadata.len() == video.size,
                "Downloaded cloud video changed.");
            let item = Item {
                id: format!("edit-{}", uid()),
                file: path,
                name: safe_name(text(&video.row, "name")?),
                size: metadata.len(),
                created: ms(metadata.modified()?),
                kind: video.kind.clone(),
                game: video.row["game"].as_str().unwrap_or_default().into(),
                favorite: false,
                share: None,
                file_identity: None,
                saved_clip: None,
                recording: false,
                share_original: None,
                duration: None,
                bookmarks: Vec::new(),
            };

            active(self, &cancel)?;
            // Keep final scope validation and session commit in one account-change critical section.
            let _config = self.config_lock.lock();
            let (current_scope, current_api) = scope_and_api(self, Some(&scope))?;
            ensure!(current_scope == scope && current_api.server == api.server,
                "Account changed. Reopen the video in Library.");
            still_listed(self, &video)?;
            active(self, &cancel)?;
            let mut sessions = self.edits.sessions.lock();
            let session = sessions.get_mut(key).context("Cloud editor session was closed.")?;
            ensure!(
                !session.cancel.load(Ordering::Relaxed)
                    && session.generation == generation
                    && session.scope == scope,
                "Cloud editor session was closed or replaced."
            );
            session.item = Some(item.clone());
            session.lease = Some(lease);
            drop(sessions);
            let mut view = item.view(&scope);
            let object = view.as_object_mut().context("Invalid editor item.")?;
            object.remove("location");
            object.insert("temporary".into(), json!(true));
            object.insert("share".into(), Value::Null);
            Ok(view)
        })();
        if result.is_err() {
            // A stale request must never remove a newer request using the same key.
            self.edits.remove(key, Some(&generation));
        }
        result
    }

    pub(crate) fn close_edit(&self, key: &str) {
        self.edits.remove(key, None);
    }

    pub(crate) fn clear_edits(&self) {
        self.edits.clear();
    }

    pub(crate) fn edit_source(&self, id: &str) -> Result<(Item, Option<Arc<Temp>>)> {
        let Some(rest) = id.strip_prefix("edit-") else {
            return Ok((self.local(id)?, None));
        };
        ensure!(rest.len() == 32 && rest.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid temporary editor item.");
        // enqueue already holds config_lock; never acquire it here.
        let (item, lease, scope) = {
            let sessions = self.edits.sessions.lock();
            let session = sessions.values().find(|session| {
                !session.cancel.load(Ordering::Relaxed)
                    && session.item.as_ref().is_some_and(|item| item.id == id)
            }).context("Cloud editor session is closed. Reopen the video.")?;
            (
                session.item.clone().context("Cloud editor is still opening.")?,
                session.lease.clone().context("Cloud editor file is unavailable.")?,
                session.scope.clone(),
            )
        };
        ensure!(self.data.lock().scope() == scope && !self.closing.load(Ordering::Acquire),
            "Account changed. Reopen the video in Library.");
        let metadata = fs::symlink_metadata(&lease.0)?;
        ensure!(metadata.is_file() && metadata.len() == item.size
            && ms(metadata.modified()?) == item.created,
            "Temporary editor file changed. Reopen the cloud video.");
        Ok((item, Some(lease)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn core(dir: &Path) -> Result<Arc<Core>> {
        Core::new(
            dir.join("data"),
            dir.join("videos"),
            Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )
    }

    fn session(core: &Core, key: &str, item: Option<Item>, lease: Option<Arc<Temp>>) -> Result<Cancel> {
        let cancel = Cancel::default();
        core.edits.insert(key.into(), Session {
            scope: String::new(),
            generation: uid(),
            cancel: cancel.clone(),
            item,
            lease,
        })?;
        Ok(cancel)
    }

    #[test]
    fn invalid_ids_and_cleanup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = core(dir.path())?;
        let long = "x".repeat(97);
        for key in ["", "bad_key", "bad/key", long.as_str()] {
            assert!(core.begin_edit(&json!({"id":"r-one","key":key})).is_err());
        }
        assert!(core.begin_edit(&json!({"id":"r-one","key":"valid-key"})).is_err());
        assert!(core.edits.sessions.lock().is_empty());
        assert!(core.edit_source("edit-not-a-uuid").is_err());
        assert!(core.edit_source("edit-0123456789abcdef0123456789abcdef").is_err());
        assert!(core.edit_source("missing").is_err());
        core.close_edit("valid-key");
        core.close_edit("valid-key");
        core.clear_edits();
        Ok(())
    }

    #[test]
    fn lease_lifetime() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = core(dir.path())?;
        let path = core.cache.join(format!(".zipline-edit-{}.mp4", uid()));
        fs::write(&path, b"video")?;
        let item = Item {
            id: format!("edit-{}", uid()),
            file: path.clone(),
            name: "Clip.mp4".into(),
            size: 5,
            created: ms(fs::metadata(&path)?.modified()?),
            kind: "video/mp4".into(),
            game: String::new(),
            favorite: false,
            share: None,
            file_identity: None,
            saved_clip: None,
            recording: false,
            share_original: None,
            duration: None,
            bookmarks: Vec::new(),
        };
        let scope = core.data.lock().scope();
        core.edits.insert("session".into(), Session {
            scope,
            generation: uid(),
            cancel: Cancel::default(),
            item: Some(item.clone()),
            lease: Some(Arc::new(Temp(path.clone()))),
        })?;
        let (source, reader) = core.edit_source(&item.id)?;
        assert!(source == item);
        let reader = reader.unwrap();
        core.close_edit("session");
        assert!(path.exists());
        assert!(core.edit_source(&item.id).is_err());
        drop(reader);
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn clear_cancels_pending_and_stale_cleanup_is_scoped() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = core(dir.path())?;
        let first = session(&core, "same-key", None, None)?;
        let generation = core.edits.sessions.lock()["same-key"].generation.clone();
        core.clear_edits();
        assert!(first.load(Ordering::Relaxed));
        assert!(core.edits.sessions.lock().is_empty());
        session(&core, "same-key", None, None)?;
        core.edits.remove("same-key", Some(&generation));
        assert!(core.edits.sessions.lock().contains_key("same-key"));
        Ok(())
    }
}
