use crate::{
    api::{mime, text, Account, Api, Remote},
    capture::Capture,
    jobs::Job,
    media::{Cancel, Options, Temp, Tools},
};
use anyhow::{bail, ensure, Context, Result};
#[cfg(windows)]
use base64::Engine as _;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[path = "cloud_edit.rs"]
mod cloud_edit;
#[path = "local_index.rs"]
mod local_index;
#[path = "batch_delete.rs"]
mod batch_delete;

pub fn uid() -> String {
    Uuid::new_v4().simple().to_string()
}
pub fn ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}
pub fn now() -> u64 {
    ms(SystemTime::now())
}
pub fn safe_name(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(|c| !c.is_control() && !"\\/:*?\"<>|".contains(*c))
        .take(95)
        .collect();
    let t = s.trim_matches([' ', '.']);
    if t.is_empty() {
        "Clip".to_string()
    } else {
        t.to_owned()
    }
}
pub type Events = Arc<dyn Fn(&str, Value) + Send + Sync>;
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub settings: Value,
    pub user: Option<Account>,
    #[serde(default)]
    pub last_scope: String,
    pub secret: String,
    pub library: Vec<Item>,
    // Display labels by server/account scope and remote file ID. Never used
    // to resolve local files or authorize sharing, cleanup or deletion.
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    cloud_games: HashMap<String, HashMap<String, String>>,
    pub hidden: HashMap<PathBuf, u64>,
    pub jobs: Vec<Job>,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SavedClip {
    Replay,
    Highlight,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub id: String,
    pub file: PathBuf,
    pub name: String,
    pub size: u64,
    pub created: u64,
    pub kind: String,
    pub game: String,
    pub favorite: bool,
    pub share: Option<(String, Remote)>,
    // Older Libraries have neither a pinned identity nor upload provenance.
    #[serde(default)]
    pub file_identity: Option<String>,
    #[serde(default)]
    pub recording: bool,
    // Assigned by capture/export only. An imported file with the same name
    // must never gain permission for automatic cleanup after a manual share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_clip: Option<SavedClip>,
    #[serde(default)]
    pub share_original: Option<bool>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub bookmarks: Vec<f64>,
}
impl Item {
    pub fn capture_kind(&self) -> Option<&'static str> {
        match (self.recording, self.saved_clip) {
            (true, None) => Some("recording"),
            (false, Some(SavedClip::Replay)) => Some("replay"),
            (false, Some(SavedClip::Highlight)) => Some("highlight"),
            _ => None,
        }
    }

    pub fn view(&self, scope: &str) -> Value {
        let share = self
            .share
            .as_ref()
            .filter(|(who, _)| who == scope)
            .map(|(_, f)| f);
        json!({"id":self.id,"location":self.file.parent(),"name":self.name,"type":self.kind,"favorite":self.favorite,"share":share,
        "size":self.size,"created":self.created,"duration":self.duration,"game":self.game,"bookmarks":self.bookmarks,
        "recording":self.recording,"captureKind":self.capture_kind()})
    }
}
#[derive(PartialEq)]
struct VideoTargets {
    scope: String,
    local: Option<Item>,
    remote: Option<String>,
    compare_bytes: bool,
}

// Keep only a snapshot, never a connection, file handle or lock, while the
// user reviews a deletion. Only the currently open review can be committed.
struct PendingDelete {
    token: String,
    expires: Instant,
    action: ReviewedDelete,
}

enum ReviewedDelete {
    Single {
        id: String,
        cloud: bool,
        copies: Option<String>,
        target: DeleteTarget,
    },
    Batch(batch_delete::Batch),
}

#[derive(PartialEq)]
enum DeleteTarget {
    Video {
        targets: Box<VideoTargets>,
        identity: Option<String>,
        remote: Option<DeleteRemote>,
    },
    Cloud(DeleteRemote),
}

#[derive(PartialEq, Serialize)]
struct DeleteRemote {
    server: String,
    name: String,
    stored: String,
    id: String,
    #[serde(skip)]
    scope: String,
    #[serde(skip)]
    kind: String,
    #[serde(skip)]
    size: Value,
    #[serde(skip)]
    created: Value,
}

fn delete_copies(v: &Value) -> Result<Option<&str>> {
    match v.get("copies") {
        None => Ok(None),
        Some(value) => value.as_str()
            .filter(|scope| matches!(*scope, "local" | "remote" | "both"))
            .map(Some)
            .context("Choose local, remote, or both copies."),
    }
}

fn copies_exist(targets: &VideoTargets, copies: &str) -> bool {
    match copies {
        "local" => targets.local.is_some(),
        "remote" => targets.remote.is_some(),
        "both" => targets.local.is_some() && targets.remote.is_some(),
        _ => false,
    }
}

fn copies_required(targets: &VideoTargets, copies: Option<&str>) -> Result<bool> {
    if let Some(scope) = copies {
        ensure!(copies_exist(targets, scope), "Choose copies that are present for this video.");
        Ok(false)
    } else {
        Ok(targets.local.is_some() && targets.remote.is_some())
    }
}

fn copies_match(targets: &VideoTargets, reviewed: Option<&str>, requested: Option<&str>) -> bool {
    match (reviewed, requested) {
        (Some(expected), Some(actual)) => expected == actual && copies_exist(targets, expected),
        (None, None) => targets.local.is_some() != targets.remote.is_some(),
        _ => false,
    }
}

impl State {
    pub(crate) fn remember_game(&mut self, scope: &str, key: &str, game: &str) -> bool {
        if scope.is_empty() || scope != self.scope() || key.is_empty() || game.trim().is_empty() {
            return false;
        }
        let labels = self.cloud_games.entry(scope.into()).or_default();
        if labels.get(key).is_some_and(|existing| existing == game) {
            return false;
        }
        labels.insert(key.into(), game.into());
        true
    }

    fn apply_cloud_game(&self, row: &mut Value) {
        if !row["type"].as_str().is_some_and(|kind| kind.starts_with("video/")) {
            return;
        }
        if let Some(game) = row["remoteId"].as_str()
            .and_then(|id| self.cloud_games.get(&self.scope())?.get(id))
        {
            row["game"] = json!(game);
        }
    }

    fn restore_games(&mut self) {
        // Older versions lost labels on edits and didn't store remote labels.
        for item in &mut self.library {
            if !item.kind.starts_with("video/") {
                continue;
            }
            if item.game.is_empty() {
                item.game = item.file.file_name().and_then(|n| n.to_str())
                    .and_then(crate::capture::game_from_name).unwrap_or_default().into();
            }
            if let Some((scope, remote)) = &item.share {
                if !scope.is_empty() && !remote.id.is_empty() && !remote.pending && !remote.processing && !item.game.is_empty() {
                    self.cloud_games.entry(scope.clone()).or_default().entry(remote.id.clone())
                        .or_insert_with(|| item.game.clone());
                }
            }
        }
    }

    fn video_targets(&self, id: &str, cloud: Option<&Value>) -> Result<VideoTargets> {
        let scope = self.scope();
        let mut local = None;
        let mut remote = None;
        let mut compare_bytes = false;
        if let Some(row) = cloud {
            let key = text(row, "remoteId")?;
            ensure!(!scope.is_empty() && id == format!("r-{key}") && row["id"] == id
                && text(row, "type")?.starts_with("video/"), "Refresh Library and choose a video.");
            remote = Some(key.to_owned());
        } else {
            let item = self.library.iter().find(|f| f.id == id).context("Video missing from Library.")?;
            local = Some(item.clone());
            if let Some((owner, r)) = &item.share {
                ensure!(!scope.is_empty() && owner == &scope, "Reconnect the account that shared this video.");
                remote = Some(r.id.clone());
            }
        }
        if let Some(key) = &remote {
            ensure!(!key.is_empty(), "Missing Zipline ID.");
            let mut linked = self.library.iter().filter(|f| f.share.as_ref()
                .is_some_and(|(owner, r)| owner == &scope && r.id == *key));
            if let Some(item) = linked.next() {
                ensure!(linked.next().is_none(), "Multiple local files reference this upload. Check Library.");
                let (_, r) = item.share.as_ref().unwrap();
                ensure!(!r.pending && !r.processing && r.kind.starts_with("video/"), "Upload not confirmed as a video.");
                let mut receipts = self.jobs.iter().filter(|j| j.scope == scope
                    && j.remote.as_ref().is_some_and(|r| r.id == *key));
                let receipt = receipts.next();
                ensure!(receipts.next().is_none(), "Ambiguous upload history.");
                if let Some(j) = receipt {
                    ensure!(!j.deleted && j.file == item.file && j.size == item.size
                        && j.mtime == item.created && (j.library_id.is_empty() || j.library_id == item.id),
                        "Upload and local file do not match.");
                }
                // A rendered upload references its source for link sharing only.
                // Its source recording must never be treated as the uploaded clip.
                let edit = item.share_original == Some(false) || r.size != item.size
                    || receipt.is_some_and(|j| j.output_bytes.is_some() || j.options.export_only
                        || j.highlight.is_some());
                if !edit {
                    local = Some(item.clone());
                    compare_bytes = item.share_original.is_none() && receipt.is_none();
                } else if cloud.is_none() {
                    remote = None;
                }
            }
        }
        if let Some(f) = &local {
            ensure!(f.kind.starts_with("video/") && mime(&f.file).starts_with("video/")
                && f.file.is_absolute() && !f.id.is_empty()
                && self.library.iter().filter(|other| other.id == f.id || other.file == f.file).count() == 1,
                "Choose a single local video.");
        }
        ensure!(!self.jobs.iter().any(|j| !j.finished() && (
            local.as_ref().is_some_and(|f| j.uses_local(f))
            || remote.as_ref().is_some_and(|key| j.scope == scope && j.remote.as_ref().is_some_and(|r| r.id == *key))
        )), "Finish or cancel transfers for this video before deleting it.");
        Ok(VideoTargets { scope, local, remote, compare_bytes })
    }

    fn forget_remote(&mut self, scope: &str, key: &str) {
        if let Some(labels) = self.cloud_games.get_mut(scope) {
            labels.remove(key);
        }
        for item in &mut self.library {
            if item.share.as_ref().is_some_and(|(owner, r)| owner == scope && r.id == key) {
                item.share = None;
                item.share_original = None;
            }
        }
        for j in &mut self.jobs {
            if j.scope == scope && j.remote.as_ref().is_some_and(|r| r.id == key) {
                j.shared = false;
                j.deleted = true;
                j.preview.clear();
                j.error.clear();
                j.stage = "Done".into();
            }
        }
    }
}

impl Item {
    fn verify_media(&self, file: &fs::File) -> Result<String> {
        for path in self.file.ancestors() {
            let meta = path.symlink_metadata()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(meta.file_attributes() & 0x400 == 0, "File path contains a reparse point.");
            }
            ensure!(if path == self.file { meta.is_file() } else { meta.is_dir() }, "Unsafe file path.");
        }
        let identity = crate::jobs::saved_identity(file, self.size, self.created)?;
        ensure!(self.file_identity.as_ref().is_none_or(|saved| saved == &identity),
            "This file has been replaced. Reimport it and check the new file.");
        Ok(identity)
    }
}

// An optional compatibility copy belongs only to its player. It can never
// substitute for the user's export, which always uses the source and edits.
pub(crate) struct Playback {
    key: String,
    item: String,
    cancel: Cancel,
    file: Option<Arc<Temp>>,
}
pub struct Core {
    pub data: Mutex<State>,
    pub api: Mutex<Option<Api>>,
    pub cloud: Mutex<HashMap<String, Value>>,
    pending_delete: Mutex<Option<PendingDelete>>,
    deleting: Mutex<Option<(String, Cancel)>>,
    pub(crate) edits: cloud_edit::Edits,
    pub tools: Tools,
    pub home: PathBuf,
    pub clips: PathBuf,
    pub exports: PathBuf,
    pub cache: PathBuf,
    pub event: Events,
    pub workers: Mutex<HashMap<String, Cancel>>,
    pub pumping: AtomicBool,
    pub capture: Mutex<Option<Capture>>,
    pub(crate) mic_test: Mutex<Option<(String, Cancel)>>,
    pub(crate) replay_save: Mutex<()>,
    pub(crate) playback: Mutex<Option<Playback>>,
    audio_reads: Mutex<HashMap<String, Cancel>>,
    pub saving: Mutex<()>,
    pub thumbs: Mutex<()>,
    pub ticker: Mutex<HashMap<PathBuf, (u64, u64)>>,
    pub config_lock: Mutex<()>,
    pub last_error: Mutex<String>,
    pub key_error: Mutex<String>,
    pub closing: AtomicBool,
}

pub(crate) struct MicTest {
    key: String,
    device: String,
    cancel: Cancel,
}

struct MicTestGuard<'a> {
    core: &'a Core,
    key: String,
}
impl Drop for MicTestGuard<'_> {
    fn drop(&mut self) {
        let mut active = self.core.mic_test.lock();
        if active.as_ref().is_some_and(|(key, _)| key == &self.key) {
            *active = None;
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AutoReplay {
    pub enabled: bool,
    pub mode: String,
    games: Vec<String>,
    pub sound: bool,
    pub mic: bool,
}

fn local_game_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if !(8..=1024).contains(&bytes.len())
        || !bytes[0].is_ascii_alphabetic()
        || !matches!(&bytes[1..3], b":\\" | b":/")
    {
        return false;
    }
    let rest = &path[3..];
    let components = rest.split(['\\', '/']);
    components.clone().all(|part| {
        !part.is_empty()
            && !part.ends_with(['.', ' '])
            && !part.contains(['<', '>', '"', ':', '|', '?', '*'])
            && !part.chars().any(char::is_control)
    }) && components.last().is_some_and(|file| {
        file.len() > 4 && file.to_ascii_lowercase().ends_with(".exe")
    })
}

pub(crate) fn auto_policy(value: &Value) -> Result<AutoReplay> {
    ensure!(value.is_object(), "Invalid automatic replay settings.");
    let policy: AutoReplay = serde_json::from_value(value.clone())
        .context("Invalid automatic replay settings.")?;
    ensure!(matches!(policy.mode.as_str(), "game" | "desktop"), "Choose a replay mode.");
    ensure!(policy.games.len() <= 128, "Choose up to 128 games.");
    ensure!(policy.games.iter().all(|path| local_game_path(path)),
        "Choose a local game executable (.exe).");
    Ok(policy)
}

fn shortcut(value: &Value) -> Option<String> {
    let mut parts = value
        .as_str()?
        .split('+')
        .map(|part| part.trim().to_ascii_lowercase())
        .map(|part| if part == "control" { "ctrl".to_string() } else { part })
        .collect::<Vec<_>>();
    if parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    parts.sort_unstable();
    Some(parts.join("+"))
}

fn audio_key(key: &str) -> Result<&str> {
    ensure!(
        (1..=96).contains(&key.len())
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Invalid audio request key."
    );
    Ok(key)
}

fn mic_test_key(v: &Value) -> Result<&str> {
    let key = v
        .get("key")
        .and_then(Value::as_str)
        .context("Invalid microphone test key.")?;
    Uuid::parse_str(key).context("Invalid microphone test key.")?;
    Ok(key)
}

fn defaults() -> Value {
    json!({"server":"","cdn":"","chunk":8,"tray":true,
       "autoUpdate":true,"notify":true,"replaySound":true,"replayHud":true,"hover":true,"copy":"normal","context":false,"watch":"","local":false,"preset":"discord","encoder":"auto",
       "startReplayKey":"Ctrl+Shift+F8","recordKey":"Ctrl+Shift+F9","replayKey":"Ctrl+Shift+F10","replay15Key":"","replay30Key":"","replay60Key":"","bookmarkKey":"",
       "libraryKey":"Ctrl+Shift+L","pasteKey":"Ctrl+Shift+U",
       "autoUpload":false,"removeAfterUpload":true,
       "autoReplay":{"enabled":false,"mode":"game","games":[],"sound":true,"mic":true},
       "profiles":[],"capture":{"height":1080,"fps":60,"mbps":14,"seconds":30,"system":true,"mic":true,"micVolume":100,"extraAudio":[],"game":"","cursor":true,"encoder":"auto","gameOnly":false}})
}
impl Core {
    pub fn new(home: PathBuf, videos: PathBuf, tools: Tools, event: Events) -> Result<Arc<Self>> {
        let clips = videos.join("Recordings");
        let exports = videos.join("Exports");
        let cache = home.join("media-cache");
        for d in [&home, &clips, &exports, &cache] {
            fs::create_dir_all(d).with_context(|| format!("Cannot create {}", d.display()))?
        }
        for v in fs::read_dir(&cache)?.flatten() {
            let name = v.file_name();
            let n = name.to_string_lossy();
            if n.starts_with("preview-") || n.starts_with("job-") || n.starts_with(".zipline-") {
                if v.file_type()?.is_file() {
                    let _ = fs::remove_file(v.path());
                }
            }
        }
        let file = home.join("library.json");
        let mut state: State = if file.exists() {
            serde_json::from_slice(&fs::read(&file)?)
                .context("Library data is unreadable. Keep a backup before resetting.")?
        } else {
            State::default()
        };
        let start_replay_missing = state.settings.get("startReplayKey").is_none();
        let mut prefs = defaults();
        if let Some(obj) = state.settings.as_object() {
            for (k, v) in obj {
                if k == "capture" {
                    if let Some(saved) = v.as_object() {
                        let capture = prefs["capture"].as_object_mut().unwrap();
                        for (key, value) in saved {
                            if key == "micVolume" {
                                if value.as_u64().is_some_and(|volume| volume <= 200) {
                                    capture.insert(key.clone(), value.clone());
                                }
                                continue;
                            }
                            if key == "extraAudio" {
                                if serde_json::from_value::<Vec<crate::capture::AudioDevice>>(value.clone())
                                    .is_ok_and(|extras| crate::capture::validate_extra_audio(&extras).is_ok())
                                {
                                    capture.insert(key.clone(), value.clone());
                                }
                                continue;
                            }
                            capture.insert(key.clone(), value.clone());
                        }
                    }
                } else if (k == "autoReplay" && auto_policy(v).is_err())
                    || (matches!(k.as_str(), "replaySound" | "replayHud" | "autoUpdate") && !v.is_boolean())
                    || (k == "startReplayKey" && !v.is_string())
                {
                    continue;
                } else if k == "autoUpload" {
                    // Older versions defaulted this on. Never revive that choice.
                    continue;
                } else if k == "removeAfterUpload" {
                    prefs[k] = json!(v.as_bool().unwrap_or(false));
                } else if prefs.get(k).is_some() {
                    prefs[k] = v.clone()
                }
            }
        }
        if start_replay_missing {
            let collision = shortcut(&prefs["startReplayKey"]).is_some_and(|start| {
                [
                    "recordKey",
                    "replayKey",
                    "replay15Key",
                    "replay30Key",
                    "replay60Key",
                    "bookmarkKey",
                    "libraryKey",
                    "pasteKey",
                ]
                .iter()
                .any(|key| shortcut(&prefs[*key]).as_deref() == Some(start.as_str()))
            });
            if collision {
                prefs["startReplayKey"] = json!("");
            }
        }
        state.settings = prefs;
        // A session-only login can disappear on restart. Preserve its destination
        // before clearing the user so subsequent saves can't follow another login.
        if state.user.is_some() {
            state.last_scope = state.scope();
        }
        #[allow(unused_mut)]
        let mut api = None;
        #[cfg(windows)]
        if !state.secret.is_empty() {
            if let Ok(token) = crate::windows::unprotect(
                &state.secret,
                state.settings["server"].as_str().unwrap_or_default(),
            ) {
                api = Api::new(
                    text(&state.settings, "server")?,
                    state.settings["cdn"].as_str().unwrap_or_default(),
                    &token,
                    state.settings["chunk"].as_u64().unwrap_or(8),
                )
                .ok();
            }
        }
        if api.is_none() {
            state.secret.clear();
            state.user = None
        }
        state.restore_games();
        state.recover_jobs();
        Ok(Arc::new(Self {
            data: Mutex::new(state),
            api: Mutex::new(api),
            cloud: Default::default(),
            pending_delete: Default::default(),
            deleting: Default::default(),
            edits: Default::default(),
            tools,
            home,
            clips,
            exports,
            cache,
            event,
            workers: Default::default(),
            pumping: AtomicBool::new(false),
            capture: Mutex::new(None),
            mic_test: Default::default(),
            replay_save: Default::default(),
            playback: Default::default(),
            audio_reads: Default::default(),
            saving: Default::default(),
            thumbs: Default::default(),
            ticker: Default::default(),
            config_lock: Default::default(),
            last_error: Default::default(),
            key_error: Default::default(),
            closing: AtomicBool::new(false),
        }))
    }
    pub fn save(&self) -> Result<()> {
        let _guard = self.saving.lock();
        let data = serde_json::to_vec(&*self.data.lock())?;
        self.write_library(&data)
    }
    // Callers hold saving through the atomic replacement of library.json.
    pub(crate) fn write_library(&self, data: &[u8]) -> Result<()> {
        let out = self.home.join("library.json");
        let tmp = self.home.join("library.new");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, out)?;
        Ok(())
    }
    pub fn note(&self, msg: &str) {
        (self.event)("notice", json!(msg))
    }
    pub fn notify(&self, title: &str, body: &str) {
        if self.data.lock().settings["notify"] == true {
            (self.event)("notify", json!({"title":title,"body":body}))
        }
    }
    pub fn local(&self, id: &str) -> Result<Item> {
        self.data
            .lock()
            .library
            .iter()
            .find(|f| f.id == id)
            .cloned()
            .context("File is no longer in this library.")
    }
    pub fn connection(&self) -> Result<Api> {
        self.api
            .lock()
            .clone()
            .context("Connect a Zipline account in Settings.")
    }
    pub fn remote(&self, id: &str) -> Result<Value> {
        self.cloud
            .lock()
            .get(id)
            .cloned()
            .context("Refresh Library and try again.")
    }
    pub fn model(&self) -> Value {
        let capture = self.capture.lock().as_ref().map(|c| c.status());
        let state = self.data.lock();
        json!({"settings":state.settings,"library":state.library_view(),"jobs":state.job_view(),"user":state.user,
       "clips":self.clips,"exportsFolder":self.exports,"platform":if cfg!(windows){"win32"}else{"test"},
       "installedBuild":cfg!(all(windows, feature = "installed")),
       "sessionOnly":state.user.is_some()&&state.secret.is_empty(),"version":env!("CARGO_PKG_VERSION"),"capture":capture,
       "scanError":*self.last_error.lock(),"hotkeyError":*self.key_error.lock()})
    }
    pub fn library_event(&self) {
        let items = self.data.lock().library_view();
        (self.event)("library", json!(items))
    }
    pub fn ingest(&self, files: Vec<PathBuf>, watched: bool, game: &str) -> Result<Vec<Value>> {
        self.ingest_inner(files, watched, game, None, None)
    }
    pub fn ingest_recording(
        &self,
        file: PathBuf,
        game: &str,
        mut bookmarks: Vec<f64>,
    ) -> Result<()> {
        bookmarks.retain(|v| v.is_finite() && (0.0..=86400.0).contains(v));
        bookmarks.sort_unstable_by(f64::total_cmp);
        bookmarks.dedup();
        bookmarks.truncate(200);
        self.ingest_inner(vec![file], false, game, Some(bookmarks), None)?;
        Ok(())
    }
    pub(crate) fn ingest_clip(&self, file: &Path, game: &str, kind: SavedClip) -> Result<()> {
        let added = self.ingest_inner(vec![file.to_owned()], false, game, None, Some(kind))?;
        ensure!(!added.is_empty(), "Couldn't add the clip to On this PC.");
        Ok(())
    }

    fn ingest_inner(
        &self,
        files: Vec<PathBuf>,
        watched: bool,
        game: &str,
        bookmarks: Option<Vec<f64>>,
        saved: Option<SavedClip>,
    ) -> Result<Vec<Value>> {
        let mut added = Vec::new();
        for file in files {
            if !file.is_absolute() {
                continue;
            }
            let Some(name) = file
                .file_name()
                .and_then(|f| f.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if name.starts_with(".zipline-") {
                continue;
            }
            let Ok(m) = file.symlink_metadata() else {
                continue;
            };
            if !m.is_file() || m.len() == 0 {
                continue;
            }
            let kind = mime(&file);
            if watched && !is_media(&kind) {
                continue;
            }
            let created = ms(m.modified()?);
            let file_identity = if is_media(&kind) {
                fs::File::open(&file).ok()
                    .and_then(|f| crate::jobs::saved_identity(&f, m.len(), created).ok())
            } else {
                None
            };
            let recording_call = bookmarks.is_some()
                && !watched
                && file.parent() == Some(self.clips.as_path())
                && kind == "video/mp4";
            let recording = recording_call && file_identity.is_some();
            let saved_clip = saved.filter(|source| {
                let folder = match source {
                    SavedClip::Replay => &self.clips,
                    SavedClip::Highlight => &self.exports,
                };
                !watched && !recording_call && kind == "video/mp4"
                    && file.parent() == Some(folder.as_path()) && file_identity.is_some()
            });
            let mut state = self.data.lock();
            if watched && state.hidden.get(&file) == Some(&created) {
                continue;
            }
            let scope = state.scope();
            if let Some(marks) = &bookmarks {
                if let Some(n) = state.library.iter().position(|v| v.file == file) {
                    let replace = {
                        let existing = &state.library[n];
                        let unchanged = existing.created == created && existing.size == m.len();
                        let same_identity = matches!((&existing.file_identity, &file_identity),
                            (Some(a), Some(b)) if a == b);
                        (recording_call || existing.recording) && (!unchanged || !same_identity)
                    };
                    if replace {
                        // A scan may have claimed the path before capture finished.
                        // Never carry its sharing or other provenance to a new file.
                        state.library.remove(n);
                    } else {
                        if !game.is_empty() {
                            state.library[n].game = game.into();
                        }
                        state.library[n].bookmarks = marks.clone();
                        state.library[n].recording = recording;
                        state.library[n].saved_clip = None;
                        state.hidden.remove(&file);
                        added.push(state.library[n].view(&scope));
                        continue;
                    }
                }
            }
            let label = if game.is_empty() && kind.starts_with("video/") {
                crate::capture::game_from_name(&name).unwrap_or_default().to_owned()
            } else {
                game.to_owned()
            };
            let mut item = Item {
                id: uid(),
                file: file.clone(),
                name,
                created,
                size: m.len(),
                kind,
                game: label,
                favorite: false,
                share: None,
                file_identity,
                recording,
                saved_clip,
                share_original: None,
                duration: None,
                bookmarks: Vec::new(),
            };
            if let Some(marks) = &bookmarks {
                item.bookmarks = marks.clone();
            }
            if let Some(n) = state.library.iter().position(|v| v.file == file) {
                let existing = &mut state.library[n];
                let same_identity = matches!((&existing.file_identity, &item.file_identity),
                    (Some(a), Some(b)) if a == b);
                if existing.created == created && existing.size == m.len()
                    && !matches!((&existing.file_identity, &item.file_identity),
                        (Some(a), Some(b)) if a != b)
                    && (existing.capture_kind().is_none() && saved_clip.is_none() || same_identity)
                {
                    if !watched {
                        // The scanner may have indexed the output between the
                        // final rename and ingestion by the capture/export job.
                        if !game.is_empty() {
                            existing.game = game.into();
                        }
                        if saved_clip.is_some() && !existing.recording {
                            existing.saved_clip = saved_clip;
                        }
                        added.push(state.library[n].view(&scope))
                    }
                    continue;
                }
                if existing.capture_kind().is_none() {
                    item.favorite = existing.favorite;
                    if item.game.is_empty() {
                        item.game = existing.game.clone()
                    }
                }
                state.library.remove(n);
            }
            state.hidden.remove(&file);
            added.push(item.view(&scope));
            state.library.push(item);
        }
        if !added.is_empty() {
            self.save()?;
            self.library_event()
        }
        Ok(added)
    }
    pub fn scan(&self) -> Result<()> {
        let watch = self.data.lock().settings["watch"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mut dirs = vec![self.clips.clone(), self.exports.clone()];
        if !watch.is_empty() {
            dirs.push(watch.into())
        }
        let mut next = HashMap::new();
        let mut ready = Vec::new();
        let mut scanned = Vec::new();
        let mut bad = String::new();
        {
            let mut last = self.ticker.lock();
            for dir in dirs {
                let Ok(entries) = fs::read_dir(&dir) else {
                    bad = format!("Cannot read {}", dir.display());
                    continue;
                };
                scanned.push(dir);
                for e in entries.flatten() {
                    let file = e.path();
                    if !is_media(&mime(&file)) || e.file_name().to_string_lossy().starts_with('.') {
                        continue;
                    }
                    let Ok(m) = e.metadata() else { continue };
                    if !m.is_file() || m.len() == 0 {
                        continue;
                    }
                    let key = (m.len(), ms(m.modified()?));
                    if last.get(&file) == Some(&key) {
                        let d = self.data.lock();
                        if !d
                            .library
                            .iter()
                            .any(|f| f.file == file && f.created == key.1 && f.size == key.0)
                            && d.hidden.get(&file) != Some(&key.1)
                        {
                            ready.push(file.clone())
                        }
                    }
                    next.insert(file, key);
                }
            }
            *last = next;
        }
        if *self.last_error.lock() != bad {
            *self.last_error.lock() = bad.clone();
            self.note(if bad.is_empty() {
                "Folder available again"
            } else {
                &bad
            })
        }
        if !ready.is_empty() {
            self.ingest(ready, true, "")?;
        }
        // Only check paths absent from a directory we actually scanned.
        // One-off imports are checked on startup and when returning to the app.
        let absent = {
            let seen = self.ticker.lock();
            self.local_candidates(|item| item.file.parent().is_some_and(|p| scanned.iter().any(|d| d == p))
                && !seen.contains_key(&item.file))
        };
        self.reconcile_local(absent)?;
        Ok(())
    }
    pub fn start_background(self: &Arc<Self>) {
        let orphaned = fs::read_dir(&self.cache)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("capture-"))
            .map(|e| e.path())
            .collect::<Vec<_>>();
        if !orphaned.is_empty() {
            let app = self.clone();
            thread::spawn(move || {
                for dir in orphaned {
                    if let Err(e) = app.recover_capture(&dir) {
                        app.note(&format!("Could not recover a recording. {e}"))
                    }
                }
            });
        }
        let weak = Arc::downgrade(self);
        thread::spawn(move || {
            #[cfg(windows)]
            let mut changes = crate::changes::MediaChanges::default();
            let mut i = 0;
            loop {
                let Some(app) = weak.upgrade() else { break };
                if app.closing.load(Ordering::Relaxed) {
                    break;
                }
                if i % 5 == 0 {
                    #[cfg(windows)]
                    let scan = changes.due(&app, i % 60 == 0);
                    #[cfg(not(windows))]
                    let scan = true;
                    if scan {
                        if let Err(e) = app.scan() {
                            app.note(&e.to_string())
                        }
                    }
                }
                app.capture_tick();
                i += 1;
                drop(app);
                thread::sleep(Duration::from_secs(1));
            }
        });
    }
    fn connect(&self, input: &Value) -> Result<()> {
        let _g = self.config_lock.lock();
        let chunk = self.data.lock().settings["chunk"].as_u64().unwrap_or(8);
        let next = if input.is_null() {
            None
        } else {
            let token = text(input, "token")?.trim();
            let api = Api::new(
                text(input, "server")?,
                input["cdn"].as_str().unwrap_or_default(),
                token,
                chunk,
            )?;
            let user = api.identity()?;
            #[cfg(windows)]
            let secret = crate::windows::protect(token, &api.server)?;
            #[cfg(not(windows))]
            let secret = String::new();
            Some((api, user, secret))
        };
        // Persist the account and pending destinations together before either
        // becomes visible to a worker. A failed save must leave both untouched.
        let _saving = self.saving.lock();
        let mut conn = self.api.lock();
        let mut state = self.data.lock();
        let mut updated = state.clone();
        let next_api = if let Some((new, user, secret)) = next {
            updated.settings["server"] = json!(new.server);
            updated.settings["cdn"] = json!(new.cdn);
            updated.user = Some(user);
            updated.secret = secret;
            Some(new)
        } else {
            updated.secret.clear();
            updated.user = None;
            None
        };
        updated.switch_upload_account()?;
        self.write_library(&serde_json::to_vec(&updated)?)?;
        *state = updated;
        *conn = next_api;
        self.pending_delete.lock().take();
        if let Some((_, cancel)) = self.deleting.lock().as_ref() {
            cancel.store(true, Ordering::Release);
        }
        self.cloud.lock().clear();
        self.clear_edits();
        Ok(())
    }
    pub fn update_settings(&self, v: &Value) -> Result<()> {
        if let Some(policy) = v.get("autoReplay") {
            auto_policy(policy)?;
        }
        if let Some(capture) = v.get("capture") {
            if capture.is_object() {
                if let Some(raw) = capture.get("extraAudio") {
                    let extras: Vec<crate::capture::AudioDevice> = serde_json::from_value(raw.clone())
                        .context("Invalid extra audio devices.")?;
                    crate::capture::validate_extra_audio(&extras)?;
                }
                if let Some(raw) = capture.get("micVolume") {
                    ensure!(
                        raw.as_u64().is_some_and(|volume| volume <= 200),
                        "Microphone volume must be an integer from 0 to 200."
                    );
                }
            }
        }
        let _g = self.config_lock.lock();
        #[cfg(windows)]
        if let Some(enable) = v["context"].as_bool() {
            if self.data.lock().settings["context"] != enable {
                crate::windows::explorer(enable)?
            }
        }
        let chunk = {
            // Publish the new capture permission only after the settings are durable.
            let _saving = self.saving.lock();
            let mut state = self.data.lock();
            let previous = state.settings.clone();
            for (k, value) in v.as_object().context("Invalid settings.")? {
                if matches!(k.as_str(), "server" | "cdn" | "autoUpload") {
                    continue;
                }
                let Some(old) = state.settings.get_mut(k) else {
                    continue;
                };
                if std::mem::discriminant(old) == std::mem::discriminant(value) {
                    if k == "capture"
                        && value.as_object().is_some_and(|capture| {
                            !capture.contains_key("extraAudio") || !capture.contains_key("micVolume")
                        })
                    {
                        let mut capture = value.clone();
                        if capture.get("extraAudio").is_none() {
                            capture["extraAudio"] = old
                                .get("extraAudio")
                                .cloned()
                                .unwrap_or_else(|| json!([]));
                        }
                        if capture.get("micVolume").is_none() {
                            capture["micVolume"] = old
                                .get("micVolume")
                                .cloned()
                                .unwrap_or_else(|| json!(100));
                        }
                        *old = capture;
                    } else {
                        *old = value.clone()
                    }
                }
            }
            // A disabled cleanup preference also revokes pending grants. Enabling
            // it again never grants deletion retroactively.
            let keep = state.settings["removeAfterUpload"] != true;
            let previous_jobs = keep.then(|| state.jobs.clone());
            if keep {
                for j in state.jobs.iter_mut().filter(|j| !j.finished()) {
                    j.remove_after_upload = false;
                }
            }
            if let Err(error) = serde_json::to_vec(&*state)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| self.write_library(&bytes))
            {
                state.settings = previous;
                if let Some(jobs) = previous_jobs {
                    state.jobs = jobs;
                }
                return Err(error);
            }
            state.settings["chunk"].as_u64().unwrap_or(8).clamp(1, 64)
        };
        if let Some(api) = self.api.lock().as_mut() {
            api.chunk = chunk * crate::media::MIB
        }
        if v.get("removeAfterUpload").is_some() {
            self.job_event();
        }
        (self.event)("preferences", Value::Null);
        Ok(())
    }

    pub(crate) fn cancel_mic_test(&self) {
        let active = self.mic_test.lock().take();
        if let Some((_, cancel)) = active {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    // Reserve in IPC order, before spawning the worker. A fast Cancel or a
    // switch to another input must also cancel a test that hasn't opened yet.
    pub(crate) fn reserve_mic_test(&self, v: &Value) -> Result<MicTest> {
        let key = mic_test_key(v)?;
        let device = v
            .get("device")
            .and_then(Value::as_str)
            .context("Invalid microphone device.")?;
        ensure!(device.is_empty() || !device.trim().is_empty(), "Invalid microphone device.");
        ensure!(!self.closing.load(Ordering::Acquire), "App is closing.");

        let cancel = Cancel::default();
        {
            let capture = self.capture.try_lock().context("Capture is busy. Try again.")?;
            ensure!(capture.is_none(), "Stop capture before testing the microphone.");
            let mut active = self.mic_test.lock();
            ensure!(active.is_none(), "Microphone test already running.");
            ensure!(!self.closing.load(Ordering::Acquire), "App is closing.");
            *active = Some((key.to_owned(), cancel.clone()));
        }
        Ok(MicTest {
            key: key.to_owned(),
            device: device.to_owned(),
            cancel,
        })
    }

    pub(crate) fn run_mic_test(&self, test: MicTest) -> Result<Value> {
        let MicTest { key, device, cancel } = test;
        let _guard = MicTestGuard { core: self, key: key.clone() };
        ensure!(
            !cancel.load(Ordering::Relaxed) && !self.closing.load(Ordering::Acquire),
            "Microphone test canceled."
        );

        #[cfg(windows)]
        let pcm = crate::audio::microphone_test(&device, &cancel, |peak| {
            if !cancel.load(Ordering::Relaxed)
                && !self.closing.load(Ordering::Acquire)
                && peak.is_finite()
            {
                (self.event)("micLevel", json!({"key": key, "peak": peak.clamp(0.0, 1.0)}));
            }
        })?;
        #[cfg(windows)]
        {
            ensure!(
                !cancel.load(Ordering::Relaxed) && !self.closing.load(Ordering::Acquire),
                "Microphone test canceled."
            );
            ensure!(pcm.len() == 960_000, "Invalid microphone test audio length.");
            Ok(json!({
                "pcm": base64::engine::general_purpose::STANDARD.encode(&pcm),
                "rate": 48000,
                "channels": 2
            }))
        }
        #[cfg(not(windows))]
        {
            let _ = device;
            bail!("Microphone test requires Windows.")
        }
    }

    pub fn drop_playback(&self, key: Option<&str>) {
        let mut slot = self.playback.lock();
        if let Some(active) = slot.take_if(|p| key.is_none_or(|k| p.key == k)) {
            active.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn prepare_playback(&self, v: &Value) -> Result<Value> {
        let key = audio_key(text(v, "key")?)?;
        let (item, _lease) = self.edit_source(text(v, "id")?)?;
        ensure!(item.kind.starts_with("video/"), "Choose a video.");
        let cancel = Cancel::default();
        if let Some(old) = self.playback.lock().replace(Playback {
            key: key.to_owned(),
            item: item.id,
            cancel: cancel.clone(),
            file: None,
        }) {
            old.cancel.store(true, Ordering::Relaxed);
        }
        let options = Options {
            preset: "compact".into(),
            local: true,
            force: true,
            encoder: "auto".into(),
            ..Default::default()
        };
        let file = Temp(self.cache.join(format!("preview-{}.mp4", uid())));
        let result = self.tools.render(&item.file, &file.0, &options, &cancel, |p| {
            (self.event)("playbackProgress", json!({"key":key, "progress":p}))
        });
        let mut slot = self.playback.lock();
        let current = slot.as_mut()
            .filter(|p| Arc::ptr_eq(&p.cancel, &cancel))
            .context("Playback closed.")?;
        if let Err(e) = result {
            *slot = None;
            return Err(e);
        }
        current.file = Some(Arc::new(file));
        Ok(json!({"src":format!("/media/playback/{key}")}))
    }
    fn delete_remote(&self, api: &Api, row: &Value, id: &str, video: bool) -> Result<DeleteRemote> {
        let state = self.data.lock();
        let account = state.user.as_ref().context("Connect a Zipline account in Settings.")?;
        ensure!(!account.id.is_empty() && state.settings["server"] == api.server,
            "Account changed. Refresh Library.");
        let key = text(row, "remoteId")?;
        let name = text(row, "name")?;
        let stored = text(row, "stored")?;
        let kind = text(row, "type")?;
        ensure!(row["cloud"] == true && row["id"] == id && id == format!("r-{key}")
            && kind.starts_with("video/") == video && row["pending"] != true
            && !matches!(key, "." | "..") && !key.contains(['\\', '/'])
            && !key.chars().any(char::is_control) && !stored.chars().any(char::is_control),
            "Refresh Library and choose the file again.");
        ensure!(!name.trim().is_empty() && !name.chars().any(char::is_control),
            "Rename the Zipline file before deleting it.");
        Ok(DeleteRemote {
            server: api.server.clone(), name: name.into(), stored: stored.into(), id: key.into(),
            scope: state.scope(), kind: kind.into(), size: row["size"].clone(), created: row["created"].clone(),
        })
    }

    // Both phases run under config_lock to keep the account and cloud cache
    // stable. Do not hold the Library mutex across file or network requests.
    fn delete_target(&self, id: &str, cloud: bool, video: bool) -> Result<DeleteTarget> {
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        if !video {
            ensure!(cloud, "Select a Zipline file.");
            let row = self.remote(id)?;
            ensure!(!text(&row, "type")?.starts_with("video/"), "Use Delete video.");
            return Ok(DeleteTarget::Cloud(self.delete_remote(&self.connection()?, &row, id, false)?));
        }
        let row = if cloud { Some(self.remote(id)?) } else { None };
        let targets = self.data.lock().video_targets(id, row.as_ref())?;
        let remote = if let Some(key) = &targets.remote {
            let api = self.connection()?;
            let file = api.video_for_delete(key, &targets.scope)
                .context("Could not verify the Zipline video. Refresh Library and check your account.")?;
            Some(self.delete_remote(&api, &file, &format!("r-{key}"), true)?)
        } else {
            None
        };
        let identity = targets.local.as_ref().map(|item| {
            let file = fs::File::open(&item.file).context("Cannot open this video. Check the path and try again.")?;
            item.verify_media(&file)
        }).transpose()?;
        Ok(DeleteTarget::Video { targets: Box::new(targets), identity, remote })
    }

    fn prepare_delete(&self, v: &Value) -> Result<Value> {
        let _config = self.config_lock.lock();
        self.pending_delete.lock().take();
        let id = text(v, "id")?;
        let cloud = v["cloud"].as_bool().context("Select a file location.")?;
        let video = v["video"].as_bool().context("Select a file type.")?;
        let copies = if video { delete_copies(v)? } else { None };
        if video && copies.is_none() {
            // A stale local selection must never turn into a remote delete.
            let scope = self.data.lock().scope();
            let candidates = self.local_candidates(|item| if cloud {
                item.share.as_ref().is_some_and(|(owner, remote)| owner == &scope &&
                    id.strip_prefix("r-") == Some(remote.id.as_str()))
            } else {
                item.id == id
            });
            if self.reconcile_local(candidates)? && !cloud {
                return Ok(json!({"missing": true}));
            }
        }
        let target = self.delete_target(id, cloud, video)?;
        let (local, remote, video_targets) = match &target {
            DeleteTarget::Video { targets, remote, .. } => (
                targets.local.as_ref(), remote.as_ref(), Some(targets.as_ref()),
            ),
            DeleteTarget::Cloud(file) => (None, Some(file), None),
        };
        let discovery = match video_targets {
            Some(targets) => copies_required(targets, copies)?,
            None => false,
        };
        let name = if cloud { remote.map(|file| &file.name) } else { local.map(|item| &item.name) }
            .context("File missing. Refresh Library.")?;
        let token = (!discovery).then(uid);
        let mut review = json!({
            "token":token.clone(), "name":name, "remote":remote,
            "local":local.map(|item| json!({"path":item.file,"size":item.size})),
        });
        if let Some(scope) = copies {
            review["copies"] = json!(scope);
        }
        if let Some(token) = token {
            *self.pending_delete.lock() = Some(PendingDelete {
                token, expires: Instant::now() + Duration::from_secs(120),
                action: ReviewedDelete::Single {
                    id: id.into(), cloud, copies: copies.map(str::to_owned), target,
                },
            });
        }
        Ok(review)
    }

    fn take_delete(&self, token: &Value) -> Option<PendingDelete> {
        self.pending_delete.lock().take_if(|pending| token.as_str() == Some(pending.token.as_str()))
    }

    fn take_confirmation(&self, v: &Value) -> Result<ReviewedDelete> {
        // Consume a matching token even when validation fails or a request
        // times out. A delayed cancellation cannot revoke a newer review.
        let pending = self.take_delete(&v["token"]).context("Review and confirm deletion again.")?;
        ensure!(v["confirmed"] == true, "Confirm deletion.");
        ensure!(Instant::now() < pending.expires, "Confirmation expired. Review deletion again.");
        Ok(pending.action)
    }

    fn confirmed_delete(&self, v: &Value, video: bool) -> Result<DeleteTarget> {
        let ReviewedDelete::Single { id, cloud, copies, target } = self.take_confirmation(v)? else {
            bail!("Review the single file again.");
        };
        // The cloud-only change command doesn't normally carry a cloud flag.
        let location_matches = v.get("cloud").map_or(!video, |value| value.as_bool() == Some(cloud));
        ensure!(location_matches && v["id"] == id
            && matches!(target, DeleteTarget::Video { .. }) == video
            && v.get("video").is_none_or(|value| value.as_bool() == Some(video)),
            "Selection changed. Review deletion again.");
        if video {
            let DeleteTarget::Video { targets, .. } = &target else {
                bail!("Select a video.");
            };
            ensure!(copies_match(targets, copies.as_deref(), delete_copies(v)?),
                "Copy selection changed. Review deletion again.");
        }
        let current = self.delete_target(&id, cloud, video)?;
        ensure!(current == target, "File changed. Review deletion again.");
        Ok(current)
    }

    fn delete_video(&self, v: &Value) -> Result<Value> {
        let _config = self.config_lock.lock();
        let DeleteTarget::Video { targets, identity: reviewed, .. } = self.confirmed_delete(v, true)? else {
            bail!("Select a video.");
        };
        let targets = *targets;
        let copies = delete_copies(v)?;
        let remove_local = targets.local.is_some()
            && copies.is_none_or(|scope| matches!(scope, "local" | "both"));
        let remove_remote = targets.remote.is_some()
            && copies.is_none_or(|scope| matches!(scope, "remote" | "both"));
        let id = text(v, "id")?;
        let row = if v["cloud"] == true { Some(self.remote(id)?) } else { None };
        let api = if remove_remote {
            targets.remote.as_ref().map(|_| self.connection()).transpose()?
        } else {
            None
        };
        let pin = if let (Some(item), true) = (&targets.local, remove_local) {
            let file = if remove_remote && targets.compare_bytes {
                let (_, remote) = item.share.as_ref().context("Missing upload receipt.")?;
                api.as_ref().context("Reconnect Zipline.")?
                    .verify_saved_clip(remote, &item.file, &Cancel::default())
                    .context("Cannot verify that the older upload matches this video. Both copies kept.")?
            } else {
                crate::api::pin_clip(&item.file)
                    .context("Cannot lock this video. Check the path, close other players and try again.")?
            };
            let identity = item.verify_media(&file)?;
            ensure!(reviewed.as_ref() == Some(&identity), "Video changed. Review deletion again.");
            Some((file, identity))
        } else {
            None
        };
        {
            let _guard = self.saving.lock();
            let state = self.data.lock();
            ensure!(!self.closing.load(Ordering::Acquire)
                && state.video_targets(id, row.as_ref())? == targets, "Video changed. Try again.");
            if let (Some(item), Some((file, identity))) = (&targets.local, &pin) {
                ensure!(item.verify_media(file)? == *identity, "Video changed. Try again.");
            }
            self.write_library(&serde_json::to_vec(&*state)?)?;
        }
        if let (Some(api), Some(key)) = (api, &targets.remote) {
            api.delete_video(key).context("Zipline deletion unconfirmed. Local files kept. Refresh Library before retrying.")?;
        }
        let mut result = if remove_local {
            if remove_remote {
                "Video deleted from Zipline and this PC."
            } else if targets.remote.is_some() {
                "Video deleted from this PC. Zipline copy and share link kept."
            } else {
                "Video deleted from this PC."
            }
        } else if targets.local.is_some() {
            "Video deleted from Zipline. Local copy kept; share link removed."
        } else {
            "Video deleted from Zipline."
        }.to_owned();
        {
            let _guard = self.saving.lock();
            let mut state = self.data.lock();
            let unchanged = state.video_targets(id, row.as_ref()).is_ok_and(|plan| plan == targets);
            if remove_remote {
                if let Some(key) = &targets.remote {
                    self.cloud.lock().remove(&format!("r-{key}"));
                    state.forget_remote(&targets.scope, key);
                }
            }
            if let (Some(item), Some((file, identity))) = (&targets.local, pin) {
                let remove = (|| -> Result<()> {
                    ensure!(unchanged && item.verify_media(&file)? == identity, "Video changed.");
                    crate::api::remove_verified_clip(file)?;
                    ensure!(!item.file.try_exists()?, "File still present.");
                    Ok(())
                })();
                if let Err(e) = remove {
                    if !remove_remote {
                        return Err(e.context("Could not delete the video. Close other players and try again."));
                    }
                    result = format!("Deleted from Zipline. Check the local file and retry from Library. {e}");
                } else {
                    state.forget_local(item);
                    self.discard_local_preview(&item.id);
                }
            }
            if let Err(e) = self.write_library(&serde_json::to_vec(&*state)?) {
                result.push_str(&format!(" Library changes could not be saved. Check free space and save settings before quitting. {e}"));
            }
        }
        self.library_event();
        self.job_event();
        Ok(json!({"removed":true,"message":result,"model":self.model()}))
    }


    pub fn handle(self: &Arc<Self>, op: &str, v: Value) -> Result<Value> {
        let id = v.as_str().unwrap_or_default();
        match op {
            "model" => Ok(self.model()),
            "connect" => {
                self.connect(&v)?;
                Ok(self.model())
            }
            "disconnect" => {
                self.connect(&Value::Null)?;
                Ok(self.model())
            }
            "editCloud" => self.begin_edit(&v),
            "closeEdit" => {
                self.close_edit(id);
                Ok(Value::Null)
            }
            "settings" => {
                self.update_settings(&v)?;
                Ok(self.model())
            }
            "stats" => self.connection()?.stats(),
            "scan" => {
                self.scan()?;
                Ok(self.model())
            }
            "refreshLocal" => {
                let candidates = self.local_candidates(|item| v.is_null() || item.id == id);
                self.reconcile_local(candidates)?;
                if id.is_empty() {
                    return Ok(Value::Null);
                }
                Ok(json!(match self.local(id) {
                    Err(_) => "removed",
                    Ok(item) if item.file.symlink_metadata().is_ok_and(|m| m.is_file()) => "present",
                    Ok(_) => "unavailable",
                }))
            }
            "cloud" => {
                let _guard = self.config_lock.lock();
                let scope = self.data.lock().scope();
                let mut result = self.connection()?.list(&v)?;
                let s = self.data.lock();
                ensure!(s.scope() == scope, "Account changed.");
                let mut store = self.cloud.lock();
                for item in result["items"].as_array_mut().unwrap() {
                    s.apply_cloud_game(item);
                    store.insert(text(item, "id")?.to_owned(), item.clone());
                }
                Ok(result)
            }
            "prepareDelete" => self.prepare_delete(&v),
            "prepareDeleteBatch" => self.prepare_delete_batch(&v),
            "deleteBatch" => self.delete_batch(&v),
            "cancelDelete" => {
                self.take_delete(&v["token"]);
                if let Some((token, cancel)) = self.deleting.lock().as_ref() {
                    if v["token"] == *token {
                        cancel.store(true, Ordering::Release);
                    }
                }
                Ok(Value::Null)
            }
            "deleteVideo" => self.delete_video(&v),
            "change" => {
                let _g = self.config_lock.lock();
                let action = text(&v, "op")?;
                if action == "delete" {
                    self.confirmed_delete(&v, false)?;
                }
                let rid = text(&v, "id")?;
                let f = self.remote(rid)?;
                let key = text(&f, "remoteId")?;
                let mut result = self.connection()?.change(key, action, &v["value"])?;
                if action != "delete" {
                    ensure!(result["remoteId"] == key, "Zipline returned a different file. Refresh Library.");
                    // Zipline's PATCH response omits the public route and protection flags.
                    result["url"] = f["url"].clone();
                    result["limited"] = f["limited"].clone();
                    let mut state = self.data.lock();
                    let scope = state.scope();
                    let game = f["game"].as_str().unwrap_or_default();
                    if !game.is_empty() {
                        result["game"] = json!(game);
                    }
                    state.apply_cloud_game(&mut result);
                    if action == "rename" && state.remember_game(&scope, key, result["game"].as_str().unwrap_or_default()) {
                        drop(state);
                        self.save()?;
                    }
                }
                if action == "delete" {
                    self.cloud.lock().remove(rid);
                    {
                        let mut state = self.data.lock();
                        let scope = state.scope();
                        if let Some(labels) = state.cloud_games.get_mut(&scope) {
                            labels.remove(key);
                        }
                        for file in &mut state.library {
                            if file
                                .share
                                .as_ref()
                                .is_some_and(|(who, r)| *who == scope && r.id == key)
                            {
                                file.share = None;
                                file.share_original = None;
                            }
                        }
                        for j in &mut state.jobs {
                            if j.scope == scope && j.remote.as_ref().is_some_and(|r| r.id == key) {
                                j.shared = false;
                                j.deleted = true;
                                if let Some(cancel) = self.workers.lock().get(&j.id) {
                                    cancel.store(true, Ordering::Relaxed)
                                }
                                if j.stage == "Queued" {
                                    j.stage = "Done".into();
                                }
                            }
                        }
                    }
                    self.save()?;
                    self.library_event();
                    self.job_event();
                } else {
                    self.cloud.lock().insert(rid.into(), result.clone());
                }
                Ok(result)
            }
            "favorite" | "rename" | "remove" => {
                let key = if op == "rename" { text(&v, "id")? } else { id };
                {
                    let mut s = self.data.lock();
                    let n = s
                        .library
                        .iter()
                        .position(|f| f.id == key)
                        .context("Missing file")?;
                    if op == "remove" {
                        ensure!(!s.library[n].kind.starts_with("video/"), "Use Delete video.");
                        ensure!(
                            !s.jobs.iter().any(|j| j.automatic && j.library_id == key && !j.finished()),
                            "Finish or cancel the clip upload before removing it from the library."
                        );
                        let file = s.library.remove(n);
                        s.hidden.insert(file.file, file.created);
                        let _ = fs::remove_file(self.cache.join(format!("{key}.jpg")));
                    } else if op == "rename" {
                        let title = text(&v, "name")?.trim();
                        ensure!(!title.is_empty(), "Enter a title.");
                        s.library[n].name = title.chars().take(180).collect();
                    } else {
                        s.library[n].favorite = !s.library[n].favorite
                    }
                }
                self.save()?;
                Ok(self.model())
            }
            "probe" => {
                let (item, _lease) = self.edit_source(id)?;
                Ok(json!(self.tools.probe(&item.file, &Cancel::default())?))
            }
            "waveform" => {
                let source = text(&v, "id")?;
                let index = v["index"].as_u64().context("Missing index")?;
                let peaks = self.read_audio(source, text(&v, "key")?, |file, cancel| {
                    self.tools.waveform(file, index, cancel)
                })?;
                Ok(json!(peaks))
            }
            "cancelWaveform" | "cancelMonitor" => {
                let key = audio_key(id)?;
                let cancel = self.audio_reads.lock().get(key).cloned();
                if let Some(cancel) = cancel {
                    cancel.store(true, Ordering::Relaxed);
                }
                Ok(Value::Null)
            }
            #[cfg(windows)]
            "audioDevices" => crate::audio::devices(),
            #[cfg(not(windows))]
            "audioDevices" => Ok(json!({"inputs":[], "outputs":[]})),
            "testMicrophone" => self.run_mic_test(self.reserve_mic_test(&v)?),
            "cancelMicrophoneTest" => {
                let key = mic_test_key(&v)?;
                let active = self
                    .mic_test
                    .lock()
                    .take_if(|(active, _)| active.as_str() == key);
                if let Some((_, cancel)) = active {
                    cancel.store(true, Ordering::Relaxed);
                }
                Ok(Value::Null)
            }
            "encoders" => Ok(json!(self.tools.encoders())),
            "preparePlayback" => self.prepare_playback(&v),
            "dropPlayback" => {
                self.drop_playback(Some(audio_key(id)?));
                Ok(Value::Null)
            }
            "queue" | "exportHighlights" | "job" => {
                let _guard = self.config_lock.lock();
                match op {
                    "queue" => self.enqueue(&v),
                    "exportHighlights" => self.export_highlights(&v),
                    _ => self.job_action(&v),
                }
            }
            "clear" => {
                self.data
                    .lock()
                    .jobs
                    .retain(|j| !matches!(j.stage.as_str(), "Done" | "Canceled") && !(j.library_id.starts_with("edit-") && j.remote.is_none() && matches!(j.stage.as_str(), "Failed" | "Interrupted")));
                self.save()?;
                self.job_event();
                Ok(Value::Null)
            }
            "sources" | "captureState" | "record" | "replay" | "stopCapture" | "bookmark" => {
                self.capture_action(op, &v)
            }
            #[cfg(windows)]
            _ => crate::windows::handle(self, op, v),
            #[cfg(not(windows))]
            _ => bail!("This command needs Windows."),
        }
    }
}
// Recognize pre-transfer jobs from older installations only to retire them safely.
fn unsent_clip(j: &Job) -> bool {
    j.automatic
        && !j.library_id.is_empty()
        && !j.options.export_only
        && !j.deleted
        && !j.local_removed
        && !j.shared
        && j.remote.is_none()
        && matches!(j.stage.as_str(), "Queued" | "Waiting for account" | "Waiting for connection")
}

impl State {
    fn recover_jobs(&mut self) {
        for j in &mut self.jobs {
            if j.finished() {
                continue;
            }
            if j.automatic {
                j.remove_after_upload = false;
                if unsent_clip(j) {
                    j.stage = "Canceled".into();
                    j.error.clear();
                    continue;
                }
            }
            j.stage = "Interrupted".into();
            j.error = if j.highlight.is_some() {
                "Check Exports before retrying an interrupted highlight.".into()
            } else {
                "Check Library before retrying an interrupted upload.".into()
            };
        }
    }

    fn switch_upload_account(&mut self) -> Result<()> {
        ensure!(
            !self.jobs.iter().any(|j| !j.finished() && !j.options.export_only),
            "Finish or cancel transfers before changing accounts."
        );
        let scope = self.scope();
        if !scope.is_empty() {
            self.last_scope = scope;
        }
        Ok(())
    }

    pub fn scope(&self) -> String {
        self.user
            .as_ref()
            .map(|a| {
                format!(
                    "{}|{}",
                    self.settings["server"].as_str().unwrap_or_default(),
                    a.id
                )
            })
            .unwrap_or_default()
    }
    pub fn library_view(&self) -> Vec<Value> {
        let scope = self.scope();
        self.library.iter().map(|v| v.view(&scope)).collect()
    }
    pub fn job_view(&self) -> Vec<Value> {
        let scope = self.scope();
        self.jobs.iter().map(|v| v.view(&scope)).collect()
    }
}
pub fn is_media(s: &str) -> bool {
    ["video/", "image/", "audio/"]
        .iter()
        .any(|p| s.starts_with(p))
}
pub struct MediaResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Core {
    fn read_audio(
        &self,
        id: &str,
        key: &str,
        read: impl FnOnce(&Path, &Cancel) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        ensure!(!id.is_empty() && !id.contains(['\\', '/']), "Bad ID");
        let key = audio_key(key)?;
        let (item, _lease) = self.edit_source(id)?;
        ensure!(item.kind.starts_with("video/"), "Choose a video.");
        let cancel = Cancel::default();
        {
            let mut reads = self.audio_reads.lock();
            ensure!(!self.closing.load(Ordering::Acquire), "App is closing.");
            ensure!(!reads.contains_key(key), "Audio request already running.");
            reads.insert(key.to_owned(), cancel.clone());
        }
        let result = read(&item.file, &cancel);
        self.audio_reads.lock().remove(key);
        result
    }

    fn monitor(&self, route: &str) -> Result<MediaResponse> {
        let mut parts = route.split('/');
        let mut next = || parts.next().context("Missing audio parameter");
        let id = next()?;
        let key = next()?;
        let start = next()?.parse()?;
        let seconds = next()?.parse()?;
        let tracks = next()?.parse()?;
        ensure!(parts.next().is_none(), "Bad audio request.");
        let body = self.read_audio(id, key, |file, cancel| {
            self.tools.monitor_audio(file, start, seconds, tracks, cancel)
        })?;
        Ok(MediaResponse {
            status: 200,
            headers: vec![("Content-Type".into(), "application/octet-stream".into())],
            body,
        })
    }

    pub fn serve(&self, route: &str, range: Option<&str>) -> Result<MediaResponse> {
        let (kind, id) = route
            .strip_prefix("/media/")
            .context("Missing stream")?
            .split_once('/')
            .context("Missing ID")?;
        if kind == "mix" {
            ensure!(range.is_none(), "Audio windows do not support byte ranges.");
            return self.monitor(id);
        }
        ensure!(!id.is_empty() && !id.contains(['\\', '/']), "Bad ID");
        if kind == "cloud" || kind == "cover" {
            let f = self.remote(id)?;
            let mut mime = text(&f, "type")?.to_string();
            ensure!(is_media(&mime), "Unsupported type.");
            let key = if kind == "cover" && f["thumb"].is_string() {
                mime = "image/jpeg".into();
                text(&f, "thumb")?
            } else {
                ensure!(
                    kind == "cloud" || mime.starts_with("image/"),
                    "No thumbnail"
                );
                text(&f, "remoteId")?
            };
            let large = !mime.starts_with("image/");
            let bounded = if large {
                Some(limit_range(range)?)
            } else {
                None
            };
            let res = self.connection()?.raw(key, bounded.as_deref())?;
            let status = res.status().as_u16();
            let mut headers = vec![("Content-Type".into(), mime)];
            for name in ["content-range", "accept-ranges"] {
                if let Some(v) = res.headers().get(name) {
                    headers.push((name.into(), v.to_str()?.into()))
                }
            }
            let mut body = Vec::new();
            res.take(64 * 1024 * 1024 + 1).read_to_end(&mut body)?;
            ensure!(body.len() <= 64 * 1024 * 1024, "Media response too large.");
            return Ok(MediaResponse {
                status,
                headers,
                body,
            });
        }
        let (path, _edit_lease) = match kind {
            "local" => {
                let (item, lease) = self.edit_source(id)?;
                (item.file, lease)
            }
            "playback" => {
                let file = self.playback.lock().as_ref()
                    .filter(|p| p.key == id)
                    .and_then(|p| p.file.clone())
                    .context("Playback closed.")?;
                (file.0.clone(), Some(file))
            }
            "thumb" => {
                let item = self.local(id)?;
                ensure!(is_media(&item.kind), "Not a media file.");
                let out = self.cache.join(format!("{id}.jpg"));
                let _guard = self.thumbs.lock();
                if item.kind.starts_with("video/")
                    && item.duration.is_none()
                    && self.local(id)?.duration.is_none()
                {
                    if let Ok(info) = self.tools.probe(&item.file, &Cancel::default()) {
                        if let Some(record) =
                            self.data.lock().library.iter_mut().find(|f| f.id == id)
                        {
                            record.duration = Some(info.duration);
                        }
                        (self.event)("duration", json!({"id":id,"length":info.duration}));
                    }
                }
                if !out.exists() {
                    let tmp = Temp(self.cache.join(format!(".zipline-{}.jpg", uid())));
                    self.tools.thumbnail(&item.file, &tmp.0)?;
                    fs::rename(&tmp.0, &out)?;
                }
                (out, None)
            }
            _ => bail!("Unsupported stream."),
        };
        let kind = mime(&path);
        ensure!(
            is_media(&kind) && path.symlink_metadata()?.is_file(),
            "Unsupported file."
        );
        let mut file = fs::File::open(&path)?;
        let len = file.metadata()?.len();
        ensure!(len > 0, "Empty file");
        let mut headers = vec![
            ("Content-Type".into(), kind.clone()),
            ("Accept-Ranges".into(), "bytes".into()),
        ];
        let partial = range.is_some() || (!kind.starts_with("image/") && len > 8 * 1024 * 1024);
        let (start, end) = if partial {
            let (a, b) = byte_range(range.unwrap_or("bytes=0-"), len)?;
            (a, b.min(a.saturating_add(4 * 1024 * 1024 - 1)))
        } else {
            (0, len - 1)
        };
        if partial {
            headers.push(("Content-Range".into(), format!("bytes {start}-{end}/{len}")))
        }
        ensure!(
            end - start < 64 * 1024 * 1024,
            "Image exceeds the preview limit."
        );
        file.seek(SeekFrom::Start(start))?;
        let mut body = Vec::new();
        file.take(end - start + 1).read_to_end(&mut body)?;
        Ok(MediaResponse {
            status: if partial { 206 } else { 200 },
            headers,
            body,
        })
    }
}
fn byte_range(r: &str, len: u64) -> Result<(u64, u64)> {
    let (a, b) = r
        .strip_prefix("bytes=")
        .and_then(|v| v.split_once('-'))
        .context("Invalid range")?;
    let start = if a.is_empty() {
        len.saturating_sub(b.parse()?)
    } else {
        a.parse()?
    };
    let end = if b.is_empty() || a.is_empty() {
        len - 1
    } else {
        b.parse::<u64>()?.min(len - 1)
    };
    ensure!(start <= end, "Invalid range");
    Ok((start, end))
}
fn limit_range(range: Option<&str>) -> Result<String> {
    let r = range.unwrap_or("bytes=0-");
    if let Some(n) = r.strip_prefix("bytes=-") {
        return Ok(format!("bytes=-{}", n.parse::<u64>()?.min(4194304)));
    }
    let (a, b) = byte_range(r, u64::MAX)?;
    Ok(format!("bytes={a}-{}", b.min(a.saturating_add(4194303))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    pub(super) fn app(dir: &Path) -> Result<Arc<Core>> {
        Core::new(
            dir.join("data"),
            dir.join("videos"),
            Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )
    }

    fn video_with_audio(dir: &Path, tracks: usize) -> Result<PathBuf> {
        let file = dir.join(format!("{tracks}-tracks.mp4"));
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        let mut command = tools.ffmpeg();
        command.args([
            "-f", "lavfi", "-i", "testsrc2=s=64x64:r=10:d=1",
        ]);
        for track in 0..tracks {
            command.args(["-f", "lavfi", "-i"]).arg(format!(
                "sine=frequency={}:duration=1:sample_rate=48000",
                300 + track * 200
            ));
        }
        command.args(["-map", "0:v"]);
        for track in 0..tracks {
            command.arg("-map").arg(format!("{}:a", track + 1));
        }
        command
            .args([
                "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-n",
            ])
            .arg(&file);
        crate::media::run(command, 60, &cancel, |_| {})?;
        Ok(file)
    }

    #[test]
    fn live_audio_uses_local_video_and_bounded_requests() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = app(dir.path())?;
        let video = video_with_audio(dir.path(), 2)?;
        let added = core.ingest(vec![video], false, "")?;
        let id = added[0]["id"].as_str().unwrap();
        let route = format!("/media/mix/{id}/test-1/0/1/2");
        let pcm = core.serve(&route, None)?;
        assert_eq!(pcm.status, 200);
        assert_eq!(pcm.body.len(), 2 * 48000 * 4);
        assert!(pcm.body.iter().any(|b| *b != 0));
        assert!(core.audio_reads.lock().is_empty());
        assert!(core.playback.lock().is_none());
        assert!(core.serve(&route, Some("bytes=0-10")).is_err());
        for path in ["missing/test/0/1/2", "../test/0/1/2", "id/test/0/1/2/x"] {
            assert!(core.serve(&format!("/media/mix/{path}"), None).is_err());
        }
        for args in ["test/-1/1/2", "test/0/99/2", "test/0/4/0", "test/0/4/999",
                     "test/0/4/2/0", "a.b/0/1/2", "test/0/1/3"] {
            assert!(core.serve(&format!("/media/mix/{id}/{args}"), None).is_err());
        }
        assert!(core.audio_reads.lock().is_empty());
        Ok(())
    }

    #[test]
    fn compatibility_copy_is_scoped_to_its_player() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = app(dir.path())?;
        let file = video_with_audio(dir.path(), 2)?;
        let original = fs::read(&file)?;
        let added = core.ingest(vec![file.clone()], false, "")?;
        let id = added[0]["id"].as_str().unwrap();
        let reply = core.prepare_playback(&json!({"id":id, "key":"player-2"}))?;
        let src = reply["src"].as_str().unwrap();
        assert_eq!(src, "/media/playback/player-2");
        assert!(core.serve("/media/playback/player-1", None).is_err());
        core.drop_playback(Some("player-1"));
        assert!(!core.serve(src, None)?.body.is_empty());
        let path = core.playback.lock().as_ref().unwrap().file.as_ref().unwrap().0.clone();
        let info = core.tools.probe(&path, &Cancel::default())?;
        assert_eq!(info.video, "h264");
        assert_eq!(info.audio.len(), 1);
        core.drop_playback(Some("player-2"));
        assert!(core.serve(src, None).is_err());
        assert!(!path.exists());
        assert_eq!(fs::read(file)?, original);
        Ok(())
    }

    #[test]
    fn automatic_replay_is_opt_in_and_separate_from_manual_settings() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let mut policy = core.data.lock().settings["autoReplay"].clone();
        assert_eq!(policy, json!({"enabled":false,"mode":"game","games":[],"sound":true,"mic":true}));
        let manual = core.data.lock().settings["capture"].clone();
        policy["enabled"] = json!(true);
        policy["games"] = json!([r"C:\Games\Example.EXE"]);
        core.update_settings(&json!({"autoReplay":policy}))?;
        let restored = app(d.path())?;
        assert_eq!(restored.data.lock().settings["autoReplay"], policy);
        assert_eq!(restored.data.lock().settings["capture"], manual);
        for bad in [r"\\share\game.exe", "game.exe", "C:/../game.exe", "C:/game.cmd", "C:/g:ame.exe"] {
            policy["games"] = json!([bad]);
            assert!(auto_policy(&policy).is_err());
        }
        assert!(core.update_settings(&json!({"autoReplay":{"enabled":true}})).is_err());
        assert!(auto_policy(&json!([true,"desktop",[],true,false])).is_err());
        assert_eq!(core.auto_replay_token(), None);
        assert!(!core.stop_auto_replay("stale")?);
        let cfg = crate::capture::Config {
            source: "hwnd:1".into(),
            replay: true,
            game_only: true,
            ..Default::default()
        };
        let mut stale = core.data.lock().settings["autoReplay"].clone();
        stale["games"] = json!([]);
        let mismatch = core.start_auto_replay(cfg.clone(), &stale, || false).unwrap_err();
        assert_eq!(mismatch.to_string(), "Automatic replay settings changed.");
        let current = core.data.lock().settings["autoReplay"].clone();
        assert!(core.start_auto_replay(cfg, &current, || false).is_err());
        Ok(())
    }

    #[test]
    fn mic_defaults_and_saved_opt_outs_survive_reload() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["capture"]["mic"], json!(true));
        assert_eq!(core.data.lock().settings["autoReplay"]["mic"], json!(true));

        let mut manual = core.data.lock().settings["capture"].clone();
        let mut automatic = core.data.lock().settings["autoReplay"].clone();
        manual["mic"] = json!(false);
        automatic["mic"] = json!(false);
        core.update_settings(&json!({"capture":manual,"autoReplay":automatic}))?;

        let restored = app(d.path())?;
        assert_eq!(restored.data.lock().settings["capture"]["mic"], json!(false));
        assert_eq!(restored.data.lock().settings["autoReplay"]["mic"], json!(false));
        Ok(())
    }

    #[test]
    fn mic_volume_defaults_persists_and_recovers_invalid_saved_values() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["capture"]["micVolume"], json!(100));
        for volume in [0, 100, 200] {
            let mut capture = core.data.lock().settings["capture"].clone();
            capture["micVolume"] = json!(volume);
            core.update_settings(&json!({"capture":capture}))?;
            assert_eq!(core.data.lock().settings["capture"]["micVolume"], json!(volume));
            let saved: Value = serde_json::from_slice(&fs::read(core.home.join("library.json"))?)?;
            assert_eq!(saved["settings"]["capture"]["micVolume"], json!(volume));
        }
        drop(core);

        let library = d.path().join("data").join("library.json");
        for saved in [
            json!({"settings":{"capture":{}}}),
            json!({"settings":{"capture":{"micVolume":null}}}),
            json!({"settings":{"capture":{"micVolume":true}}}),
            json!({"settings":{"capture":{"micVolume":"100"}}}),
            json!({"settings":{"capture":{"micVolume":100.0}}}),
            json!({"settings":{"capture":{"micVolume":-1}}}),
            json!({"settings":{"capture":{"micVolume":201}}}),
        ] {
            fs::write(&library, serde_json::to_vec(&saved)?)?;
            let core = app(d.path())?;
            assert_eq!(core.data.lock().settings["capture"]["micVolume"], json!(100));
        }
        for volume in [0, 100, 200] {
            fs::write(
                &library,
                serde_json::to_vec(&json!({"settings":{"capture":{"micVolume":volume}}}))?,
            )?;
            let core = app(d.path())?;
            assert_eq!(core.data.lock().settings["capture"]["micVolume"], json!(volume));
        }
        Ok(())
    }

    #[test]
    fn mic_volume_rejects_invalid_updates_and_partial_capture_preserves_it() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let mut capture = core.data.lock().settings["capture"].clone();
        capture["micVolume"] = json!(0);
        core.update_settings(&json!({"capture":capture}))?;
        let before = core.data.lock().settings.clone();
        let disk = fs::read(core.home.join("library.json"))?;
        for raw in [
            json!(null),
            json!(true),
            json!("100"),
            json!(100.0),
            json!(-1),
            json!(201),
            json!([]),
        ] {
            let mut capture = before["capture"].clone();
            capture["micVolume"] = raw;
            assert!(core.update_settings(&json!({"capture":capture})).is_err());
            assert_eq!(core.data.lock().settings, before);
            assert_eq!(fs::read(core.home.join("library.json"))?, disk);
        }

        let mut partial = before["capture"].clone();
        partial.as_object_mut().unwrap().remove("micVolume");
        partial["mic"] = json!(false);
        core.update_settings(&json!({"capture":partial}))?;
        assert_eq!(core.data.lock().settings["capture"]["micVolume"], json!(0));
        assert_eq!(core.data.lock().settings["capture"]["mic"], json!(false));
        drop(core);
        let restored = app(d.path())?;
        assert_eq!(restored.data.lock().settings["capture"]["micVolume"], json!(0));
        assert_eq!(restored.data.lock().settings["capture"]["mic"], json!(false));
        Ok(())
    }

    #[test]
    fn microphone_ipc_rejects_invalid_closing_and_active_requests() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let key = Uuid::new_v4().to_string();
        for request in [
            json!({"key":null,"device":"mic"}),
            json!({"key":"not-a-uuid","device":"mic"}),
            json!({"key":key.clone(),"device":null}),
            json!({"key":key.clone(),"device":" "}),
            json!({"key":key.clone()}),
        ] {
            assert!(core.handle("testMicrophone", request).is_err());
        }
        assert!(core.mic_test.lock().is_none());

        core.closing.store(true, Ordering::Release);
        let error = core
            .handle("testMicrophone", json!({"key":42,"device":"mic"}))
            .unwrap_err();
        assert_eq!(error.to_string(), "Invalid microphone test key.");
        assert!(core
            .handle("testMicrophone", json!({"key":key.clone(),"device":"mic"}))
            .is_err());
        assert!(core.mic_test.lock().is_none());

        core.closing.store(false, Ordering::Release);
        let active_key = Uuid::new_v4().to_string();
        let active_cancel = Cancel::default();
        *core.mic_test.lock() = Some((active_key, active_cancel.clone()));
        assert!(core
            .handle(
                "testMicrophone",
                json!({"key":Uuid::new_v4().to_string(),"device":"mic"}),
            )
            .is_err());
        assert!(!active_cancel.load(Ordering::Relaxed));
        assert!(core.mic_test.lock().is_some());
        Ok(())
    }

    #[test]
    fn cancel_before_worker_starts_never_opens_a_microphone() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let request = json!({"key":Uuid::new_v4().to_string(),"device":"test microphone"});
        let pending = core.reserve_mic_test(&request)?;
        core.handle("cancelMicrophoneTest", request)?;
        let next = core.reserve_mic_test(&json!({"key":Uuid::new_v4().to_string(),"device":""}))?;
        let error = core.run_mic_test(pending).unwrap_err();
        assert_eq!(error.to_string(), "Microphone test canceled.");
        assert_eq!(core.mic_test.lock().as_ref().unwrap().0, next.key);
        core.cancel_mic_test();
        assert!(next.cancel.load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn microphone_cancel_is_key_scoped_and_idempotent() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let key = Uuid::new_v4().to_string();
        let cancel = Cancel::default();
        *core.mic_test.lock() = Some((key.clone(), cancel.clone()));
        core.handle(
            "cancelMicrophoneTest",
            json!({"key":Uuid::new_v4().to_string()}),
        )?;
        assert!(!cancel.load(Ordering::Relaxed));
        assert!(core.mic_test.lock().is_some());
        core.handle("cancelMicrophoneTest", json!({"key":key.clone()}))?;
        assert!(cancel.load(Ordering::Relaxed));
        assert!(core.mic_test.lock().is_none());
        core.handle("cancelMicrophoneTest", json!({"key":key.clone()}))?;
        for request in [json!(null), json!({"key":42}), json!({"key":"bad"})] {
            assert!(core.handle("cancelMicrophoneTest", request).is_err());
        }

        let new_key = Uuid::new_v4().to_string();
        *core.mic_test.lock() = Some((new_key.clone(), Cancel::default()));
        drop(MicTestGuard {
            core: core.as_ref(),
            key: Uuid::new_v4().to_string(),
        });
        assert_eq!(core.mic_test.lock().as_ref().unwrap().0, new_key);
        core.cancel_mic_test();
        assert!(core.mic_test.lock().is_none());
        Ok(())
    }

    #[cfg(not(windows))]
    #[test]
    fn microphone_test_non_windows_cleans_up_without_audio() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let error = core
            .handle(
                "testMicrophone",
                json!({"key":Uuid::new_v4().to_string(),"device":"mic"}),
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "Microphone test requires Windows.");
        assert!(core.mic_test.lock().is_none());
        Ok(())
    }

    #[test]
    fn extra_audio_defaults_and_legacy_values_are_validated() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["capture"]["extraAudio"], json!([]));
        drop(core);

        let library = d.path().join("data").join("library.json");
        let valid = json!([{"kind":"input","name":"Aux Mic"}]);
        fs::write(
            &library,
            serde_json::to_vec(&json!({"settings":{"capture":{"extraAudio":valid.clone()}}}))?,
        )?;
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["capture"]["extraAudio"], valid);
        drop(core);

        fs::write(
            &library,
            serde_json::to_vec(&json!({"settings":{"capture":{"extraAudio":[
                {"kind":"input","name":"Aux Mic"},
                {"kind":"input","name":"Aux Mic"}
            ]}}}))?,
        )?;
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["capture"]["extraAudio"], json!([]));
        Ok(())
    }

    #[test]
    fn extra_audio_persists_and_partial_capture_updates_preserve_it() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let extras = json!([
            {"kind":"input","name":"Aux Mic"},
            {"kind":"output","name":"Aux Mix"}
        ]);
        let mut capture = core.data.lock().settings["capture"].clone();
        capture["extraAudio"] = extras.clone();
        core.update_settings(&json!({"capture":capture}))?;
        drop(core);

        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["capture"]["extraAudio"], extras);
        let mut partial = core.data.lock().settings["capture"].clone();
        partial.as_object_mut().unwrap().remove("extraAudio");
        partial["mic"] = json!(false);
        core.update_settings(&json!({"capture":partial}))?;
        assert_eq!(core.data.lock().settings["capture"]["extraAudio"], extras);
        assert_eq!(core.data.lock().settings["capture"]["mic"], json!(false));
        drop(core);

        let restored = app(d.path())?;
        assert_eq!(restored.data.lock().settings["capture"]["extraAudio"], extras);
        assert_eq!(restored.data.lock().settings["capture"]["mic"], json!(false));
        Ok(())
    }

    #[test]
    fn invalid_extra_audio_is_rejected_without_mutating_state_or_disk() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let mut capture = core.data.lock().settings["capture"].clone();
        capture["extraAudio"] = json!([{"kind":"input","name":"Aux Mic"}]);
        core.update_settings(&json!({"capture":capture}))?;
        let before = core.data.lock().settings.clone();
        let disk = fs::read(core.home.join("library.json"))?;
        let too_many = (0..7)
            .map(|index| json!({"kind":"input","name":format!("Mic {index}")}))
            .collect::<Vec<_>>();

        for raw in [
            json!(null),
            json!({"kind":"input","name":"Aux Mic"}),
            json!([{"kind":"input"}]),
            json!([{"kind":"other","name":"Aux Mic"}]),
            json!([{"kind":"input","name":""}]),
            json!([
                {"kind":"input","name":"Aux Mic"},
                {"kind":"input","name":"Aux Mic"}
            ]),
            json!(too_many),
        ] {
            assert!(core
                .update_settings(&json!({
                    "notify":false,
                    "capture":{"mic":false,"extraAudio":raw}
                }))
                .is_err());
            assert_eq!(core.data.lock().settings, before);
            assert_eq!(fs::read(core.home.join("library.json"))?, disk);
        }
        Ok(())
    }

    #[test]
    fn game_labels_survive_history_cleanup_and_never_grant_local_ownership() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let account = Account { id: "alice".into(), name: "Player".into() };
        let server = json!("https://example.test");
        let row = json!({"id":"r-id1","remoteId":"id1","type":"video/mp4","name":"Renamed","game":""});
        {
            let mut state = core.data.lock();
            state.settings["server"] = server.clone();
            state.user = Some(account.clone());
            let scope = state.scope();
            assert!(state.remember_game(&scope, "id1", "Star: Race #2"));
            assert!(state.remember_game(&scope, "id2", "Elite Dangerous"));
            assert!(!state.remember_game("", "id1", "Unbound"));
            assert!(!state.remember_game("https://example.test|bob", "id1", "Wrong account"));
        }
        core.handle("clear", Value::Null)?;
        drop(core);
        let core = app(d.path())?;
        let mut state = core.data.lock();
        let lookup = |state: &State, id: &str| {
            let mut item = row.clone();
            item["remoteId"] = json!(id);
            state.apply_cloud_game(&mut item);
            item["game"].clone()
        };
        assert_eq!(lookup(&state, "id1"), "");
        state.user = Some(Account { id: "bob".into(), name: "Player".into() });
        assert_eq!(lookup(&state, "id1"), "");
        state.user = Some(account);
        state.settings["server"] = json!("https://other.example.test");
        assert_eq!(lookup(&state, "id1"), "");
        state.settings["server"] = server;
        assert_eq!(lookup(&state, "id1"), "Star: Race #2");
        assert_eq!(lookup(&state, "id2"), "Elite Dangerous");
        assert_eq!(lookup(&state, "id3"), "");
        assert!(state.video_targets("r-id1", Some(&row))?.local.is_none());
        let scope = state.scope();
        state.forget_remote(&scope, "id1");
        assert_eq!(lookup(&state, "id1"), "");
        assert_eq!(lookup(&state, "id2"), "Elite Dangerous");
        Ok(())
    }

    #[test]
    fn edited_clip_keeps_the_source_game_after_scan_and_rename() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = core.exports.join("Star Race 2026-12-26 20-10-00 abcde - compact abc123.mp4");
        fs::write(&path, b"saved edit")?;
        let first = core.ingest(vec![path.clone()], true, "")?;
        assert_eq!(first[0]["game"], "Star Race");
        let edited = core.ingest(vec![path.clone()], false, "Star: Race")?;
        assert_eq!(edited[0]["game"], "Star: Race");
        let id = text(&edited[0], "id")?;
        core.handle("rename", json!({"id":id, "name":"New title"}))?;
        core.ingest(vec![path], true, "")?;
        drop(core);
        let restored = app(d.path())?.local(id)?;
        assert_eq!(restored.game, "Star: Race");
        assert_eq!(restored.name, "New title");
        Ok(())
    }

    #[test]
    fn paired_video_deletion_requires_the_exact_original_and_owner() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = core.clips.join("Session.mp4");
        fs::write(&path, b"source")?;
        core.ingest_recording(path.clone(), "game", vec![1.0])?;
        let mut s = core.data.lock();
        s.settings["server"] = json!("https://example.test");
        s.user = Some(Account { id: "owner".into(), name: "Player".into() });
        let owner = s.scope();
        let id = s.library[0].id.clone();
        let remote = Remote {
            id: "abc".into(), name: "Session.mp4".into(), size: 6,
            kind: "video/mp4".into(), raw: String::new(), url: String::new(), pending: false, processing: false,
            video_receipt: None,
        };
        let row = json!({"id":"r-abc","remoteId":"abc","type":"video/mp4","name":"Session.mp4"});
        assert!(s.video_targets("r-abc", Some(&row))?.local.is_none());
        assert!(s.video_targets(&id, None)?.remote.is_none());
        s.library[0].share = Some((owner.clone(), remote.clone()));
        assert!(s.video_targets(&id, None)?.compare_bytes);
        s.library[0].share_original = Some(true);
        assert_eq!(s.video_targets(&id, None)?.remote.as_deref(), Some("abc"));
        assert_eq!(s.video_targets("r-abc", Some(&row))?.local.unwrap().id, id);
        let other = json!({"id":"r-def","remoteId":"def","type":"video/mp4","name":"Session.mp4"});
        assert!(s.video_targets("r-def", Some(&other))?.local.is_none());
        s.user.as_mut().unwrap().id = "someone-else".into();
        assert!(s.video_targets(&id, None).is_err());
        assert!(s.video_targets("r-abc", Some(&row))?.local.is_none());
        s.user.as_mut().unwrap().id = "owner".into();
        let mut duplicate = s.library[0].clone();
        duplicate.id = uid();
        duplicate.file = core.clips.join("Other.mp4");
        s.library.push(duplicate);
        assert!(s.video_targets("r-abc", Some(&row)).is_err());
        s.library.pop();
        let mtime = s.library[0].created;
        s.jobs.push(Job {
            library_id: id.clone(), scope: owner.clone(), file: path.clone(), stage: "Uploading".into(),
            mtime, size: 6, shared: true, remote: Some(remote), ..Default::default()
        });
        assert!(s.video_targets(&id, None).is_err());
        s.jobs[0].stage = "Done".into();
        s.jobs[0].output_bytes = Some(6);
        assert!(s.video_targets("r-abc", Some(&row))?.local.is_none());
        assert!(s.video_targets(&id, None)?.remote.is_none());
        s.jobs[0].output_bytes = None;
        s.library[0].share_original = Some(false);
        assert!(s.video_targets("r-abc", Some(&row))?.local.is_none());
        s.library[0].share_original = Some(true);
        assert!(s.video_targets("r-abc", Some(&row))?.local.is_some());
        // A successful DELETE followed by a failed local commit must not retry the DELETE.
        s.forget_remote(&owner, "abc");
        assert!(s.jobs[0].deleted && !s.jobs[0].shared);
        assert!(s.video_targets(&id, None)?.remote.is_none());
        assert_eq!(fs::read(path)?, b"source");
        Ok(())
    }

    #[test]
    fn delete_review_is_read_only_cancelable_and_single_use() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = core.clips.join("Session.mp4");
        fs::write(&path, b"source")?;
        let id = core.ingest(vec![path.clone()], false, "")?[0]["id"].clone();
        let request = json!({"id":id,"video":true,"cloud":false,"path":"ignored","name":"ignored"});
        let before = fs::read(core.home.join("library.json"))?;
        let first = core.handle("prepareDelete", request.clone())?;
        assert_eq!(first["name"], "Session.mp4");
        assert_eq!(first["local"], json!({"path":path,"size":6}));
        assert!(first["remote"].is_null());
        assert_eq!(fs::read(core.home.join("library.json"))?, before);
        assert!(core.config_lock.try_lock().is_some() && core.saving.try_lock().is_some());

        let cancel = json!({"token":first["token"]});
        core.handle("cancelDelete", cancel.clone())?;
        core.handle("cancelDelete", cancel.clone())?;
        let mut commit = json!({"id":id,"cloud":false,"confirmed":true,"token":first["token"]});
        assert!(core.handle("deleteVideo", commit.clone()).is_err());
        let next = core.handle("prepareDelete", request.clone())?;
        assert_ne!(first["token"], next["token"]);
        core.handle("cancelDelete", cancel)?;
        assert!(core.confirmed_delete(&commit, true).is_err());
        commit["token"] = next["token"].clone();
        // Exercise successful authorization without calling the deletion routines.
        core.confirmed_delete(&commit, true)?;
        assert!(core.confirmed_delete(&commit, true).is_err());
        commit["token"] = core.handle("prepareDelete", request.clone())?["token"].clone();
        core.pending_delete.lock().as_mut().unwrap().expires = Instant::now();
        assert!(core.confirmed_delete(&commit, true).is_err());
        for (field, invalid) in [("confirmed", json!(false)), ("cloud", json!(true)), ("id", json!("another"))] {
            let mut bad = commit.clone();
            bad["token"] = core.handle("prepareDelete", request.clone())?["token"].clone();
            bad[field] = invalid;
            assert!(core.confirmed_delete(&bad, true).is_err());
            assert!(core.pending_delete.lock().is_none());
        }
        commit["token"] = core.handle("prepareDelete", request)?["token"].clone();
        assert!(core.confirmed_delete(&commit, false).is_err());
        assert_eq!(fs::read(path)?, b"source");
        Ok(())
    }

    #[test]
    fn video_delete_copies_require_an_exact_reviewed_scope() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = core.clips.join("Session.mp4");
        fs::write(&path, b"source")?;
        let id = core.ingest(vec![path.clone()], false, "")?[0]["id"].as_str().unwrap().to_owned();
        let item = core.data.lock().library[0].clone();
        let linked = VideoTargets {
            scope: String::new(), local: Some(item.clone()), remote: Some("abc".into()), compare_bytes: false,
        };
        assert!(copies_required(&linked, None)?);
        assert!(!copies_match(&linked, None, None));
        for scope in ["local", "remote", "both"] {
            assert!(!copies_required(&linked, Some(scope))?);
            assert!(copies_match(&linked, Some(scope), Some(scope)));
            assert!(!copies_match(&linked, Some(scope), None));
        }
        assert!(!copies_match(&linked, Some("local"), Some("both")));
        assert!(!copies_match(&linked, Some("local"), Some("remote")));
        assert!(!copies_match(&linked, Some("both"), Some("local")));
        let single = VideoTargets {
            scope: String::new(), local: linked.local.clone(), remote: None, compare_bytes: false,
        };
        assert!(!copies_required(&single, None)?);
        assert!(!copies_required(&single, Some("local"))?);
        assert!(copies_match(&single, None, None));
        assert!(!copies_match(&single, None, Some("local")));
        assert!(!copies_match(&single, Some("local"), None));
        for scope in ["remote", "both", "unknown"] {
            assert!(copies_required(&single, Some(scope)).is_err());
        }
        let remote_only = VideoTargets {
            scope: String::new(), local: None, remote: Some("abc".into()), compare_bytes: false,
        };
        assert!(!copies_required(&remote_only, None)?);
        assert!(!copies_required(&remote_only, Some("remote"))?);
        assert!(copies_match(&remote_only, None, None));
        assert!(copies_match(&remote_only, Some("remote"), Some("remote")));
        assert!(!copies_match(&remote_only, Some("local"), Some("local")));
        for scope in ["local", "both", "unknown"] {
            assert!(copies_required(&remote_only, Some(scope)).is_err());
        }
        assert_eq!(delete_copies(&json!({}))?, None);
        assert_eq!(delete_copies(&json!({"copies":"both"}))?, Some("both"));
        assert!(delete_copies(&json!({"copies":null})).is_err());
        assert!(delete_copies(&json!({"copies":"unknown"})).is_err());

        // A valid linked token cannot be confirmed with missing, widened,
        // different, or unknown scope. Rejection happens before any file or
        // network revalidation, so this check needs no live Zipline service.
        for scope in [None, Some("remote"), Some("both"), Some("unknown")] {
            let token = uid();
            *core.pending_delete.lock() = Some(PendingDelete {
                token: token.clone(), expires: Instant::now() + Duration::from_secs(120),
                action: ReviewedDelete::Single {
                    id: id.clone(), cloud: false, copies: Some("local".into()),
                    target: DeleteTarget::Video {
                        targets: Box::new(VideoTargets {
                            scope: String::new(), local: Some(item.clone()),
                            remote: Some("abc".into()), compare_bytes: false,
                        }),
                        identity: None, remote: None,
                    },
                },
            });
            let mut commit = json!({"id":id,"cloud":false,"video":true,"confirmed":true,"token":token});
            if let Some(scope) = scope {
                commit["copies"] = json!(scope);
            }
            let error = core.confirmed_delete(&commit, true).map(|_| ()).unwrap_err();
            let expected = if scope == Some("unknown") {
                "Choose local, remote, or both copies."
            } else {
                "Copy selection changed. Review deletion again."
            };
            assert_eq!(error.to_string(), expected);
        }

        let request = json!({"id":id,"video":true,"cloud":false});
        let review = core.handle("prepareDelete", request.clone())?;
        assert!(review["token"].is_string());
        let mut commit = json!({"id":id,"cloud":false,"confirmed":true,"token":review["token"]});
        core.confirmed_delete(&commit, true)?;
        let mut explicit = request.clone();
        explicit["copies"] = json!("local");
        let mut invalid = explicit.clone();
        invalid["copies"] = json!(true);
        assert!(core.handle("prepareDelete", invalid.clone()).is_err());
        invalid["copies"] = json!(null);
        assert!(core.handle("prepareDelete", invalid).is_err());
        let review = core.handle("prepareDelete", explicit.clone())?;
        assert_eq!(review["copies"], json!("local"));
        commit["token"] = review["token"].clone();
        let error = core.confirmed_delete(&commit, true).map(|_| ()).unwrap_err();
        assert_eq!(error.to_string(), "Copy selection changed. Review deletion again.");
        for scope in ["remote", "both", "unknown"] {
            commit["token"] = core.handle("prepareDelete", explicit.clone())?["token"].clone();
            commit["copies"] = json!(scope);
            let error = core.confirmed_delete(&commit, true).map(|_| ()).unwrap_err();
            let expected = if scope == "unknown" {
                "Choose local, remote, or both copies."
            } else {
                "Copy selection changed. Review deletion again."
            };
            assert_eq!(error.to_string(), expected);
        }
        commit["token"] = core.handle("prepareDelete", explicit)?["token"].clone();
        commit["copies"] = json!("local");
        core.confirmed_delete(&commit, true)?;
        assert_eq!(fs::read(path)?, b"source");
        Ok(())
    }

    #[test]
    fn delete_review_rejects_changed_library_and_replaced_legacy_file() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = core.clips.join("Session.mp4");
        fs::write(&path, b"source")?;
        let id = core.ingest(vec![path.clone()], false, "")?[0]["id"].clone();
        core.data.lock().library[0].file_identity = None;
        let request = json!({"id":id,"video":true,"cloud":false});
        let first = core.handle("prepareDelete", request.clone())?;
        let mut commit = json!({"id":id,"cloud":false,"confirmed":true,"token":first["token"]});
        core.data.lock().library[0].name = "Renamed".into();
        assert!(core.confirmed_delete(&commit, true).is_err());
        commit["token"] = core.handle("prepareDelete", request)?["token"].clone();
        let original = d.path().join("old.mp4");
        fs::rename(&path, &original)?;
        fs::write(&path, b"second")?;
        fs::File::options().write(true).open(&path)?.set_modified(original.metadata()?.modified()?)?;
        // The legacy row still matches size and time. Only the identity captured
        // for the dialog distinguishes the new file at the same path.
        core.data.lock().library[0].verify_media(&fs::File::open(&path)?)?;
        assert!(core.confirmed_delete(&commit, true).is_err());
        assert_eq!(fs::read(path)?, b"second");
        assert_eq!(fs::read(original)?, b"source");
        Ok(())
    }

    #[test]
    fn cloud_delete_review_binds_cached_file_server_and_account() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let server = "https://example.test";
        *core.api.lock() = Some(Api::new(server, "", "fixture", 8)?);
        {
            let mut state = core.data.lock();
            state.settings["server"] = json!(server);
            state.user = Some(Account { id: "owner".into(), name: "Player".into() });
        }
        core.cloud.lock().insert("r-abc".into(), json!({
            "id":"r-abc","remoteId":"abc","cloud":true,"name":"Notes","stored":"abc.txt","type":"text/plain"
        }));
        let request = json!({"id":"r-abc","cloud":true,"video":false,"server":"ignored"});
        let first = core.handle("prepareDelete", request.clone())?;
        assert!(first["local"].is_null());
        assert_eq!(first["remote"], json!({"server":server,"name":"Notes","stored":"abc.txt","id":"abc"}));
        let mut commit = json!({"id":"r-abc","op":"delete","confirmed":true,"token":first["token"]});
        core.confirmed_delete(&commit, false)?;
        assert!(core.confirmed_delete(&commit, false).is_err());
        commit["token"] = core.handle("prepareDelete", request.clone())?["token"].clone();
        core.cloud.lock().get_mut("r-abc").unwrap()["stored"] = json!("changed.txt");
        assert!(core.confirmed_delete(&commit, false).is_err());
        commit["token"] = core.handle("prepareDelete", request.clone())?["token"].clone();
        core.data.lock().user.as_mut().unwrap().id = "someone-else".into();
        assert!(core.confirmed_delete(&commit, false).is_err());
        commit["token"] = core.handle("prepareDelete", request.clone())?["token"].clone();
        core.data.lock().settings["server"] = json!("https://other.test");
        assert!(core.confirmed_delete(&commit, false).is_err());
        core.data.lock().settings["server"] = json!(server);
        commit["token"] = core.handle("prepareDelete", request)?["token"].clone();
        core.handle("disconnect", Value::Null)?;
        assert!(core.pending_delete.lock().is_none());
        assert!(core.confirmed_delete(&commit, false).is_err());
        Ok(())
    }

    #[test]
    fn video_delete_refuses_replacements_and_legacy_bypasses() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = core.clips.join("Session.mp4");
        fs::write(&path, b"source")?;
        core.ingest(vec![path.clone()], false, "")?;
        let item = core.data.lock().library[0].clone();
        let id = &item.id;
        assert!(core.handle("remove", json!(id)).is_err());
        assert!(core.handle("deleteVideo", json!({"id":id,"cloud":false})).is_err());
        core.cloud.lock().insert("r-abc".into(), json!({"id":"r-abc","type":"video/mp4"}));
        assert!(core.handle("change", json!({"id":"r-abc","op":"delete","confirmed":true})).is_err());
        assert!(item.file_identity.is_some());
        item.verify_media(&fs::File::open(&path)?)?;
        let original = d.path().join("old.mp4");
        fs::rename(&path, &original)?;
        fs::write(&path, b"second")?;
        fs::File::options().write(true).open(&path)?.set_modified(original.metadata()?.modified()?)?;
        assert!(item.verify_media(&fs::File::open(&path)?).is_err());
        let mut data = core.data.lock();
        data.library[0].share = Some(("https://example.test|owner".into(), Remote {
            id: "abc".into(), name: "Session.mp4".into(), kind: "video/mp4".into(),
            size: 6, pending: false, processing: false, url: String::new(), raw: String::new(),
            video_receipt: None,
        }));
        data.user = Some(Account { id: "owner".into(), name: "Player".into() });
        data.settings["server"] = json!("https://example.test");
        drop(data);
        // No API connection. Fail before opening a dialog or touching the file.
        assert!(core.handle("prepareDelete", json!({"id":id,"cloud":false,"video":true})).is_err());
        assert!(core.handle("deleteVideo", json!({"id":id,"cloud":false,"confirmed":true})).is_err());
        assert!(core.local(id)?.share.is_some());
        assert_eq!(fs::read(path)?, b"second");
        assert_eq!(fs::read(original)?, b"source");
        Ok(())
    }

    #[test]
    fn external_delete_clears_one_import_and_its_preview_but_keeps_share() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = d.path().join("cropped.mp4");
        let other = d.path().join("source.mp4");
        fs::write(&path, "video")?;
        fs::write(&other, "video")?;
        let rows = core.ingest(vec![path.clone(), other.clone()], false, "")?;
        let id = text(&rows[0], "id")?;
        let preview = core.cache.join(format!("{id}.jpg"));
        fs::write(&preview, "poster")?;
        let remote = Remote {
            id: "shared".into(), name: "cropped.mp4".into(), size: 5,
            kind: "video/mp4".into(), raw: String::new(), url: "https://example.test/clip".into(),
            pending: false, processing: false, video_receipt: None,
        };
        let scope = "https://example.test|owner".to_string();
        {
            let mut s = core.data.lock();
            s.library[0].share = Some((scope.clone(), remote.clone()));
            s.jobs.push(Job {
                library_id: id.into(), stage: "Done".into(), remote: Some(remote),
                scope: scope.clone(), shared: true, ..Default::default()
            });
        }
        core.cloud.lock().insert("r-shared".into(), json!({"remoteId":"shared"}));
        assert_eq!(core.handle("refreshLocal", json!(id))?, "present");
        fs::remove_file(&path)?;
        assert_eq!(core.handle("refreshLocal", json!(id))?, "removed");
        assert!(!preview.exists());
        assert!(core.remote("r-shared").is_ok());
        assert_eq!(fs::read(&other)?, b"video");
        let reloaded = app(d.path())?;
        let s = reloaded.data.lock();
        assert_eq!(s.library.len(), 1);
        assert_eq!(s.library[0].file, other);
        let job = s.jobs[0].view(&scope);
        assert_eq!(job["localRemoved"], true);
        assert_eq!(job["remote"]["id"], "shared");
        assert_eq!(job["deleted"], false);
        assert!(!s.hidden.contains_key(&path));
        Ok(())
    }

    #[test]
    fn external_delete_skips_unavailable_folders_and_active_jobs() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let dir = d.path().join("external");
        let offline = d.path().join("offline");
        fs::create_dir(&dir)?;
        let path = dir.join("shot.png");
        fs::write(&path, "image")?;
        let id = core.ingest(vec![path.clone()], false, "")?[0]["id"].clone();
        fs::rename(&dir, &offline)?;
        assert_eq!(core.handle("refreshLocal", id.clone())?, "unavailable");
        core.handle("refreshLocal", Value::Null)?;
        assert_eq!(core.data.lock().library.len(), 1);
        fs::rename(&offline, &dir)?;
        assert_eq!(core.handle("refreshLocal", id.clone())?, "present");
        core.data.lock().jobs.push(Job {
            file: path.clone(), stage: "Uploading".into(), ..Default::default()
        });
        fs::remove_file(&path)?;
        core.handle("refreshLocal", Value::Null)?;
        assert_eq!(core.data.lock().library.len(), 1);
        core.data.lock().jobs[0].stage = "Failed".into();
        core.handle("refreshLocal", Value::Null)?;
        assert!(core.data.lock().library.is_empty());
        Ok(())
    }

    #[test]
    fn external_delete_in_watched_folder_reappears_when_restored() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = core.clips.join("replay.mp4");
        fs::write(&path, "video")?;
        let old = core.ingest(vec![path.clone()], false, "")?[0]["id"].clone();
        core.scan()?;
        fs::remove_file(&path)?;
        core.scan()?;
        assert!(core.data.lock().library.is_empty());
        fs::write(&path, "restored")?;
        core.scan()?;
        assert!(core.data.lock().library.is_empty());
        core.scan()?;
        let s = core.data.lock();
        assert_eq!(s.library.len(), 1);
        assert_ne!(s.library[0].id, old);
        assert_eq!(fs::read(&path)?, b"restored");
        Ok(())
    }

    #[test]
    fn external_delete_on_review_never_issues_a_delete_token() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let path = d.path().join("cropped.mp4");
        fs::write(&path, "video")?;
        let id = core.ingest(vec![path.clone()], false, "")?[0]["id"].clone();
        fs::remove_file(&path)?;
        let review = core.handle("prepareDelete", json!({"id":id,"video":true,"cloud":false}))?;
        assert_eq!(review, json!({"missing": true}));
        assert!(core.pending_delete.lock().is_none());
        assert!(core.data.lock().library.is_empty());
        Ok(())
    }

    #[test]
    fn external_delete_persists_a_batch_or_keeps_the_entire_index() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let files = ["image.png", "sound.wav", "video.mp4"].map(|name| d.path().join(name));
        for path in &files {
            fs::write(path, "media")?;
        }
        core.ingest(files.to_vec(), false, "")?;
        fs::remove_file(&files[0])?;
        fs::remove_file(&files[1])?;
        // Simulate a failed write without relying on Unix permission bits.
        let blocked = core.home.join("library.new");
        fs::create_dir(&blocked)?;
        assert!(core.handle("refreshLocal", Value::Null).is_err());
        assert_eq!(core.data.lock().library.len(), 3);
        fs::remove_dir(blocked)?;
        core.handle("refreshLocal", Value::Null)?;
        let reloaded = app(d.path())?;
        let data = reloaded.data.lock();
        assert_eq!(data.library.len(), 1);
        assert_eq!(data.library[0].file, files[2]);
        Ok(())
    }

    #[test]
    fn watch_waits_for_stable_files_and_remembers_removal() -> Result<()> {
        let d = tempfile::tempdir()?;
        let app1 = app(d.path())?;
        let file = app1.clips.join("Pick up.png");
        fs::write(&file, b"frame")?;
        app1.scan()?;
        assert!(app1.data.lock().library.is_empty());
        fs::write(&file, b"two frames")?;
        app1.scan()?;
        assert!(app1.data.lock().library.is_empty());
        app1.scan()?;
        app1.scan()?;
        assert_eq!(app1.data.lock().library.len(), 1);
        let id = app1.data.lock().library[0].id.clone();
        app1.handle("favorite", json!(id))?;
        app1.handle("rename", json!({"id":id,"name":"A personal title"}))?;
        let reloaded = app(d.path())?;
        assert!(reloaded.local(&id)?.favorite);
        assert_eq!(reloaded.local(&id)?.name, "A personal title");
        reloaded.handle("remove", json!(id))?;
        reloaded.scan()?;
        reloaded.scan()?;
        assert!(reloaded.data.lock().library.is_empty());
        assert_eq!(fs::read(&file)?, b"two frames");
        let list = reloaded.ingest(vec![file], false, "")?;
        assert_eq!(list.len(), 1);
        Ok(())
    }
    #[test]
    fn playback_ranges_and_private_files() -> Result<()> {
        let d = tempfile::tempdir()?;
        let app = app(d.path())?;
        let path = d.path().join("test.mp4");
        fs::write(&path, b"0123456789")?;
        let txt = d.path().join("test.txt");
        fs::write(&txt, b"document")?;
        let entries = app.ingest(vec![path, txt], false, "")?;
        let url = format!("/media/local/{}", entries[0]["id"].as_str().unwrap());
        for (r, bytes) in [
            ("bytes=2-5", "2345"),
            ("bytes=7-", "789"),
            ("bytes=-4", "6789"),
            ("bytes=0-99", "0123456789"),
        ] {
            let part = app.serve(&url, Some(r))?;
            assert_eq!(part.status, 206);
            assert_eq!(part.body, bytes.as_bytes());
        }
        let doc = format!("/media/local/{}", entries[1]["id"].as_str().unwrap());
        assert!(app.serve(&doc, None).is_err());
        assert!(app.serve(&url, Some("bytes=12-13")).is_err());
        assert!(app.serve("/media/local/missing", None).is_err());
        assert_eq!(limit_range(Some("bytes=100-"))?, "bytes=100-4194403");
        assert_eq!(limit_range(Some("bytes=-9000000"))?, "bytes=-4194304");
        Ok(())
    }
    #[test]
    fn no_silent_restart_and_no_secret_in_model() -> Result<()> {
        let d = tempfile::tempdir()?;
        let app1 = app(d.path())?;
        {
            let mut s = app1.data.lock();
            s.secret = "not-a-real-credential".to_string();
            s.jobs.push(Job {
                stage: "Uploading".into(),
                ..Default::default()
            });
        }
        assert!(!app1.model().to_string().contains("not-a-real-credential"));
        app1.data.lock().secret.clear();
        app1.save()?;
        let reloaded = app(d.path())?;
        assert_eq!(reloaded.model()["jobs"][0]["stage"], "Interrupted");
        assert!(reloaded.workers.lock().is_empty());
        Ok(())
    }
    #[test]
    fn unknown_account_cannot_resume_a_previous_upload() -> Result<()> {
        let d = tempfile::tempdir()?;
        let app = app(d.path())?;
        let file = d.path().join("readme.txt");
        fs::write(&file, b"original text")?;
        let added = app.ingest(vec![file], false, "")?;
        assert!(app
            .enqueue(&json!({"id":added[0]["id"],"options":{"local":false}}))
            .is_err());
        app.data.lock().jobs.push(Job {
            id: "gone".into(),
            stage: "Failed".into(),
            scope: "old origin and ID".into(),
            ..Default::default()
        });
        assert!(app
            .job_action(&json!({"id":"gone","action":"retry"}))
            .is_err());
        assert!(app.workers.lock().is_empty());
        Ok(())
    }
    fn pending_clip(stage: &str, scope: &str) -> Job {
        Job {
            automatic: true,
            remove_after_upload: true,
            library_id: "clip".into(),
            scope: scope.into(),
            stage: stage.into(),
            ..Default::default()
        }
    }

    #[test]
    fn signing_in_never_claims_old_waiting_clips() -> Result<()> {
        let mut state = State {
            settings: defaults(),
            jobs: vec![pending_clip("Waiting for account", "")],
            ..Default::default()
        };
        state.recover_jobs();
        state.settings["server"] = json!("https://first.example");
        state.user = Some(Account { id: "same-id".into(), name: "First".into() });
        state.switch_upload_account()?;
        state.settings["server"] = json!("https://other.example");
        state.switch_upload_account()?;
        assert!(state.jobs[0].scope.is_empty());
        assert_eq!(state.jobs[0].stage, "Canceled");
        assert!(!state.jobs[0].remove_after_upload);
        state.jobs[0].stage = "Preparing".into();
        assert!(state.switch_upload_account().is_err());
        Ok(())
    }

    #[test]
    fn old_automatic_jobs_never_resume_after_restart() -> Result<()> {
        let d = tempfile::tempdir()?;
        let original = app(d.path())?;
        {
            let mut s = original.data.lock();
            s.settings["autoUpload"] = json!(true);
            s.settings["server"] = json!("https://saved.example");
            s.user = Some(Account { id: "old".into(), name: "Old".into() });
            let scope = s.scope();
            s.jobs = vec![
                pending_clip("Queued", &scope),
                pending_clip("Waiting for connection", &scope),
                pending_clip("Preparing", &scope),
                pending_clip("Uploading", &scope),
                pending_clip("Waiting for account", ""),
                Job { stage: "Queued".into(), ..Default::default() },
                Job { shared: true, ..pending_clip("Queued", &scope) },
            ];
        }
        original.save()?;
        let restored = app(d.path())?;
        let state = restored.data.lock();
        assert_eq!(state.last_scope, "https://saved.example|old");
        assert!(state.user.is_none());
        assert_eq!(state.settings["autoUpload"], false);
        for (i, j) in state.jobs.iter().enumerate() {
            assert_eq!(j.stage, if matches!(i, 0 | 1 | 4) { "Canceled" } else { "Interrupted" });
            assert!(!j.remove_after_upload);
        }
        Ok(())
    }

    #[test]
    fn stale_preferences_cannot_reenable_upload_or_remove_a_waiting_file() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let file = core.clips.join("synthetic.mp4");
        fs::write(&file, b"synthetic")?;
        let items = core.ingest(vec![file.clone()], false, "")?;
        let id = items[0]["id"].clone();
        assert!(core.data.lock().jobs.is_empty());
        core.data.lock().jobs.push(Job {
            id: "legacy".into(),
            library_id: id.as_str().unwrap().into(),
            ..pending_clip("Waiting for account", "")
        });
        core.save()?;
        let restored = app(d.path())?;
        restored.update_settings(&json!({"autoUpload":true}))?;
        assert_eq!(restored.model()["settings"]["autoUpload"], false);
        assert!(restored.job_action(&json!({"id":"legacy","action":"retry"})).is_err());
        assert_eq!(restored.data.lock().jobs[0].stage, "Canceled");
        assert!(restored.handle("remove", id).is_err());
        assert_eq!(fs::read(file)?, b"synthetic");
        Ok(())
    }

    #[test]
    fn neutral_defaults_and_saved_connection_survive_reload() -> Result<()> {
        let d = tempfile::tempdir()?;
        let first = app(d.path())?;
        assert_eq!(first.data.lock().settings["server"].as_str(), Some(""));
        assert_eq!(first.data.lock().settings["cdn"].as_str(), Some(""));
        {
            let mut state = first.data.lock();
            state.settings["server"] = json!("https://saved.example");
            state.settings["cdn"] = json!("https://cdn.saved.example");
        }
        first.save()?;
        let reloaded = app(d.path())?;
        assert_eq!(
            reloaded.data.lock().settings["server"].as_str(),
            Some("https://saved.example")
        );
        assert_eq!(
            reloaded.data.lock().settings["cdn"].as_str(),
            Some("https://cdn.saved.example")
        );
        Ok(())
    }
    #[test]
    fn update_preference_survives_relaunch_and_cannot_switch_editions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = app(dir.path())?;
        assert_eq!(core.data.lock().settings["autoUpdate"], true);
        core.update_settings(&json!({"autoUpdate":false,"installedBuild":true}))?;
        drop(core);
        let reopened = app(dir.path())?;
        assert_eq!(reopened.data.lock().settings["autoUpdate"], false);
        assert_eq!(reopened.model()["installedBuild"], cfg!(all(windows, feature = "installed")));
        Ok(())
    }
    #[test]
    fn replay_sound_persists_independently_of_notifications() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["replaySound"], true);
        core.update_settings(&json!({"replaySound":false}))?;
        drop(core);
        let settings = app(d.path())?.data.lock().settings.clone();
        assert_eq!(settings["replaySound"], false);
        assert_eq!(settings["notify"], true);
        Ok(())
    }
    #[test]
    fn replay_hud_persists_with_mouse_shortcuts_and_checks_restored_type() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["replayHud"], true);
        core.update_settings(&json!({
            "replayHud": false,
            "recordKey": "Mouse 4",
            "replayKey": "Mouse 5"
        }))?;
        drop(core);
        let core = app(d.path())?;
        {
            let settings = core.data.lock().settings.clone();
            assert_eq!(settings["replayHud"], false);
            assert_eq!(settings["recordKey"], json!("Mouse 4"));
            assert_eq!(settings["replayKey"], json!("Mouse 5"));
            assert_eq!(settings["startReplayKey"], json!("Ctrl+Shift+F8"));
            assert_eq!(settings["libraryKey"], json!("Ctrl+Shift+L"));
            assert_eq!(settings["pasteKey"], json!("Ctrl+Shift+U"));
            for key in ["replay15Key", "replay30Key", "replay60Key", "bookmarkKey"] {
                assert_eq!(settings[key], json!(""));
            }
        }
        drop(core);

        let home = d.path().join("data");
        fs::write(
            home.join("library.json"),
            serde_json::to_vec(&json!({"settings":{
                "replayHud":"false",
                "recordKey":"Mouse 4",
                "replayKey":"Mouse 5"
            }}))?,
        )?;
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["replayHud"], true);
        assert_eq!(core.data.lock().settings["recordKey"], json!("Mouse 4"));
        assert_eq!(core.data.lock().settings["replayKey"], json!("Mouse 5"));
        core.update_settings(&json!({"replayHud":false}))?;
        drop(core);
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["replayHud"], false);
        Ok(())
    }

    #[test]
    fn legacy_settings_merge_new_defaults_without_losing_saved_values() -> Result<()> {
        let d = tempfile::tempdir()?;
        let home = d.path().join("data");
        fs::create_dir_all(&home)?;
        fs::write(
            home.join("library.json"),
            serde_json::to_vec(&json!({"settings":{
                "server":"https://saved.example",
                "cdn":"https://cdn.saved.example",
                "recordKey":"Ctrl+Alt+R",
                "capture":{"height":720,"fps":30,"game":"Saved game"}
            }}))?,
        )?;
        let app = app(d.path())?;
        let settings = app.data.lock().settings.clone();
        assert_eq!(settings["server"], json!("https://saved.example"));
        assert_eq!(settings["cdn"], json!("https://cdn.saved.example"));
        assert_eq!(settings["recordKey"], json!("Ctrl+Alt+R"));
        assert_eq!(settings["startReplayKey"], json!("Ctrl+Shift+F8"));
        assert_eq!(settings["autoUpload"], false);
        assert_eq!(settings["removeAfterUpload"], true);
        assert_eq!(settings["replaySound"], true);
        assert_eq!(settings["replayHud"], true);
        for key in ["replay15Key", "replay30Key", "replay60Key", "bookmarkKey"] {
            assert_eq!(settings[key], json!(""));
        }
        assert_eq!(settings["capture"]["gameOnly"], json!(false));
        assert_eq!(settings["capture"]["height"], json!(720));
        assert_eq!(settings["capture"]["fps"], json!(30));
        assert_eq!(settings["capture"]["game"], json!("Saved game"));
        assert_eq!(settings["capture"]["mic"], json!(true));
        assert_eq!(settings["capture"]["micVolume"], json!(100));
        Ok(())
    }
    #[test]
    fn start_replay_key_defaults_and_persists_changed_and_cleared_values() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        {
            let settings = core.data.lock().settings.clone();
            assert_eq!(settings["startReplayKey"], json!("Ctrl+Shift+F8"));
            assert_eq!(settings["recordKey"], json!("Ctrl+Shift+F9"));
            assert_eq!(settings["replayKey"], json!("Ctrl+Shift+F10"));
            for key in ["replay15Key", "replay30Key", "replay60Key"] {
                assert_eq!(settings[key], json!(""));
            }
        }
        core.update_settings(&json!({"startReplayKey":"Alt+F8"}))?;
        drop(core);
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["startReplayKey"], json!("Alt+F8"));
        assert_eq!(core.data.lock().settings["recordKey"], json!("Ctrl+Shift+F9"));
        core.update_settings(&json!({"startReplayKey":""}))?;
        drop(core);
        let core = app(d.path())?;
        assert_eq!(core.data.lock().settings["startReplayKey"], json!(""));
        assert_eq!(core.data.lock().settings["replayKey"], json!("Ctrl+Shift+F10"));
        Ok(())
    }

    #[test]
    fn start_replay_key_legacy_collision_disables_start_and_preserves_other_keys() -> Result<()> {
        let d = tempfile::tempdir()?;
        let home = d.path().join("data");
        fs::create_dir_all(&home)?;
        fs::write(
            home.join("library.json"),
            serde_json::to_vec(&json!({"settings":{
                "recordKey":"Shift+Control+F8",
                "replayKey":"Ctrl+Alt+F10",
                "replay15Key":"Ctrl+Alt+F15",
                "replay30Key":"Ctrl+Alt+F30",
                "replay60Key":"Ctrl+Alt+F60",
                "bookmarkKey":"Ctrl+Alt+B",
                "libraryKey":"Ctrl+Alt+L",
                "pasteKey":"Ctrl+Alt+U"
            }}))?,
        )?;
        let core = app(d.path())?;
        let settings = core.data.lock().settings.clone();
        assert_eq!(settings["startReplayKey"], json!(""));
        assert_eq!(settings["recordKey"], json!("Shift+Control+F8"));
        assert_eq!(settings["replayKey"], json!("Ctrl+Alt+F10"));
        assert_eq!(settings["replay15Key"], json!("Ctrl+Alt+F15"));
        assert_eq!(settings["replay30Key"], json!("Ctrl+Alt+F30"));
        assert_eq!(settings["replay60Key"], json!("Ctrl+Alt+F60"));
        assert_eq!(settings["bookmarkKey"], json!("Ctrl+Alt+B"));
        assert_eq!(settings["libraryKey"], json!("Ctrl+Alt+L"));
        assert_eq!(settings["pasteKey"], json!("Ctrl+Alt+U"));
        Ok(())
    }

    #[test]
    fn recording_bookmarks_survive_reload_and_unchanged_scan() -> Result<()> {
        let d = tempfile::tempdir()?;
        let first = app(d.path())?;
        let file = first.clips.join("bookmarked.mp4");
        fs::write(&file, b"video")?;
        first.ingest(vec![file.clone()], false, "")?;
        let id = first.data.lock().library[0].id.clone();
        first.handle("favorite", json!(id.clone()))?;
        first.ingest_recording(file.clone(), "Game", vec![1.25, 2.5])?;
        assert_eq!(first.data.lock().library[0].id, id);
        assert!(first.local(&id)?.favorite);
        assert_eq!(first.local(&id)?.game, "Game");
        assert_eq!(first.local(&id)?.bookmarks, vec![1.25, 2.5]);
        let reloaded = app(d.path())?;
        assert_eq!(reloaded.local(&id)?.bookmarks, vec![1.25, 2.5]);
        assert_eq!(
            reloaded.local(&id)?.view("")["bookmarks"],
            json!([1.25, 2.5])
        );
        reloaded.scan()?;
        reloaded.scan()?;
        assert_eq!(reloaded.local(&id)?.bookmarks, vec![1.25, 2.5]);
        reloaded.ingest_recording(
            file.clone(),
            "Game",
            vec![
                86400.0,
                f64::NAN,
                1.25,
                -1.0,
                0.0,
                86401.0,
                1.25,
                f64::INFINITY,
            ],
        )?;
        assert_eq!(reloaded.local(&id)?.bookmarks, vec![0.0, 1.25, 86400.0]);
        let mut marks: Vec<_> = (0..=200).rev().map(f64::from).collect();
        marks.push(1.0);
        reloaded.ingest_recording(file, "Game", marks)?;
        assert_eq!(
            reloaded.local(&id)?.bookmarks,
            (0..200).map(f64::from).collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn recording_origin_survives_rescan_and_rejects_replaced_identity() -> Result<()> {
        let d = tempfile::tempdir()?;
        let core = app(d.path())?;
        let file = core.clips.join("full.mp4");
        fs::write(&file, b"recording")?;
        core.ingest_recording(file.clone(), "Game", vec![])?;
        let original = core.data.lock().library[0].clone();
        assert!(original.recording);
        assert!(original.file_identity.is_some());
        assert!(original.bookmarks.is_empty());
        assert_eq!(original.kind, "video/mp4");
        assert_eq!(original.view("")["recording"], json!(true));
        core.ingest(vec![file.clone()], true, "")?;
        assert!(core.local(&original.id)?.recording);
        core.scan()?;
        core.scan()?;
        assert!(core.local(&original.id)?.recording);
        drop(core);
        let core = app(d.path())?;
        assert!(core.local(&original.id)?.recording);
        assert_eq!(core.local(&original.id)?.view("")["recording"], json!(true));

        let imported = core.clips.join("import.mp4");
        fs::write(&imported, b"import")?;
        core.ingest(vec![imported.clone()], false, "Import")?;
        let imported_id = core.data.lock().library[1].id.clone();
        core.handle("favorite", json!(imported_id.clone()))?;
        core.scan()?;
        assert!(!core.local(&imported_id)?.recording);

        let raced = core.clips.join("raced.mp4");
        fs::write(&raced, b"before")?;
        core.ingest(vec![raced.clone()], true, "Old")?;
        let raced_id = core.data.lock().library[2].id.clone();
        let modified = fs::metadata(&raced)?.modified()?;
        {
            let mut state = core.data.lock();
            let row = &mut state.library[2];
            let size = row.size;
            row.favorite = true;
            row.share = Some((String::new(), Remote {
                id: "remote".into(), name: "raced.mp4".into(), url: String::new(),
                raw: String::new(), size, kind: "video/mp4".into(),
                pending: false, processing: false, video_receipt: None,
            }));
            row.share_original = Some(true);
        }
        let previous_identity = core.local(&raced_id)?.file_identity.clone();
        let old = d.path().join("old.mp4");
        fs::rename(&raced, &old)?;
        fs::write(&raced, b"after!")?;
        fs::File::options().write(true).open(&raced)?.set_modified(modified)?;
        core.ingest_recording(raced.clone(), "New", vec![])?;
        let replaced = core.data.lock().library.iter()
            .find(|item| item.file == raced).unwrap().clone();
        assert_ne!(replaced.id, raced_id);
        assert_ne!(replaced.file_identity, previous_identity);
        assert!(replaced.recording);
        assert!(!replaced.favorite);
        assert_eq!(replaced.game, "New");
        assert!(replaced.share.is_none());
        assert!(replaced.share_original.is_none());

        core.data.lock().library.iter_mut()
            .find(|item| item.id == replaced.id).unwrap().favorite = true;
        let modified = fs::metadata(&raced)?.modified()?;
        fs::rename(&raced, d.path().join("old-import.mp4"))?;
        fs::write(&raced, b"third!")?;
        fs::File::options().write(true).open(&raced)?.set_modified(modified)?;
        core.ingest(vec![raced.clone()], false, "Import")?;
        let imported_replacement = core.data.lock().library.iter()
            .find(|item| item.file == raced).unwrap().clone();
        assert_ne!(imported_replacement.id, replaced.id);
        assert!(!imported_replacement.recording);
        assert!(!imported_replacement.favorite);
        assert!(imported_replacement.share.is_none());
        assert!(imported_replacement.share_original.is_none());
        Ok(())
    }
}
