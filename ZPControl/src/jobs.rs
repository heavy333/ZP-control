#[path = "sequence_jobs.rs"]
mod sequence_jobs;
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<sequence_jobs::SequenceJob>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_digest: Option<[u8; 32]>,
    pub encoder: String,
    // Historical automatic jobs can still be displayed, never dispatched.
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
    #[serde(skip)]
    pub(crate) edit_lease: Option<Arc<Temp>>,
}
fn managed_capture(j: &Job) -> bool {
    matches!(j.clip_kind.as_str(), "recording" | "replay" | "highlight")
        && !j.automatic
        && j.remove_after_upload
        && j.sequence.is_none()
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
// A filename alone never grants ownership. Generated clips must also have
// capture/export provenance and the pinned file identity in the local library.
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

// Apply the usual replay budget to edits at share time. Keep cuts, track
// selection and faders on the original source for every encoding attempt.
fn replay_edit_options(options: &Options) -> Options {
    Options {
        preset: "discord".into(),
        force: true,
        ..options.clone()
    }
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
        let jobs: Vec<_> = plans
            .into_iter()
            .map(|(number, options)| Job {
                id: uid(),
                name: format!("{}.mp4", highlight_stem(&item.file, number)),
                game: item.game.clone(),
                highlight: Some(number),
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
    fn check_sequence_options(&self, o: &Options) -> Result<()> {
        ensure!(
            o.local && o.force && matches!(o.preset.as_str(), "original" | "custom"),
            "Invalid sequence export options."
        );
        if o.preset == "custom" {
            ensure!(
                o.size.is_none_or(|v| v.is_finite() && (1. ..=16384.).contains(&v))
                    && o.height.is_none_or(|v| (144..=4320).contains(&v))
                    && o.fps.is_none_or(|v| v.is_finite() && (10. ..=144.).contains(&v))
                    && o.kbps.is_none_or(|v| (100..=150000).contains(&v)),
                "Invalid custom sequence export options."
            );
        }
        self.tools.encoder(&o.encoder)?;
        Ok(())
    }

    fn enqueue_sequence(self: &Arc<Self>, v: &Value) -> Result<Value> {
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        ensure!(v.get("sequence").is_some_and(Value::is_array), "Invalid sequence.");
        ensure!(
            !v.get("removeRecording").is_some_and(|x| x != &Value::Bool(false))
                && !v.get("confirmDiscardOriginal").is_some_and(|x| x != &Value::Bool(false)),
            "Sequence jobs cannot remove original recordings."
        );
        ensure!(v["options"].is_object(), "Missing export options.");
        let options: Options = serde_json::from_value(v["options"].clone())?;
        self.check_sequence_options(&options)?;
        let (item, edit_lease) = self.edit_source(text(v, "id")?)?;
        ensure!(item.kind.starts_with("video/"), "Choose a video to export.");
        let temporary = edit_lease.is_some();
        let seq = sequence_jobs::SequenceJob::prepare(self, v)?;
        let id = uid();
        let name = edited_name(&item);
        {
            let mut state = self.data.lock();
            ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
            let scope = state.scope();
            ensure!(
                options.export_only || !scope.is_empty(),
                "Connect your Zipline account in Settings."
            );
            if !temporary {
                ensure!(
                    state.library.iter().any(|entry| entry.id == item.id),
                    "File no longer in Library."
                );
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
                    video: true,
                    options,
                    sequence: Some(seq),
                    edit_lease,
                    scope,
                    created: now(),
                    stage: "Queued".into(),
                    remove_after_upload: false,
                    clip_kind: String::new(),
                    saved_id: String::new(),
                    recording_confirmed: false,
                    ..Default::default()
                },
            );
        }
        if let Err(e) = self.save() {
            let removed = {
                let mut state = self.data.lock();
                state
                    .jobs
                    .iter()
                    .position(|j| j.id == id)
                    .map(|index| state.jobs.remove(index))
            };
            drop(removed);
            return Err(e);
        }
        self.job_event();
        self.pump();
        Ok(json!(id))
    }

    pub fn enqueue(self: &Arc<Self>, v: &Value) -> Result<Value> {
        ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
        if v.get("sequence").is_some()
            || v.get("parts").is_some()
            || v.get("rootId").is_some()
        {
            return self.enqueue_sequence(v);
        }
        let (item, edit_lease) = self.edit_source(text(v, "id")?)?;
        let temporary = edit_lease.is_some();
        let options: Options = serde_json::from_value(v["options"].clone())?;
        ensure!(
            !options.export_only || item.kind.starts_with("video/"),
            "Choose a video to export."
        );
        ensure!(
            !temporary || options.local || options.export_only,
            "Reopen the clip in the editor and choose Save copy or Share as new clip."
        );
        let name = if temporary { edited_name(&item) } else { item.name.clone() };
        let id = uid();
        // Only a manual editor share can authorize removal. The library owns
        // the source kind, never the UI, filename or import directory.
        let kind = item.capture_kind();
        let recording_request = kind.is_some()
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
            self.check_clip_path(&item.file, kind.context("Missing capture source.")?)?;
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
                    current == &item && current.capture_kind() == kind && !current.favorite,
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
                    clip_kind: kind.unwrap_or_default().into(),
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
        let sequence_options = if action == "retry" {
            let s = self.data.lock();
            s.jobs
                .iter()
                .find(|j| j.id == key)
                .and_then(|j| j.sequence.as_ref().map(|_| j.options.clone()))
        } else {
            None
        };
        if let Some(options) = sequence_options {
            self.check_sequence_options(&options)?;
        }
        {
            let mut s = self.data.lock();
            let scope = s.scope();
            let j = s
                .jobs
                .iter_mut()
                .find(|j| j.id == key)
                .context("This job is no longer available.")?;
            match action {
                "retry" => {
                    ensure!(!j.local_removed || j.remote.is_some(), "The local file was deleted.");
                    if let Some(seq) = &j.sequence {
                        ensure!(
                            j.remote.is_some() || seq.ready(),
                            "The edited copy is no longer available. Open it again."
                        );
                        ensure!(
                            j.options.export_only || (!scope.is_empty() && scope == j.scope),
                            "Reconnect the original account before retrying."
                        );
                    }
                    ensure!(
                        j.sequence.is_some()
                            || !j.is_edit()
                            || j.edit_lease.is_some()
                            || j.remote.is_some(),
                        "The edited copy is no longer available. Open it again."
                    );
                    ensure!(
                        !j.automatic,
                        "Open the saved clip in On this PC to share it."
                    );
                    ensure!(
                        j.finished() && !j.deleted && (j.stage != "Done" || j.remote.is_some()),
                        "This job cannot be retried."
                    );
                    ensure!(
                        (j.sequence.is_some() && j.options.export_only)
                            || (j.options.export_only && !(j.is_edit() && j.remote.is_some()))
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
                        if let Some(seq) = j.sequence.as_mut() {
                            seq.release();
                        }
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
            if let Some(seq) = j.sequence.as_mut() {
                seq.release();
            }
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
                let Some(j) = s.jobs.iter_mut().rev().find(|j| !j.automatic && j.stage == "Queued") else {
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
                Ok(Next::Follow(api, remote)) => {
                    if j.is_edit() || j.sequence.is_some() {
                        app.edit_job(&j.id, false, |v| {
                            v.edit_lease = None;
                            if let Some(seq) = v.sequence.as_mut() {
                                seq.release();
                            }
                        });
                    }
                    let mut j = j;
                    j.edit_lease = None;
                    if let Some(seq) = j.sequence.as_mut() {
                        seq.release();
                    }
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
            item.capture_kind().is_some()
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

    fn pin_managed_capture(&self, j: &Job) -> Result<File> {
        ensure!(
            managed_capture(j) && j.video && !j.saved_id.is_empty() && !j.deleted && !j.local_removed,
            "Invalid recording share."
        );
        self.check_clip_path(&j.file, &j.clip_kind)?;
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
                managed_capture(current)
                    && current.clip_kind == j.clip_kind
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
            let linked = self.linked_recording(
                &state,
                &j.library_id,
                &j.file,
                j.size,
                j.mtime,
                &j.name,
                &j.saved_id,
            )?;
            ensure!(linked.capture_kind() == Some(j.clip_kind.as_str()), "Capture type changed.");
        }
        ensure!(
            saved_identity(&pin, j.size, j.mtime)? == identity,
            "The saved recording changed."
        );
        Ok(pin)
    }

    fn execute_sequence(
        self: &Arc<Self>,
        j: &Job,
        seq: &sequence_jobs::SequenceJob,
        cancel: &Cancel,
    ) -> Result<Next> {
        ensure!(j.video && !j.remove_after_upload, "Invalid sequence job.");
        let o = &j.options;
        self.check_sequence_options(o)?;
        if !o.export_only {
            let scope = self.data.lock().scope();
            ensure!(
                !scope.is_empty() && scope == j.scope,
                "Reconnect the original Zipline account."
            );
        }
        let parts = seq.validate(self)?;
        let stem = edited_stem(&j.name);
        let short = j.id.get(..6).context("Invalid job ID.")?;
        let source = if o.export_only {
            self.exports.join(format!("{stem} {short}.mp4"))
        } else {
            self.cache.join(format!("job-{}-{}.mp4", j.id, uid()))
        };
        ensure!(!source.exists(), "Stale output exists. Restart ZP control.");
        self.stage(&j.id, "Compressing", 0);
        let update = self.progress(&j.id);
        let out = self.tools.render_sequence(&parts, &source, o, cancel, |p| update(p))?;
        // The renderer exclusively creates the destination. Arm cleanup only
        // after it returns successfully, never for a pre-existing cache path.
        let temp = (!o.export_only).then(|| Temp(source.clone()));
        if let Err(e) = cancelled(cancel) {
            if o.export_only {
                let _ = std::fs::remove_file(&source);
            }
            return Err(e);
        }
        self.edit_job(&j.id, true, |v| {
            v.output_bytes = Some(out.bytes);
            v.encoder = out.encoder;
            if o.export_only {
                v.saved_export(&source);
            }
        });
        if o.export_only {
            self.ingest(vec![source.clone()], false, &j.game)?;
            self.notify("Export saved", &source.file_name().unwrap_or_default().to_string_lossy());
            return Ok(Next::Done);
        }
        let api = self.connection()?;
        self.stage(&j.id, "Uploading", 0);
        let public_name = Some(format!("{stem}.mp4"));
        let remote = api.upload(
            &source,
            public_name.as_deref(),
            cancel,
            self.progress(&j.id),
            |waiting| self.stage(&j.id, if waiting { "Retrying" } else { "Uploading" }, 0),
        )?;
        self.edit_job(&j.id, false, |v| v.remote = Some(remote.clone()));
        self.save().context("Could not save the upload receipt. Check Library before retrying.")?;
        drop(temp);
        Ok(Next::Follow(api, remote))
    }

    fn execute(self: &Arc<Self>, j: &Job, cancel: &Cancel) -> Result<Next> {
        ensure!(!j.automatic, "Open the saved clip in On this PC to share it.");
        if let Some(remote) = &j.remote {
            if j.sequence.is_some() {
                ensure!(j.video && !j.remove_after_upload, "Invalid sequence job.");
                self.check_sequence_options(&j.options)?;
                if !j.options.export_only {
                    let scope = self.data.lock().scope();
                    ensure!(
                        !scope.is_empty() && scope == j.scope,
                        "Reconnect the original Zipline account."
                    );
                }
                return Ok(Next::Follow(self.connection()?, remote.clone()));
            }
            if j.is_edit() || !j.options.export_only {
                ensure!(
                    self.data.lock().scope() == j.scope,
                    "Reconnect the original Zipline account."
                );
                return Ok(Next::Follow(self.connection()?, remote.clone()));
            }
        }
        if let Some(seq) = &j.sequence {
            return self.execute_sequence(j, seq, cancel);
        }
        let managed = managed_capture(j);
        // Keep the original pinned from validation through rendering and upload.
        let original_pin = if managed {
            Some(self.pin_managed_capture(j)?)
        } else {
            None
        };
        let o = &j.options;
        if j.is_edit() {
            ensure!(
                j.remote.is_some() || j.edit_lease.as_ref().is_some_and(|lease| lease.0.as_path() == j.file.as_path()),
                "The edited copy is no longer available. Open it again."
            );
        }
        ensure!(
            j.highlight.is_none() || (j.video && o.local && o.export_only && o.force),
            "Invalid highlight export. Reopen this recording."
        );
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
        if !o.export_only {
            ensure!(
                self.data.lock().scope() == j.scope,
                "Reconnect the original Zipline account."
            );
        }
        if j.is_edit() {
            ensure!(o.local || o.export_only, "Reopen the clip in the editor and choose Save copy or Share as new clip.");
        }
        let st = j
            .file
            .symlink_metadata()
            .context("The original file is missing.")?;
        ensure!(
            st.is_file() && st.len() == j.size && ms(st.modified()?) == j.mtime,
            "File changed. Reimport it before sharing."
        );
        const REPLAY_LIMIT: u64 = 95 * crate::media::MIB;
        let replay = j.clip_kind == "replay" && !o.export_only && !j.is_edit();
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
                    if plan.copy {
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
                let cap_edit = replay && o.preset == "original" && !plan.copy;
                let mut out = if cap_edit && plan.estimate > REPLAY_LIMIT {
                    self.tools.render(&j.file, &source, &replay_edit_options(o), cancel, |p| update(p))?
                } else {
                    self.tools
                        .render(&j.file, &source, o, cancel, |p| update(p))?
                };
                if cap_edit && out.bytes > REPLAY_LIMIT {
                    // Only the private job cache can be replaced here.
                    ensure!(temp.is_some(), "Missing upload cache.");
                    std::fs::remove_file(&source)?;
                    out = self.tools.render(&j.file, &source, &replay_edit_options(o), cancel, |p| update(p))?;
                    ensure!(out.bytes <= REPLAY_LIMIT, "Edited replay exceeds the upload target.");
                }
                self.edit_job(&j.id, true, |v| {
                    v.output_bytes = Some(out.bytes);
                    v.encoder = out.encoder;
                    if o.export_only {
                        v.saved_export(&source)
                    }
                });
                if o.export_only {
                    if j.highlight.is_some() {
                        self.ingest_clip(&source, &j.game, crate::core::SavedClip::Highlight)?;
                    } else {
                        self.ingest(vec![source.clone()], false, &j.game)?;
                    }
                    self.notify(
                        "Export saved",
                        &source.file_name().unwrap_or_default().to_string_lossy(),
                    );
                    return Ok(Next::Done);
                }
            }
        }
        let zp_capture = j.video
            && !j.is_edit()
            && !o.export_only
            && j.remote.is_none()
            && j.highlight.is_none()
            && source == j.file
            && j.file.extension().and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
            && (matches!(j.clip_kind.as_str(), "recording" | "replay" | "highlight")
                || self.check_clip_path(&j.file, "recording").is_ok()
                || {
                    let state = self.data.lock();
                    state.library.iter().any(|item| {
                        item.id == j.library_id && item.file == j.file && item.recording
                    })
                });
        if zp_capture {
            let mixed_path = self.cache.join(format!("job-{}.mp4", j.id));
            ensure!(!mixed_path.exists(), "Stale cache entry. Restart ZP control.");
            let mixed_temp = Temp(mixed_path.clone());
            let oversized = replay && j.size > REPLAY_LIMIT;
            if oversized {
                self.stage(&j.id, "Compressing", 0);
            }
            let transformed = if replay {
                self.tools.prepare_replay_upload(&j.file, &mixed_path, cancel)?
            } else {
                self.tools.mix_for_upload(&j.file, &mixed_path, cancel)?
            };
            if transformed {
                cancelled(cancel)?;
                source = mixed_path;
                temp = Some(mixed_temp);
                let is_mp4 = j.file.extension().and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"));
                let original_name = j.file.file_name().and_then(|name| name.to_str());
                public_name = Some(match (is_mp4, original_name) {
                    (true, Some(name)) => name.to_owned(),
                    _ => format!(
                        "{}.mp4",
                        safe_name(&j.file.file_stem().unwrap_or_default().to_string_lossy())
                    ),
                });
                let mixed_bytes = std::fs::metadata(&source)?.len();
                ensure!(mixed_bytes > 0, "Mixed upload empty.");
                self.edit_job(&j.id, true, |v| {
                    v.output_bytes = Some(mixed_bytes);
                    v.encoder = (if oversized { "Compressed locally" } else { "Video copied" }).into();
                });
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
        // the path for its chunks. Other jobs keep their original path.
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
        if managed || remote.processing {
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
    fn follow(&self, j: &Job, cancel: &Cancel, api: Api, mut remote: Remote) -> Result<()> {
        if remote.processing {
            // Keep the accepted file ID across interrupts. A retry only polls,
            // never repeats the upload or shares an unfinished video.
            self.stage(&j.id, "Processing", 100);
            for attempt in 0..720 {
                cancelled(cancel)?;
                if let Some(ready) = api.published(&remote)? {
                    remote = ready;
                    break;
                }
                pause(if attempt < 12 { 2500 } else { 10000 }, cancel)?;
            }
            ensure!(!remote.processing, "Still processing on Zipline. Retry to recheck this upload.");
        }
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
        if !j.shared {
            let mode = {
                let mut s = self.data.lock();
                cancelled(cancel)?;
                if !j.is_edit() && j.sequence.is_none() {
                    let original = s.jobs.iter().find(|job| job.id == j.id)
                        .map(|job| job.output_bytes.is_none() && job.upload_digest.is_none()
                            && job.highlight.is_none() && !job.options.export_only
                            && remote.size == job.size);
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
        if managed_capture(j) {
            self.finish_shared_recording(j, cancel, &api, &remote)?;
        }
        if !j.video || !remote.kind.starts_with("video/") {
            self.notify("Link ready", &j.name);
            return Ok(());
        }
        self.stage(&j.id, "Checking preview", 100);
        let mut status = "unconfirmed".to_owned();
        for n in 0..100 {
            cancelled(cancel)?;
            status = api
                .preview(&remote)
                .unwrap_or_else(|_| "unconfirmed".into());
            cancelled(cancel)?;
            self.edit_job(&j.id, false, |v| v.preview = status.clone());
            // The link is already available here. Only a server that explicitly
            // reports an active preview job needs further status checks.
            if status != "processing" {
                break;
            }
            if n == 0 {
                self.notify("Link ready · checking preview", &j.name)
            }
            if n % 10 == 0 {
                self.stage(&j.id, "Processing", 100)
            }
            pause(if n < 5 { 4000 } else { 10000 }, cancel)?;
        }
        let msg = match status.as_str() {
            "ready" | "direct" | "published" => "Your video is ready",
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
    fn imports_cannot_gain_cleanup_by_name_or_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, item, _, _) = recording(dir.path())?;
        let name = "Game replay 2026-12-26 20-10-00 abcde.mp4";
        let file = app.clips.join(name);
        fs::write(&file, b"imported")?;
        let added = app.ingest(vec![file.clone()], false, "Game")?;
        let imported = app.local(added[0]["id"].as_str().unwrap())?;
        assert!(imported.capture_kind().is_none());
        assert_eq!(item.capture_kind(), Some("recording"));
        assert!(app.check_clip_path(&file, "replay").is_ok());
        assert!(app.check_clip_path(&file, "highlight").is_err());
        assert!(app.check_clip_path(&item.file, "replay").is_err());
        assert!(app.data.lock().jobs.is_empty());
        Ok(())
    }

    #[test]
    fn new_capture_and_highlight_are_local_until_shared() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, _, _, _) = recording(dir.path())?;
        app.data.lock().settings["autoUpload"] = json!(true);
        for (file, kind, expected) in [
            (app.clips.join("Game replay 2026-12-26 20-10-00 abcde.mp4"), crate::core::SavedClip::Replay, "replay"),
            (app.exports.join(format!("Video - Highlight 01 {}.mp4", uid())), crate::core::SavedClip::Highlight, "highlight"),
        ] {
            fs::write(&file, b"generated")?;
            app.ingest(vec![file.clone()], true, "")?;
            app.ingest_clip(&file, "Game", kind)?;
            app.ingest(vec![file.clone()], true, "")?;
            let saved: State = serde_json::from_slice(&fs::read(app.home.join("library.json"))?)?;
            let linked = saved.library.iter().find(|f| f.file == file).unwrap();
            assert_eq!(linked.capture_kind(), Some(expected));
            assert!(saved.jobs.is_empty() && linked.share.is_none());
            assert!(app.check_clip_path(&file, expected).is_ok());
            fs::write(&file, b"different contents")?;
            app.ingest(vec![file.clone()], false, "")?;
            let state = app.data.lock();
            assert!(state.library.iter().find(|f| f.file == file).unwrap().capture_kind().is_none());
        }
        Ok(())
    }

    #[test]
    fn only_explicit_local_shares_may_remove_captures() {
        for kind in ["recording", "replay", "highlight"] {
            let mut j = Job { clip_kind: kind.into(), ..Default::default() };
            assert!(!managed_capture(&j));
            j.remove_after_upload = true;
            assert!(managed_capture(&j));
            j.options.export_only = true;
            assert!(!managed_capture(&j));
            j.options.export_only = false;
            j.automatic = true;
            assert!(!managed_capture(&j));
            j.automatic = false;
            j.library_id = "edit-foo".into();
            assert!(!managed_capture(&j));
        }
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
            assert!(!job.remove_after_upload && !job.automatic);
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

    #[test]
    fn replay_budget_preserves_user_edits() {
        let options = Options {
            start: 17.,
            end: Some(98.),
            audio: Some(vec![1, 3]),
            volumes: [("3".into(), 45)].into_iter().collect(),
            local: true,
            preset: "original".into(),
            ..Default::default()
        };
        let capped = replay_edit_options(&options);
        assert!(capped.force && capped.local && capped.preset == "discord");
        assert_eq!(capped.audio, options.audio);
        assert_eq!(capped.volumes, options.volumes);
        assert_eq!((capped.start, capped.end), (options.start, options.end));
    }
}
