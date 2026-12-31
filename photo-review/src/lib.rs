//! Native photo-flow review with local edits and full-resolution export.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const MANIFEST_VERSION: u32 = 1;
pub const MANIFEST_FILE: &str = "manifest.json";

pub mod adjust;
mod app;
mod brush;
mod dodge_burn;
mod heal;
pub mod i18n;
mod jobs;
mod liquify;
use adjust::Edits;
pub use adjust::ManualAdjustments;
mod persistence;
mod target;

pub use app::ReviewApp;
use target::{FileRevision, SourceIdentity, TargetKey, inspect_target};

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub items: Vec<ManifestItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestItem {
    pub id: String,
    pub source: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub recipe: Option<String>,
    #[serde(default)]
    pub before_thumb: Option<String>,
    #[serde(default)]
    pub after_thumb: Option<String>,
    #[serde(default)]
    pub nima_before: Option<f32>,
    #[serde(default)]
    pub nima_after: Option<f32>,
    #[serde(default)]
    pub photo_rate_before: Option<f32>,
    #[serde(default)]
    pub photo_rate_after: Option<f32>,
    #[serde(default)]
    pub alpha: Option<f32>,
    #[serde(default)]
    pub beauty: Option<f32>,
    #[serde(default)]
    pub eyes: Option<f32>,
    #[serde(default)]
    pub background: Option<f32>,
    #[serde(default)]
    pub faces: Option<usize>,
    #[serde(default)]
    pub auto: Option<bool>,
    #[serde(default)]
    pub raw_stats: Option<serde_json::Value>,
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
}

impl ManifestItem {
    pub fn recipe_summary(&self) -> String {
        format!(
            "alpha={} beauty={} eyes={} background={} faces={} auto={}",
            fmt_opt(self.alpha, 2),
            fmt_opt(self.beauty, 2),
            fmt_opt(self.eyes, 2),
            fmt_opt(self.background, 2),
            self.faces
                .map(|value| value.to_string())
                .unwrap_or_else(|| "—".to_string()),
            self.auto
                .map(|value| value.to_string())
                .unwrap_or_else(|| "—".to_string()),
        )
    }
}

fn fmt_opt(value: Option<f32>, digits: usize) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{value:.digits$}"),
        _ => "—".to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct ReviewItem {
    pub item: ManifestItem,
    source: SourceIdentity,
    pub target_path: Option<PathBuf>,
    pub target_error: Option<String>,
    isolated: Option<IsolatedTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IsolatedTarget {
    Missing,
    Conflict,
    Preview,
}

impl ReviewItem {
    fn new(run_dir: &Path, item: ManifestItem) -> (Self, Option<TargetKey>) {
        let mut review = Self {
            source: SourceIdentity::read(run_dir, &item.source),
            item,
            target_path: None,
            target_error: None,
            isolated: None,
        };
        let mut key = None;
        match review.item.target.as_deref() {
            None => review.target_error = Some("target is null".to_string()),
            Some(target) => match inspect_target(run_dir, target) {
                Ok((path, identity)) => {
                    key = Some(identity);
                    if path.is_none() {
                        review.isolated = Some(IsolatedTarget::Missing);
                        review.target_error = Some(target.to_owned());
                    }
                    review.target_path = path;
                }
                Err(error) => review.target_error = Some(format!("{error:#}")),
            },
        }
        (review, key)
    }

    fn target_message(&self, i18n: i18n::I18n) -> Option<String> {
        use i18n::Key;
        if self.item.target.is_none() {
            return Some(i18n.text(Key::TargetNotSet).to_owned());
        }
        let detail = self.target_error.as_deref()?;
        let key = match self.isolated {
            Some(IsolatedTarget::Missing) => Key::TargetMissing,
            Some(IsolatedTarget::Conflict) => Key::TargetConflict,
            Some(IsolatedTarget::Preview) => Key::PreviewUnavailable,
            None => Key::TargetError,
        };
        Some(format!("{}: {detail}", i18n.text(key)))
    }

    pub fn can_accept(&self) -> bool {
        self.item.status == "ok" && self.target_path.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Accept,
    Reject,
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviousEdits {
    // Version 1 of the sidecar had no source identity.
    source: Option<SourceIdentity>,
    decision: Option<Decision>,
    edits: Edits,
}

#[derive(Debug, Clone, Default)]
struct Session {
    revision: Option<FileRevision>,
    needs_reload: bool,
    decision: Option<Decision>,
    edits: Edits,
    pending: Vec<PreviousEdits>,
    score: Option<f32>,
    export: Option<(PathBuf, cp_dedup::CopyOutcome)>,
    exported_without_heal: bool,
}

impl Session {
    fn load(item: &mut ReviewItem) -> Self {
        let mut session = Self::default();
        if let Some(path) = &item.target_path {
            match FileRevision::read(path) {
                Ok(revision) => session.revision = Some(revision),
                Err(error) => {
                    item.target_path = None;
                    item.target_error = Some(format!("Cannot inspect target: {error}"));
                }
            }
        }
        session
    }

    // Only a live refresh can rebind a known source to a new development.
    // Never automatically promote a previously quarantined edit.
    fn inherit(&mut self, item: &ReviewItem, previous: PreviousEdits, can_rebind: bool) {
        if previous.decision.is_none() && previous.edits.is_identity() {
            return;
        }
        if item.can_accept()
            && can_rebind
            && !item.item.source.is_empty()
            && previous.source.as_ref() == Some(&item.source)
        {
            self.apply_previous(previous);
        } else {
            self.pending.push(previous);
        }
    }

    fn apply_previous(&mut self, previous: PreviousEdits) {
        self.edits = previous.edits;
        self.decision = previous.decision;
        self.invalidate_results();
    }

    fn invalidate_results(&mut self) {
        self.score = None;
        self.export = None;
        self.exported_without_heal = false;
    }
}

#[derive(Default)]
struct Progress {
    accepted: usize,
    rejected: usize,
    remaining: usize,
    unavailable: usize,
}

/// 当前进程内的审阅状态。没有任何持久化副作用。
#[derive(Debug, Clone)]
pub struct ReviewState {
    run_dir: PathBuf,
    items: Vec<ReviewItem>,
    sessions: Vec<Session>,
    current: usize,
    modified: bool,
}

impl ReviewState {
    // The public manifest reader also serves diagnostic callers. Both
    // window startup and F5 must reject unsafe paths before installing it.
    fn load(run: &Path) -> Result<Self> {
        let state = Self::new(run.to_owned(), load_manifest(run)?);
        for review in &state.items {
            let item = &review.item;
            if let Some(error) = &review.target_error
                && item.target.is_some()
                && review.isolated.is_none()
            {
                bail!("item {}: {error}", item.id);
            }
            for path in [&item.before_thumb, &item.after_thumb, &item.recipe]
                .into_iter()
                .flatten()
            {
                inspect_target(run, path)
                    .with_context(|| format!("item {}: invalid path {path}", item.id))?;
            }
        }
        Ok(state)
    }

    pub fn new(run_dir: PathBuf, mut items: Vec<ReviewItem>) -> Self {
        let sessions = items.iter_mut().map(Session::load).collect();
        Self {
            run_dir,
            items,
            sessions,
            current: 0,
            modified: false,
        }
    }

    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn current_item(&self) -> Option<&ReviewItem> {
        self.items.get(self.current)
    }

    pub fn current_decision(&self) -> Option<Decision> {
        self.current_item().filter(|item| item.can_accept())?;
        self.sessions[self.current].decision
    }

    pub fn adjustments(&self) -> ManualAdjustments {
        self.sessions
            .get(self.current)
            .map(|s| s.edits.adjustments)
            .unwrap_or_default()
    }

    pub fn set_adjustments(&mut self, adjustments: ManualAdjustments) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && session.edits.adjustments != adjustments.clamped()
        {
            session.edits.adjustments = adjustments.clamped();
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn push_liquify(&mut self, push: liquify::Push, start: bool) {
        if let Some(session) = self.sessions.get_mut(self.current) {
            session.edits.liquify.push(push, start);
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn has_liquify(&self) -> bool {
        self.sessions
            .get(self.current)
            .is_some_and(|s| !s.edits.liquify.is_identity())
    }

    fn undo_liquify(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && !session.edits.liquify.is_identity()
        {
            session.edits.liquify.undo();
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn reset_liquify(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && !session.edits.liquify.is_identity()
        {
            session.edits.liquify = Default::default();
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn push_heal(&mut self, stroke: heal::Stroke) {
        if let Some(session) = self.sessions.get_mut(self.current) {
            session.edits.heal.strokes.push(stroke);
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn extend_heal(&mut self, from: eframe::egui::Pos2, to: eframe::egui::Pos2) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && let Some(stroke) = session.edits.heal.strokes.last_mut()
            && stroke.extend(from, to)
        {
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn has_heal(&self) -> bool {
        self.sessions
            .get(self.current)
            .is_some_and(|s| !s.edits.heal.is_identity())
    }

    fn undo_heal(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && session.edits.heal.strokes.pop().is_some()
        {
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn reset_heal(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && !session.edits.heal.is_identity()
        {
            session.edits.heal = Default::default();
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn paint_light(&mut self, stroke: dodge_burn::Stroke, start: bool) {
        if let Some(session) = self.sessions.get_mut(self.current) {
            let strokes = &mut session.edits.dodge_burn.strokes;
            if !start && let Some(last) = strokes.last_mut() {
                last.segments.extend(stroke.segments);
            } else {
                strokes.push(stroke);
            }
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn has_dodge_burn(&self) -> bool {
        self.sessions
            .get(self.current)
            .is_some_and(|s| !s.edits.dodge_burn.is_identity())
    }

    fn undo_dodge_burn(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && session.edits.dodge_burn.strokes.pop().is_some()
        {
            session.invalidate_results();
            self.modified = true;
        }
    }

    fn reset_dodge_burn(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && !session.edits.dodge_burn.is_identity()
        {
            session.edits.dodge_burn = Default::default();
            session.invalidate_results();
            self.modified = true;
        }
    }

    /// 按 id 定位，另行核对来源和成片身份。校验失败时保留原状态。
    pub fn refresh(&mut self) -> Result<()> {
        let mut refreshed = Self::load(&self.run_dir)?;
        refreshed.current = self
            .current_item()
            .and_then(|selected| {
                refreshed
                    .items
                    .iter()
                    .position(|it| it.item.id == selected.item.id)
            })
            .unwrap_or_else(|| self.current.min(refreshed.len().saturating_sub(1)));
        // Validation is complete. Move potentially large brush histories
        // only now, leaving the old session intact on every error path.
        let mut sessions: HashMap<_, _> = self
            .items
            .iter()
            .zip(self.sessions.drain(..))
            .map(|(item, session)| (item.item.id.as_str(), (&item.source, session)))
            .collect();
        for (item, session) in refreshed.items.iter().zip(&mut refreshed.sessions) {
            if let Some((source, previous)) = sessions.remove(item.item.id.as_str()) {
                session.pending = previous.pending;
                let can_rebind = matches!(source, SourceIdentity::File(_))
                    || (session.revision.is_some() && session.revision == previous.revision);
                session.inherit(
                    item,
                    PreviousEdits {
                        source: Some(source.clone()),
                        edits: previous.edits,
                        decision: previous.decision,
                    },
                    can_rebind,
                );
            }
        }
        refreshed.modified = true;
        *self = refreshed;
        Ok(())
    }

    fn migrate_previous(&mut self) {
        if self.current_item().is_some_and(ReviewItem::can_accept)
            && let Some(previous) = self.sessions[self.current].pending.pop()
        {
            self.sessions[self.current].apply_previous(previous);
            self.modified = true;
        }
    }

    fn discard_previous(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && session.pending.pop().is_some()
        {
            self.modified = true;
        }
    }

    fn invalidate_target(&mut self) {
        let session = &mut self.sessions[self.current];
        session.invalidate_results();
        session.needs_reload = true;
        let item = &mut self.items[self.current];
        item.target_path = None;
        item.isolated = Some(IsolatedTarget::Preview);
        item.target_error.clone_from(&item.item.target);
    }

    pub fn next(&mut self) {
        if self.current + 1 < self.items.len() {
            self.current += 1;
        }
    }

    pub fn prev(&mut self) {
        self.current = self.current.saturating_sub(1);
    }

    pub fn reject_current(&mut self) {
        if self.current_item().is_some_and(ReviewItem::can_accept)
            && self.current_decision() != Some(Decision::Reject)
        {
            self.sessions[self.current].decision = Some(Decision::Reject);
            self.modified = true;
        }
    }

    fn progress(&self) -> Progress {
        let mut counts = Progress::default();
        for (item, session) in self.items.iter().zip(&self.sessions) {
            match (item.can_accept(), session.decision) {
                (false, _) => counts.unavailable += 1,
                (true, Some(Decision::Accept)) => counts.accepted += 1,
                (true, Some(Decision::Reject)) => counts.rejected += 1,
                (true, None) => counts.remaining += 1,
            }
        }
        counts
    }

    pub fn unavailable_count(&self) -> usize {
        self.progress().unavailable
    }

    pub fn accepted_count(&self) -> usize {
        self.progress().accepted
    }

    pub fn rejected_count(&self) -> usize {
        self.progress().rejected
    }

    /// All items without an active decision. The UI splits this into
    /// remaining reviewable items and unavailable items.
    pub fn undecided_count(&self) -> usize {
        let counts = self.progress();
        counts.remaining + counts.unavailable
    }
}

pub fn load_manifest(run_dir: &Path) -> Result<Vec<ReviewItem>> {
    let manifest_path = run_dir.join(MANIFEST_FILE);
    let bytes = fs::read(&manifest_path)
        .with_context(|| format!("failed to read manifest: {}", manifest_path.display()))?;
    let manifest: Manifest = serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to parse manifest: {}", manifest_path.display()))?;
    if manifest.version != MANIFEST_VERSION {
        bail!(
            "{}: manifest version must be {MANIFEST_VERSION}, got {}",
            manifest_path.display(),
            manifest.version
        );
    }
    let mut ids = HashSet::new();
    for item in &manifest.items {
        if !ids.insert(item.id.as_str()) {
            bail!(
                "{}: duplicate manifest item id: {}",
                manifest_path.display(),
                item.id
            );
        }
    }
    let mut items = Vec::with_capacity(manifest.items.len());
    let mut by_target: HashMap<TargetKey, Vec<usize>> = HashMap::new();
    for item in manifest.items {
        let (review, key) = ReviewItem::new(run_dir, item);
        if let Some(key) = key {
            by_target.entry(key).or_default().push(items.len());
        }
        items.push(review);
    }
    for group in by_target.into_values().filter(|indices| indices.len() > 1) {
        let ids = group
            .iter()
            .map(|&i| items[i].item.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        for index in group {
            let item = &mut items[index];
            item.target_path = None;
            item.isolated = Some(IsolatedTarget::Conflict);
            item.target_error = Some(ids.clone());
        }
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn export_current(state: &mut ReviewState) -> Result<PathBuf> {
        let dest = TempDir::new()?;
        let job = state.job(jobs::Task::Export(dest.path().to_owned()))?;
        let result = job.execute(&mut None, || false);
        state.finish(job, result)?;
        Ok(state.sessions[state.current]
            .export
            .as_ref()
            .unwrap()
            .0
            .clone())
    }
    use tempfile::TempDir;

    fn write_manifest(run: &Path, value: &serde_json::Value) {
        fs::write(
            run.join(MANIFEST_FILE),
            serde_json::to_vec_pretty(value).unwrap(),
        )
        .unwrap();
    }

    fn base_item(id: &str) -> serde_json::Value {
        json!({
            "id": id,
            "source": format!("picked/{id}.ARW"),
            "target": format!("retouched/{id}.jpg"),
            "recipe": null,
            "before_thumb": null,
            "after_thumb": null,
            "nima_before": 4.0,
            "nima_after": 4.5,
            "alpha": 0.5,
            "beauty": 0.5,
            "eyes": 0.0,
            "background": 0.0,
            "faces": 1,
            "auto": true,
            "raw_stats": null,
            "status": "ok",
            "error": null
        })
    }

    #[test]
    fn parses_missing_photo_rate_and_unknown_extra_fields() {
        let temp = TempDir::new().unwrap();
        let mut item = base_item("0001");
        item["future_field"] = json!({"anything": [1, 2, 3]});
        write_manifest(temp.path(), &json!({"version": 1, "items": [item]}));

        let items = load_manifest(temp.path()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item.photo_rate_before, None);
        assert_eq!(items[0].item.photo_rate_after, None);
    }

    #[test]
    fn rejects_wrong_manifest_version() {
        let temp = TempDir::new().unwrap();
        write_manifest(
            temp.path(),
            &json!({"version": 2, "items": [base_item("0001")]}),
        );
        let error = load_manifest(temp.path()).unwrap_err();
        assert!(format!("{error:#}").contains("version"), "{error:#}");
    }

    #[test]
    fn rejects_duplicate_ids() {
        let temp = TempDir::new().unwrap();
        write_manifest(
            temp.path(),
            &json!({"version": 1, "items": [base_item("0001"), base_item("0001")]}),
        );
        let error = load_manifest(temp.path()).unwrap_err();
        assert!(format!("{error:#}").contains("duplicate"), "{error:#}");
    }

    #[test]
    fn rejects_malformed_manifest() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join(MANIFEST_FILE), b"{not json").unwrap();
        assert!(load_manifest(temp.path()).is_err());
    }

    #[test]
    fn selection_state_gates_accept_and_tracks_decisions() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("retouched")).unwrap();
        image::RgbImage::new(8, 4)
            .save(temp.path().join("retouched/0001.jpg"))
            .unwrap();
        image::RgbImage::new(8, 4)
            .save(temp.path().join("retouched/0002.jpg"))
            .unwrap();
        write_manifest(
            temp.path(),
            &json!({"version": 1, "items": [
                base_item("0001"),
                base_item("0002"),
            ]}),
        );
        let items = load_manifest(temp.path()).unwrap();
        let mut state = ReviewState::new(temp.path().to_path_buf(), items);

        assert_eq!(state.current_index(), 0);
        assert_eq!(state.len(), 2);
        let accepted = export_current(&mut state).unwrap();
        assert_eq!(accepted.file_name().unwrap(), "0001.jpg");
        assert_eq!(state.current_decision(), Some(Decision::Accept));
        assert_eq!(state.accepted_count(), 1);
        assert_eq!(state.undecided_count(), 1);

        state.next();
        assert_eq!(state.current_index(), 1);
        state.next();
        assert_eq!(state.current_index(), 1);
        state.reject_current();
        assert_eq!(state.current_decision(), Some(Decision::Reject));
        assert_eq!(state.rejected_count(), 1);
        assert_eq!(state.undecided_count(), 0);
        state.prev();
        assert_eq!(state.current_index(), 0);
        state.prev();
        assert_eq!(state.current_index(), 0);
    }

    #[test]
    fn refresh_matches_selection_and_decisions_by_id() {
        let temp = TempDir::new().unwrap();
        let run = temp.path();
        fs::create_dir(run.join("retouched")).unwrap();
        for id in ["a", "b", "c", "d"] {
            image::RgbImage::new(8, 4)
                .save(run.join(format!("retouched/{id}.jpg")))
                .unwrap();
        }
        write_manifest(
            run,
            &json!({"version": 1, "items": [base_item("a"), base_item("b"), base_item("c")]}),
        );
        let mut state = ReviewState::new(run.to_path_buf(), load_manifest(run).unwrap());
        export_current(&mut state).unwrap();
        state.next();
        state.reject_current();
        state.next();
        export_current(&mut state).unwrap();

        write_manifest(
            run,
            &json!({"version": 1, "items": [base_item("c"), base_item("d"), base_item("b")]}),
        );
        state.refresh().unwrap();
        assert_eq!(state.current_index(), 0);
        assert_eq!(state.current_item().unwrap().item.id, "c");
        assert_eq!(state.current_decision(), Some(Decision::Accept));
        assert_eq!(state.accepted_count(), 1);
        assert_eq!(state.rejected_count(), 1);
        assert_eq!(state.undecided_count(), 1);
        state.next();
        assert_eq!(state.current_decision(), None);
        state.next();
        assert_eq!(state.current_decision(), Some(Decision::Reject));
    }

    #[test]
    fn adjustments_follow_ids_and_removed_edits_are_forgotten() {
        use eframe::egui::pos2;
        let stroke = liquify::Push::new(pos2(0.5, 0.5), pos2(0.6, 0.4), 0.1, 0.5).unwrap();
        let repair = heal::Stroke::new(pos2(0.3, 0.2), pos2(0.5, 0.2), 0.05, 1.0).unwrap();
        let temp = TempDir::new().unwrap();
        let run = temp.path();
        fs::create_dir(run.join("retouched")).unwrap();
        for id in ["a", "b"] {
            image::RgbImage::new(8, 4)
                .save(run.join(format!("retouched/{id}.jpg")))
                .unwrap();
        }
        let both = json!({"version":1, "items":[base_item("a"), base_item("b")]});
        write_manifest(run, &both);
        let mut state = ReviewState::new(run.to_owned(), load_manifest(run).unwrap());
        let a = ManualAdjustments {
            exposure: -0.5,
            ..Default::default()
        };
        let b = ManualAdjustments {
            tint: 25.0,
            ..Default::default()
        };
        state.set_adjustments(a);
        state.push_liquify(stroke, true);
        state.push_heal(repair.clone());
        state.next();
        assert!(state.adjustments().is_identity());
        assert!(!state.has_liquify());
        assert!(!state.has_heal());
        state.set_adjustments(b);
        state.push_liquify(stroke, true);
        state.push_liquify(stroke, true);
        state.push_heal(repair.clone());
        state.push_heal(repair.clone());
        state.prev();
        assert_eq!(state.adjustments(), a);
        state.undo_liquify();
        assert!(!state.has_liquify());
        assert_eq!(state.sessions[0].edits.heal.strokes, [repair]);
        state.push_liquify(stroke, true);
        write_manifest(run, &json!({"version":1, "items":[base_item("b")]}));
        state.refresh().unwrap();
        assert_eq!(state.adjustments(), b);
        write_manifest(run, &both);
        state.refresh().unwrap();
        assert_eq!(state.current_index(), 1);
        assert_eq!(state.adjustments(), b);
        state.undo_liquify();
        assert!(state.has_liquify());
        state.undo_heal();
        assert!(state.has_heal());
        state.prev();
        assert!(state.adjustments().is_identity());
        assert!(!state.has_liquify());
        assert!(!state.has_heal());
        state.next();
        state.reset_liquify();
        assert!(!state.has_liquify());
        assert!(state.has_heal());
        state.reset_heal();
        assert!(!state.has_heal());
        assert_eq!(state.adjustments(), b);
    }

    #[test]
    fn refresh_clamps_removed_selection_and_handles_empty_lists() {
        let temp = TempDir::new().unwrap();
        let run = temp.path();
        let failed = |id: &str| json!({"id": id, "source": id, "status": "failed", "target": null});
        let mut state = ReviewState::new(run.to_path_buf(), vec![]);
        write_manifest(
            run,
            &json!({"version": 1, "items": [failed("a"), failed("b"), failed("c")]}),
        );
        state.refresh().unwrap();
        state.next();
        state.next();
        state.reject_current();

        write_manifest(
            run,
            &json!({"version": 1, "items": [failed("a"), failed("b")]}),
        );
        state.refresh().unwrap();
        assert_eq!(state.current_index(), 1);
        assert_eq!(state.current_item().unwrap().item.id, "b");
        assert_eq!(state.undecided_count(), 2);

        write_manifest(run, &json!({"version": 1, "items": []}));
        state.refresh().unwrap();
        assert_eq!(state.current_index(), 0);
        assert!(state.current_item().is_none());
        assert_eq!(state.undecided_count(), 0);

        write_manifest(run, &json!({"version": 1, "items": [failed("c")]}));
        state.refresh().unwrap();
        assert_eq!(state.current_decision(), None);
        assert_eq!(state.undecided_count(), 1);
    }

    #[test]
    fn refresh_keeps_session_on_missing_manifest_or_unsafe_target() {
        let temp = TempDir::new().unwrap();
        let run = temp.path();
        fs::create_dir(run.join("retouched")).unwrap();
        image::RgbImage::new(8, 4)
            .save(run.join("retouched/a.jpg"))
            .unwrap();
        write_manifest(run, &json!({"version": 1, "items": [base_item("a")]}));
        let mut state = ReviewState::new(run.to_path_buf(), load_manifest(run).unwrap());
        export_current(&mut state).unwrap();

        fs::remove_file(run.join(MANIFEST_FILE)).unwrap();
        assert!(state.refresh().is_err());
        assert!(!run.join(MANIFEST_FILE).exists());
        fs::write(run.join(MANIFEST_FILE), b"{").unwrap();
        assert!(state.refresh().is_err());
        write_manifest(
            run,
            &json!({"version": 1, "items": [base_item("a"), base_item("a")]}),
        );
        assert!(state.refresh().is_err());
        let mut unsafe_item = base_item("b");
        unsafe_item["target"] = json!("../outside.jpg");
        write_manifest(
            run,
            &json!({"version": 1, "items": [base_item("a"), unsafe_item]}),
        );
        let error = state.refresh().unwrap_err();
        assert!(error.to_string().contains("item b"));
        assert_eq!(state.len(), 1);
        assert_eq!(state.current_item().unwrap().item.id, "a");
        assert_eq!(state.current_decision(), Some(Decision::Accept));
    }

    #[test]
    fn missing_history_does_not_mask_invalid_paths_at_startup_or_on_refresh() {
        let dir = TempDir::new().unwrap();
        let run = dir.path();
        let mut missing = base_item("old");
        missing["target"] = json!("moved/old.jpg");
        write_manifest(run, &json!({"version": 1, "items":[missing]}));
        let mut state = ReviewState::load(run).unwrap();
        assert_eq!(state.unavailable_count(), 1);
        for key in ["target", "before_thumb", "after_thumb", "recipe"] {
            let mut bad = base_item("bad");
            bad[key] = json!("../escape.jpg");
            write_manifest(run, &json!({"version": 1, "items":[missing, bad]}));
            assert!(ReviewState::load(run).is_err());
            assert!(state.refresh().is_err());
            assert_eq!(state.len(), 1);
            assert_eq!(state.current_item().unwrap().item.id, "old");
        }
    }

    #[cfg(unix)]
    #[test]
    fn source_aliases_resolve_to_the_same_photo_but_retargeting_is_quarantined() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        let run = dir.path();
        let source = run.join("original.raw");
        let alias = run.join("alias.raw");
        fs::write(&source, b"one").unwrap();
        symlink(&source, &alias).unwrap();
        let save = |source: &Path, target: &str| {
            fs::write(run.join(target), b"photo").unwrap();
            write_manifest(
                run,
                &json!({"version":1, "items":[
                    {"id":"a","source":source,"target":target,"status":"ok"}
                ]}),
            );
        };
        save(&source, "first.jpg");
        let mut state = ReviewState::load(run).unwrap();
        state.reject_current();
        save(&alias, "second.jpg");
        state.refresh().unwrap();
        assert_eq!(state.current_decision(), Some(Decision::Reject));
        fs::remove_file(&alias).unwrap();
        fs::write(&alias, b"two").unwrap();
        state.refresh().unwrap();
        assert_eq!(state.current_decision(), None);
        assert_eq!(state.sessions[0].pending.len(), 1);
    }

    #[test]
    fn conflicting_targets_disable_all_related_jobs_on_load_and_refresh() {
        use i18n::{I18n, Lang};
        let temp = TempDir::new().unwrap();
        let run = temp.path();
        fs::create_dir(run.join("retouched")).unwrap();
        for id in ["a", "safe"] {
            image::RgbImage::new(8, 4)
                .save(run.join(format!("retouched/{id}.jpg")))
                .unwrap();
        }
        write_manifest(run, &json!({"version": 1, "items": [base_item("a")]}));
        let mut state = ReviewState::new(run.into(), load_manifest(run).unwrap());
        export_current(&mut state).unwrap();
        let mut duplicate = base_item("b");
        duplicate["target"] = json!("retouched/a.jpg");
        let mut alias = base_item("c");
        alias["target"] = json!("./retouched/./a.jpg");
        write_manifest(
            run,
            &json!({"version": 1, "items": [
                base_item("a"), duplicate, alias, base_item("safe")
            ]}),
        );
        state.refresh().unwrap();
        let cold = ReviewState::new(run.into(), load_manifest(run).unwrap());
        for mut state in [state, cold] {
            assert_eq!(state.accepted_count(), 0);
            for _ in 0..3 {
                let item = state.current_item().unwrap();
                assert!(!item.can_accept());
                for lang in Lang::ALL {
                    let error = item.target_message(I18n::new(lang)).unwrap();
                    assert!(error.contains("a, b, c"), "{error}");
                }
                let error = state.job(jobs::Task::Score).unwrap_err();
                assert!(error.to_string().contains("a, b, c"));
                assert!(export_current(&mut state).is_err());
                assert_eq!(state.current_decision(), None);
                state.next();
            }
            assert!(state.job(jobs::Task::Score).is_ok());
            assert!(export_current(&mut state).unwrap().ends_with("safe.jpg"));
            assert_eq!(state.accepted_count(), 1);
        }
    }

    #[test]
    fn missing_history_cannot_export_a_replacement_even_with_a_cached_preview() {
        let temp = TempDir::new().unwrap();
        let run = temp.path().join("run");
        fs::create_dir_all(run.join("retouched")).unwrap();
        let first = run.join("retouched/0001.jpg");
        image::RgbImage::new(8, 4).save(&first).unwrap();
        fs::copy(&first, run.join("old-thumb.jpg")).unwrap();
        fs::write(first.with_extension("json"), b"{}").unwrap();
        let mut old = base_item("0001");
        old["after_thumb"] = json!("old-thumb.jpg");
        write_manifest(&run, &json!({"version":1, "items":[old]}));
        let mut state = ReviewState::new(run.clone(), load_manifest(&run).unwrap());
        fs::rename(first, temp.path().join("moved.jpg")).unwrap();
        let next = run.join("retouched/0001_1.jpg");
        image::RgbImage::from_pixel(8, 4, image::Rgb([0, 255, 0]))
            .save(&next)
            .unwrap();
        let mut new = base_item("0002");
        new["target"] = json!("retouched/0001_1.jpg");
        write_manifest(&run, &json!({"version":1, "items":[old, new]}));
        state.refresh().unwrap();
        assert!(state.job(jobs::Task::Score).is_err());
        let dest = temp.path().join("out");
        assert!(state.job(jobs::Task::Export(dest.clone())).is_err());
        assert!(!dest.exists());
        assert_eq!(state.current_decision(), None);
        state.next();
        let job = state.job(jobs::Task::Export(dest.clone())).unwrap();
        let result = job.execute(&mut None, || false);
        state.finish(job, result).unwrap();
        assert_eq!(
            fs::read(dest.join("0001_1.jpg")).unwrap(),
            fs::read(next).unwrap()
        );
        assert_eq!(state.current_decision(), Some(Decision::Accept));
    }

    #[cfg(unix)]
    #[test]
    fn aliases_conflict_but_dangling_and_escaping_links_still_abort_refresh() {
        use std::os::unix::fs::symlink;
        let temp = TempDir::new().unwrap();
        let run = temp.path().join("run");
        let dir = run.join("retouched");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.jpg"), b"photo").unwrap();
        symlink("a.jpg", dir.join("b.jpg")).unwrap();
        fs::hard_link(dir.join("a.jpg"), dir.join("c.jpg")).unwrap();
        write_manifest(
            &run,
            &json!({"version":1, "items":[base_item("a"),base_item("b"),base_item("c")]}),
        );
        let mut state = ReviewState::new(run.clone(), load_manifest(&run).unwrap());
        assert!(state.items.iter().all(|item| !item.can_accept()));
        fs::remove_file(dir.join("b.jpg")).unwrap();
        symlink("absent.jpg", dir.join("b.jpg")).unwrap();
        assert!(state.refresh().is_err());
        fs::remove_file(dir.join("b.jpg")).unwrap();
        symlink(temp.path().join("absent.jpg"), dir.join("b.jpg")).unwrap();
        assert!(state.refresh().is_err());
        fs::rename(&dir, temp.path().join("moved")).unwrap();
        state.refresh().unwrap();
        assert!(
            state
                .items
                .iter()
                .all(|item| item.isolated == Some(IsolatedTarget::Missing))
        );
    }

    #[test]
    fn failed_status_and_bad_targets_cannot_be_accepted() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("retouched")).unwrap();
        image::RgbImage::new(8, 4)
            .save(temp.path().join("retouched/0001.jpg"))
            .unwrap();

        let mut failed = base_item("0001");
        failed["status"] = json!("failed");
        failed["error"] = json!("retouch failed");
        let mut missing = base_item("0002");
        missing["target"] = json!("retouched/missing.jpg");
        let mut escaping = base_item("0003");
        escaping["target"] = json!("../outside.jpg");
        write_manifest(
            temp.path(),
            &json!({"version": 1, "items": [failed, missing, escaping]}),
        );

        let items = load_manifest(temp.path()).unwrap();
        assert!(!items[0].can_accept());
        assert!(!items[1].can_accept());
        assert!(!items[2].can_accept());
        assert!(items[1].target_error.is_some());
        assert!(items[2].target_error.is_some());

        let mut state = ReviewState::new(temp.path().to_path_buf(), items);
        assert!(export_current(&mut state).is_err());
        state.next();
        assert!(export_current(&mut state).is_err());
        state.next();
        assert!(export_current(&mut state).is_err());
        assert_eq!(state.accepted_count(), 0);
    }

    #[test]
    fn export_rechecks_target_after_startup() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("retouched")).unwrap();
        let target = temp.path().join("retouched/0001.jpg");
        image::RgbImage::new(8, 4).save(&target).unwrap();
        write_manifest(
            temp.path(),
            &json!({"version": 1, "items": [base_item("0001")]}),
        );
        let items = load_manifest(temp.path()).unwrap();
        assert!(items[0].can_accept());
        let mut state = ReviewState::new(temp.path().to_path_buf(), items);

        fs::remove_file(target).unwrap();
        assert!(export_current(&mut state).is_err());
        assert_eq!(state.accepted_count(), 0);
    }

    #[test]
    fn resolves_review_target_and_rejects_invalid_paths() {
        let temp = TempDir::new().unwrap();
        let run = temp.path().join("run");
        fs::create_dir_all(run.join("retouched")).unwrap();
        let target = run.join("retouched/0001.jpg");
        image::RgbImage::new(8, 4).save(&target).unwrap();

        let resolved = crate::target::resolve_review_target(&run, "retouched/0001.jpg").unwrap();
        assert_eq!(resolved, fs::canonicalize(&target).unwrap());
        assert!(resolved.is_absolute());

        assert!(crate::target::resolve_review_target(&run, "").is_err());
        assert!(crate::target::resolve_review_target(&run, "/tmp/0001.jpg").is_err());
        assert!(crate::target::resolve_review_target(&run, "../0001.jpg").is_err());
        assert!(crate::target::resolve_review_target(&run, "retouched/../0001.jpg").is_err());
        assert!(crate::target::resolve_review_target(&run, "retouched/missing.jpg").is_err());
        assert!(crate::target::resolve_review_target(&run, "retouched").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn review_target_rejects_symlink_escape_and_allows_internal_links() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().unwrap();
        let run = temp.path().join("run");
        fs::create_dir_all(&run).unwrap();
        image::RgbImage::new(8, 4)
            .save(run.join("real.jpg"))
            .unwrap();
        symlink("real.jpg", run.join("inside.jpg")).unwrap();

        let resolved = crate::target::resolve_review_target(&run, "inside.jpg").unwrap();
        assert_eq!(resolved, fs::canonicalize(run.join("real.jpg")).unwrap());

        let outside = temp.path().join("outside.jpg");
        fs::write(&outside, b"outside").unwrap();
        symlink(&outside, run.join("outside-link.jpg")).unwrap();
        let error = crate::target::resolve_review_target(&run, "outside-link.jpg").unwrap_err();
        assert!(format!("{error:#}").contains("escapes"), "{error:#}");
    }

    #[test]
    fn recipe_summary_shows_missing_values_without_panicking() {
        let temp = TempDir::new().unwrap();
        let mut item = base_item("0001");
        item.as_object_mut().unwrap().remove("alpha");
        write_manifest(temp.path(), &json!({"version": 1, "items": [item]}));
        let items = load_manifest(temp.path()).unwrap();
        let summary = items[0].item.recipe_summary();
        assert!(summary.contains("alpha=—"), "{summary}");
        assert!(summary.contains("beauty=0.50"), "{summary}");
    }
}

mod cli;

pub use cli::{Args, run};
