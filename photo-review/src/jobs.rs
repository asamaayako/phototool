//! Full-resolution work. Only a validated manifest target enters this pipeline.
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, bail, ensure};
use cp_dedup::{CopyOutcome, copy_dedup_verified};
use image::{DynamicImage, RgbImage, codecs::jpeg::JpegEncoder};
use photo_rate::model::AestheticModel;

use crate::{Edits, ReviewState, TargetRevision, resolve_review_target};

#[derive(Debug)]
pub(crate) enum Task {
    Score,
    Export(PathBuf),
}

#[derive(Debug, Clone)]
pub(crate) enum CompletionDetail {
    Score(f32),
    Export { path: PathBuf, outcome: CopyOutcome },
}

#[derive(Debug, Clone)]
pub(crate) struct CompletionNotice {
    pub(crate) id: String,
    pub(crate) detail: CompletionDetail,
}

impl Task {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Score => "Scoring after",
            Self::Export(_) => "Exporting",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Job {
    run: PathBuf,
    id: String,
    target: String,
    revision: TargetRevision,
    edits: Edits,
    task: Task,
}

pub(crate) enum Output {
    Score(f32),
    Export(PathBuf, CopyOutcome),
}

impl ReviewState {
    pub(crate) fn job(&self, task: Task) -> Result<Job> {
        let review = self.current_item().context("No image selected")?;
        ensure!(
            review.can_accept(),
            "Item {} has no usable target",
            review.item.id
        );
        Ok(Job {
            run: self.run_dir.clone(),
            id: review.item.id.clone(),
            target: review.item.target.clone().context("Missing target")?,
            revision: self.sessions[self.current]
                .revision
                .clone()
                .context("Missing target revision")?,
            edits: self.sessions[self.current].edits.clone(),
            task,
        })
    }

    // Return a visible notice for completed work that no longer describes the selection.
    pub(crate) fn finish(
        &mut self,
        job: Job,
        result: Result<Output>,
    ) -> Result<Option<CompletionNotice>> {
        let same_target = self.current_item().is_some_and(|item| {
            item.item.id == job.id
                && item.item.target.as_ref() == Some(&job.target)
                && self.sessions[self.current].revision.as_ref() == Some(&job.revision)
        });
        // A file can also be replaced while the worker is decoding or scoring it.
        let changed = same_target
            && (result.as_ref().is_err_and(|e| e.is::<TargetChanged>())
                || job.check_target().is_err());
        if changed {
            let session = &mut self.sessions[self.current];
            session.invalidate_results();
            session.needs_reload = true;
            let item = &mut self.items[self.current];
            item.target_path = None;
            item.target_error = Some(TargetChanged.to_string());
        }
        if !same_target || changed || self.sessions[self.current].edits != job.edits {
            let detail = match result
                .with_context(|| format!("{} failed for item {}", job.task.label(), job.id))?
            {
                Output::Score(raw) => CompletionDetail::Score(raw),
                Output::Export(path, outcome) => CompletionDetail::Export { path, outcome },
            };
            return Ok(Some(CompletionNotice { id: job.id, detail }));
        }
        let session = &mut self.sessions[self.current];
        if result.is_err() {
            match job.task {
                Task::Score => session.score = None,
                Task::Export(_) => session.export = None,
            }
        }
        match result.with_context(|| format!("{} failed", job.task.label()))? {
            Output::Score(raw) => session.score = Some(raw),
            Output::Export(path, outcome) => {
                session.export = Some((path, outcome));
                session.decision = Some(crate::Decision::Accept);
            }
        }
        Ok(None)
    }
}

#[derive(Debug)]
struct TargetChanged;

impl std::fmt::Display for TargetChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Target changed or is unavailable. Press F5 to reload the run.")
    }
}

impl std::error::Error for TargetChanged {}

impl Job {
    fn check_target(&self) -> Result<()> {
        let revision = resolve_review_target(&self.run, &self.target)
            .and_then(|path| TargetRevision::read(&path))
            .context(TargetChanged)?;
        ensure!(revision == self.revision, TargetChanged);
        Ok(())
    }

    pub fn execute(
        &self,
        model: &mut Option<Result<AestheticModel>>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Output> {
        self.execute_with_scorer(cancelled, |after| {
            // ORT only allows one environment per process. Cache a failed
            // initialization too, since it may have already created the environment.
            let raw = model
                .get_or_insert_with(|| AestheticModel::new(None))
                .as_mut()
                .map_err(|error| anyhow::anyhow!("Cannot initialize NIMA: {error:#}"))?
                .score(&DynamicImage::ImageRgb8(after))
                .context("NIMA inference failed")?
                .score;
            Ok(raw)
        })
    }

    fn execute_with_scorer(
        &self,
        cancelled: impl Fn() -> bool,
        score: impl FnOnce(RgbImage) -> Result<f32>,
    ) -> Result<Output> {
        ensure!(!cancelled(), "Cancelled");
        self.check_target()?;
        let target = &self.revision.path;
        if let Task::Export(dest) = &self.task
            && self.edits.is_identity()
        {
            // Validate with the JPEG decoder regardless of the file extension.
            image::ImageReader::with_format(
                std::io::BufReader::new(File::open(target)?),
                image::ImageFormat::Jpeg,
            )
            .decode()
            .with_context(|| format!("Cannot decode JPEG {}", target.display()))?;
            ensure!(!cancelled(), "Cancelled");
            self.check_target()?;
            let dest = export_directory(&self.run, dest)?;
            let (path, outcome) =
                copy_dedup_verified(target, &dest, false).context("Cannot copy original JPEG")?;
            return Ok(Output::Export(path, outcome));
        }
        let decoded =
            image::open(target).with_context(|| format!("Cannot decode {}", target.display()))?;
        ensure!(!cancelled(), "Cancelled");
        let adjusted = self.edits.render(decoded.into_rgb8());
        ensure!(!cancelled(), "Cancelled");
        self.check_target()?;
        match &self.task {
            Task::Score => score(adjusted).map(Output::Score),
            Task::Export(dest) => {
                let dest = export_directory(&self.run, dest)?;
                let file = stage_jpeg(&adjusted, &dest, &cancelled)?;
                self.check_target()?;
                ensure!(!cancelled(), "Cancelled");
                let (path, outcome) = cp_dedup::publish_staged(file, target)
                    .context("Cannot publish adjusted JPEG")?;
                Ok(Output::Export(path, outcome))
            }
        }
    }
}

// Resolve the existing ancestor *before* mkdir, including symlinks. Rebuild
// missing components under that ancestor without traversing unresolved "..".
fn export_directory(run: &Path, dest: &Path) -> Result<PathBuf> {
    ensure!(!dest.as_os_str().is_empty(), "Choose an output directory");
    let root = run.canonicalize()?;
    let absolute = std::env::current_dir()?.join(dest);
    let mut ancestor = absolute.as_path();
    let mut missing = Vec::new();
    while !ancestor.try_exists()? {
        missing.push(ancestor.file_name().context("Invalid output directory")?);
        ancestor = ancestor
            .parent()
            .context("Missing output directory parent")?;
    }
    let mut directory = ancestor.canonicalize()?;
    if directory.starts_with(&root) {
        bail!("Output directory must be outside the run directory");
    }
    for name in missing.into_iter().rev() {
        directory.push(name);
    }
    fs::create_dir_all(&directory)
        .with_context(|| format!("Cannot create output directory {}", directory.display()))?;
    let directory = directory.canonicalize()?;
    ensure!(!directory.starts_with(root), "Unsafe output directory");
    Ok(directory)
}

// Check for cancellation on buffered writes, keeping the encoder's hot loop cheap.
struct StageWriter<'a> {
    file: &'a mut tempfile::NamedTempFile,
    cancelled: &'a dyn Fn() -> bool,
}

impl Write for StageWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if (self.cancelled)() {
            return Err(std::io::Error::other("Cancelled"));
        }
        self.file.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn stage_jpeg(
    image: &RgbImage,
    dest: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<tempfile::NamedTempFile> {
    // Even a hard kill during encoding can only leave a hidden .part file.
    let mut file = tempfile::Builder::new()
        .prefix(".photo-review-")
        .suffix(".part")
        .tempfile_in(dest)
        .context("Cannot stage JPEG in output directory")?;
    let mut writer = BufWriter::new(StageWriter {
        file: &mut file,
        cancelled,
    });
    JpegEncoder::new_with_quality(&mut writer, 95)
        .encode_image(image)
        .context("Cannot encode adjusted JPEG")?;
    writer.flush()?;
    drop(writer);
    Ok(file)
}

// One thread owns the lazy model and its ORT environment for the entire window.
pub(crate) struct Worker {
    pub requests: Sender<Job>,
    pub results: Receiver<(Job, Result<Output>)>,
    thread: JoinHandle<()>,
}

impl Worker {
    pub fn start(closing: Arc<AtomicBool>) -> Result<Self> {
        let (requests, jobs) = mpsc::channel::<Job>();
        let (completed, results) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("photo-review".into())
            .spawn(move || {
                let mut model = None;
                for job in jobs {
                    let result = job.execute(&mut model, || closing.load(Ordering::Relaxed));
                    if completed.send((job, result)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            requests,
            results,
            thread,
        })
    }

    pub fn shutdown(self) {
        drop(self.requests);
        let _ = self.thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Decision, ManualAdjustments, heal::Stroke, liquify::Push, load_manifest};
    use eframe::egui::pos2;
    use image::Rgb;
    use tempfile::TempDir;

    fn example() -> (TempDir, ReviewState) {
        let temp = TempDir::new().unwrap();
        let run = temp.path().join("run");
        fs::create_dir(&run).unwrap();
        let image = RgbImage::from_fn(640, 360, |x, y| Rgb([(x / 3) as u8, (y / 2) as u8, 90]));
        image.save(run.join("after.jpg")).unwrap();
        fs::write(
            run.join("manifest.json"),
            br#"{"version":1,"items":[
            {"id":"1","source":"missing.raw","status":"ok","target":"after.jpg",
             "before_thumb":"missing.jpg","after_thumb":"missing.jpg","nima_after":0},
            {"id":"2","source":"other.raw","status":"failed"}
        ]}"#,
        )
        .unwrap();
        let items = load_manifest(&run).unwrap();
        (temp, ReviewState::new(run, items))
    }

    fn edits() -> ManualAdjustments {
        ManualAdjustments {
            exposure: 1.0,
            sharpness: 30.0,
            ..Default::default()
        }
    }

    fn push() -> Push {
        Push::new(pos2(0.42, 0.52), pos2(0.56, 0.48), 0.18, 0.85).unwrap()
    }

    fn spot() -> Stroke {
        Stroke::new(pos2(0.51, 0.5), pos2(0.54, 0.5), 0.055, 0.9).unwrap()
    }

    fn export(state: &mut ReviewState, dest: &Path) -> Result<(PathBuf, CopyOutcome)> {
        let job = state.job(Task::Export(dest.to_owned()))?;
        let result = job.execute(&mut None, || false);
        state.finish(job, result)?;
        Ok(state.sessions[0].export.clone().unwrap())
    }

    #[test]
    fn score_and_export_share_full_size_global_then_liquify_then_heal_pixels() {
        let (temp, mut state) = example();
        let dest = temp.path().join("out");
        let source = state.run_dir.join("after.jpg");
        let original = fs::read(&source).unwrap();
        let base = image::open(&source).unwrap().into_rgb8();
        // Edit in reverse order. Rendering must still apply Heal last.
        state.push_heal(spot());
        state.push_liquify(push(), true);
        for adjustments in [ManualAdjustments::default(), edits()] {
            state.set_adjustments(adjustments);
            let global = adjustments.apply(base.clone());
            let warped = state.sessions[0]
                .edits
                .liquify
                .prepare(global.clone())
                .into_image();
            assert_ne!(warped, global);
            let mut expected = warped.clone();
            spot().apply(&mut expected);
            assert_ne!(expected, warped);
            let job = state.job(Task::Score).unwrap();
            let result = job.execute_with_scorer(
                || false,
                |pixels| {
                    assert_eq!(pixels.dimensions(), (640, 360));
                    assert_eq!(pixels, expected);
                    Ok(4.6)
                },
            );
            state.finish(job, result).unwrap();
            assert_eq!(state.sessions[0].score, Some(4.6));
            let (path, outcome) = export(&mut state, &dest).unwrap();
            assert_eq!(outcome, CopyOutcome::Copied);
            assert_eq!(
                path.file_name().unwrap(),
                if adjustments.is_identity() {
                    "after.jpg"
                } else {
                    "after_1.jpg"
                }
            );
            let mut bytes = Vec::new();
            JpegEncoder::new_with_quality(&mut bytes, 95)
                .encode_image(&expected)
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(
                export(&mut state, &dest).unwrap(),
                (path, CopyOutcome::Skipped)
            );
        }
        assert_eq!(fs::read(source).unwrap(), original);
        state.reset_liquify();
        state.set_adjustments(ManualAdjustments::default());
        assert!(!state.sessions[0].edits.is_identity());
        let (healed, outcome) = export(&mut state, &dest).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        assert_ne!(fs::read(&healed).unwrap(), original);
        assert_eq!(
            export(&mut state, &dest).unwrap(),
            (healed, CopyOutcome::Skipped)
        );
        state.reset_heal();
        assert!(state.sessions[0].edits.is_identity());
        let (path, outcome) = export(&mut state, &dest).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(
            export(&mut state, &dest).unwrap(),
            (path, CopyOutcome::Skipped)
        );
    }

    #[test]
    fn heal_changes_invalidate_scores_and_exports_without_touching_other_edits() {
        let (_temp, mut state) = example();
        state.set_adjustments(edits());
        state.push_liquify(push(), true);
        let other_edits = state.sessions[0].edits.clone();
        let add = |state: &mut ReviewState| state.push_heal(spot());
        let extend = |state: &mut ReviewState| {
            state.extend_heal(pos2(0.54, 0.5), pos2(0.58, 0.6));
        };
        let changes: [fn(&mut ReviewState); 5] = [
            add,
            extend,
            add,
            ReviewState::undo_heal,
            ReviewState::reset_heal,
        ];
        for change in changes {
            let old_score = state.job(Task::Score).unwrap();
            let old_export = state.job(Task::Export("unused".into())).unwrap();
            state.sessions[0].score = Some(4.5);
            state.sessions[0].export = Some(("earlier.jpg".into(), CopyOutcome::Copied));
            change(&mut state);
            assert!(state.sessions[0].score.is_none() && state.sessions[0].export.is_none());
            assert!(
                state
                    .finish(old_score, Ok(Output::Score(4.0)))
                    .unwrap()
                    .is_some()
            );
            let stale = Ok(Output::Export("stale.jpg".into(), CopyOutcome::Copied));
            assert!(state.finish(old_export, stale).unwrap().is_some());
            assert_eq!(state.current_decision(), None);
            assert_eq!(state.adjustments(), other_edits.adjustments);
            assert_eq!(state.sessions[0].edits.liquify, other_edits.liquify);
        }
        assert_eq!(state.sessions[0].edits, other_edits);
    }

    #[test]
    fn stroke_undo_and_reset_invalidate_results_and_stale_jobs_cannot_accept() {
        let (_temp, mut state) = example();
        let old_score = state.job(Task::Score).unwrap();
        let old_export = state.job(Task::Export("unused".into())).unwrap();
        state.push_liquify(push(), true);
        assert!(
            state
                .finish(old_score, Ok(Output::Score(4.0)))
                .unwrap()
                .is_some()
        );
        let result = Ok(Output::Export("stale.jpg".into(), CopyOutcome::Copied));
        assert!(state.finish(old_export, result).unwrap().is_some());
        assert_eq!(state.current_decision(), None);
        assert!(state.sessions[0].score.is_none() && state.sessions[0].export.is_none());

        for edit in [ReviewState::undo_liquify, ReviewState::reset_liquify] {
            state.push_liquify(push(), true);
            state.sessions[0].score = Some(4.2);
            state.sessions[0].export = Some(("previous.jpg".into(), CopyOutcome::Copied));
            edit(&mut state);
            assert!(state.sessions[0].score.is_none() && state.sessions[0].export.is_none());
        }
        assert!(!state.has_liquify());
    }

    #[test]
    fn export_is_lazy_full_size_and_deduplicated() {
        let (temp, mut state) = example();
        let dest = temp.path().join("new/output");
        let original = state.run_dir().join("after.jpg");
        let bytes = fs::read(&original).unwrap();
        state.job(Task::Export(dest.clone())).unwrap();
        assert!(!dest.exists());
        assert_eq!(state.current_decision(), None);
        let (path, outcome) = export(&mut state, &dest).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        assert_eq!(path, dest.canonicalize().unwrap().join("after.jpg"));
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            fs::metadata(&original).unwrap().modified().unwrap()
        );
        assert_eq!(state.current_decision(), Some(Decision::Accept));
        assert_eq!(
            export(&mut state, &dest).unwrap(),
            (path.clone(), CopyOutcome::Skipped)
        );
        state.set_adjustments(edits());
        assert!(state.sessions[0].export.is_none());
        let (adjusted, outcome) = export(&mut state, &dest).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        assert_eq!(adjusted, path.with_file_name("after_1.jpg"));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read(&original).unwrap(), bytes);
        let rgb = image::open(adjusted).unwrap().into_rgb8();
        assert_eq!(rgb.dimensions(), (640, 360));
        assert!(rgb[(300, 200)][0] > 120);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 2);
        assert_eq!(state.current_index(), 0);
    }

    #[test]
    fn identity_export_preserves_different_bytes_with_matching_size_and_mtime() {
        let (temp, mut state) = example();
        let dest = temp.path().join("output");
        fs::create_dir(&dest).unwrap();
        let original = state.run_dir().join("after.jpg");
        let bytes = fs::read(&original).unwrap();
        let mut different = bytes.clone();
        *different.last_mut().unwrap() ^= 1;
        let existing = dest.join("after.jpg");
        let mut file = File::create(&existing).unwrap();
        file.write_all(&different).unwrap();
        file.set_modified(fs::metadata(&original).unwrap().modified().unwrap())
            .unwrap();
        drop(file);

        let (path, outcome) = export(&mut state, &dest).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        assert_eq!(path, dest.canonicalize().unwrap().join("after_1.jpg"));
        assert_eq!(fs::read(existing).unwrap(), different);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn repeated_adjusted_export_reuses_the_full_size_jpeg() {
        let (temp, mut state) = example();
        let dest = temp.path().join("output");
        state.set_adjustments(edits());
        let (path, outcome) = export(&mut state, &dest).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        assert_eq!(path, dest.canonicalize().unwrap().join("after.jpg"));
        assert_eq!(image::image_dimensions(&path).unwrap(), (640, 360));

        // Force a different mtime even on filesystems with coarse timestamps.
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        assert_eq!(
            export(&mut state, &dest).unwrap(),
            (path, CopyOutcome::Skipped)
        );
        assert!(!dest.join("after_1.jpg").exists());
        assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
    }

    #[test]
    fn identity_export_rejects_corrupt_jpeg_and_non_image_before_creating_destination() {
        let (temp, mut state) = example();
        let dest = temp.path().join("out");
        let mut png = std::io::Cursor::new(Vec::new());
        RgbImage::new(10, 5)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        for invalid in [
            b"\xff\xd8\xff\xe0\x00\x10JFIF".as_slice(),
            b"not a photo",
            png.get_ref().as_slice(),
        ] {
            fs::write(state.run_dir().join("after.jpg"), invalid).unwrap();
            state.refresh().unwrap();
            let error = export(&mut state, &dest).unwrap_err();
            assert!(format!("{error:#}").contains("Cannot decode JPEG"));
            assert!(!dest.exists());
            assert_eq!(state.accepted_count(), 0);
        }
    }

    #[test]
    fn cancellation_during_encoding_removes_partial_stage_and_never_accepts() {
        let (temp, mut state) = example();
        state.set_adjustments(edits());
        let dest = temp.path().join("out");
        let job = state.job(Task::Export(dest.clone())).unwrap();
        let interrupted = std::cell::Cell::new(false);
        let result = job.execute(&mut None, || {
            if let Ok(entries) = fs::read_dir(&dest) {
                for entry in entries {
                    let entry = entry.unwrap();
                    assert_eq!(entry.path().extension().unwrap(), "part");
                    if entry.metadata().unwrap().len() > 0 {
                        interrupted.set(true);
                    }
                }
            }
            interrupted.get()
        });
        assert!(interrupted.get());
        let error = state.finish(job, result).unwrap_err();
        assert!(format!("{error:#}").contains("Cancelled"));
        assert_eq!(state.accepted_count(), 0);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    }

    #[test]
    fn failed_exports_do_not_accept_or_write_inside_run() {
        let (temp, mut state) = example();
        let run = state.run_dir.clone();
        let outside_file = temp.path().join("file");
        fs::write(&outside_file, b"keep").unwrap();
        for path in [&run, &run.join("sub/dir"), &outside_file, Path::new("")] {
            assert!(export(&mut state, path).is_err());
        }
        #[cfg(unix)]
        {
            let alias = temp.path().join("link");
            std::os::unix::fs::symlink(&run, &alias).unwrap();
            assert!(export(&mut state, &alias.join("sub")).is_err());
        }
        assert_eq!(state.current_decision(), None);
        assert!(!run.join("sub").exists());
        assert_eq!(fs::read(outside_file).unwrap(), b"keep");
    }

    #[test]
    fn stale_results_are_reported_without_changing_the_current_session() {
        let (_temp, mut state) = example();
        let old = state.job(Task::Score).unwrap();
        state.set_adjustments(edits());
        let notice = state.finish(old, Ok(Output::Score(4.0))).unwrap().unwrap();
        assert!(matches!(notice.detail, CompletionDetail::Score(raw) if raw == 4.0));
        let old = state.job(Task::Score).unwrap();
        state.set_adjustments(ManualAdjustments::default());
        let error = state
            .finish(old, Err(anyhow::anyhow!("broken worker")))
            .unwrap_err();
        assert!(format!("{error:#}").contains("broken worker"));
        state.set_adjustments(edits());
        assert!(state.sessions[0].score.is_none());
        let current = state.job(Task::Score).unwrap();
        state.finish(current, Ok(Output::Score(4.8))).unwrap();
        assert_eq!(state.sessions[0].score, Some(4.8));
        state.set_adjustments(ManualAdjustments::default());
        assert!(state.sessions[0].score.is_none());
        let old = state.job(Task::Export("unused".into())).unwrap();
        state.set_adjustments(edits());
        let notice = state
            .finish(
                old,
                Ok(Output::Export("old.jpg".into(), CopyOutcome::Copied)),
            )
            .unwrap()
            .unwrap();
        assert!(matches!(
            notice.detail,
            CompletionDetail::Export {
                path,
                outcome: CopyOutcome::Copied
            } if path.as_path() == Path::new("old.jpg")
        ));
        assert!(state.sessions[0].export.is_none());
        assert_eq!(state.accepted_count(), 0);
    }

    #[test]
    fn replacement_blocks_score_and_export_until_refresh() {
        for score in [true, false] {
            let (temp, mut state) = example();
            let dest = temp.path().join("out");
            let task = if score {
                Task::Score
            } else {
                Task::Export(dest.clone())
            };
            let old = state.job(task).unwrap();
            RgbImage::new(10, 5)
                .save(state.run_dir.join("after.jpg"))
                .unwrap();
            let mut model = None;
            let result = old.execute(&mut model, || false);
            let error = state.finish(old, result).unwrap_err();
            assert!(format!("{error:#}").contains("F5"));
            assert!(model.is_none());
            assert!(!dest.exists());
            assert!(state.job(Task::Score).is_err());
            state.refresh().unwrap();
            let (path, _) = export(&mut state, &dest).unwrap();
            assert_eq!(image::image_dimensions(path).unwrap(), (10, 5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn replacement_with_same_size_and_mtime_invalidates_completed_score() {
        let (_temp, mut state) = example();
        let original = state.run_dir.join("after.jpg");
        let other = state.run_dir.join("replacement.jpg");
        let job = state.job(Task::Score).unwrap();
        fs::copy(&original, &other).unwrap();
        File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(original.metadata().unwrap().modified().unwrap())
            .unwrap();
        fs::rename(other, original).unwrap();
        let notice = state.finish(job, Ok(Output::Score(4.8))).unwrap().unwrap();
        assert!(matches!(notice.detail, CompletionDetail::Score(raw) if raw == 4.8));
        assert!(state.sessions[0].score.is_none());
        assert!(!state.current_item().unwrap().can_accept());
    }

    #[test]
    fn decode_failure_is_reported_without_loading_nima() {
        let (_temp, mut state) = example();
        fs::write(state.run_dir().join("after.jpg"), b"bad").unwrap();
        state.refresh().unwrap();
        let job = state.job(Task::Score).unwrap();
        let mut model = None;
        let result = job.execute(&mut model, || false);
        assert!(model.is_none());
        let error = state.finish(job, result).unwrap_err();
        assert!(format!("{error:#}").contains("Cannot decode"));
        assert!(state.sessions[0].score.is_none());
    }

    #[test]
    #[ignore = "manual smoke with embedded NIMA"]
    fn synthetic_worker_smoke() {
        let (temp, mut state) = example();
        let worker = Worker::start(Arc::default()).unwrap();
        let run = |state: &mut ReviewState, task| {
            worker.requests.send(state.job(task).unwrap()).unwrap();
            let (job, result) = worker.results.recv().unwrap();
            state.finish(job, result).unwrap();
            state.sessions[0].score
        };
        let raw = run(&mut state, Task::Score).unwrap();
        state.set_adjustments(edits());
        let global = run(&mut state, Task::Score).unwrap();
        state.push_liquify(push(), true);
        state.push_heal(spot());
        let score = run(&mut state, Task::Score).unwrap();
        run(&mut state, Task::Export(temp.path().join("output")));
        eprintln!(
            "Original after {raw:.5}, sliders {global:.5}, sliders + Liquify + Heal {score:.5}, photo-rate {:.3}",
            photo_rate::spread_score(score)
        );
        assert!((1.0..=10.0).contains(&score));
        assert_ne!(score, raw);
        assert_ne!(score, global);
        assert_eq!(state.accepted_count(), 1);
        assert_eq!(
            image::image_dimensions(temp.path().join("output/after.jpg")).unwrap(),
            (640, 360)
        );
        worker.shutdown();
    }
}
