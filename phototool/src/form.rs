//! Per-tool form state and deterministic command-line argument construction.
//!
//! The GUI only edits these plain values; turning them into argv is kept
//! separate so it can be tested without creating a window.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    ArwFocus,
    CpDedup,
    PhotoDevelop,
    PhotoRate,
    PhotoRetouch,
    PhotoFlow,
    PhotoReview,
}

impl Tool {
    pub const ALL: [Tool; 7] = [
        Tool::ArwFocus,
        Tool::CpDedup,
        Tool::PhotoDevelop,
        Tool::PhotoRate,
        Tool::PhotoRetouch,
        Tool::PhotoFlow,
        Tool::PhotoReview,
    ];

    pub fn crate_name(self) -> &'static str {
        match self {
            Tool::ArwFocus => "arw-focus",
            Tool::CpDedup => "cp-dedup",
            Tool::PhotoDevelop => "photo-develop",
            Tool::PhotoRate => "photo-rate",
            Tool::PhotoRetouch => "photo-retouch",
            Tool::PhotoFlow => "photo-flow",
            Tool::PhotoReview => "photo-review",
        }
    }

    pub fn from_crate_name(name: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|tool| tool.crate_name() == name)
    }
}

/// Split a multiline path field into one argument per non-empty line.
pub fn split_paths(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn push_flag(args: &mut Vec<String>, flag: &str, enabled: bool) {
    if enabled {
        args.push(flag.to_owned());
    }
}

pub(crate) fn push_value(args: &mut Vec<String>, flag: &str, value: &str) {
    let value = value.trim();
    if !value.is_empty() {
        args.push(flag.to_owned());
        args.push(value.to_owned());
    }
}

#[derive(Debug, Clone)]
pub struct ArwFocusForm {
    pub paths: String,
    pub tol: String,
    pub score: String,
    pub verbose: bool,
    pub model: String,
    pub raw: bool,
    pub develop_recipe: String,
}

impl Default for ArwFocusForm {
    fn default() -> Self {
        Self {
            paths: String::new(),
            tol: "0.18".to_owned(),
            score: "0.5".to_owned(),
            verbose: false,
            model: String::new(),
            raw: false,
            develop_recipe: String::new(),
        }
    }
}

impl ArwFocusForm {
    pub fn args(&self) -> Vec<String> {
        let mut args = split_paths(&self.paths);
        push_value(&mut args, "--tol", &self.tol);
        push_value(&mut args, "--score", &self.score);
        push_flag(&mut args, "-v", self.verbose);
        push_value(&mut args, "--model", &self.model);
        push_flag(&mut args, "--raw", self.raw);
        push_value(&mut args, "--develop-recipe", &self.develop_recipe);
        args
    }
}

#[derive(Debug, Clone, Default)]
pub struct CpDedupForm {
    pub paths: String,
    pub verbose: bool,
}

impl CpDedupForm {
    pub fn args(&self) -> Vec<String> {
        let mut args = split_paths(&self.paths);
        push_flag(&mut args, "-v", self.verbose);
        args
    }
}

#[derive(Debug, Clone)]
pub struct PhotoDevelopForm {
    pub inputs: String,
    pub output: String,
    pub recipe: String,
    pub quality: String,
    pub dry_run: bool,
    pub verbose: bool,
    pub stats: bool,
}

impl Default for PhotoDevelopForm {
    fn default() -> Self {
        Self {
            inputs: String::new(),
            output: "rundata/developed".to_owned(),
            recipe: String::new(),
            quality: "95".to_owned(),
            dry_run: false,
            verbose: false,
            stats: false,
        }
    }
}

impl PhotoDevelopForm {
    pub fn args(&self) -> Vec<String> {
        let mut args = split_paths(&self.inputs);
        push_value(&mut args, "-o", &self.output);
        push_value(&mut args, "--recipe", &self.recipe);
        push_value(&mut args, "--quality", &self.quality);
        push_flag(&mut args, "-n", self.dry_run);
        push_flag(&mut args, "-v", self.verbose);
        push_flag(&mut args, "--stats", self.stats);
        args
    }
}

#[derive(Debug, Clone)]
pub struct PhotoRateForm {
    pub paths: String,
    pub output: String,
    pub model: String,
    pub dry_run: bool,
    pub no_prefix: bool,
    pub verbose: bool,
    pub raw: bool,
    pub develop_recipe: String,
}

impl Default for PhotoRateForm {
    fn default() -> Self {
        Self {
            paths: String::new(),
            output: "rundata/rated".to_owned(),
            model: String::new(),
            dry_run: false,
            no_prefix: false,
            verbose: false,
            raw: false,
            develop_recipe: String::new(),
        }
    }
}

impl PhotoRateForm {
    pub fn args(&self) -> Vec<String> {
        let mut args = split_paths(&self.paths);
        push_value(&mut args, "-o", &self.output);
        push_value(&mut args, "--model", &self.model);
        push_flag(&mut args, "-n", self.dry_run);
        push_flag(&mut args, "--no-prefix", self.no_prefix);
        push_flag(&mut args, "-v", self.verbose);
        push_flag(&mut args, "--raw", self.raw);
        push_value(&mut args, "--develop-recipe", &self.develop_recipe);
        args
    }
}

#[derive(Debug, Clone)]
pub struct PhotoRetouchForm {
    pub paths: String,
    pub output: String,
    pub model: String,
    pub beauty: String,
    pub face_wb: bool,
    pub dry_run: bool,
    pub verbose: bool,
    pub raw: bool,
    pub develop_recipe: String,
    pub alpha: String,
    pub save_recipe: bool,
    pub report_jsonl: String,
    pub eyes: String,
    pub background: String,
}

impl Default for PhotoRetouchForm {
    fn default() -> Self {
        Self {
            paths: String::new(),
            output: "rundata/retouched".to_owned(),
            model: String::new(),
            beauty: "0.5".to_owned(),
            face_wb: true,
            dry_run: false,
            verbose: false,
            raw: false,
            develop_recipe: String::new(),
            alpha: String::new(),
            save_recipe: false,
            report_jsonl: String::new(),
            eyes: "0.0".to_owned(),
            background: "0.0".to_owned(),
        }
    }
}

impl PhotoRetouchForm {
    pub fn args(&self) -> Vec<String> {
        let mut args = split_paths(&self.paths);
        push_value(&mut args, "-o", &self.output);
        push_value(&mut args, "--model", &self.model);
        push_value(&mut args, "--beauty", &self.beauty);
        push_flag(&mut args, "-n", self.dry_run);
        push_flag(&mut args, "-v", self.verbose);
        push_flag(&mut args, "--raw", self.raw);
        push_value(&mut args, "--develop-recipe", &self.develop_recipe);
        push_value(&mut args, "--alpha", &self.alpha);
        push_flag(&mut args, "--save-recipe", self.save_recipe);
        push_value(&mut args, "--report-jsonl", &self.report_jsonl);
        push_value(&mut args, "--eyes", &self.eyes);
        push_value(&mut args, "--background", &self.background);
        push_flag(&mut args, "--no-face-wb", !self.face_wb);
        args
    }
}

#[derive(Debug, Clone)]
pub struct PhotoFlowForm {
    pub paths: String,
    pub out: String,
    pub jobs: String,
    pub force: bool,
    pub raw: bool,
    pub develop_recipe: String,
    pub alpha: String,
    pub beauty: String,
    pub face_wb: bool,
    pub eyes: String,
    pub background: String,
    pub model: String,
}

impl Default for PhotoFlowForm {
    fn default() -> Self {
        Self {
            paths: String::new(),
            out: String::new(),
            jobs: String::new(),
            force: false,
            raw: false,
            develop_recipe: String::new(),
            alpha: String::new(),
            beauty: "0.5".to_owned(),
            face_wb: true,
            eyes: "0.0".to_owned(),
            background: "0.0".to_owned(),
            model: String::new(),
        }
    }
}

impl PhotoFlowForm {
    pub fn args(&self) -> Vec<String> {
        let mut args = split_paths(&self.paths);
        push_value(&mut args, "-o", &self.out);
        push_flag(&mut args, "--force", self.force);
        push_flag(&mut args, "--raw", self.raw);
        push_value(&mut args, "--develop-recipe", &self.develop_recipe);
        push_value(&mut args, "--alpha", &self.alpha);
        push_value(&mut args, "--beauty", &self.beauty);
        push_value(&mut args, "--eyes", &self.eyes);
        push_value(&mut args, "--background", &self.background);
        push_value(&mut args, "--model", &self.model);
        push_flag(&mut args, "--no-face-wb", !self.face_wb);
        push_value(&mut args, "--jobs", &self.jobs);
        args
    }
}

#[derive(Debug, Clone, Default)]
pub struct PhotoReviewForm {
    pub run_dir: String,
    pub state: String,
    pub dest: String,
}

impl PhotoReviewForm {
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        let run_dir = self.run_dir.trim();
        if !run_dir.is_empty() {
            args.push(run_dir.to_owned());
        }
        push_value(&mut args, "--dest", &self.dest);
        push_value(&mut args, "--state", &self.state);
        args
    }
}

#[derive(Debug, Clone, Default)]
pub struct Forms {
    pub arw_focus: ArwFocusForm,
    pub cp_dedup: CpDedupForm,
    pub photo_develop: PhotoDevelopForm,
    pub photo_rate: PhotoRateForm,
    pub photo_retouch: PhotoRetouchForm,
    pub photo_flow: PhotoFlowForm,
    pub photo_review: PhotoReviewForm,
}

impl Forms {
    pub fn args(&self, tool: Tool) -> Vec<String> {
        match tool {
            Tool::ArwFocus => self.arw_focus.args(),
            Tool::CpDedup => self.cp_dedup.args(),
            Tool::PhotoDevelop => self.photo_develop.args(),
            Tool::PhotoRate => self.photo_rate.args(),
            Tool::PhotoRetouch => self.photo_retouch.args(),
            Tool::PhotoFlow => self.photo_flow.args(),
            Tool::PhotoReview => self.photo_review.args(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_cover_all_workspace_crates() {
        let names: Vec<&str> = Tool::ALL.iter().map(|tool| tool.crate_name()).collect();
        assert_eq!(
            names,
            [
                "arw-focus",
                "cp-dedup",
                "photo-develop",
                "photo-rate",
                "photo-retouch",
                "photo-flow",
                "photo-review"
            ]
        );
        for tool in Tool::ALL {
            assert_eq!(Tool::from_crate_name(tool.crate_name()), Some(tool));
        }
        assert_eq!(Tool::from_crate_name("missing"), None);
    }

    #[test]
    fn paths_are_one_argument_per_line() {
        assert_eq!(
            split_paths(" /tmp/a.ARW \n\n/tmp/with space/b.JPG\n"),
            vec!["/tmp/a.ARW".to_owned(), "/tmp/with space/b.JPG".to_owned()]
        );
    }

    #[test]
    fn arw_focus_form_exposes_all_options() {
        let form = ArwFocusForm {
            paths: "/tmp/in\n".to_owned(),
            tol: "0.12".to_owned(),
            score: "0.6".to_owned(),
            verbose: true,
            model: "/tmp/scrfd.onnx".to_owned(),
            raw: true,
            develop_recipe: "/tmp/develop.json".to_owned(),
        };
        assert_eq!(
            form.args(),
            [
                "/tmp/in",
                "--tol",
                "0.12",
                "--score",
                "0.6",
                "-v",
                "--model",
                "/tmp/scrfd.onnx",
                "--raw",
                "--develop-recipe",
                "/tmp/develop.json"
            ]
        );
    }

    #[test]
    fn cp_dedup_form_exposes_paths_and_verbose() {
        let form = CpDedupForm {
            paths: "/tmp/a.jpg\n/tmp/b.jpg\n/tmp/dest".to_owned(),
            verbose: true,
        };
        assert_eq!(form.args(), ["/tmp/a.jpg", "/tmp/b.jpg", "/tmp/dest", "-v"]);
    }

    #[test]
    fn photo_develop_form_exposes_all_options() {
        let form = PhotoDevelopForm {
            inputs: "/tmp/raws".to_owned(),
            output: "/tmp/out".to_owned(),
            recipe: "/tmp/recipe.json".to_owned(),
            quality: "90".to_owned(),
            dry_run: true,
            verbose: true,
            stats: true,
        };
        assert_eq!(
            form.args(),
            [
                "/tmp/raws",
                "-o",
                "/tmp/out",
                "--recipe",
                "/tmp/recipe.json",
                "--quality",
                "90",
                "-n",
                "-v",
                "--stats"
            ]
        );
    }

    #[test]
    fn photo_rate_form_exposes_all_options() {
        let form = PhotoRateForm {
            paths: "/tmp/in".to_owned(),
            output: "/tmp/rated".to_owned(),
            model: "/tmp/nima.onnx".to_owned(),
            dry_run: true,
            no_prefix: true,
            verbose: true,
            raw: true,
            develop_recipe: "/tmp/develop.json".to_owned(),
        };
        assert_eq!(
            form.args(),
            [
                "/tmp/in",
                "-o",
                "/tmp/rated",
                "--model",
                "/tmp/nima.onnx",
                "-n",
                "--no-prefix",
                "-v",
                "--raw",
                "--develop-recipe",
                "/tmp/develop.json"
            ]
        );
    }

    #[test]
    fn tool_forms_default_to_rundata() {
        let forms = Forms::default();
        assert_eq!(forms.photo_develop.output, "rundata/developed");
        assert_eq!(forms.photo_rate.output, "rundata/rated");
        assert_eq!(forms.photo_retouch.output, "rundata/retouched");
        assert!(forms.photo_flow.out.is_empty());
        assert!(forms.photo_review.dest.is_empty());
    }

    #[test]
    fn retouch_and_flow_keep_face_wb_enabled_by_default() {
        let forms = Forms::default();
        assert!(forms.photo_retouch.face_wb);
        assert!(forms.photo_flow.face_wb);
        for tool in [Tool::PhotoRetouch, Tool::PhotoFlow] {
            assert!(!forms.args(tool).iter().any(|arg| arg == "--no-face-wb"));
        }
    }

    #[test]
    fn photo_retouch_form_exposes_all_options() {
        let form = PhotoRetouchForm {
            paths: "/tmp/in".to_owned(),
            output: "/tmp/out".to_owned(),
            model: "/tmp/nima.onnx".to_owned(),
            beauty: "0.4".to_owned(),
            face_wb: false,
            dry_run: true,
            verbose: true,
            raw: true,
            develop_recipe: "/tmp/develop.json".to_owned(),
            alpha: "0.75".to_owned(),
            save_recipe: true,
            report_jsonl: "/tmp/report.jsonl".to_owned(),
            eyes: "0.6".to_owned(),
            background: "0.3".to_owned(),
        };
        assert_eq!(
            form.args(),
            [
                "/tmp/in",
                "-o",
                "/tmp/out",
                "--model",
                "/tmp/nima.onnx",
                "--beauty",
                "0.4",
                "-n",
                "-v",
                "--raw",
                "--develop-recipe",
                "/tmp/develop.json",
                "--alpha",
                "0.75",
                "--save-recipe",
                "--report-jsonl",
                "/tmp/report.jsonl",
                "--eyes",
                "0.6",
                "--background",
                "0.3",
                "--no-face-wb"
            ]
        );
    }

    #[test]
    fn photo_flow_omits_blank_jobs() {
        let mut form = PhotoFlowForm::default();
        let defaults = ["--beauty", "0.5", "--eyes", "0.0", "--background", "0.0"];
        assert_eq!(form.args(), defaults);
        form.jobs = "  ".to_owned();
        assert_eq!(form.args(), defaults);
    }

    #[test]
    fn photo_flow_form_exposes_all_options() {
        let form = PhotoFlowForm {
            paths: "/tmp/in".to_owned(),
            out: "/tmp/run".to_owned(),
            jobs: " 4 ".to_owned(),
            force: true,
            raw: true,
            develop_recipe: "/tmp/develop.json".to_owned(),
            alpha: "0.5".to_owned(),
            beauty: "0.4".to_owned(),
            face_wb: false,
            eyes: "0.2".to_owned(),
            background: "0.1".to_owned(),
            model: "/tmp/nima.onnx".to_owned(),
        };
        assert_eq!(
            form.args(),
            [
                "/tmp/in",
                "-o",
                "/tmp/run",
                "--force",
                "--raw",
                "--develop-recipe",
                "/tmp/develop.json",
                "--alpha",
                "0.5",
                "--beauty",
                "0.4",
                "--eyes",
                "0.2",
                "--background",
                "0.1",
                "--model",
                "/tmp/nima.onnx",
                "--no-face-wb",
                "--jobs",
                "4"
            ]
        );
    }

    #[test]
    fn photo_review_form_passes_run_dir() {
        let form = PhotoReviewForm {
            run_dir: "/tmp/flow_1".to_owned(),
            dest: "my exports".to_owned(),
            state: "my state.json".to_owned(),
        };
        assert_eq!(
            form.args(),
            [
                "/tmp/flow_1",
                "--dest",
                "my exports",
                "--state",
                "my state.json"
            ]
        );
        assert!(PhotoReviewForm::default().args().is_empty());
    }
}
