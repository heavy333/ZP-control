//! Reconcile files removed outside ZP control. Only the local index and its
//! cached previews change here. Never request a Zipline deletion or unlink media.
use super::*;
use std::io::ErrorKind;

impl Job {
    pub(super) fn uses_local(&self, item: &Item) -> bool {
        self.library_id == item.id
            || self.file == item.file
            || self.output.as_ref() == Some(&item.file)
            || self.sequence.as_ref().is_some_and(|s| s.uses_local(&item.id))
    }
}

impl State {
    pub(super) fn forget_local(&mut self, item: &Item) {
        self.library.retain(|f| f.id != item.id);
        for job in &mut self.jobs {
            if job.output.as_ref() == Some(&item.file) {
                job.output = None;
            }
            if job.library_id == item.id
                || (job.file == item.file && job.mtime == item.created && job.size == item.size)
            {
                job.local_removed = true;
            }
        }
    }
}

fn missing(path: &Path) -> bool {
    // NotFound can also mean a disconnected drive, an unavailable share or a
    // moved directory. Check the parent, then check the leaf again. Do not
    // follow broken symlinks or mistake an access error for a deletion.
    let absent = || path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound);
    path.is_absolute()
        && absent()
        && path.parent().is_some_and(|dir| fs::read_dir(dir).is_ok())
        && absent()
}

impl Core {
    pub(super) fn local_candidates(
        &self,
        include: impl Fn(&Item) -> bool,
    ) -> Vec<(String, PathBuf)> {
        self.data
            .lock()
            .library
            .iter()
            .filter(|item| include(item))
            .map(|item| (item.id.clone(), item.file.clone()))
            .collect()
    }

    pub(super) fn reconcile_local(&self, candidates: Vec<(String, PathBuf)>) -> Result<bool> {
        // Filesystem calls can be slow on removable or network drives. Keep
        // them outside the locks used by capture, the UI and transfers.
        let absent: HashMap<_, _> = candidates
            .into_iter()
            .filter(|(_, file)| missing(file))
            .collect();
        if absent.is_empty() {
            return Ok(false);
        }
        let removed = {
            let _guard = self.saving.lock();
            let mut state = self.data.lock();
            let removed: Vec<_> = state
                .library
                .iter()
                .filter(|item| {
                    absent.get(&item.id) == Some(&item.file)
                        && !state.jobs.iter().any(|job| !job.finished() && job.uses_local(item))
                })
                .cloned()
                .collect();
            if removed.is_empty() || self.closing.load(Ordering::Acquire) {
                return Ok(false);
            }
            // Persist first so an I/O failure leaves the live library intact.
            let mut next = state.clone();
            for item in &removed {
                next.forget_local(item);
            }
            self.write_library(&serde_json::to_vec(&next)?)?;
            *state = next;
            removed
        };
        for item in &removed {
            self.discard_local_preview(&item.id);
        }
        self.library_event();
        self.job_event();
        Ok(true)
    }

    pub(super) fn discard_local_preview(&self, id: &str) {
        if let Some(active) = self.playback.lock().take_if(|p| p.item == id) {
            active.cancel.store(true, Ordering::Relaxed);
        }
        if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            let _ = fs::remove_file(self.cache.join(format!("{id}.jpg")));
        }
    }
}
