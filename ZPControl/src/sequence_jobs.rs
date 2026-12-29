use super::*;
use std::{collections::{BTreeMap, BTreeSet}, fs};
use crate::media::SequencePart;

#[derive(Clone, Serialize, Deserialize)]
pub struct SequenceJob {
    parts: Vec<SequenceJobPart>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SequenceJobPart {
    id: String,
    start: f64,
    end: f64,
    audio: Vec<u64>,
    volumes: BTreeMap<String, u8>,
    size: u64,
    mtime: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_identity: Option<String>,
    #[serde(default)]
    temporary: bool,
    #[serde(default)]
    scope: String,
    #[serde(skip)]
    lease: Option<Arc<Temp>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SequencePartInput {
    id: String,
    start: f64,
    end: f64,
    audio: Vec<u64>,
    volumes: BTreeMap<String, u8>,
}

fn temporary(part: &SequenceJobPart) -> bool {
    part.temporary || part.id.starts_with("edit-")
}

fn check_values(
    id: &str,
    start: f64,
    end: f64,
    audio: &[u64],
    volumes: &BTreeMap<String, u8>,
) -> Result<()> {
    ensure!(!id.is_empty(), "Invalid sequence source ID.");
    ensure!(
        start.is_finite() && end.is_finite()
            && start >= 0.0
            && end - start + 1e-9 >= 0.05,
        "Invalid sequence part range."
    );
    let mut selected = BTreeSet::new();
    for id in audio {
        ensure!(selected.insert(*id), "Repeated sequence audio track.");
    }
    for (key, level) in volumes {
        let id = key.parse::<u64>().ok().filter(|id| {
            !key.is_empty()
                && key.bytes().all(|byte| byte.is_ascii_digit())
                && id.to_string() == key.as_str()
        });
        ensure!(
            id.is_some_and(|id| selected.contains(&id)) && *level <= 100,
            "Invalid sequence audio volume."
        );
    }
    Ok(())
}

fn check_part(part: &SequenceJobPart) -> Result<()> {
    check_values(&part.id, part.start, part.end, &part.audio, &part.volumes)
}

fn check_metadata(file: &std::path::Path, size: u64, mtime: u64) -> Result<()> {
    let st = fs::symlink_metadata(file)?;
    ensure!(
        st.is_file() && st.len() == size && ms(st.modified()?) == mtime,
        "Sequence source changed. Reopen it in Library."
    );
    Ok(())
}

fn check_identity(file: &std::path::Path, size: u64, mtime: u64, expected: Option<&str>) -> Result<()> {
    check_metadata(file, size, mtime)?;
    if let Some(expected) = expected {
        let opened = pin_clip(file)?;
        ensure!(
            saved_identity(&opened, size, mtime)? == expected,
            "Sequence source changed. Reopen it in Library."
        );
    }
    Ok(())
}

impl SequenceJob {
    pub(crate) fn uses_local(&self, id: &str) -> bool {
        self.parts.iter().any(|part| !temporary(part) && part.id == id)
    }

    pub(super) fn prepare(app: &Core, v: &Value) -> Result<Self> {
        let values = v.get("sequence").and_then(Value::as_array).context("Invalid sequence.")?;
        ensure!((1..=32).contains(&values.len()), "Invalid sequence part count.");
        let mut parts = Vec::with_capacity(values.len());
        for value in values {
            let input = SequencePartInput::deserialize(value)
                .context("Invalid sequence part.")?;
            check_values(&input.id, input.start, input.end, &input.audio, &input.volumes)?;
            let (item, lease) = app.edit_source(&input.id)?;
            ensure!(item.kind.starts_with("video/"), "Choose a video for every sequence part.");
            let is_temporary = lease.is_some() || item.id.starts_with("edit-");
            let expected = if is_temporary { None } else { item.file_identity.as_deref() };
            check_identity(&item.file, item.size, item.created, expected)?;
            ensure!(!is_temporary || lease.is_some(), "Temporary sequence source is unavailable.");
            let scope = if is_temporary {
                let scope = app.data.lock().scope();
                ensure!(!scope.is_empty(), "Reconnect the original account.");
                scope
            } else {
                String::new()
            };
            parts.push(SequenceJobPart {
                id: item.id,
                start: input.start,
                end: input.end,
                audio: input.audio,
                volumes: input.volumes,
                size: item.size,
                mtime: item.created,
                file_identity: if is_temporary { None } else { item.file_identity },
                temporary: is_temporary,
                scope,
                lease,
            });
        }
        Ok(Self { parts })
    }

    pub(super) fn validate(&self, app: &Core) -> Result<Vec<SequencePart>> {
        ensure!((1..=32).contains(&self.parts.len()), "Invalid sequence part count.");
        let mut result = Vec::with_capacity(self.parts.len());
        for part in &self.parts {
            check_part(part)?;
            let file = if temporary(part) {
                let lease = part.lease.as_ref().context("Temporary sequence source is unavailable.")?;
                let scope = app.data.lock().scope();
                ensure!(
                    !part.scope.is_empty() && scope == part.scope,
                    "Reconnect the original account."
                );
                check_metadata(&lease.0, part.size, part.mtime)?;
                lease.0.clone()
            } else {
                let item = app.local(&part.id)?;
                ensure!(
                    item.kind.starts_with("video/")
                        && item.size == part.size
                        && item.created == part.mtime
                        && part.file_identity.as_ref().is_none_or(|saved| {
                            item.file_identity.as_ref() == Some(saved)
                        }),
                    "Sequence source changed. Reopen it in Library."
                );
                check_identity(&item.file, part.size, part.mtime, part.file_identity.as_deref())?;
                item.file
            };
            result.push(SequencePart {
                file,
                start: part.start,
                end: part.end,
                audio: part.audio.clone(),
                volumes: part.volumes.clone(),
            });
        }
        Ok(result)
    }

    pub(super) fn ready(&self) -> bool {
        (1..=32).contains(&self.parts.len())
            && self.parts.iter().all(|part| !temporary(part) || part.lease.is_some())
    }

    pub(super) fn release(&mut self) {
        for part in &mut self.parts {
            drop(part.lease.take());
        }
    }
}
