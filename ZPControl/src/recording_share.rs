use super::*;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

struct RecordingGrant {
    item: usize,
    digest: [u8; 32],
    output: Option<PathBuf>,
}

impl Core {
    fn check_shared_recording_path(&self, file: &Path) -> Result<()> {
        let name = file
            .file_name()
            .and_then(|value| value.to_str())
            .context("Missing recording name.")?;
        ensure!(
            file.is_absolute()
                && file.as_os_str() == self.clips.join(name).as_os_str()
                && file
                    .extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("mp4")),
            "Recording must be a direct MP4 child of the Recordings folder."
        );
        for path in file.ancestors() {
            let metadata = path.symlink_metadata()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    metadata.file_attributes() & 0x400 == 0,
                    "Recording path contains a reparse point."
                );
            }
            ensure!(
                if path == file {
                    metadata.is_file()
                } else {
                    metadata.is_dir()
                },
                "Unsafe recording path."
            );
        }
        Ok(())
    }

    fn shared_recording_grant(
        &self,
        state: &State,
        j: &Job,
        remote: &Remote,
        api: &Api,
        account_id: Option<&str>,
    ) -> Result<RecordingGrant> {
        ensure!(
            state.settings["removeAfterUpload"] == true
                && !j.deleted
                && !j.local_removed
                && j.clip_kind == "recording"
                && !j.automatic
                && j.remove_after_upload
                && !j.options.export_only
                && j.export_scope.is_none()
                && j.highlight.is_none()
                && !j.is_edit()
                && j.edit_lease.is_none(),
            "Recording cleanup was not granted."
        );
        let current = state
            .jobs
            .iter()
            .find(|job| job.id == j.id)
            .context("Recording upload is no longer available.")?;
        ensure!(
            current.shared
                && !current.deleted
                && !current.local_removed
                && current.clip_kind == "recording"
                && !current.automatic
                && current.remove_after_upload
                && !current.options.export_only
                && current.export_scope.is_none()
                && current.highlight.is_none()
                && !current.is_edit()
                && current.edit_lease.is_none()
                && current.video
                && j.video
                && current.scope == j.scope
                && current.file == j.file
                && current.size == j.size
                && current.mtime == j.mtime
                && current.library_id == j.library_id
                && !current.library_id.is_empty()
                && current.saved_id == j.saved_id
                && !current.saved_id.is_empty()
                && current.name == j.name
                && current.options == j.options
                && current.export_scope == j.export_scope
                && current.remote.as_ref() == Some(remote)
                && !remote.id.is_empty()
                && !remote.pending
                && remote.kind == "video/mp4"
                && remote.size > 0,
            "Recording upload or cleanup grant changed. Local copy kept."
        );
        let digest = current
            .recording_digest
            .context("Recording upload proof is missing. Local copy kept.")?;
        ensure!(
            !j.scope.is_empty()
                && state.scope() == j.scope
                && state.settings["server"] == api.server,
            "Reconnect the original Zipline account."
        );
        if let Some(id) = account_id {
            ensure!(
                state
                    .user
                    .as_ref()
                    .is_some_and(|account| account.id == id),
                "Reconnect the original Zipline account."
            );
        }

        let mut matches = state
            .library
            .iter()
            .enumerate()
            .filter(|(_, item)| item.id == j.library_id || item.file == j.file);
        let (index, item) = matches
            .next()
            .context("Recording is missing from Library. Local copy kept.")?;
        ensure!(
            matches.next().is_none() && item.id == j.library_id && item.file == j.file,
            "Recording Library entry is ambiguous. Local copy kept."
        );
        ensure!(
            item.recording
                && item.kind == "video/mp4"
                && item.size == j.size
                && item.created == j.mtime
                && item.name == j.name
                && !item.favorite
                && item.file_identity.as_deref() == Some(j.saved_id.as_str()),
            "Recording metadata or identity changed. Local copy kept."
        );
        ensure!(
            item.share
                .as_ref()
                .is_some_and(|(scope, shared)| scope == &j.scope && shared == remote)
                && state
                    .library
                    .iter()
                    .filter(|item| {
                        item.share
                            .as_ref()
                            .is_some_and(|(_, shared)| shared.id == remote.id)
                    })
                    .count()
                    == 1,
            "Recording does not have the single confirmed share. Local copy kept."
        );
        self.check_shared_recording_path(&item.file)?;

        let output = current.output.clone();
        ensure!(
            !state.jobs.iter().any(|other| {
                other.id != j.id
                    && !other.finished()
                    && (other.file == j.file
                        || other.output.as_deref() == Some(j.file.as_path())
                        || other.library_id == j.library_id
                        || output.as_deref().is_some_and(|path| {
                            other.file.as_path() == path
                                || other.output.as_deref() == Some(path)
                        }))
            }),
            "Finish or cancel other transfers for this recording first."
        );
        let preview = self.preview.lock();
        ensure!(preview.is_none(), "Close the preview before removing the recording.");
        let samples = self.samples.lock();
        let prepared = self.prepared.lock();
        ensure!(
            !samples.values().chain(prepared.values()).any(|sample| {
                sample.item == j.library_id
                    || sample.file.0.as_path() == j.file.as_path()
                    || output
                        .as_deref()
                        .is_some_and(|path| sample.file.0.as_path() == path)
            }),
            "Close previews of this recording before removing it."
        );
        Ok(RecordingGrant {
            item: index,
            digest,
            output,
        })
    }

    fn shared_recording_snapshot(
        &self,
        j: &Job,
        remote: &Remote,
        api: &Api,
        account_id: Option<&str>,
    ) -> Result<RecordingGrant> {
        let state = self.data.lock();
        self.shared_recording_grant(&state, j, remote, api, account_id)
    }

    pub(super) fn finish_shared_recording(
        &self,
        j: &Job,
        cancel: &Cancel,
        api: &Api,
        remote: &Remote,
    ) -> Result<()> {
        if j.clip_kind != "recording"
            || j.automatic
            || !j.remove_after_upload
            || j.options.export_only
            || j.highlight.is_some()
            || j.is_edit()
            || j.edit_lease.is_some()
            || j.deleted
            || j.local_removed
        {
            return Ok(());
        }

        let (grant, pin, account_id) = (|| -> Result<(RecordingGrant, File, String)> {
            cancelled(cancel)?;
            let first = self.shared_recording_snapshot(j, remote, api, None)?;
            let pin = crate::api::pin_clip(&j.file)
                .context("Could not lock the recording. Close other players and retry.")?;
            ensure!(
                saved_identity(&pin, j.size, j.mtime)? == j.saved_id,
                "The recording changed. Local copy kept."
            );
            let account = api
                .identity()
                .context("Could not confirm the original account.")?;
            ensure!(
                !account.id.is_empty()
                    && format!("{}|{}", api.server, account.id) == j.scope,
                "Reconnect the original Zipline account."
            );
            cancelled(cancel)?;
            let current =
                self.shared_recording_snapshot(j, remote, api, Some(account.id.as_str()))?;
            ensure!(
                current.digest == first.digest && current.output == first.output,
                "Recording changed while confirming the account. Local copy kept."
            );
            ensure!(
                saved_identity(&pin, j.size, j.mtime)? == j.saved_id,
                "The recording changed. Local copy kept."
            );
            self.stage(&j.id, "Verifying", 100);
            cancelled(cancel)?;
            Ok((current, pin, account.id))
        })()
        .context("Upload finished. Local copy kept. Retry to verify without uploading again.")?;

        api.verify_recording_upload(remote, &grant.digest, cancel)
            .context("Could not verify the upload. Local copy kept. Retry to verify without uploading again.")?;
        let account = api
            .identity()
            .context("Could not reconfirm the original account. Local copy kept. Retry to verify without uploading again.")?;
        ensure!(
            account.id == account_id
                && format!("{}|{}", api.server, account.id) == j.scope,
            "Reconnect the original Zipline account. Local copy kept. Retry to verify without uploading again."
        );
        cancelled(cancel)?;

        let cache_id = (|| -> Result<String> {
            // Account, settings and queue changes are excluded from the final commit.
            let _config = self.config_lock.lock();
            let _guard = self.saving.lock();
            let mut state = self.data.lock();
            let current =
                self.shared_recording_grant(&state, j, remote, api, Some(account_id.as_str()))?;
            ensure!(
                current.digest == grant.digest && current.output == grant.output,
                "Recording changed during verification. Local copy kept."
            );
            let job = state
                .jobs
                .iter()
                .find(|job| job.id == j.id)
                .context("Recording upload is no longer available.")?;
            ensure!(
                saved_identity(&pin, job.size, job.mtime)? == job.saved_id,
                "The recording changed. Local copy kept."
            );
            cancelled(cancel)?;
            ensure!(
                !self.closing.load(Ordering::Acquire),
                "ZP control is closing."
            );
            // Fail before deletion if the library cannot be persisted.
            self.write_library(&serde_json::to_vec(&*state)?)?;
            crate::api::remove_verified_clip(pin)?;
            ensure!(!j.file.try_exists()?, "Local copy is still present.");
            let cache_id = state.library.remove(current.item).id;
            for job in &mut state.jobs {
                if job.id == j.id {
                    job.local_removed = true;
                } else if job.highlight.is_some() && job.output.as_ref() == Some(&j.file) {
                    job.output = None;
                }
            }
            // complete() persists the final state immediately after follow() returns.
            Ok(cache_id)
        })()
        .context(
            "Already uploaded. Local cleanup incomplete. Retry to verify without uploading again.",
        )?;
        if cache_id.len() == 32 && cache_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            let _ = std::fs::remove_file(self.cache.join(format!("{cache_id}.jpg")));
        }
        self.library_event();
        self.job_event();
        Ok(())
    }
}
