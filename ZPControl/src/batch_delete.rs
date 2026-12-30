//! A selection belongs to one view. A share link is never a second delete target.
use super::*;
use std::collections::HashSet;

pub(super) struct Batch {
    cloud: bool,
    scope: String,
    files: Vec<(String, Selected)>,
}

enum Selected {
    Local(Box<Item>, String),
    Remote(DeleteRemote),
}

impl State {
    fn check_local_delete(&self, item: &Item) -> Result<()> {
        // Probing can populate the duration while the review is open. Only
        // changes to the file, its displayed identity or its link matter here.
        let mut matches = self
            .library
            .iter()
            .filter(|f| f.id == item.id || f.file == item.file);
        let row = matches.next().context("File is no longer in this library.")?;
        ensure!(
            item.file.is_absolute()
                && is_media(&item.kind)
                && mime(&item.file) == item.kind
                && matches.next().is_none()
                && row.id == item.id
                && row.file == item.file
                && row.name == item.name
                && row.kind == item.kind
                && row.size == item.size
                && row.created == item.created
                && row.file_identity == item.file_identity
                && row.share == item.share,
            "This file changed. Select it again."
        );
        ensure!(
            !self
                .jobs
                .iter()
                .any(|job| !job.finished() && job.uses_local(item)),
            "Finish or cancel the transfer first."
        );
        Ok(())
    }

    fn check_remote_delete(&self, file: &DeleteRemote) -> Result<()> {
        ensure!(self.scope() == file.scope, "Zipline account changed.");
        ensure!(
            !self.jobs.iter().any(|job| {
                !job.finished()
                    && job.scope == file.scope
                    && job.remote.as_ref().is_some_and(|r| r.id == file.id)
            }),
            "Finish or cancel the transfer first."
        );
        Ok(())
    }
}

impl Core {
    pub(super) fn prepare_delete_batch(&self, v: &Value) -> Result<Value> {
        let _config = self.config_lock.lock();
        self.pending_delete.lock().take();
        ensure!(
            !self.closing.load(Ordering::Acquire) && self.deleting.lock().is_none(),
            "Wait for the current deletion to finish."
        );
        let cloud = v["cloud"].as_bool().context("Select a location.")?;
        let ids = v["ids"].as_array().context("Select files.")?;
        ensure!(
            !ids.is_empty() && v.get("copies").is_none(),
            "Select files from one location."
        );
        let scope = self.data.lock().scope();
        let mut files = Vec::with_capacity(ids.len());
        let mut rows = Vec::with_capacity(ids.len());
        let mut seen = HashSet::new();
        for id in ids {
            let id = id
                .as_str()
                .filter(|id| !id.is_empty())
                .context("Missing file ID.")?;
            ensure!(seen.insert(id), "Choose each file only once.");
            if cloud {
                let row = self.remote(id)?;
                let file = self.delete_remote(
                    &self.connection()?,
                    &row,
                    id,
                    text(&row, "type")?.starts_with("video/"),
                )?;
                self.data.lock().check_remote_delete(&file)?;
                rows.push(
                    json!({"id":id, "name":file.name, "type":file.kind, "size":file.size,
                    "created":file.created, "stored":file.stored, "server":file.server}),
                );
                files.push((id.to_owned(), Selected::Remote(file)));
            } else {
                let item = self.local(id)?;
                self.data.lock().check_local_delete(&item)?;
                let identity = fs::File::open(&item.file)
                    .map_err(anyhow::Error::from)
                    .and_then(|file| item.verify_media(&file))
                    .with_context(|| {
                        format!("Could not verify {}. Check the file and try again.", item.name)
                    })?;
                rows.push(
                    json!({"id":id, "name":item.name, "type":item.kind, "size":item.size,
                    "created":item.created, "path":item.file, "location":item.file.parent()}),
                );
                files.push((id.to_owned(), Selected::Local(Box::new(item), identity)));
            }
        }
        let token = uid();
        *self.pending_delete.lock() = Some(PendingDelete {
            token: token.clone(),
            expires: Instant::now() + Duration::from_secs(120),
            action: ReviewedDelete::Batch(Batch { cloud, scope, files }),
        });
        Ok(json!({"token":token, "cloud":cloud, "files":rows}))
    }

    fn delete_local_selection(&self, item: &Item, identity: &str, cancel: &Cancel) -> Result<()> {
        let file =
            crate::api::pin_clip(&item.file).context("Close any app using this file and try again.")?;
        ensure!(
            item.verify_media(&file)
                .context("The file changed after review.")?
                == identity,
            "The file changed after review."
        );
        {
            let _guard = self.saving.lock();
            let mut state = self.data.lock();
            state.check_local_delete(item)?;
            ensure!(
                !self.closing.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire),
                "Stopped."
            );
            // Delete by the same verified handle, never by a path supplied by the UI.
            crate::api::remove_verified_clip(file)?;
            ensure!(!item.file.try_exists()?, "File still present.");
            state.forget_local(item);
        }
        self.discard_local_preview(&item.id);
        Ok(())
    }

    fn delete_remote_selection(
        &self,
        id: &str,
        file: &DeleteRemote,
        owner: &str,
        cancel: &Cancel,
    ) -> Result<()> {
        let api = self.connection()?;
        let video = file.kind.starts_with("video/");
        let cached = self.remote(id)?;
        ensure!(
            self.delete_remote(&api, &cached, id, video)? == *file,
            "The file changed after review."
        );
        let row = api.file_for_delete(&file.id, owner)?;
        ensure!(
            self.delete_remote(&api, &row, id, video)? == *file,
            "The file changed on Zipline."
        );
        self.data.lock().check_remote_delete(file)?;
        ensure!(
            !self.closing.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire),
            "Stopped."
        );
        if video {
            api.delete_video(&file.id)?;
        } else {
            api.change(&file.id, "delete", &Value::Null)?;
        }
        self.cloud.lock().remove(id);
        self.data.lock().forget_remote(&file.scope, &file.id);
        Ok(())
    }

    pub(super) fn delete_batch(&self, v: &Value) -> Result<Value> {
        let token = text(v, "token")?;
        let cancel = Cancel::default();
        let batch = {
            let _config = self.config_lock.lock();
            let mut active = self.deleting.lock();
            let ReviewedDelete::Batch(batch) = self.take_confirmation(v)? else {
                bail!("Review the selection again.");
            };
            let ids = v["ids"].as_array().context("Select files.")?;
            ensure!(
                v["cloud"] == batch.cloud
                    && v.get("copies").is_none()
                    && ids
                        .iter()
                        .map(Value::as_str)
                        .eq(batch.files.iter().map(|(id, _)| Some(id.as_str())))
                    && self.data.lock().scope() == batch.scope,
                "Selection changed. Review deletion again."
            );
            ensure!(active.is_none(), "A deletion is already in progress.");
            *active = Some((token.to_owned(), cancel.clone()));
            batch
        };
        let result = self.run_delete_batch(token, &batch, &cancel);
        self.deleting.lock().take();
        result
    }

    fn run_delete_batch(&self, token: &str, batch: &Batch, cancel: &Cancel) -> Result<Value> {
        let owner = if batch.cloud {
            let api = self.connection()?;
            let user = api.identity()?;
            ensure!(
                format!("{}|{}", api.server, user.id) == batch.scope,
                "Zipline account changed."
            );
            user.id
        } else {
            String::new()
        };
        self.save()?;

        // Take the account lock for one file at a time. Never hold the library
        // lock while waiting for Zipline. A failed file must not erase a success.
        let mut removed = Vec::new();
        let mut failed = Vec::new();
        let mut unsaved = false;
        let total = batch.files.len();
        for (index, (id, selected)) in batch.files.iter().enumerate() {
            let result = {
                let _config = self.config_lock.lock();
                if cancel.load(Ordering::Acquire)
                    || self.closing.load(Ordering::Acquire)
                    || self.data.lock().scope() != batch.scope
                {
                    break;
                }
                match selected {
                    Selected::Local(item, identity) => self.delete_local_selection(item, identity, cancel),
                    Selected::Remote(file) => self.delete_remote_selection(id, file, &owner, cancel),
                }
            };
            match result {
                Ok(()) => {
                    removed.push(id);
                    // A long remote batch may outlive the window. Persist the
                    // broken link before starting another network round trip.
                    unsaved = !batch.cloud || self.save().is_err();
                    if batch.cloud && unsaved {
                        break;
                    }
                }
                Err(_) if cancel.load(Ordering::Acquire) || self.closing.load(Ordering::Acquire) => break,
                Err(e) => failed.push(json!({"id":id,"error":e.to_string()})),
            }
            if batch.cloud || (index + 1) % (total / 100).max(1) == 0 {
                (self.event)(
                    "deleteProgress",
                    json!({"token":token, "done":index+1, "total":total}),
                );
            }
        }
        let stopped = removed.len() + failed.len() < total;
        let unsaved = unsaved && self.save().is_err();
        if !removed.is_empty() {
            self.library_event();
            self.job_event();
        }
        Ok(json!({"removed":removed, "failed":failed, "stopped":stopped, "unsaved":unsaved}))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;

    fn add(core: &Core, name: &str) -> Result<Value> {
        let path = core.clips.join(name);
        fs::write(&path, name)?;
        Ok(core.ingest(vec![path], false, "")?[0]["id"].clone())
    }

    fn approve(core: &Arc<Core>, ids: Value) -> Result<Value> {
        let review = core.handle("prepareDeleteBatch", json!({"ids":ids, "cloud":false}))?;
        Ok(json!({"ids":ids, "cloud":false, "token":review["token"], "confirmed":true}))
    }

    #[test]
    fn exact_selection_is_required_and_only_usable_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = app(dir.path())?;
        let a = add(&core, "first.mp4")?;
        let b = add(&core, "second.png")?;
        let doc = add(&core, "notes.txt")?;
        let ids = json!([a, b]);
        let before = fs::read(core.home.join("library.json"))?;
        for invalid in [json!([]), json!([a, a]), json!([a, doc]), json!([a, "r-remote"])] {
            assert!(approve(&core, invalid).is_err());
        }
        let review = core.handle("prepareDeleteBatch", json!({"ids":ids, "cloud":false}))?;
        assert_eq!(review["files"][0]["path"], json!(core.clips.join("first.mp4")));
        assert_eq!(review["files"][1]["name"], "second.png");
        core.handle("cancelDelete", json!({"token":review["token"]}))?;
        assert!(core
            .handle(
                "deleteBatch",
                json!({
                    "ids":ids, "cloud":false, "confirmed":true, "token":review["token"]
                })
            )
            .is_err());
        for (field, invalid) in [
            ("ids", json!([b, a])),
            ("ids", json!([a])),
            ("ids", json!([a, b, doc])),
            ("confirmed", json!(false)),
            ("copies", json!("both")),
            ("cloud", json!(true)),
        ] {
            let commit = approve(&core, ids.clone())?;
            let mut altered = commit.clone();
            altered[field] = invalid;
            assert!(core.handle("deleteBatch", altered).is_err());
            assert!(core.handle("deleteBatch", commit).is_err());
        }
        let commit = approve(&core, ids.clone())?;
        core.pending_delete.lock().as_mut().unwrap().expires = Instant::now();
        assert!(core.handle("deleteBatch", commit).is_err());
        let commit = approve(&core, ids.clone())?;
        assert!(core
            .handle(
                "deleteVideo",
                json!({
                    "token":commit["token"],"id":a,"confirmed":true,"cloud":false
                })
            )
            .is_err());
        let single = core.handle("prepareDelete", json!({"id":a,"cloud":false,"video":true}))?;
        assert!(core
            .handle(
                "deleteBatch",
                json!({
                    "token":single["token"],"ids":ids,"confirmed":true,"cloud":false
                })
            )
            .is_err());
        assert_eq!(before, fs::read(core.home.join("library.json"))?);
        for name in ["first.mp4", "second.png", "notes.txt"] {
            assert_eq!(fs::read_to_string(core.clips.join(name))?, name);
        }
        Ok(())
    }

    #[test]
    fn rejects_pending_remote_rows_and_changed_accounts_before_delete() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = app(dir.path())?;
        let server = "https://example.test";
        *core.api.lock() = Some(Api::new(server, "", "fixture", 8)?);
        {
            let mut state = core.data.lock();
            state.settings["server"] = json!(server);
            state.user = Some(Account {
                id: "owner".into(),
                name: "Player".into(),
            });
        }
        for (id, kind) in [("vid", "video/mp4"), ("pic", "image/png")] {
            let key = format!("r-{id}");
            core.cloud.lock().insert(key.clone(), json!({
                "id":key,"remoteId":id,"cloud":true,"name":id,"stored":id,"type":kind,"pending":id=="pic"
            }));
        }
        let mut req = json!({"cloud":true,"ids":["r-vid","r-pic"]});
        assert!(core.handle("prepareDeleteBatch", req.clone()).is_err());
        core.cloud.lock().get_mut("r-pic").unwrap()["pending"] = json!(false);
        let review = core.handle("prepareDeleteBatch", req.clone())?;
        assert_eq!(review["files"][1]["server"], server);
        core.data.lock().user.as_mut().unwrap().id = "someone-else".into();
        req["token"] = review["token"].clone();
        req["confirmed"] = json!(true);
        assert!(core.handle("deleteBatch", req).is_err());
        assert_eq!(core.cloud.lock().len(), 2);
        Ok(())
    }

    #[test]
    fn active_jobs_and_hard_links_block_review() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = app(dir.path())?;
        let id = add(&core, "external.png")?;
        let file = core.clips.join("external.png");
        core.data.lock().jobs.push(Job {
            file: file.clone(),
            stage: "Uploading".into(),
            ..Default::default()
        });
        assert!(approve(&core, json!([id])).is_err());
        core.data.lock().jobs.clear();
        fs::hard_link(&file, core.clips.join("another.png"))?;
        assert!(approve(&core, json!([id])).is_err());
        assert_eq!(fs::read_to_string(file)?, "external.png");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn deletes_mixed_files_keeps_shares_and_skips_changed_or_busy_items() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = app(dir.path())?;
        let video = add(&core, "clip.mp4")?;
        let photo = add(&core, "photo.png")?;
        let replaced = add(&core, "replace.png")?;
        let busy = add(&core, "busy.mp4")?;
        let audio = add(&core, "voice.wav")?;
        add(&core, "keep.mp4")?;
        let remote = Remote {
            id: "shared".into(),
            name: "clip.mp4".into(),
            kind: "video/mp4".into(),
            size: 8,
            raw: String::new(),
            url: "https://example.test/shared".into(),
            pending: false,
            processing: false,
            video_receipt: None,
        };
        let scope = "https://example.test|owner".to_string();
        {
            let mut state = core.data.lock();
            state.library.iter_mut().find(|f| f.id == video).unwrap().share =
                Some((scope.clone(), remote.clone()));
            state.jobs.push(Job {
                library_id: video.as_str().unwrap().into(),
                stage: "Done".into(),
                scope: scope.clone(),
                shared: true,
                remote: Some(remote),
                ..Default::default()
            });
        }
        core.cloud
            .lock()
            .insert("r-shared".into(), json!({"remoteId":"shared"}));
        let commit = approve(&core, json!([photo, replaced, busy, video, audio]))?;
        let path = core.clips.join("replace.png");
        let spare = core.clips.join("original.png");
        fs::rename(&path, &spare)?;
        fs::write(&path, "changed.png")?;
        fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(spare.metadata()?.modified()?)?;
        {
            let mut state = core.data.lock();
            state.library.iter_mut().find(|f| f.id == video).unwrap().duration = Some(6.0);
            state.jobs.push(Job {
                file: core.clips.join("busy.mp4"),
                stage: "Uploading".into(),
                ..Default::default()
            });
        }
        let result = core.handle("deleteBatch", commit.clone())?;
        assert_eq!(result["removed"], json!([photo, video, audio]), "{result}");
        assert_eq!(result["failed"][0]["id"], replaced);
        assert_eq!(result["failed"][1]["id"], busy);
        assert_eq!(result["unsaved"], false);
        assert_eq!(result["stopped"], false);
        assert!(core.handle("deleteBatch", commit).is_err());
        for name in ["clip.mp4", "photo.png", "voice.wav"] {
            assert!(!core.clips.join(name).try_exists()?);
        }
        for name in ["keep.mp4", "busy.mp4"] {
            assert_eq!(fs::read_to_string(core.clips.join(name))?, name);
        }
        assert_eq!(fs::read_to_string(path)?, "changed.png");
        assert_eq!(fs::read_to_string(spare)?, "replace.png");
        assert!(core.remote("r-shared").is_ok());
        let restored = app(dir.path())?;
        let state = restored.data.lock();
        assert_eq!(state.library.len(), 3);
        let job = state
            .jobs
            .iter()
            .find(|j| j.library_id == video)
            .unwrap()
            .view(&scope);
        assert_eq!(job["localRemoved"], true);
        assert_eq!(job["remote"]["id"], "shared");
        assert_eq!(job["deleted"], false);
        Ok(())
    }
}
