//! A versioned local sidecar. Never infer a new revision from the filesystem
//! while saving: only an explicit successful F5 can rebind an in-memory edit.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::i18n::Key;
use crate::{Decision, Edits, FileRevision, PreviousEdits, ReviewState, SourceIdentity};

const VERSION: u32 = 2;
const FORMAT: &str = "photo-review";
// A mistaken --state can name an arbitrary file, even a huge sparse image.
// Refuse oversized files in both directions so a save is always readable.
const MAX_STATE_BYTES: u64 = 64 * 1024 * 1024;
const DELAY: Duration = Duration::from_millis(400);

/// Canonicalize before creating anything. Do not simplify '..' across a
/// missing component or follow a dangling link. Never replace a leaf symlink.
pub(crate) fn state_path(run: &Path, custom: Option<&Path>) -> Result<PathBuf> {
    let root = run.canonicalize().context("Cannot resolve run directory")?;
    let absolute = if let Some(path) = custom {
        ensure!(path.file_name().is_some(), "--state requires a file path");
        std::env::current_dir()?.join(path)
    } else {
        let mut name = root
            .file_name()
            .context("Run has no sibling directory for review state")?
            .to_owned();
        name.push(".review.json");
        root.with_file_name(name)
    };
    let mut parent = absolute.parent().context("Invalid --state parent")?;
    let mut missing = Vec::new();
    loop {
        match parent.symlink_metadata() {
            Ok(_) => break,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                missing.push(parent.file_name().context("Invalid --state directory")?);
                parent = parent.parent().context("Missing --state parent")?;
            }
            Err(e) => return Err(e).context("Cannot inspect --state parent"),
        }
    }
    let mut path = parent
        .canonicalize()
        .context("Cannot resolve --state parent")?;
    for name in missing.into_iter().rev() {
        path.push(name);
    }
    path.push(absolute.file_name().context("Invalid --state file")?);
    ensure!(
        !path.starts_with(&root),
        "--state must be outside the run directory: {}",
        path.display()
    );
    ensure!(
        !path.is_symlink(),
        "--state must be outside the run directory and cannot be a symlink: {}",
        path.display()
    );
    Ok(path)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document<T> {
    #[serde(default)]
    format: String,
    version: u32,
    items: Vec<T>,
}

#[derive(Serialize, Deserialize)]
struct Record<T = Edits, P = Vec<PreviousEdits>> {
    id: String,
    revision: Option<FileRevision>,
    source: Option<SourceIdentity>,
    #[serde(default)]
    pending: P,
    decision: Option<Decision>,
    #[serde(flatten)]
    edits: T,
}

fn encode(state: &ReviewState) -> Result<Vec<u8>> {
    let items = state
        .items
        .iter()
        .zip(&state.sessions)
        .map(|(item, session)| Record {
            id: item.item.id.clone(),
            revision: session.revision.clone(),
            source: Some(item.source.clone()),
            pending: &session.pending,
            decision: session.decision,
            edits: &session.edits,
        })
        .collect();
    Ok(serde_json::to_vec(&Document {
        format: FORMAT.into(),
        version: VERSION,
        items,
    })?)
}

// Parse records independently. A duplicate is ambiguous even if one copy is
// malformed. Recover unrelated valid entries, but never rewrite a bad file.
fn restore(state: &mut ReviewState, bytes: &[u8]) -> Result<(), Key> {
    let doc: Document<Value> = serde_json::from_slice(bytes).map_err(|_| Key::StateInvalid)?;
    match (doc.version, doc.format.as_str()) {
        (1 | VERSION, FORMAT) => {}
        (1, _) => return Err(Key::StateInvalid),
        _ => return Err(Key::StateVersionError),
    }
    let mut seen = HashSet::new();
    let mut valid = HashMap::new();
    let mut invalid = false;
    for value in doc.items {
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            invalid = true;
            continue;
        };
        if !seen.insert(id.to_owned()) {
            valid.remove(id);
            invalid = true;
            continue;
        }
        // Flatten accepts unknown keys. Check the complete schema, including
        // nullable fields, and never let a v1 record assert a source.
        let fields = [
            "id",
            "revision",
            "decision",
            "adjustments",
            "liquify",
            "heal",
            "dodge_burn",
            "source",
            "pending",
        ];
        let required = if doc.version == 1 {
            &fields[..7]
        } else {
            &fields[..]
        };
        if value
            .as_object()
            .is_none_or(|map| map.len() != required.len())
            || required.iter().any(|&field| value.get(field).is_none())
            || (doc.version == VERSION && value["source"].is_null())
        {
            invalid = true;
            continue;
        }
        match serde_json::from_value::<Record>(value) {
            Ok(record)
                if record.edits.valid() && record.pending.iter().all(|p| p.edits.valid()) =>
            {
                valid.insert(record.id.clone(), record);
            }
            _ => invalid = true,
        }
    }
    for (item, session) in state.items.iter().zip(&mut state.sessions) {
        if let Some(record) = valid.remove(&item.item.id) {
            session.pending = record.pending;
            session.inherit(
                item,
                PreviousEdits {
                    source: record.source,
                    decision: record.decision,
                    edits: record.edits,
                },
                session.revision.is_some() && session.revision == record.revision,
            );
        }
    }
    if invalid {
        Err(Key::StateInvalid)
    } else {
        Ok(())
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(meta) => {
            ensure!(meta.is_file(), "Expected a regular file");
            check_size(meta.len())?;
            let mut bytes = Vec::new();
            fs::File::open(path)?
                .take(MAX_STATE_BYTES + 1)
                .read_to_end(&mut bytes)?;
            check_size(bytes.len() as u64)?;
            Ok(Some(bytes))
        }
    }
}

fn check_size(size: u64) -> Result<()> {
    ensure!(size <= MAX_STATE_BYTES, "Review state exceeds 64 MiB");
    Ok(())
}

pub(crate) struct StateFile {
    pub path: PathBuf,
    original: Option<Vec<u8>>,
    deadline: Option<Instant>,
    pub error: Option<(Key, String)>,
}

impl StateFile {
    pub fn open(state: &mut ReviewState, path: Result<PathBuf>) -> Self {
        let mut file = Self {
            path: PathBuf::new(),
            original: None,
            deadline: None,
            error: None,
        };
        let loaded = path.and_then(|path| {
            file.path = path;
            read(&file.path)
        });
        match loaded {
            Ok(Some(bytes)) => match restore(state, &bytes) {
                Ok(()) => file.original = Some(bytes),
                Err(key) => file.error = Some((key, String::new())),
            },
            Ok(None) => {}
            Err(e) => file.error = Some((Key::StateReadError, format!("{e:#}"))),
        }
        file
    }

    fn blocked(&self) -> bool {
        self.error
            .as_ref()
            .is_some_and(|(key, _)| *key != Key::StateWriteError)
    }

    pub fn status(&self) -> Option<Key> {
        if self.deadline.is_some() {
            Some(Key::StatePending)
        } else {
            self.original.as_ref().map(|_| Key::StateSaved)
        }
    }

    /// Schedule one repaint for the trailing edge. A failed write is retried
    /// on the next edit or close, never in a per-frame retry loop.
    pub fn tick(&mut self, state: &mut ReviewState, now: Instant) -> Option<Duration> {
        if self.blocked() {
            return None;
        }
        if std::mem::take(&mut state.modified) {
            self.deadline = Some(now + DELAY);
        }
        let due = self.deadline?;
        if now >= due {
            self.flush(state);
            Some(Duration::ZERO)
        } else {
            Some(due - now)
        }
    }

    pub fn flush(&mut self, state: &mut ReviewState) {
        if self.blocked() || !(state.modified || self.deadline.is_some() || self.error.is_some()) {
            return;
        }
        self.deadline = None;
        state.modified = false;
        self.error = self.save(state).err().map(|e| {
            if e.is::<Changed>() {
                (Key::StateChanged, String::new())
            } else {
                (Key::StateWriteError, format!("{e:#}"))
            }
        });
    }

    fn save(&mut self, state: &ReviewState) -> Result<()> {
        let bytes = encode(state)?;
        check_size(bytes.len() as u64)?;
        let check_path = || -> Result<()> {
            ensure!(
                state_path(state.run_dir(), Some(&self.path))? == self.path,
                Changed
            );
            Ok(())
        };
        check_path()?;
        let parent = self.path.parent().context("Invalid state directory")?;
        if !parent.try_exists()? {
            fs::create_dir_all(parent)?;
            check_path()?;
        }
        let mut staged = tempfile::Builder::new()
            .prefix(".photo-review-state-")
            .suffix(".part")
            .tempfile_in(parent)?;
        staged.write_all(&bytes)?;
        staged.as_file().sync_all()?;
        check_path()?;
        if read(&self.path)? != self.original {
            bail!(Changed);
        }
        if self.original.is_some() {
            staged.persist(&self.path)?;
        } else {
            staged.persist_noclobber(&self.path)?;
        }
        self.original = Some(bytes);
        Ok(())
    }
}

#[derive(Debug)]
struct Changed;
impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Review state changed externally")
    }
}
impl std::error::Error for Changed {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ManualAdjustments,
        brush::Segment,
        dodge_burn, heal,
        jobs::{Output, Task},
        liquify, load_manifest,
    };
    use eframe::egui::pos2;
    use serde_json::json;

    fn load(run: &Path) -> ReviewState {
        ReviewState::new(run.into(), load_manifest(run).unwrap())
    }

    fn example() -> (tempfile::TempDir, ReviewState, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("flow_3");
        fs::create_dir(&run).unwrap();
        fs::write(run.join("a.jpg"), b"a").unwrap();
        fs::write(run.join("b.jpg"), b"b").unwrap();
        fs::write(
            run.join("manifest.json"),
            json!({"version":1,"items":[
                {"id":"a","source":"private.raw","target":"a.jpg","status":"ok"},
                {"id":"b","source":"private.raw","target":"b.jpg","status":"ok"},
                {"id":"c","source":"private.raw","status":"failed"}
            ]})
            .to_string(),
        )
        .unwrap();
        let path = state_path(&run, None).unwrap();
        (dir, load(&run), path)
    }

    fn edit(state: &mut ReviewState) {
        state.set_adjustments(ManualAdjustments {
            exposure: -0.125,
            sharpness: 32.0,
            ..Default::default()
        });
        let (a, b) = (pos2(0.31, 0.28), pos2(0.53, 0.66));
        state.push_liquify(liquify::Push::new(a, b, 0.025, 0.7).unwrap(), true);
        state.push_heal(heal::Stroke::new(a, b, 0.05, 0.5).unwrap());
        state.paint_light(
            dodge_burn::Stroke {
                tone: dodge_burn::Tone::Burn,
                radius: 0.05,
                strength: 0.5,
                segments: vec![Segment(a, b), Segment(b, b)],
            },
            true,
        );
        state.reject_current();
    }

    #[test]
    fn sibling_default_and_relative_override_do_not_create_anything_in_run() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let relative = Path::new(dir.path().file_name().unwrap());
        let run = relative.join("flow_3");
        fs::create_dir(&run).unwrap();
        let root = dir.path().canonicalize().unwrap();
        assert_eq!(
            state_path(&run, None).unwrap(),
            root.join("flow_3.review.json")
        );
        let custom = relative.join("user state/a.json");
        let path = state_path(&run, Some(&custom)).unwrap();
        assert_eq!(path, root.join("user state/a.json"));
        assert!(!path.parent().unwrap().exists());
        for bad in [
            run.clone(),
            run.join("nested/state.json"),
            run.join("../flow_3/manifest.json"),
            run.join("missing/../x"),
        ] {
            assert!(state_path(&run, Some(&bad)).is_err());
        }
        assert_eq!(fs::read_dir(run).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn aliases_and_dangling_links_cannot_write_into_run() {
        use std::os::unix::fs::symlink;
        let (dir, mut state, path) = example();
        let run = state.run_dir().to_owned();
        let alias = dir.path().join("alias");
        symlink(&run, &alias).unwrap();
        assert_eq!(state_path(&alias, None).unwrap(), path);
        assert!(state_path(&run, Some(&alias.join("new/file"))).is_err());
        symlink(run.join("missing"), &path).unwrap();
        assert!(state_path(&run, None).is_err());
        let changed = dir.path().join("changed");
        let mut file = StateFile::open(
            &mut state,
            state_path(&run, Some(&changed.join("sub/file"))),
        );
        symlink(&run, &changed).unwrap();
        edit(&mut state);
        file.flush(&mut state);
        assert!(file.error.is_some());
        assert!(!run.join("sub").exists());
        assert!(!run.join("missing").exists());
    }

    #[test]
    fn all_edits_and_decisions_round_trip_without_results_even_when_saving_during_export() {
        let (dir, mut state, _) = example();
        let run = state.run_dir().to_owned();
        let path = dir
            .path()
            .canonicalize()
            .unwrap()
            .join("nested/custom.json");
        let mut file = StateFile::open(&mut state, Ok(path.clone()));
        assert!(file.error.is_none() && !path.exists());
        edit(&mut state);
        let job = state.job(Task::Export("unused".into())).unwrap();
        file.flush(&mut state);
        assert!(file.error.is_none(), "{:?}", file.error);
        state
            .finish(
                job,
                Ok(Output::Export(
                    "private.jpg".into(),
                    cp_dedup::CopyOutcome::Copied,
                )),
            )
            .unwrap();
        state.sessions[0].score = Some(4.51);
        file.flush(&mut state);
        state.next();
        state.reject_current();
        state.next();
        state.reject_current();
        file.flush(&mut state);
        let contents = fs::read_to_string(&path).unwrap();
        for hidden in ["score", "export", "private.raw", "private.jpg"] {
            assert!(!contents.contains(hidden));
        }
        let doc: Value = serde_json::from_str(&contents).unwrap();
        assert_eq!(doc["version"], VERSION);
        assert_eq!(doc["items"][0]["decision"], "accept");
        for key in ["adjustments", "liquify", "heal", "dodge_burn", "revision"] {
            assert!(doc["items"][0][key].is_object());
        }
        let mut restored = load(&run);
        let file = StateFile::open(&mut restored, Ok(path));
        assert!(file.error.is_none(), "{:?}", file.error);
        assert_eq!(restored.sessions[0].edits, state.sessions[0].edits);
        assert_eq!(restored.current_decision(), Some(Decision::Accept));
        assert!(restored.sessions[0].score.is_none() && restored.sessions[0].export.is_none());
        restored.next();
        assert_eq!(restored.current_decision(), Some(Decision::Reject));
        restored.next();
        assert_eq!(restored.current_decision(), None);
    }

    #[test]
    fn target_changes_do_not_rebind_on_save_but_f5_preserves_live_edits_by_id() {
        let (_dir, state, path) = example();
        let run = state.run_dir().to_owned();
        // A changed target is a re-development only with a verifiable source.
        fs::write(run.join("private.raw"), b"original").unwrap();
        let mut state = load(&run);
        let mut file = StateFile::open(&mut state, Ok(path.clone()));
        edit(&mut state);
        fs::write(run.join("a.jpg"), b"replacement").unwrap();
        file.flush(&mut state);
        let mut fresh = load(&run);
        StateFile::open(&mut fresh, Ok(path.clone()));
        assert!(fresh.sessions[0].edits.is_identity());
        assert_eq!(fresh.current_decision(), None);
        state.refresh().unwrap();
        file.flush(&mut state);
        let mut fresh = load(&run);
        StateFile::open(&mut fresh, Ok(path.clone()));
        assert_eq!(fresh.sessions[0].edits, state.sessions[0].edits);
        assert_eq!(fresh.current_decision(), Some(Decision::Reject));
        fresh.items[0].item.id = "new".into();
        fresh.sessions[0].edits = Edits::default();
        fresh.sessions[0].decision = None;
        StateFile::open(&mut fresh, Ok(path.clone()));
        assert!(fresh.sessions[0].edits.is_identity());
        assert_eq!(fresh.current_decision(), None);
        fs::write(run.join("manifest.json"), br#"{"version":1,"items":[]}"#).unwrap();
        state.refresh().unwrap();
        file.flush(&mut state);
        let doc: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(doc["items"], json!([]));
    }

    #[test]
    fn reused_ids_quarantine_all_tools_and_both_decisions_through_save_and_reload() {
        let (dir, state, path) = example();
        let run = state.run_dir();
        let manifest = run.join("manifest.json");
        let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        let first = dir.path().join("one.raw");
        let second = dir.path().join("two.raw");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"other").unwrap();
        let mut set_source = |source: &Path| {
            for i in 0..2 {
                data["items"][i]["source"] = json!(source);
            }
            fs::write(&manifest, data.to_string()).unwrap();
        };
        set_source(&first);
        let mut live = load(run);
        let mut file = StateFile::open(&mut live, Ok(path.clone()));
        edit(&mut live);
        let expected = live.sessions[0].edits.clone();
        live.next();
        live.sessions[1].decision = Some(Decision::Accept);
        let stale = live.job(Task::Export("unused".into())).unwrap();
        file.flush(&mut live);
        set_source(&second); // Even the target paths and file versions still match.
        let mut reopened = load(run);
        StateFile::open(&mut reopened, Ok(path.clone()));
        live.refresh().unwrap();
        let notice = live
            .finish(
                stale,
                Ok(Output::Export(
                    "old.jpg".into(),
                    cp_dedup::CopyOutcome::Copied,
                )),
            )
            .unwrap();
        assert!(notice.is_some());
        live.refresh().unwrap();
        file.flush(&mut live);
        let mut saved = load(run);
        let mut file = StateFile::open(&mut saved, Ok(path.clone()));
        assert!(file.error.is_none());
        for state in [&live, &reopened, &saved] {
            assert_eq!((state.accepted_count(), state.rejected_count()), (0, 0));
            for (session, decision) in state
                .sessions
                .iter()
                .zip([Decision::Reject, Decision::Accept])
            {
                assert_eq!(session.decision, None);
                assert!(session.edits.is_identity());
                assert_eq!(session.pending.len(), 1);
                assert_eq!(session.pending[0].decision, Some(decision));
            }
            assert_eq!(state.sessions[0].pending[0].edits, expected);
        }
        saved.sessions[0].score = Some(4.0);
        saved.sessions[0].export = Some(("other.jpg".into(), cp_dedup::CopyOutcome::Copied));
        saved.migrate_previous();
        assert_eq!(saved.sessions[0].edits, expected);
        assert_eq!(saved.current_decision(), Some(Decision::Reject));
        assert!(saved.sessions[0].score.is_none() && saved.sessions[0].export.is_none());
        saved.next();
        saved.discard_previous();
        assert_eq!(saved.current_decision(), None);
        file.flush(&mut saved);
        let mut restored = load(run);
        StateFile::open(&mut restored, Ok(path));
        assert_eq!(restored.sessions[0].edits, expected);
        assert_eq!(restored.current_decision(), Some(Decision::Reject));
        assert_eq!(restored.sessions[1].decision, None);
        assert!(restored.sessions.iter().all(|s| s.pending.is_empty()));
    }

    #[test]
    fn source_metadata_changes_and_offline_sources_do_not_rebind_by_id() {
        let (_dir, initial, _) = example();
        let run = initial.run_dir();
        let source = run.join("private.raw");
        fs::write(&source, b"first").unwrap();
        let mut active = load(run);
        edit(&mut active);
        let bytes = encode(&active).unwrap();
        let stamp = source.metadata().unwrap().modified().unwrap();
        let changed = || {
            let mut refreshed = active.clone();
            refreshed.refresh().unwrap();
            let mut loaded = load(run);
            restore(&mut loaded, &bytes).unwrap();
            for state in [refreshed, loaded] {
                assert_eq!(state.current_decision(), None);
                assert!(state.sessions[0].edits.is_identity());
                assert_eq!(state.sessions[0].pending[0].edits, active.sessions[0].edits);
            }
        };
        let touch = |time| {
            fs::File::options()
                .write(true)
                .open(&source)
                .unwrap()
                .set_modified(time)
                .unwrap()
        };
        touch(std::time::UNIX_EPOCH);
        changed();
        fs::write(&source, b"different size").unwrap();
        touch(stamp);
        changed();
        #[cfg(unix)]
        {
            let replacement = run.join("replacement.raw");
            fs::write(&replacement, b"other").unwrap();
            fs::rename(replacement, &source).unwrap();
            touch(stamp);
            changed();
        }
        fs::remove_file(source).unwrap();
        changed();
        let mut offline = load(run);
        edit(&mut offline);
        offline.refresh().unwrap();
        assert_eq!(offline.current_decision(), Some(Decision::Reject));
        fs::write(run.join("a.jpg"), b"new development").unwrap();
        offline.refresh().unwrap();
        assert_eq!(offline.current_decision(), None);
        assert_eq!(offline.sessions[0].pending.len(), 1);
    }

    #[test]
    fn legacy_edits_require_migration_and_bad_pending_strokes_block_writeback() {
        let (_dir, mut state, _) = example();
        edit(&mut state);
        let mut legacy: Value = serde_json::from_slice(&encode(&state).unwrap()).unwrap();
        legacy["version"] = json!(1);
        for item in legacy["items"].as_array_mut().unwrap() {
            item.as_object_mut().unwrap().remove("source");
            item.as_object_mut().unwrap().remove("pending");
        }
        let mut fresh = load(state.run_dir());
        restore(&mut fresh, legacy.to_string().as_bytes()).unwrap();
        assert_eq!(fresh.current_decision(), None);
        assert!(fresh.sessions[0].edits.is_identity());
        let mut bad: Value = serde_json::from_slice(&encode(&fresh).unwrap()).unwrap();
        bad["items"][0]["pending"][0]["edits"]["adjustments"]["exposure"] = json!(999);
        assert_eq!(
            restore(&mut load(state.run_dir()), bad.to_string().as_bytes()),
            Err(Key::StateInvalid)
        );
        fresh.migrate_previous();
        assert_eq!(fresh.current_decision(), Some(Decision::Reject));
        assert_eq!(fresh.sessions[0].edits, state.sessions[0].edits);
    }

    #[test]
    fn missing_history_survives_flow_append_navigation_and_another_restart() {
        let (_dir, mut state, path) = example();
        let run = state.run_dir().to_owned();
        let mut file = StateFile::open(&mut state, Ok(path.clone()));
        edit(&mut state);
        state.sessions[0].decision = Some(Decision::Accept);
        state.next();
        edit(&mut state);
        let edits = state.sessions[1].edits.clone();
        fs::remove_file(run.join("a.jpg")).unwrap();
        fs::write(run.join("a_1.jpg"), b"rerun").unwrap();
        fs::write(
            run.join("manifest.json"),
            json!({"version":1,"items":[
                {"id":"b","source":"private.raw","target":"b.jpg","status":"ok"},
                {"id":"a","source":"private.raw","target":"a.jpg","status":"ok"},
                {"id":"new","source":"private.raw","target":"a_1.jpg","status":"ok"}
            ]})
            .to_string(),
        )
        .unwrap();
        state.refresh().unwrap();
        assert_eq!(state.current_index(), 0);
        file.flush(&mut state);
        let mut restored = load(&run);
        StateFile::open(&mut restored, Ok(path));
        for mut state in [state, restored] {
            assert_eq!(state.unavailable_count(), 1);
            assert_eq!((state.accepted_count(), state.rejected_count()), (0, 1));
            assert_eq!(state.current_decision(), Some(Decision::Reject));
            assert_eq!(state.sessions[0].edits, edits);
            state.next();
            assert_eq!(state.current_item().unwrap().item.id, "a");
            assert_eq!(state.sessions[1].pending.len(), 1);
            state.migrate_previous();
            state.reject_current();
            assert_eq!(state.current_decision(), None);
            assert!(state.job(Task::Score).is_err());
            state.next();
            assert_eq!(state.current_item().unwrap().item.id, "new");
            assert!(state.sessions[2].edits.is_identity());
            assert!(state.job(Task::Score).is_ok());
            state.prev();
            state.prev();
            assert_eq!(state.current_decision(), Some(Decision::Reject));
        }
    }

    #[test]
    fn broken_unknown_or_unreadable_state_disables_writes_without_blocking_edits() {
        let (_dir, mut state, path) = example();
        for (bad, key) in [
            ("{", Key::StateInvalid),
            (r#"{"version":1,"items":[]}"#, Key::StateInvalid),
            (r#"{"version":2,"items":[]}"#, Key::StateVersionError),
            (r#"{"version":0,"items":[]}"#, Key::StateVersionError),
        ] {
            fs::write(&path, bad).unwrap();
            let mut file = StateFile::open(&mut state, Ok(path.clone()));
            assert_eq!(file.error.as_ref().unwrap().0, key);
            edit(&mut state);
            assert!(state.has_dodge_burn());
            file.flush(&mut state);
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let mut file = StateFile::open(&mut state, Ok(path.clone()));
        assert_eq!(file.error.as_ref().unwrap().0, Key::StateReadError);
        fs::remove_dir(&path).unwrap();
        edit(&mut state);
        file.flush(&mut state);
        assert!(!path.exists());
    }

    #[test]
    fn oversized_input_and_ambiguous_versions_are_protected() {
        let (_dir, mut state, path) = example();
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_STATE_BYTES + 1)
            .unwrap();
        let mut file = StateFile::open(&mut state, Ok(path.clone()));
        assert_eq!(file.error.as_ref().unwrap().0, Key::StateReadError);
        edit(&mut state);
        file.flush(&mut state);
        assert_eq!(path.metadata().unwrap().len(), MAX_STATE_BYTES + 1);
        let ambiguous = br#"{"version":2,"format":"photo-review","version":1,"items":[]}"#;
        assert_eq!(restore(&mut state, ambiguous), Err(Key::StateInvalid));
    }

    #[cfg(unix)]
    #[test]
    fn replacement_with_preserved_size_and_time_does_not_restore() {
        let (_dir, mut state, path) = example();
        let mut file = StateFile::open(&mut state, Ok(path.clone()));
        edit(&mut state);
        file.flush(&mut state);
        let target = state.run_dir().join("a.jpg");
        let replacement = state.run_dir().join("new.jpg");
        fs::write(&replacement, b"x").unwrap();
        fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(target.metadata().unwrap().modified().unwrap())
            .unwrap();
        fs::rename(replacement, target).unwrap();
        let mut fresh = load(state.run_dir());
        StateFile::open(&mut fresh, Ok(path));
        assert!(fresh.sessions[0].edits.is_identity());
        assert_eq!(fresh.current_decision(), None);
    }

    #[test]
    fn malformed_or_duplicate_records_never_apply_and_unrelated_valid_items_recover() {
        let (_dir, mut state, path) = example();
        edit(&mut state);
        state.next();
        state.reject_current();
        let original: Value = serde_json::from_slice(&encode(&state).unwrap()).unwrap();
        for pointer in [
            "/adjustments/exposure",
            "/liquify/strokes/0/0/radius",
            "/heal/strokes/0/strength",
            "/dodge_burn/strokes/0/segments/0/0/x",
            "duplicate",
        ] {
            let mut data = original.clone();
            if pointer == "duplicate" {
                let duplicate = data["items"][0].clone();
                data["items"].as_array_mut().unwrap().push(duplicate);
            } else {
                *data["items"][0].pointer_mut(pointer).unwrap() = json!(999);
            }
            fs::write(&path, data.to_string()).unwrap();
            let mut fresh = load(state.run_dir());
            let file = StateFile::open(&mut fresh, Ok(path.clone()));
            assert_eq!(file.error.as_ref().unwrap().0, Key::StateInvalid);
            assert_eq!(fresh.current_decision(), None);
            assert!(fresh.sessions[0].edits.is_identity());
            fresh.next();
            assert_eq!(fresh.current_decision(), Some(Decision::Reject));
        }
    }

    #[test]
    fn debounce_retries_on_next_change_and_preserves_externally_changed_file() {
        let (_dir, mut state, path) = example();
        let mut file = StateFile::open(&mut state, Ok(path.clone()));
        let now = Instant::now();
        assert_eq!(file.tick(&mut state, now), None);
        edit(&mut state);
        assert_eq!(file.tick(&mut state, now), Some(DELAY));
        state.undo_heal();
        assert_eq!(file.tick(&mut state, now + DELAY), Some(DELAY));
        assert!(!path.exists());
        fs::create_dir(&path).unwrap();
        file.tick(&mut state, now + DELAY * 2);
        assert_eq!(file.error.as_ref().unwrap().0, Key::StateWriteError);
        fs::remove_dir(&path).unwrap();
        assert_eq!(file.tick(&mut state, now + DELAY * 3), None);
        assert!(!path.exists());
        state.undo_liquify();
        file.tick(&mut state, now + DELAY * 4);
        file.tick(&mut state, now + DELAY * 5);
        assert!(file.error.is_none() && path.exists());
        assert_eq!(file.status(), Some(Key::StateSaved));
        fs::write(&path, b"user file").unwrap();
        state.reset_dodge_burn();
        file.flush(&mut state);
        assert_eq!(file.error.as_ref().unwrap().0, Key::StateChanged);
        assert_eq!(fs::read(&path).unwrap(), b"user file");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
    }
}
