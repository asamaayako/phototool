//! Native photo-flow review with session-only edits and full-resolution export.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const MANIFEST_VERSION: u32 = 1;
pub const MANIFEST_FILE: &str = "manifest.json";

pub mod adjust;
mod app;
mod heal;
pub mod i18n;
mod jobs;
mod liquify;
use adjust::Edits;
pub use adjust::ManualAdjustments;
mod target;

pub use app::ReviewApp;
use target::{TargetRevision, resolve_review_target};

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
    pub target_path: Option<PathBuf>,
    pub target_error: Option<String>,
}

impl ReviewItem {
    fn new(run_dir: &Path, item: ManifestItem) -> Self {
        let (target_path, target_error) = match item.target.as_deref() {
            None => (None, Some("target is null".to_string())),
            Some(target) => match resolve_review_target(run_dir, target) {
                Ok(path) => (Some(path), None),
                Err(error) => (None, Some(format!("{error:#}"))),
            },
        };
        Self {
            item,
            target_path,
            target_error,
        }
    }

    pub fn can_accept(&self) -> bool {
        self.item.status == "ok" && self.target_path.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Accept,
    Reject,
}

#[derive(Debug, Clone, Default)]
struct Session {
    revision: Option<TargetRevision>,
    needs_reload: bool,
    decision: Option<Decision>,
    edits: Edits,
    score: Option<f32>,
    export: Option<(PathBuf, cp_dedup::CopyOutcome)>,
}

impl Session {
    fn load(item: &mut ReviewItem, previous: Option<&Self>) -> Self {
        let mut session = Self::default();
        if let Some(path) = &item.target_path {
            match TargetRevision::read(path) {
                Ok(revision) => session.revision = Some(revision),
                Err(error) => {
                    item.target_path = None;
                    item.target_error = Some(format!("Cannot inspect target: {error}"));
                }
            }
        }
        if let Some(previous) = previous {
            session.decision = previous.decision;
            session.edits = previous.edits.clone();
        }
        session
    }

    fn invalidate_results(&mut self) {
        self.score = None;
        self.export = None;
    }
}

/// 当前进程内的审阅状态。没有任何持久化副作用。
#[derive(Debug, Clone)]
pub struct ReviewState {
    run_dir: PathBuf,
    items: Vec<ReviewItem>,
    sessions: Vec<Session>,
    current: usize,
}

impl ReviewState {
    pub fn new(run_dir: PathBuf, mut items: Vec<ReviewItem>) -> Self {
        let sessions = items
            .iter_mut()
            .map(|item| Session::load(item, None))
            .collect();
        Self {
            run_dir,
            items,
            sessions,
            current: 0,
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
        self.sessions.get(self.current).and_then(|s| s.decision)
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
        }
    }

    fn push_liquify(&mut self, push: liquify::Push, start: bool) {
        if let Some(session) = self.sessions.get_mut(self.current) {
            session.edits.liquify.push(push, start);
            session.invalidate_results();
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
        }
    }

    fn reset_liquify(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && !session.edits.liquify.is_identity()
        {
            session.edits.liquify = Default::default();
            session.invalidate_results();
        }
    }

    fn push_heal(&mut self, stroke: heal::Stroke) {
        if let Some(session) = self.sessions.get_mut(self.current) {
            session.edits.heal.strokes.push(stroke);
            session.invalidate_results();
        }
    }

    fn extend_heal(&mut self, from: eframe::egui::Pos2, to: eframe::egui::Pos2) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && let Some(stroke) = session.edits.heal.strokes.last_mut()
            && stroke.extend(from, to)
        {
            session.invalidate_results();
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
        }
    }

    fn reset_heal(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.current)
            && !session.edits.heal.is_identity()
        {
            session.edits.heal = Default::default();
            session.invalidate_results();
        }
    }

    /// 重新读取当前 run，按 id 保留选择和决策。校验失败时保留原状态。
    pub fn refresh(&mut self) -> Result<()> {
        let mut items = load_manifest(&self.run_dir)?;
        // 启动时允许逐项展示 target 错误。刷新时若给出的路径未通过校验，
        // 则保留整份旧列表。失败项可以没有 target。
        let current = self
            .current_item()
            .and_then(|selected| items.iter().position(|it| it.item.id == selected.item.id))
            .unwrap_or_else(|| self.current.min(items.len().saturating_sub(1)));
        // A refresh can replace the target even under the same id. Keep
        // decisions and edits but discard results computed from old pixels.
        let sessions: HashMap<_, _> = self
            .items
            .iter()
            .zip(&self.sessions)
            .map(|(item, session)| (item.item.id.as_str(), session))
            .collect();
        let mut refreshed = Vec::with_capacity(items.len());
        for item in &mut items {
            let previous = sessions.get(item.item.id.as_str()).copied();
            refreshed.push(Session::load(item, previous));
            if let Some(error) = &item.target_error
                && item.item.target.is_some()
            {
                bail!("item {}: {error}", item.item.id);
            }
        }
        self.sessions = refreshed;
        self.items = items;
        self.current = current;
        Ok(())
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
        if !self.items.is_empty() {
            self.sessions[self.current].decision = Some(Decision::Reject);
        }
    }

    pub fn accepted_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| s.decision == Some(Decision::Accept))
            .count()
    }

    pub fn rejected_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| s.decision == Some(Decision::Reject))
            .count()
    }

    pub fn undecided_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| s.decision.is_none())
            .count()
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
    Ok(manifest
        .items
        .into_iter()
        .map(|item| ReviewItem::new(run_dir, item))
        .collect())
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
