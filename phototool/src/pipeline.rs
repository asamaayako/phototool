//! The three shell-script stages exposed by the launcher.
//!
//! The GUI deliberately runs the scripts themselves instead of duplicating
//! their pick/FIFO/dedup logic. Only argument construction and script-root
//! discovery live here so they can be tested without a window.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::form::{push_value, split_paths};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipelineError {
    DestinationWithoutRoot,
    DestinationWithoutFlow { root: String },
    InvalidUtf8 { path: String },
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DestinationWithoutRoot => f.write_str(
                "review destination was given, but no pick.sh/flow.sh/review.sh directory was found",
            ),
            Self::DestinationWithoutFlow { root } => write!(
                f,
                "review destination was given, but no rundata/flow or rundata/flow_* directory exists under {root}"
            ),
            Self::InvalidUtf8 { path } => {
                write!(f, "flow directory is not valid UTF-8: {path}")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineStage {
    Pick,
    Flow,
    Review,
}

impl PipelineStage {
    pub const ALL: [PipelineStage; 3] = [
        PipelineStage::Pick,
        PipelineStage::Flow,
        PipelineStage::Review,
    ];

    pub fn script_name(self) -> &'static str {
        match self {
            PipelineStage::Pick => "pick.sh",
            PipelineStage::Flow => "flow.sh",
            PipelineStage::Review => "review.sh",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PipelineForm {
    pub pick_sources: String,
    pub flow_inputs: String,
    pub flow_out: String,
    pub flow_jobs: String,
    pub flow_new_out: bool,
    pub flow_force: bool,
    pub flow_face_wb: bool,
    pub flow_verbose: bool,
    pub review_run: String,
    pub review_dest: String,
    pub review_state: String,
}

impl Default for PipelineForm {
    fn default() -> Self {
        Self {
            pick_sources: String::new(),
            flow_inputs: String::new(),
            flow_out: String::new(),
            flow_jobs: String::new(),
            flow_new_out: false,
            flow_force: false,
            flow_face_wb: true,
            flow_verbose: false,
            review_run: String::new(),
            review_dest: String::new(),
            review_state: String::new(),
        }
    }
}

impl PipelineForm {
    pub fn args(&self, stage: PipelineStage, root: Option<&Path>) -> Result<Vec<String>, String> {
        self.args_for_gui(stage, root)
            .map_err(|error| error.to_string())
    }

    pub fn args_for_gui(
        &self,
        stage: PipelineStage,
        root: Option<&Path>,
    ) -> Result<Vec<String>, PipelineError> {
        match stage {
            PipelineStage::Pick => Ok(split_paths(&self.pick_sources)),
            PipelineStage::Flow => {
                let mut args = split_paths(&self.flow_inputs);
                push_value(&mut args, "-o", &self.flow_out);
                if self.flow_new_out {
                    args.push("--new-out".to_owned());
                }
                if self.flow_force {
                    args.push("--force".to_owned());
                }
                if self.flow_verbose {
                    args.push("--verbose".to_owned());
                }
                if !self.flow_face_wb {
                    args.push("--no-face-wb".to_owned());
                }
                push_value(&mut args, "--jobs", &self.flow_jobs);
                Ok(args)
            }
            PipelineStage::Review => {
                let mut args = self.review_args(root)?;
                push_value(&mut args, "--state", &self.review_state);
                Ok(args)
            }
        }
    }

    fn review_args(&self, root: Option<&Path>) -> Result<Vec<String>, PipelineError> {
        let run = self.review_run.trim();
        let dest = self.review_dest.trim();
        if !run.is_empty() {
            let mut args = vec![run.to_owned()];
            if !dest.is_empty() {
                args.push(dest.to_owned());
            }
            return Ok(args);
        }
        if dest.is_empty() {
            return Ok(Vec::new());
        }
        let root = root.ok_or(PipelineError::DestinationWithoutRoot)?;
        let flow = latest_flow_dir(root).ok_or_else(|| PipelineError::DestinationWithoutFlow {
            root: root.display().to_string(),
        })?;
        let flow = flow.to_str().ok_or_else(|| PipelineError::InvalidUtf8 {
            path: flow.display().to_string(),
        })?;
        Ok(vec![flow.to_owned(), dest.to_owned()])
    }
}

fn latest_flow_dir(root: &Path) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(root.join("rundata")).ok()?.flatten() {
        let path = entry.path();
        let name = match path.file_name().and_then(|name| name.to_str()) {
            Some(name) => name,
            None => continue,
        };
        if name != "flow" && !name.starts_with("flow_") || !path.is_dir() {
            continue;
        }
        let modified = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .unwrap_or(UNIX_EPOCH);
        if best.as_ref().is_none_or(|(latest, _)| modified > *latest) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, path)| path)
}

pub fn find_script_root() -> Option<PathBuf> {
    if let Ok(executable) = std::env::current_exe()
        && let Some(parent) = executable.parent()
        && let Some(root) = find_script_root_from(parent)
    {
        return Some(root);
    }
    std::env::current_dir()
        .ok()
        .and_then(|cwd| find_script_root_from(&cwd))
}

fn find_script_root_from(start: &Path) -> Option<PathBuf> {
    for ancestor in start.ancestors() {
        if PipelineStage::ALL
            .iter()
            .all(|stage| ancestor.join(stage.script_name()).is_file())
        {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "phototool-pipeline-{tag}-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        root
    }

    #[test]
    fn flow_force_is_opt_in_and_keeps_default_face_white_balance() {
        let mut form = PipelineForm::default();
        assert!(!form.flow_force);
        assert!(form.flow_face_wb);
        assert!(form.args(PipelineStage::Flow, None).unwrap().is_empty());

        form.flow_force = true;
        assert_eq!(form.args(PipelineStage::Flow, None).unwrap(), ["--force"]);
    }

    #[test]
    fn flow_jobs_omits_whitespace_and_leaves_validation_to_cli() {
        let mut form = PipelineForm {
            flow_jobs: "  ".to_owned(),
            ..PipelineForm::default()
        };
        assert!(form.args(PipelineStage::Flow, None).unwrap().is_empty());
        form.flow_jobs = "17".to_owned();
        assert_eq!(
            form.args(PipelineStage::Flow, None).unwrap(),
            ["--jobs", "17"]
        );
    }

    #[test]
    fn form_arguments_keep_paths_and_flow_output() {
        let form = PipelineForm {
            pick_sources: "/tmp/a.ARW\n/tmp/card\n".to_owned(),
            flow_inputs: "/tmp/in one\n/tmp/in-two".to_owned(),
            flow_out: "runs/flow 1".to_owned(),
            flow_jobs: " 8 ".to_owned(),
            flow_new_out: true,
            flow_force: true,
            flow_face_wb: false,
            flow_verbose: true,
            review_run: "flow 2".to_owned(),
            review_dest: "favorites".to_owned(),
            review_state: "custom state.json".to_owned(),
        };
        assert_eq!(
            form.args(PipelineStage::Pick, None).unwrap(),
            ["/tmp/a.ARW", "/tmp/card"]
        );
        assert_eq!(
            form.args(PipelineStage::Flow, None).unwrap(),
            [
                "/tmp/in one",
                "/tmp/in-two",
                "-o",
                "runs/flow 1",
                "--new-out",
                "--force",
                "--verbose",
                "--no-face-wb",
                "--jobs",
                "8"
            ]
        );
        assert_eq!(
            form.args(PipelineStage::Review, None).unwrap(),
            ["flow 2", "favorites", "--state", "custom state.json"]
        );
    }

    #[test]
    fn state_override_alone_keeps_script_run_and_destination_defaults() {
        let form = PipelineForm {
            review_state: "saved.json".into(),
            ..Default::default()
        };
        assert_eq!(
            form.args(PipelineStage::Review, None).unwrap(),
            ["--state", "saved.json"]
        );
    }

    #[test]
    fn review_with_only_destination_uses_latest_flow_dir() {
        let root = temp_root("latest");
        std::fs::create_dir_all(root.join("rundata").join("flow_7")).expect("create flow dir");
        let form = PipelineForm {
            review_dest: "favorites".to_owned(),
            ..PipelineForm::default()
        };
        let args = form.args(PipelineStage::Review, Some(&root)).unwrap();
        assert_eq!(
            args[0],
            root.join("rundata").join("flow_7").to_string_lossy()
        );
        assert_eq!(args[1], "favorites");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repository_contains_all_pipeline_scripts() {
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = crate_dir.parent().unwrap();
        assert_eq!(find_script_root_from(crate_dir).as_deref(), Some(root));
        for stage in PipelineStage::ALL {
            let script = root.join(stage.script_name());
            assert!(
                std::fs::metadata(&script).unwrap().len() > 0,
                "empty script: {}",
                script.display()
            );
        }
    }

    #[test]
    fn script_root_is_found_from_release_layout() {
        let root = temp_root("root");
        for stage in PipelineStage::ALL {
            std::fs::write(root.join(stage.script_name()), "#!/bin/sh\n").expect("write script");
        }
        let release = root.join("target").join("release");
        std::fs::create_dir_all(&release).expect("create release dir");
        assert_eq!(find_script_root_from(&release), Some(root.clone()));
        let _ = std::fs::remove_dir_all(&root);
    }
}
