#[path = "recording_share.rs"]
mod recording_share;

use crate::{
    api::{text, Api, Remote},
    core::{ms, now, safe_name, uid, Core, Item, State},
    media::{cancelled, Cancel, Info, Options, Temp},
};
use anyhow::{bail, ensure, Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Job {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub game: String,
    pub file: PathBuf,
    pub size: u64,
    pub mtime: u64,
    pub video: bool,
    pub options: Options,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight: Option<usize>,
    pub scope: String,
    pub created: u64,
    pub stage: String,
    pub percent: u32,
    pub error: String,
    pub remote: Option<Remote>,
    pub shared: bool,
    pub deleted: bool,
    pub preview: String,
    pub output: Option<PathBuf>,
    pub output_bytes: Option<u64>,
    pub encoder: String,
    pub automatic: bool,
    pub remove_after_upload: bool,
    pub library_id: String,
    pub local_removed: bool,
    pub clip_kind: String,
    pub saved_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording_digest: Option<[u8; 32]>,
    // Persisted confirmation is required again if a retry needs a render.
    pub recording_confirmed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_scope: Option<String>,
    #[serde(skip)]
    pub retry_at: u64,
    #[serde(skip)]
    pub(crate) edit_lease: Option<Arc<Temp>>,
}
fn manual_recording(j: &Job) -> bool {
    j.clip_kind == "recording"
        && !j.automatic
        && j.remove_after_upload
        && !j.is_edit()
        && !j.options.export_only
        && j.highlight.is_none()
}

impl Job {
    fn saved_export(&mut self, path: &Path) {
        self.stage = "Saving".into();
        self.output = Some(path.to_owned());
    }

    pub fn finished(&self) -> bool {
        matches!(
            self.stage.as_str(),
            "Done" | "Canceled" | "Failed" | "Interrupted"
        )
    }
    fn is_edit(&self) -> bool {
        self.library_id.starts_with("edit-")
    }
    pub fn view(&self, scope: &str) -> Value {
        let remote = self
            .remote
            .as_ref()
            .filter(|_| self.shared && !self.deleted && self.scope == scope);
        json!({"id":self.id,"name":self.name,"size":self.size,"video":self.video,"stage":self.stage,"percent":self.percent,
            "created":self.created,"error":self.error,"preview":self.preview,"remote":remote,"output":self.output,"encoder":self.encoder,
            "automatic":self.automatic,"removeAfterUpload":self.remove_after_upload,
            "libraryId":self.library_id,"localRemoved":self.local_removed,
            "outputBytes":self.output_bytes,"exportOnly":self.options.export_only,"deleted":self.deleted,"accepted":self.remote.is_some()})
    }
}
enum Next {
    Done,
    Offline,
    Follow(Api, Remote),
}
#[derive(Deserialize)]
struct Highlight {
    mark: f64,
    start: f64,
    end: f64,
}
fn highlight_stem(file: &Path, number: usize) -> String {
    let stem = safe_name(&file.file_stem().unwrap_or_default().to_string_lossy());
    format!("{stem} - Highlight {number:02}")
}
fn edited_stem(name: &str) -> String {
    safe_name(&Path::new(name).file_stem().unwrap_or_default().to_string_lossy())
}
fn edited_name(item: &Item) -> String {
    let extension = item.file.extension().and_then(|v| v.to_str()).unwrap_or("mp4");
    format!("{} - Edited.{}", edited_stem(&item.name), safe_name(extension))
}
fn check_recording(item: &Item) -> Result<()> {
    let st = item.file.symlink_metadata().context("Missing recording.")?;
    ensure!(
        item.kind.starts_with("video/")
            && st.is_file()
            && st.len() == item.size
            && ms(st.modified()?) == item.created,
        "Recording changed. Reopen it before exporting highlights."
    );
    Ok(())
}
// A filename alone never grants ownership. Only the replay writer and successful
// highlight renderer call queue_saved_clip. Recheck their invariants on every use.
fn generated_name(name: &str, kind: &str) -> bool {
    let Some((stem, suffix)) = name.strip_suffix(".mp4").and_then(|s| s.rsplit_once(' ')) else {
        return false;
    };
    if !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    match kind {
        "replay" if suffix.len() == 5 => stem.rsplit_once(" replay ").is_some_and(|(game, date)| {
            safe_name(game) == game && date.len() == 19
                && chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H-%M-%S").is_ok()
        }),
        "highlight" if suffix.len() == 32 => stem.rsplit_once(" - Highlight ").is_some_and(|(base, n)| {
            safe_name(base) == base && n.parse::<usize>().is_ok_and(|i| (1..=200).contains(&i) && format!("{i:02}") == n)
        }),
        _ => false,
    }
}

fn pin_clip(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Deny writes and replacement until upload finishes. Do not follow a reparse point.
        options.share_mode(1).custom_flags(0x00200000);
    }
    Ok(options.open(path)?)
}

pub(crate) fn saved_identity(file: &File, size: u64, mtime: u64) -> Result<String> {
    let st = file.metadata()?;
    let modified = st.modified()?;
    ensure!(
        st.is_file() && size > 0 && st.len() == size && ms(modified) == mtime,
        "The saved clip changed."
    );
    let id = crate::api::saved_clip_identity(file)?;
    let nanos = modified.duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    Ok(format!("{id}:{nanos}"))
}

impl Core {
    fn check_clip_path(&self, file: &Path, kind: &str) -> Result<()> {
        let folder = match kind {
            "replay" | "recording" => &self.clips,
            "highlight" => &self.exports,
            _ => bail!("Unknown clip type."),
        };
        let name = file.file_name().and_then(|v| v.to_str()).context("Missing clip name.")?;
        ensure!(
            file.is_absolute() && file.as_os_str() == folder.join(name).as_os_str()
                && (kind == "recording" || generated_name(name, kind))
                && (kind != "recording" || name.to_ascii_lowercase().ends_with(".mp4")),
            "This is not a generated clip."
        );
        for path in file.ancestors() {
            let st = path.symlink_metadata()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(st.file_attributes() & 0x400 == 0, "Clip path contains a reparse point.");
            }
            ensure!(
                if path == file { st.is_file() } else { st.is_dir() },
                "Unsafe clip path."
            );
        }
        Ok(())
    }

    pub(crate) fn queue_saved_clip(&self, file: &Path, kind: &str) -> Result<()> {
        ensure!(kind != "recording", "Full recordings require manual sharing.");
        if self.data.lock().settings["autoUpload"] != true {
            return Ok(());
        }
        self.check_clip_path(file, kind)?;
        let pin = pin_clip(file)?;
        {
            let _guard = self.saving.lock();
            let mut s = self.data.lock();
            if self.closing.load(Ordering::Acquire) || s.settings["autoUpload"] != true {
                return Ok(());
            }
            let item = s.library.iter().find(|f| f.file == file).context("Clip missing from Library.")?;
            ensure!(
                !item.id.is_empty() && item.kind == "video/mp4" && item.bookmarks.is_empty()
                    && item.share.is_none() && file.file_name().and_then(|n| n.to_str()) == Some(item.name.as_str()),
                "The saved clip changed."
            );
            if s.jobs.iter().any(|j| j.automatic && j.library_id == item.id) {
                return Ok(());
            }
            let mut remove_after_upload = s.settings["removeAfterUpload"] == true;
            let mut scope = s.scope();
            let stage = if scope.is_empty() {
                scope = s.last_scope.clone();
                "Waiting for account"
            } else {
                "Queued"
            };
            if kind == "highlight" {
                let export = s.jobs.iter().find(|j| j.highlight.is_some() && j.options.export_only
                        && j.stage == "Saving" && j.file != file && j.output.as_deref() == Some(file)
                        && j.output_bytes == Some(item.size))
                    .context("Missing highlight export.")?;
                let Some(original) = &export.export_scope else { return Ok(()); };
                ensure!(scope == *original, "Account changed during highlight export.");
                if self.workers.lock().get(&export.id).is_some_and(|flag| flag.load(Ordering::Acquire)) {
                    return Ok(());
                }
                remove_after_upload &= export.remove_after_upload;
            }
            let job = Job {
                id: uid(),
                automatic: true,
                remove_after_upload,
                library_id: item.id.clone(),
                clip_kind: kind.into(),
                saved_id: saved_identity(&pin, item.size, item.created)?,
                name: item.name.clone(),
                game: item.game.clone(),
                file: file.into(),
                size: item.size,
                mtime: item.created,
                video: true,
                scope,
                created: now(),
                stage: stage.into(),
                ..Default::default()
            };
            s.jobs.insert(0, job);
            if let Err(e) = serde_json::to_vec(&*s)
                .map_err(anyhow::Error::from)
                .and_then(|data| self.write_library(&data))
            {
                s.jobs.remove(0);
                return Err(e);
            }
        }
        drop(pin);
        self.job_event();
        Ok(())
    }

    pub(crate) fn resume_clip_uploads(self: &Arc<Self>) {
        let mut ready = false;
        {
            let mut s = self.data.lock();
            if s.jobs.is_empty() { return; }
            let scope = s.scope();
            if self.closing.load(Ordering::Acquire) || s.settings["autoUpload"] != true || scope.is_empty() {
                return;
            }
            for j in &mut s.jobs {
                if j.automatic && j.scope == scope && !j.deleted && !j.local_removed {
                    if matches!(j.stage.as_str(), "Waiting for account" | "Waiting for connection")
                        && now() >= j.retry_at
                    {
                        j.stage = "Queued".into();
                        j.error.clear();
                    }
                    ready |= j.stage == "Queued";
                }
            }
        }
        if ready {
            self.pump();
        }
    }

    pub fn export_highlights(self: &Arc<Self>, v: &Value) -> Result<Value> {
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        let item = self.local(text(v, "id")?)?;
        ensure!(!item.bookmarks.is_empty(), "This recording has no bookmarks.");
        check_recording(&item)?;
        let info = self.tools.probe(&item.file, &Cancel::default())?;
        let ids = self.queue_highlights(&item, &info, v)?;
        self.job_event();
        self.pump();
        Ok(json!(ids))
    }
    fn queue_highlights(&self, item: &Item, info: &Info, v: &Value) -> Result<Vec<String>> {
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        let cuts = v["highlights"]
            .as_array()
            .filter(|cuts| (1..=200).contains(&cuts.len()))
            .context("Select between 1 and 200 highlights.")?;
        ensure!(v["options"].is_object(), "Missing export options.");
        let mut options = Options::deserialize(&v["options"])?;
        options.local = true;
        options.export_only = true;
        options.force = true;

        let mut marks = item.bookmarks.clone();
        marks.retain(|t| t.is_finite() && (0.0..=info.duration).contains(t));
        marks.sort_unstable_by(f64::total_cmp);
        marks.dedup();
        let mut previous = 0;
        let mut plans = Vec::with_capacity(cuts.len());
        for cut in cuts {
            ensure!(cut.is_object(), "Invalid highlight.");
            let Highlight { mark, start, end } = Highlight::deserialize(cut)?;
            let number = marks
                .iter()
                .enumerate()
                .map(|(i, t)| (i + 1, (t - mark).abs()))
                .filter(|(_, delta)| *delta <= 1e-6)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .context("Bookmark missing. Reopen this recording.")?
                .0;
            ensure!(
                number > previous,
                "Choose each bookmark once, in chronological order."
            );
            previous = number;
            ensure!(
                start >= 0. && end <= info.duration && end - start >= 0.05,
                "Choose a valid range for highlight {number:02}."
            );
            options.start = start;
            options.end = Some(end);
            info.plan(&options)
                .with_context(|| format!("Cannot export highlight {number:02}."))?;
            plans.push((number, options.clone()));
        }
        self.tools.encoder(&options.encoder)?;

        // Keep the pump and all readers out until the entire batch is durable.
        let _guard = self.saving.lock();
        let mut state = self.data.lock();
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        ensure!(
            state.library.iter().any(|f| f.id == item.id
                && f.file == item.file
                && f.size == item.size
                && f.created == item.created
                && f.kind == item.kind
                && f.bookmarks == item.bookmarks),
            "Recording or bookmarks changed. Reopen this recording."
        );
        check_recording(item)?;
        let export_scope = (state.settings["autoUpload"] == true).then(|| {
            if state.user.is_some() { state.scope() } else { state.last_scope.clone() }
        });
        let jobs: Vec<_> = plans
            .into_iter()
            .map(|(number, options)| Job {
                id: uid(),
                name: format!("{}.mp4", highlight_stem(&item.file, number)),
                game: item.game.clone(),
                highlight: Some(number),
                export_scope: export_scope.clone(),
                remove_after_upload: export_scope.is_some() && state.settings["removeAfterUpload"] == true,
                file: item.file.clone(),
                size: item.size,
                mtime: item.created,
                video: true,
                options,
                created: now(),
                stage: "Queued".into(),
                ..Default::default()
            })
            .collect();
        let ids: Vec<_> = jobs.iter().map(|j| j.id.clone()).collect();
        // History is newest first. The serial worker consumes it in reverse.
        state.jobs.splice(..0, jobs.into_iter().rev());
        let result = serde_json::to_vec(&*state)
            .map_err(anyhow::Error::from)
            .and_then(|data| self.write_library(&data));
        if let Err(e) = result {
            state.jobs.drain(..ids.len());
            return Err(e);
        }
        Ok(ids)
    }
    pub fn enqueue(self: &Arc<Self>, v: &Value) -> Result<Value> {
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        let (item, edit_lease) = self.edit_source(text(v, "id")?)?;
        let temporary = edit_lease.is_some();
        let options: Options = serde_json::from_value(v["options"].clone())?;
        ensure!(
            !options.export_only || item.kind.starts_with("video/"),
            "Choose a video to export."
        );
        ensure!(
            !temporary || options.local || options.export_only,
            "Choose Preview edit or Save copy for an edited clip."
        );
        let name = if temporary { edited_name(&item) } else { item.name.clone() };
        let id = uid();
        // Only an explicit full-recording share can grant cleanup. Imports,
        // temporary edits, and exports retain the ordinary queue behavior.
        let recording_request = item.recording
            && v["removeRecording"] == true
            && !temporary
            && !options.export_only;
        let remove_enabled = recording_request
            && self.data.lock().settings["removeAfterUpload"] == true;
        let managed = remove_enabled;
        let mut confirmed = false;
        let mut identity = None;
        let mut pin = None;
        if remove_enabled {
            ensure!(
                !item.favorite && item.kind == "video/mp4" && item.file_identity.is_some(),
                "This recording cannot be shared with cleanup."
            );
            self.check_clip_path(&item.file, "recording")?;
            let original = pin_clip(&item.file)?;
            let actual = saved_identity(&original, item.size, item.created)?;
            ensure!(
                item.file_identity.as_deref() == Some(actual.as_str()),
                "Recording changed. Reopen it before sharing."
            );
            if options.local {
                // Probe and plan without holding the library or save locks.
                let info = self.tools.probe(&item.file, &Cancel::default())?;
                let plan = info.plan(&options)?;
                if !plan.copy {
                    ensure!(
                        v["confirmDiscardOriginal"] == true,
                        "Confirm that the edited upload may remove the original recording."
                    );
                    confirmed = true;
                }
            }
            ensure!(
                saved_identity(&original, item.size, item.created)? == actual,
                "Recording changed. Reopen it before sharing."
            );
            identity = Some(actual);
            pin = Some(original);
        }
        {
            let mut state = self.data.lock();
            if !temporary {
                ensure!(state.library.iter().any(|entry| entry.id == item.id), "File no longer in Library.");
            }
            if recording_request {
                ensure!(
                    (state.settings["removeAfterUpload"] == true) == remove_enabled,
                    "Recording cleanup setting changed. Reopen it before sharing."
                );
            }
            if managed {
                let current = state
                    .library
                    .iter()
                    .find(|entry| entry.id == item.id)
                    .context("Recording no longer in Library.")?;
                ensure!(
                    current == &item && current.recording && !current.favorite,
                    "Recording changed. Reopen it before sharing."
                );
                let actual = identity.as_ref().context("Missing recording identity.")?;
                let pin = pin.as_ref().context("Missing recording pin.")?;
                ensure!(
                    current.file_identity.as_deref() == Some(actual.as_str())
                        && saved_identity(pin, item.size, item.created)? == actual.as_str(),
                    "Recording changed. Reopen it before sharing."
                );
            }
            let saved_id = if managed {
                identity.clone().context("Missing recording identity.")?
            } else {
                String::new()
            };
            let scope = state.scope();
            ensure!(
                options.export_only || !scope.is_empty(),
                "Connect your Zipline account in Settings."
            );
            // A matching preview is the exact export. Hand it to this job before the editor closes.
            if !managed && (options.local || options.export_only) && v["sample"].is_string() {
                let mut matching = options.clone();
                matching.export_only = false;
                if let Some(sample) = self.samples.lock().remove(v["sample"].as_str().unwrap()) {
                    if !sample.proxy
                        && sample.item == item.id
                        && sample.options == matching
                        && sample
                            .file
                            .0
                            .metadata()
                            .is_ok_and(|m| m.len() == sample.output.bytes)
                    {
                        self.prepared.lock().insert(id.clone(), sample);
                    }
                }
            }
            state.jobs.insert(
                0,
                Job {
                    id: id.clone(),
                    automatic: false,
                    library_id: item.id,
                    name,
                    game: item.game,
                    file: item.file,
                    size: item.size,
                    mtime: item.created,
                    video: item.kind.starts_with("video/"),
                    options,
                    edit_lease,
                    scope,
                    created: now(),
                    stage: "Queued".into(),
                    remove_after_upload: managed,
                    clip_kind: if managed { "recording".into() } else { String::new() },
                    saved_id,
                    recording_confirmed: managed && confirmed,
                    ..Default::default()
                },
            );
        }
        if let Err(e) = self.save() {
            if temporary || managed {
                let mut state = self.data.lock();
                if let Some(index) = state.jobs.iter().position(|j| j.id == id) {
                    state.jobs.remove(index);
                }
                drop(state);
                self.prepared.lock().remove(&id);
            }
            return Err(e);
        }
        drop(pin);
        self.job_event();
        self.pump();
        Ok(json!(id))
    }
    pub fn job_event(&self) {
        let items = self.data.lock().job_view();
        (self.event)("jobs", json!(items))
    }
    fn edit_job(&self, id: &str, persist: bool, change: impl FnOnce(&mut Job)) {
        {
            let mut data = self.data.lock();
            if let Some(j) = data.jobs.iter_mut().find(|j| j.id == id) {
                change(j)
            } else {
                return;
            }
        }
        if persist {
            if let Err(e) = self.save() {
                self.note(&format!("Could not save queue history. {e}"))
            }
        }
        self.job_event();
    }
    fn stage(&self, id: &str, stage: &str, pct: u32) {
        self.edit_job(id, true, |j| {
            j.stage = stage.to_string();
            j.percent = pct
        });
    }
    fn progress(self: &Arc<Self>, id: &str) -> Arc<dyn Fn(f64) + Send + Sync> {
        let updated = Mutex::new(Instant::now());
        let this = self.clone();
        let key = id.to_owned();
        Arc::new(move |p: f64| {
            let mut t = updated.lock();
            if t.elapsed().as_millis() < 160 && p < 1.0 {
                return;
            }
            *t = Instant::now();
            this.edit_job(&key, false, |j| {
                j.percent = (p * 100.).clamp(0., 100.).round() as u32
            });
        })
    }
    pub fn job_action(self: &Arc<Self>, v: &Value) -> Result<Value> {
        let key = text(v, "id")?;
        let action = text(v, "action")?;
        {
            let mut s = self.data.lock();
            let scope = s.scope();
            let enabled = s.settings["autoUpload"] == true;
            let j = s
                .jobs
                .iter_mut()
                .find(|j| j.id == key)
                .context("This job is no longer available.")?;
            match action {
                "retry" => {
                    ensure!(!j.local_removed || j.remote.is_some(), "The local file was deleted.");
                    ensure!(
                        !j.is_edit() || j.edit_lease.is_some() || j.remote.is_some(),
                        "The edited copy is no longer available. Open it again."
                    );
                    ensure!(
                        !j.automatic || (enabled && !j.local_removed && j.stage != "Done"),
                        "This automatic upload is disabled or complete."
                    );
                    ensure!(
                        j.finished() && !j.deleted && (j.stage != "Done" || j.remote.is_some()),
                        "This job cannot be retried."
                    );
                    ensure!(
                        (j.options.export_only && !(j.is_edit() && j.remote.is_some()))
                            || (!scope.is_empty() && scope == j.scope),
                        "Reconnect the original account before retrying."
                    );
                    j.error.clear();
                    j.stage = "Queued".into();
                    j.percent = 0;
                }
                "cancel" => {
                    if let Some(flag) = self.workers.lock().get(key) {
                        flag.store(true, Ordering::Relaxed)
                    }
                    if matches!(j.stage.as_str(), "Queued" | "Waiting for account" | "Waiting for connection") {
                        j.stage = "Canceled".into();
                        j.edit_lease = None;
                        self.prepared.lock().remove(key);
                    }
                }
                "show" => {
                    #[cfg(windows)]
                    crate::windows::reveal(j.output.as_deref().context("No output yet.")?)?;
                }
                _ => bail!("Unknown queue action."),
            }
        }
        self.save()?;
        self.job_event();
        self.pump();
        Ok(Value::Null)
    }
    fn complete(&self, id: &str, cancel: &Cancel, result: Result<()>) {
        self.workers.lock().remove(id);
        let mut failure_title = None;
        self.edit_job(id, true, |j| {
            j.edit_lease = None;
            if j.deleted {
                j.stage = "Done".into();
                j.preview.clear();
                return;
            }
            if let Err(e) = result {
                if cancel.load(Ordering::Relaxed) {
                    j.stage = "Canceled".into()
                } else {
                    if !j.finished() {
                        failure_title = Some(if j.shared {
                            // Verification or cleanup can fail after a successful upload.
                            "Upload needs attention"
                        } else if j.options.export_only {
                            "Export failed"
                        } else {
                            "Upload failed"
                        });
                    }
                    j.stage = "Failed".into();
                    j.error = format!("{e:#}")
                }
            } else {
                j.stage = "Done".into();
                j.percent = 100
            }
        });
        if let Some(title) = failure_title {
            if !self.closing.load(Ordering::Acquire) {
                self.notify(title, "Open Transfers to see what happened.");
            }
        }
    }
    fn pump(self: &Arc<Self>) {
        if self.pumping.swap(true, Ordering::AcqRel) {
            return;
        }
        let app = self.clone();
        thread::spawn(move || loop {
            let cancel = Cancel::default();
            let j = {
                let mut s = app.data.lock();
                if app.closing.load(Ordering::Acquire) {
                    app.pumping.store(false, Ordering::Release);
                    return;
                }
                let Some(j) = s.jobs.iter_mut().rev().find(|j| j.stage == "Queued") else {
                    app.pumping.store(false, Ordering::Release);
                    return;
                };
                j.stage = "Preparing".into();
                app.workers.lock().insert(j.id.clone(), cancel.clone());
                j.clone()
            };
            app.job_event();
            match app.execute(&j, &cancel) {
                Ok(Next::Done) => app.complete(&j.id, &cancel, Ok(())),
                Ok(Next::Offline) => {
                    app.edit_job(&j.id, true, |v| {
                        app.workers.lock().remove(&j.id);
                        if cancel.load(Ordering::Acquire) || app.closing.load(Ordering::Acquire) {
                            v.stage = "Canceled".into();
                            v.edit_lease = None;
                            app.prepared.lock().remove(&j.id);
                        } else {
                            v.stage = "Waiting for connection".into();
                            v.error = "Unable to reach Zipline. Saved locally. Retrying shortly.".into();
                            v.retry_at = now().saturating_add(30_000);
                        }
                    });
                }
                Ok(Next::Follow(api, remote)) => {
                    if j.is_edit() {
                        app.edit_job(&j.id, false, |v| v.edit_lease = None);
                    }
                    let mut j = j;
                    j.edit_lease = None;
                    let owner = app.clone();
                    thread::spawn(move || {
                        let res = owner.follow(&j, &cancel, api, remote);
                        owner.complete(&j.id, &cancel, res);
                    });
                }
                Err(e) => app.complete(&j.id, &cancel, Err(e)),
            }
        });
    }
    fn saved_item(&self, s: &State, j: &Job) -> Result<usize> {
        ensure!(
            j.automatic && j.clip_kind != "recording" && !j.is_edit() && !j.deleted && !j.local_removed && !j.library_id.is_empty()
                && !j.options.local && !j.options.export_only && j.highlight.is_none()
                && !j.scope.is_empty() && j.scope == s.scope() && s.settings["autoUpload"] == true
                && !self.closing.load(Ordering::Acquire),
            "Automatic upload stopped or account changed."
        );
        self.check_clip_path(&j.file, &j.clip_kind)?;
        s.library.iter().position(|f| f.id == j.library_id && f.file == j.file
            && f.size == j.size && f.created == j.mtime && f.kind == "video/mp4"
            && f.bookmarks.is_empty()).context("Clip removed or changed in Library.")
    }

    fn linked_recording<'a>(
        &self,
        state: &'a State,
        id: &str,
        file: &Path,
        size: u64,
        created: u64,
        name: &str,
        identity: &str,
    ) -> Result<&'a Item> {
        let item = state
            .library
            .iter()
            .find(|item| item.id == id)
            .context("Recording no longer in Library.")?;
        ensure!(
            item.recording
                && !item.favorite
                && item.kind == "video/mp4"
                && item.file == file
                && item.size == size
                && item.created == created
                && item.name == name
                && item.file_identity.as_deref() == Some(identity),
            "Recording changed. Reopen it before sharing."
        );
        Ok(item)
    }

    fn pin_managed_recording(&self, j: &Job) -> Result<File> {
        ensure!(
            manual_recording(j) && j.video && !j.saved_id.is_empty() && !j.deleted && !j.local_removed,
            "Invalid recording share."
        );
        self.check_clip_path(&j.file, "recording")?;
        let pin = pin_clip(&j.file)?;
        let identity = saved_identity(&pin, j.size, j.mtime)?;
        ensure!(identity == j.saved_id, "The saved recording changed.");
        {
            let state = self.data.lock();
            let current = state
                .jobs
                .iter()
                .find(|job| job.id == j.id)
                .context("Upload no longer available.")?;
            ensure!(
                manual_recording(current)
                    && current.video
                    && !current.saved_id.is_empty()
                    && !current.local_removed
                    && current.file == j.file
                    && current.size == j.size
                    && current.mtime == j.mtime
                    && current.library_id == j.library_id
                    && current.name == j.name
                    && current.saved_id == j.saved_id
                    && current.scope == j.scope
                    && current.options == j.options
                    && current.recording_confirmed == j.recording_confirmed
                    && current.recording_digest == j.recording_digest
                    && current.remote == j.remote
                    && current.shared == j.shared
                    && !current.deleted,
                "Recording share changed. Reopen it before retrying."
            );
            self.linked_recording(
                &state,
                &j.library_id,
                &j.file,
                j.size,
                j.mtime,
                &j.name,
                &j.saved_id,
            )?;
        }
        ensure!(
            saved_identity(&pin, j.size, j.mtime)? == identity,
            "The saved recording changed."
        );
        Ok(pin)
    }

    fn upload_saved_clip(self: &Arc<Self>, j: &Job, cancel: &Cancel) -> Result<Next> {
        cancelled(cancel)?;
        self.saved_item(&self.data.lock(), j)?;
        let api = self.connection()?;
        // Only a failed read-only preflight can schedule another automatic attempt.
        // After the first POST even a timeout may mean the server accepted the file.
        let account = match api.identity() {
            Ok(account) => account,
            Err(e) if j.remote.is_none() && e.downcast_ref::<reqwest::Error>()
                .is_some_and(|e| e.is_connect() || e.is_timeout()) => return Ok(Next::Offline),
            Err(e) => return Err(e.context("Could not confirm the original account.")),
        };
        ensure!(
            !account.id.is_empty() && format!("{}|{}", api.server, account.id) == j.scope,
            "Reconnect the original Zipline account."
        );
        cancelled(cancel)?;
        if let Some(remote) = &j.remote {
            return Ok(Next::Follow(api, remote.clone()));
        }
        let pin = pin_clip(&j.file)?;
        ensure!(
            saved_identity(&pin, j.size, j.mtime)? == j.saved_id,
            "The saved clip was replaced or changed."
        );
        {
            let _guard = self.saving.lock();
            let mut s = self.data.lock();
            self.saved_item(&s, j)?;
            let current = s.jobs.iter_mut().find(|job| job.id == j.id).context("Missing upload.")?;
            ensure!(!current.deleted && current.remote.is_none(), "Upload already accepted.");
            current.stage = "Uploading".into();
            self.write_library(&serde_json::to_vec(&*s)?)?;
        }
        self.job_event();
        cancelled(cancel)?;
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        let remote = api.upload(&j.file, None, cancel, self.progress(&j.id), |waiting| {
            self.stage(&j.id, if waiting { "Retrying" } else { "Uploading" }, 0)
        }).context("Upload unconfirmed. Check Library before retrying.")?;
        drop(pin);
        self.edit_job(&j.id, false, |v| v.remote = Some(remote.clone()));
        self.save().context("Could not save the upload receipt. Check Library before retrying.")?;
        Ok(Next::Follow(api, remote))
    }

    fn execute(self: &Arc<Self>, j: &Job, cancel: &Cancel) -> Result<Next> {
        if j.automatic {
            return self.upload_saved_clip(j, cancel);
        }
        let managed = manual_recording(j);
        // Keep the original pinned from validation through rendering and upload.
        let original_pin = if managed {
            Some(self.pin_managed_recording(j)?)
        } else {
            None
        };
        let o = &j.options;
        if j.is_edit() {
            ensure!(!j.automatic, "Invalid automatic upload for an edited copy.");
            ensure!(
                j.remote.is_some() || j.edit_lease.as_ref().is_some_and(|lease| lease.0.as_path() == j.file.as_path()),
                "The edited copy is no longer available. Open it again."
            );
        }
        ensure!(
            j.highlight.is_none() || (j.video && o.local && o.export_only && o.force),
            "Invalid highlight export. Reopen this recording."
        );
        let prepared = self.prepared.lock().remove(&j.id);
        cancelled(cancel)?;
        // Recheck the actual outgoing plan even when a receipt already exists.
        // A transformed upload never authorizes cleanup without the persisted grant.
        let render_plan = if managed && j.video && (o.local || o.export_only) {
            let plan = self.tools.probe(&j.file, cancel)?.plan(o)?;
            if !plan.copy {
                ensure!(
                    j.recording_confirmed,
                    "Confirm that the edited upload may remove the original recording."
                );
            }
            Some(plan)
        } else {
            None
        };
        if j.is_edit() {
            if let Some(f) = &j.remote {
                ensure!(
                    self.data.lock().scope() == j.scope,
                    "Reconnect the original Zipline account."
                );
                return Ok(Next::Follow(self.connection()?, f.clone()));
            }
        }
        if !o.export_only {
            ensure!(
                self.data.lock().scope() == j.scope,
                "Reconnect the original Zipline account."
            );
            if let Some(f) = &j.remote {
                return Ok(Next::Follow(self.connection()?, f.clone()));
            }
        }
        if j.is_edit() {
            ensure!(o.local || o.export_only, "Choose Preview edit or Save copy for an edited clip.");
        }
        let st = j
            .file
            .symlink_metadata()
            .context("The original file is missing.")?;
        ensure!(
            st.is_file() && st.len() == j.size && ms(st.modified()?) == j.mtime,
            "File changed. Reimport it before sharing."
        );
        let mut source = j.file.clone();
        let mut temp = None;
        let mut public_name = j.is_edit().then(|| j.name.clone());
        if j.video && (o.local || o.export_only) {
            let plan = match render_plan {
                Some(plan) => plan,
                None => self.tools.probe(&j.file, cancel)?.plan(o)?,
            };
            if o.export_only || !plan.copy {
                self.stage(
                    &j.id,
                    if prepared.is_some() || plan.copy {
                        "Saving"
                    } else {
                        "Compressing"
                    },
                    0,
                );
                let stem = if j.is_edit() {
                    edited_stem(&j.name)
                } else {
                    safe_name(&j.file.file_stem().unwrap_or_default().to_string_lossy())
                };
                let ext = if plan.copy {
                    j.file.extension().and_then(|v| v.to_str()).unwrap_or("mp4")
                } else {
                    "mp4"
                };
                let short = &j.id[..6];
                source = if let Some(number) = j.highlight {
                    let label = highlight_stem(&j.file, number);
                    self.exports.join(format!("{label} {}.mp4", uid()))
                } else if o.export_only {
                    self.exports.join(if j.is_edit() {
                        format!("{stem} {short}.{ext}")
                    } else {
                        format!("{} - {} {short}.{ext}", stem, safe_name(&o.preset))
                    })
                } else {
                    public_name = Some(format!("{stem}.mp4"));
                    let p = self.cache.join(format!("job-{}.mp4", j.id));
                    ensure!(!p.exists(), "Stale cache entry. Restart ZP control.");
                    temp = Some(Temp(p.clone()));
                    p
                };
                let update = self.progress(&j.id);
                let out = if let Some(sample) = prepared.filter(|_| !managed) {
                    cancelled(cancel)?;
                    if std::fs::hard_link(&sample.file.0, &source).is_err() {
                        crate::media::copy_unique(&sample.file.0, &source)?
                    }
                    sample.output
                } else {
                    self.tools
                        .render(&j.file, &source, o, cancel, |p| update(p))?
                };
                self.edit_job(&j.id, true, |v| {
                    v.output_bytes = Some(out.bytes);
                    v.encoder = out.encoder;
                    if o.export_only {
                        v.saved_export(&source)
                    }
                });
                if o.export_only {
                    self.ingest(vec![source.clone()], false, &j.game)?;
                    if j.highlight.is_some() {
                        cancelled(cancel)?;
                        if let Err(e) = self.queue_saved_clip(&source, "highlight") {
                            self.note(&format!("Highlight saved locally. Could not queue upload. {e}"));
                        }
                    }
                    self.notify(
                        "Export saved",
                        &source.file_name().unwrap_or_default().to_string_lossy(),
                    );
                    return Ok(Next::Done);
                }
            }
        }
        cancelled(cancel)?;
        if let Some(pin) = &original_pin {
            ensure!(
                saved_identity(pin, j.size, j.mtime)? == j.saved_id,
                "The saved recording changed."
            );
        }
        let api = self.connection()?;
        self.stage(&j.id, "Uploading", 0);
        // Hash the exact outgoing handle and keep it open while upload reopens
        // the path for its chunks. Automatic and ordinary jobs keep their path.
        let mut outgoing = if managed {
            Some(pin_clip(&source)?)
        } else {
            None
        };
        let digest = if let Some(file) = outgoing.as_mut() {
            if source == j.file {
                ensure!(
                    saved_identity(file, j.size, j.mtime)? == j.saved_id,
                    "The saved recording changed."
                );
            }
            Some(crate::api::upload_digest(file, cancel)?)
        } else {
            None
        };
        let remote = api.upload(
            &source,
            public_name.as_deref(),
            cancel,
            self.progress(&j.id),
            |waiting| self.stage(&j.id, if waiting { "Retrying" } else { "Uploading" }, 0),
        )?;
        if managed {
            self.edit_job(&j.id, false, |v| {
                v.remote = Some(remote.clone());
                v.recording_digest = digest;
            });
            self.save().context("Could not save the upload receipt. Check Library before retrying.")?;
        } else {
            self.edit_job(&j.id, true, |v| v.remote = Some(remote.clone()));
        }
        drop(outgoing);
        drop(temp);
        Ok(Next::Follow(api, remote))
    }
    fn finish_saved_clip(&self, j: &Job, cancel: &Cancel, api: &Api, remote: &Remote) -> Result<()> {
        let should_remove = {
            let mut s = self.data.lock();
            cancelled(cancel)?;
            let index = self.saved_item(&s, j)?;
            let pin = pin_clip(&j.file)?;
            ensure!(
                saved_identity(&pin, j.size, j.mtime)? == j.saved_id,
                "Uploaded to Zipline. Local clip changed."
            );
            let item = &mut s.library[index];
            ensure!(item.share.as_ref().is_none_or(|(scope, r)| scope == &j.scope && r.id == remote.id
                && r.video_receipt == remote.video_receipt),
                "Uploaded to Zipline. Local clip has a different share.");
            item.share = Some((j.scope.clone(), remote.clone()));
            item.share_original = Some(true);
            self.may_remove_clip(&s, j, remote, index)?
        };
        // Even a verification retry only operates on the original, persisted receipt.
        self.save()?;
        self.library_event();
        if !j.shared {
            (self.event)("autoUploaded", json!(j.name));
        }
        if should_remove {
            self.stage(&j.id, "Verifying", 100);
            cancelled(cancel)?;
            let pin = api.verify_saved_clip(remote, &j.file, cancel, crate::api::ClipCheck::Automatic)
                .context("Could not verify the upload. Local copy kept. Retry to verify without uploading again.")?;
            if self.remove_saved_clip(j, cancel, remote, pin)
                .context("Already uploaded. Local cleanup incomplete. Retry to verify without uploading again.")?
            {
                self.library_event();
                self.job_event();
                self.notify("Saved to Library", &j.name);
                return Ok(());
            }
        }
        self.notify("Saved on this PC and in Library", &j.name);
        Ok(())
    }

    fn may_remove_clip(&self, s: &State, j: &Job, remote: &Remote, index: usize) -> Result<bool> {
        let current = s.jobs.iter().find(|job| job.id == j.id).context("Upload missing.")?;
        ensure!(
            current.automatic && !current.is_edit() && current.shared && !current.deleted && !current.local_removed
                && current.scope == j.scope && current.file == j.file && current.library_id == j.library_id
                && current.saved_id == j.saved_id && !remote.id.is_empty() && !remote.pending
                && remote.size == j.size && current.remote.as_ref() == Some(remote),
            "Upload no longer confirmed."
        );
        let item = &s.library[index];
        Ok(j.remove_after_upload && current.remove_after_upload
            && s.settings["removeAfterUpload"] == true && !item.favorite && item.name == j.name
            && item.share.as_ref().is_some_and(|(scope, r)| scope == &j.scope && r == remote))
    }

    fn remove_saved_clip(&self, j: &Job, cancel: &Cancel, remote: &Remote, pin: File) -> Result<bool> {
        // Serialize the short local commit with account changes, remote deletes and settings.
        // All network I/O has finished. Remove only through the verified open handle.
        let _config = self.config_lock.lock();
        let _guard = self.saving.lock();
        let mut s = self.data.lock();
        let index = self.saved_item(&s, j)?;
        if !self.may_remove_clip(&s, j, remote, index)? {
            return Ok(false);
        }
        ensure!(
            !s.jobs.iter().any(|other| other.id != j.id && !other.finished() && other.file == j.file)
                && !self.samples.lock().values().any(|sample| sample.item == j.library_id),
            "The clip is in use."
        );
        ensure!(saved_identity(&pin, j.size, j.mtime)? == j.saved_id, "The saved clip changed.");
        self.write_library(&serde_json::to_vec(&*s)?)?;
        cancelled(cancel)?;
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        crate::api::remove_verified_clip(pin)?;
        ensure!(!j.file.try_exists()?, "Local copy is still present.");
        s.library.remove(index);
        for job in &mut s.jobs {
            if job.id == j.id {
                job.local_removed = true;
            } else if job.highlight.is_some() && job.output.as_ref() == Some(&j.file) {
                job.output = None;
            }
        }
        drop(s);
        if j.library_id.len() == 32 && j.library_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            let _ = std::fs::remove_file(self.cache.join(format!("{}.jpg", j.library_id)));
        }
        // complete() immediately persists the final state and emits the transfer status.
        Ok(true)
    }

    fn follow(&self, j: &Job, cancel: &Cancel, api: Api, mut remote: Remote) -> Result<()> {
        if remote.pending {
            self.stage(&j.id, "Assembling", 100);
            for _ in 0..120 {
                cancelled(cancel)?;
                if api.assembled(&remote.id)? {
                    remote.pending = false;
                    break;
                }
                pause(2500, cancel)?;
            }
            ensure!(
                !remote.pending,
                "Assembly is still pending. Retry to recheck this file."
            );
        }
        cancelled(cancel)?;
        {
            // Write the game alongside the assembled upload receipt, before
            // any optional local cleanup. Clearing history must keep the label.
            let mut s = self.data.lock();
            let job = s.jobs.iter_mut().find(|job| job.id == j.id && !job.deleted)
                .context("Upload no longer available.")?;
            job.shared = true;
            job.remote = Some(remote.clone());
            if j.video && remote.kind.starts_with("video/") {
                s.remember_game(&j.scope, &remote.id, &j.game);
            }
        }
        self.save()?;
        self.job_event();
        if j.automatic {
            return self.finish_saved_clip(j, cancel, &api, &remote);
        }
        if !j.shared {
            let mode = {
                let mut s = self.data.lock();
                cancelled(cancel)?;
                // execute() records output_bytes on the live job when it renders
                // a separate upload. The worker's original job snapshot predates that.
                if !j.is_edit() {
                    let original = s.jobs.iter().find(|job| job.id == j.id)
                        .map(|job| job.output_bytes.is_none() && job.highlight.is_none()
                            && !job.options.export_only && remote.size == job.size);
                    if let Some(item) = s
                        .library
                        .iter_mut()
                        .find(|f| f.file == j.file && f.created == j.mtime && f.size == j.size
                            && (j.library_id.is_empty() || f.id == j.library_id))
                    {
                        item.share = Some((j.scope.clone(), remote.clone()));
                        item.share_original = original;
                    }
                }
                s.settings["copy"].as_str().unwrap_or_default().to_owned()
            };
            self.library_event();
            self.save()?;
            if mode != "off" {
                (self.event)(
                    "clipboard",
                    json!(if mode == "raw" {
                        &remote.raw
                    } else {
                        &remote.url
                    }),
                )
            }
            (self.event)("uploaded", json!(j.name));
        }
        if manual_recording(j) {
            self.finish_shared_recording(j, cancel, &api, &remote)?;
        }
        if !j.video || !remote.kind.starts_with("video/") {
            self.notify("Link ready", &j.name);
            return Ok(());
        }
        self.stage(&j.id, "Checking preview", 100);
        let mut addon = true;
        let mut status = "unconfirmed".to_owned();
        for n in 0..100 {
            cancelled(cancel)?;
            status = api
                .preview(&remote, &mut addon)
                .unwrap_or_else(|_| "unconfirmed".into());
            cancelled(cancel)?;
            self.edit_job(&j.id, false, |v| v.preview = status.clone());
            if !matches!(status.as_str(), "processing" | "unconfirmed") {
                break;
            }
            if n == 0 {
                self.notify("Link ready · checking preview", &j.name)
            }
            if n == 0 || n % 10 == 0 {
                self.stage(
                    &j.id,
                    if status == "processing" {
                        "Processing"
                    } else {
                        "Checking preview"
                    },
                    100,
                )
            }
            pause(if n < 5 { 4000 } else { 10000 }, cancel)?;
        }
        let msg = match status.as_str() {
            "ready" => "Preview ready",
            "direct" => "Direct MP4 ready",
            "published" => "Published MP4 ready",
            "failed" => "Preview failed · link available",
            "unavailable" => "Link ready · preview unavailable",
            _ => "Link ready · preview unconfirmed",
        };
        self.notify(msg, &j.name);
        Ok(())
    }
}
fn pause(ms: u64, flag: &Cancel) -> Result<()> {
    for _ in 0..ms.div_ceil(100) {
        cancelled(flag)?;
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{core::State, media::Tools};
    use std::fs;

    #[test]
    fn completion_notifies_once_per_failed_attempt_without_private_details() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let notices = Arc::new(Mutex::new(Vec::new()));
        let events = notices.clone();
        let app = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            Tools::from_dir(dir.path()),
            Arc::new(move |event, value| {
                if event == "notify" {
                    events.lock().push(value);
                }
            }),
        )?;
        {
            let mut s = app.data.lock();
            s.settings["notify"] = json!(true);
            s.jobs.push(Job {
                id: "test".into(),
                name: "private.mp4".into(),
                stage: "Uploading".into(),
                ..Default::default()
            });
        }
        let cancel = Cancel::default();
        let fail = || app.complete("test", &cancel, Err(anyhow::anyhow!("private error")));
        fail();
        fail();
        assert_eq!(app.data.lock().jobs[0].stage, "Failed");
        let body = "Open Transfers to see what happened.";
        assert_eq!(notices.lock().as_slice(), &[json!({"title":"Upload failed","body":body})]);

        app.edit_job("test", false, |j| {
            j.stage = "Saving".into();
            j.options.export_only = true;
        });
        fail();
        assert_eq!(notices.lock()[1], json!({"title":"Export failed","body":body}));

        app.edit_job("test", false, |j| {
            j.stage = "Verifying".into();
            j.options.export_only = false;
            j.shared = true;
        });
        fail();
        assert_eq!(notices.lock()[2], json!({"title":"Upload needs attention","body":body}));

        app.stage("test", "Verifying", 0);
        cancel.store(true, Ordering::Release);
        fail();
        assert_eq!(app.data.lock().jobs[0].stage, "Canceled");
        cancel.store(false, Ordering::Release);
        app.edit_job("test", false, |j| {
            j.stage = "Checking preview".into();
            j.preview = "failed".into();
        });
        app.complete("test", &cancel, Ok(()));
        app.stage("test", "Verifying", 0);
        app.data.lock().settings["notify"] = json!(false);
        fail();
        app.data.lock().settings["notify"] = json!(true);
        app.stage("test", "Verifying", 0);
        app.data.lock().jobs[0].deleted = true;
        fail();
        assert_eq!(app.data.lock().jobs[0].stage, "Done");
        app.data.lock().jobs[0].deleted = false;
        app.stage("test", "Verifying", 0);
        app.closing.store(true, Ordering::Release);
        fail();
        assert_eq!(notices.lock().len(), 3);
        Ok(())
    }

    fn recording(dir: &Path) -> Result<(Arc<Core>, Item, Info, Value)> {
        let app = Core::new(
            dir.join("data"),
            dir.join("videos"),
            Tools::from_dir(dir),
            Arc::new(|_, _| {}),
        )?;
        let file = app.clips.join("Session.mp4");
        fs::write(&file, b"clip")?;
        app.ingest_recording(file, "Game", vec![1., 3., 6., 20.])?;
        let item = app.data.lock().library[0].clone();
        let info = serde_json::from_value(json!({
            "width":640, "height":360, "duration":10., "size":4,
            "video":"h264", "vindex":0, "mp4":true, "fps":30., "video_bps":1000000,
            "audio":[{"index":1,"label":"Game","codec":"aac","channels":2}]
        }))?;
        let request = json!({
            "id":item.id, "sample":"unused", "output":"ignored.mp4",
            "options":{"preset":"original","encoder":"libx264","audio":[1],
                "local":false,"exportOnly":false,"force":false},
            "highlights":[
                {"mark":1.0000005,"start":2.,"end":5.},
                {"mark":6.,"start":4.,"end":10.}
            ]
        });
        Ok((app, item, info, request))
    }

    #[test]
    fn only_generated_direct_children_can_be_queued() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, recording, _, _) = recording(dir.path())?;
        let name = "Game replay 2026-12-26 20-10-00 abcde.mp4";
        let replay = app.clips.join(name);
        let other = app.exports.join(name);
        let nested = app.clips.join("sub").join(name);
        fs::create_dir(app.clips.join("sub"))?;
        for file in [&replay, &other, &nested] {
            fs::write(file, b"saved")?;
            app.ingest(vec![file.clone()], true, "")?;
        }
        assert!(app.data.lock().jobs.is_empty());
        assert!(app.queue_saved_clip(&recording.file, "replay").is_err());
        assert!(app.queue_saved_clip(&other, "replay").is_err());
        assert!(app.queue_saved_clip(&nested, "replay").is_err());
        assert!(app.queue_saved_clip(&replay, "recording").is_err());
        assert!(app.queue_saved_clip(&replay, "highlight").is_err());
        let alias = app.clips.join("Other replay 2026-12-26 20-10-00 abcde.mp4");
        fs::hard_link(&replay, &alias)?;
        assert!(app.queue_saved_clip(&replay, "replay").is_err());
        fs::remove_file(alias)?;
        app.data.lock().settings["autoUpload"] = json!(false);
        app.queue_saved_clip(&replay, "replay")?;
        assert!(app.data.lock().jobs.is_empty());
        app.data.lock().settings["autoUpload"] = json!(true);
        fs::write(&replay, b"changed")?;
        assert!(app.queue_saved_clip(&replay, "replay").is_err());
        assert!(app.data.lock().jobs.is_empty());
        assert_eq!(fs::read(recording.file)?, b"clip");
        Ok(())
    }

    #[test]
    fn automatic_highlight_uses_the_rendered_copy_and_original_account() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, item, info, request) = recording(dir.path())?;
        let account = "https://example.test|alice";
        app.data.lock().last_scope = account.into();
        app.queue_highlights(&item, &info, &request)?;
        let output = app.exports.join(format!("Session - Highlight 01 {}.mp4", uid()));
        fs::write(&output, b"highlight")?;
        app.ingest(vec![output.clone()], false, "")?;
        assert!(app.queue_saved_clip(&output, "highlight").is_err());
        {
            let mut s = app.data.lock();
            let export = s.jobs.last_mut().unwrap();
            export.stage = "Compressing".into();
            export.output_bytes = Some(9);
            export.saved_export(&output);
            assert_eq!(export.stage, "Saving");
            s.last_scope = "https://example.test|bob".into();
        }
        assert!(app.queue_saved_clip(&output, "highlight").is_err());
        app.data.lock().last_scope = account.into();
        app.queue_saved_clip(&output, "highlight")?;
        app.queue_saved_clip(&output, "highlight")?;
        let saved: State = serde_json::from_slice(&fs::read(app.home.join("library.json"))?)?;
        assert_eq!(saved.jobs.len(), 3);
        let j = &saved.jobs[0];
        assert_eq!(j.file, output);
        assert_eq!(j.scope, account);
        assert_eq!(j.stage, "Waiting for account");
        assert!(j.automatic && j.remove_after_upload && !j.local_removed);
        assert!(!j.options.local && !j.options.export_only);
        assert_ne!(j.library_id, item.id);
        assert_eq!(j.view(account)["libraryId"], j.library_id);
        assert_eq!(fs::read(item.file)?, b"clip");
        Ok(())
    }

    #[test]
    fn cleanup_requires_live_ownership_receipt_settings_and_unchanged_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, _, _, _) = recording(dir.path())?;
        let path = app.clips.join("Game replay 2026-12-26 20-10-00 abcde.mp4");
        fs::write(&path, b"saved")?;
        app.ingest(vec![path.clone()], false, "")?;
        {
            let mut s = app.data.lock();
            s.settings["server"] = json!("https://example.test");
            s.user = Some(crate::api::Account { id: "alice".into(), name: "Alice".into() });
        }
        app.queue_saved_clip(&path, "replay")?;
        let j = app.data.lock().jobs[0].clone();
        let mut r = Remote {
            id: "remote".into(), name: "clip.mp4".into(), kind: "video/mp4".into(),
            size: 5, pending: false, raw: String::new(), url: String::new(),
            video_receipt: None,
        };
        {
            let mut s = app.data.lock();
            let index = app.saved_item(&s, &j)?;
            assert!(app.may_remove_clip(&s, &j, &r, index).is_err());
            s.jobs[0].shared = true;
            s.jobs[0].remote = Some(r.clone());
            s.library[index].share = Some((j.scope.clone(), r.clone()));
            assert!(app.may_remove_clip(&s, &j, &r, index)?);
            r.pending = true;
            assert!(app.may_remove_clip(&s, &j, &r, index).is_err());
            r.pending = false;
            s.library[index].favorite = true;
            assert!(!app.may_remove_clip(&s, &j, &r, index)?);
            s.library[index].favorite = false;
            s.settings["removeAfterUpload"] = json!(false);
            assert!(!app.may_remove_clip(&s, &j, &r, index)?);
            s.settings["removeAfterUpload"] = json!(true);
            s.library[index].id = uid();
            assert!(app.saved_item(&s, &j).is_err());
            s.library[index].id = j.library_id.clone();
            s.user.as_mut().unwrap().id = "bob".into();
            assert!(app.saved_item(&s, &j).is_err());
        }
        let old = path.with_extension("old");
        fs::rename(&path, &old)?;
        fs::write(&path, b"other")?;
        File::options().write(true).open(&path)?.set_modified(old.metadata()?.modified()?)?;
        assert_ne!(saved_identity(&pin_clip(&path)?, j.size, j.mtime)?, j.saved_id);
        assert_eq!(fs::read(&path)?, b"other");
        Ok(())
    }

    #[test]
    fn highlights_keep_bookmark_numbers_and_local_options_on_disk() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, item, info, request) = recording(dir.path())?;
        let ids = app.queue_highlights(&item, &info, &request)?;
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        let saved: State = serde_json::from_slice(&fs::read(app.home.join("library.json"))?)?;
        assert_eq!(saved.jobs.len(), 2);
        for (i, job) in saved.jobs.iter().rev().enumerate() {
            assert_eq!(job.id, ids[i]);
            assert_eq!(job.stage, "Queued");
            let number = [1, 3][i];
            assert_eq!(job.highlight, Some(number));
            assert_eq!(job.game, item.game);
            assert_eq!(job.name, format!("Session - Highlight {number:02}.mp4"));
            assert_eq!(job.file, item.file);
            assert!(job.output.is_none() && job.scope.is_empty());
            let o = &job.options;
            assert!(o.local && o.export_only && o.force);
            assert_eq!(o.start, [2., 4.][i]);
            assert_eq!(o.end, Some([5., 10.][i]));
            assert_eq!(o.audio, Some(vec![1]));
            assert!(!info.plan(o)?.copy);
        }
        Ok(())
    }

    #[test]
    fn malformed_highlights_reject_the_whole_batch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, item, info, mut request) = recording(dir.path())?;
        let before = fs::read(app.home.join("library.json"))?;
        let valid = request["highlights"].clone();
        for invalid in [
            json!({"mark":"6","start":4.,"end":5.}),
            json!({"mark":6.,"start":4.}),
            json!({"mark":1.,"start":1.,"end":5.}),
            json!({"mark":6.001,"start":4.,"end":5.}),
            json!({"mark":20.,"start":4.,"end":5.}),
            json!({"mark":6.,"start":-0.1,"end":5.}),
            json!({"mark":6.,"start":2.,"end":2.049}),
            json!({"mark":6.,"start":7.,"end":5.}),
            json!({"mark":6.,"start":4.,"end":10.001}),
        ] {
            request["highlights"][1] = invalid;
            assert!(app.queue_highlights(&item, &info, &request).is_err());
        }
        for cuts in [
            json!([]),
            json!([valid[1], valid[0]]),
            Value::Array(vec![valid[0].clone(); 201]),
        ] {
            request["highlights"] = cuts;
            assert!(app.queue_highlights(&item, &info, &request).is_err());
        }
        request["highlights"] = valid;
        request["options"]["audio"] = json!([2]);
        assert!(app.queue_highlights(&item, &info, &request).is_err());
        assert!(app.data.lock().jobs.is_empty());
        assert_eq!(fs::read(app.home.join("library.json"))?, before);
        Ok(())
    }

    #[test]
    fn highlights_rollback_on_save_failure_and_recheck_source() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, item, info, request) = recording(dir.path())?;
        app.data.lock().jobs.push(Job {
            id: "existing".into(),
            stage: "Queued".into(),
            ..Default::default()
        });
        app.save()?;
        let before = fs::read(app.home.join("library.json"))?;
        let tmp = app.home.join("library.new");
        fs::create_dir(&tmp)?;
        assert!(app.queue_highlights(&item, &info, &request).is_err());
        fs::remove_dir(tmp)?;
        app.closing.store(true, Ordering::Release);
        assert!(app.queue_highlights(&item, &info, &request).is_err());
        app.closing.store(false, Ordering::Release);
        app.data.lock().library[0].bookmarks.clear();
        assert!(app.queue_highlights(&item, &info, &request).is_err());
        app.data.lock().library[0].bookmarks = item.bookmarks.clone();
        fs::write(&item.file, b"changed")?;
        assert!(app.queue_highlights(&item, &info, &request).is_err());
        let state = app.data.lock();
        assert_eq!(state.jobs.len(), 1);
        assert_eq!(state.jobs[0].id, "existing");
        assert_eq!(fs::read(app.home.join("library.json"))?, before);
        Ok(())
    }
}
