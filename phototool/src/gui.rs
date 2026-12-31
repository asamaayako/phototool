//! Native egui launcher. The GUI never calls a tool's `run` directly: every
//! task is a `phototool` worker subprocess so ORT and tool state stay isolated.

use std::io::{self, BufRead, BufReader, Read};
#[cfg(unix)]
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use eframe::egui::{self, Color32};
use eframe::{App, CreationContext, Frame};

use crate::form::{Forms, Tool};
use crate::i18n::{self, I18n, Key, Lang};
use crate::pipeline::{self, PipelineError, PipelineForm, PipelineStage};
use crate::worker::WORKER_ENV;

const REPAINT_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
enum ConsoleLine {
    Raw {
        text: String,
        stderr: bool,
    },
    Message {
        message: UiMessage,
        stderr: bool,
    },
    Cancelled {
        label: String,
        elapsed: Duration,
    },
    Exited {
        label: String,
        exit: Option<i32>,
        elapsed: Duration,
    },
}

impl ConsoleLine {
    fn raw(text: String, stderr: bool) -> Self {
        Self::Raw { text, stderr }
    }

    fn message(message: UiMessage, stderr: bool) -> Self {
        Self::Message { message, stderr }
    }

    fn stderr(&self) -> bool {
        match self {
            Self::Raw { stderr, .. } | Self::Message { stderr, .. } => *stderr,
            Self::Cancelled { .. } => true,
            Self::Exited { .. } => false,
        }
    }

    fn render(&self, i18n: I18n) -> String {
        match self {
            Self::Raw { text, .. } => text.clone(),
            Self::Message { message, .. } => message.render(i18n),
            Self::Cancelled { label, elapsed } => i18n.console_cancelled(label, *elapsed),
            Self::Exited {
                label,
                exit,
                elapsed,
            } => i18n.console_exited(label, *exit, *elapsed),
        }
    }
}

#[derive(Debug, Clone)]
enum UiMessage {
    Key(Key),
    FailedToStart(TaskStartError),
    FailedToLocateExecutable(String),
    FailedToWait { label: String, error: String },
    Pipeline(PipelineError),
}

impl UiMessage {
    fn render(&self, i18n: I18n) -> String {
        match self {
            Self::Key(key) => i18n.text(*key).to_owned(),
            Self::FailedToStart(error) => {
                i18n.failed_to_start(&error.label, &error.cwd, &error.error)
            }
            Self::FailedToLocateExecutable(error) => i18n.failed_to_locate_executable(error),
            Self::FailedToWait { label, error } => i18n.failed_to_wait(label, error),
            Self::Pipeline(error) => match error {
                PipelineError::DestinationWithoutRoot => {
                    i18n.review_destination_no_root().to_owned()
                }
                PipelineError::DestinationWithoutFlow { root } => {
                    i18n.review_destination_no_flow(root)
                }
                PipelineError::InvalidUtf8 { path } => i18n.invalid_utf8(path),
            },
        }
    }
}

#[derive(Debug, Clone)]
struct TaskStartError {
    label: String,
    cwd: String,
    error: String,
}

#[derive(Debug, Clone)]
enum RunStatus {
    Idle,
    Finished {
        code: Option<i32>,
        elapsed: Duration,
    },
    Cancelled {
        elapsed: Duration,
    },
    Failed {
        message: UiMessage,
    },
}

// Unlike an anonymous pipe, the read end can be shut down even if a detached
// descendant inherited a writer and is keeping a console reader blocked.
#[cfg(unix)]
fn output_pair() -> io::Result<(UnixStream, Stdio)> {
    let (reader, writer) = UnixStream::pair()?;
    Ok((reader, std::os::fd::OwnedFd::from(writer).into()))
}

#[cfg(not(unix))]
fn output_pair() -> io::Result<(io::PipeReader, Stdio)> {
    let (reader, writer) = io::pipe()?;
    Ok((reader, writer.into()))
}

fn terminate(child: &mut Child) -> io::Result<ExitStatus> {
    #[cfg(unix)]
    {
        // Keep the leader unreaped until both signals have been sent, so the
        // group ID cannot be reused even if bash exits before its children.
        let group = format!("-{}", child.id());
        let signal = |name: &str| {
            Command::new("/bin/kill")
                .args([name, "--", &group])
                .stderr(Stdio::null())
                .status()
        };
        if signal("-TERM").is_ok_and(|status| status.success()) {
            thread::sleep(Duration::from_millis(200));
        }
        let _ = signal("-KILL");
    }
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &child.id().to_string()])
        .output();

    // Fall back to the direct child if the group command was unavailable.
    let _ = child.kill();
    child.wait()
}

struct RunningTask {
    label: String,
    started: Instant,
    output: Receiver<ConsoleLine>,
    cancel: Option<Sender<()>>,
    monitor: Option<JoinHandle<io::Result<(ExitStatus, Duration)>>>,
}

impl Drop for RunningTask {
    fn drop(&mut self) {
        // Closing the launcher also stops the task and reaps its child.
        self.cancel();
        if let Some(monitor) = self.monitor.take() {
            let _ = monitor.join();
        }
    }
}

impl RunningTask {
    fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }

    fn from_command(
        mut command: Command,
        label: String,
        cwd: &Path,
        review: bool,
    ) -> std::result::Result<Self, TaskStartError> {
        let start_error = |error: io::Error| TaskStartError {
            label: label.clone(),
            cwd: cwd.display().to_string(),
            error: error.to_string(),
        };
        let (stdout, out_writer) = output_pair().map_err(start_error)?;
        let (stderr, err_writer) = output_pair().map_err(start_error)?;
        #[cfg(unix)]
        command.process_group(0);
        if review {
            command.env("PHOTOTOOL_REVIEW_PIPE", "1");
        }
        let started = Instant::now();
        let mut child = command
            .stdin(if review {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(out_writer)
            .stderr(err_writer)
            .spawn()
            .map_err(start_error)?;
        drop(command); // Release the parent's copies of both writers.

        let (tx, output) = mpsc::channel();
        let (cancel, requests) = mpsc::channel();
        let monitor = thread::spawn(move || {
            let status = thread::scope(|scope| {
                let out = scope.spawn(|| pump_lines(&stdout, &tx, false));
                let err = scope.spawn(|| pump_lines(&stderr, &tx, true));
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    requests.recv_timeout(Duration::from_millis(25))
                {
                    // Keep the process group cancellable while descendants still
                    // hold the streams. A child may also close both before exiting.
                    if out.is_finished()
                        && err.is_finished()
                        && let Some(status) = child.try_wait()?
                    {
                        return Ok(status);
                    }
                }

                if review {
                    // review.sh execs the GUI. Give it time to stop encoding,
                    // remove its staging file and exit before forcing shutdown.
                    drop(child.stdin.take());
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while Instant::now() < deadline {
                        if out.is_finished()
                            && err.is_finished()
                            && let Some(status) = child.try_wait()?
                        {
                            return Ok(status);
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                }
                let result = terminate(&mut child);
                #[cfg(unix)]
                {
                    let _ = stdout.shutdown(std::net::Shutdown::Read);
                    let _ = stderr.shutdown(std::net::Shutdown::Read);
                }
                result
            })?;
            Ok((status, started.elapsed()))
        });

        Ok(Self {
            label,
            started,
            output,
            cancel: Some(cancel),
            monitor: Some(monitor),
        })
    }

    fn spawn(tool: Tool, args: Vec<String>, cwd: PathBuf) -> std::result::Result<Self, UiMessage> {
        let executable = std::env::current_exe()
            .map_err(|error| UiMessage::FailedToLocateExecutable(error.to_string()))?;
        let mut command = Command::new(executable);
        command
            .args(&args)
            .env(WORKER_ENV, tool.crate_name())
            .current_dir(&cwd);
        Self::from_command(
            command,
            tool.crate_name().to_owned(),
            &cwd,
            tool == Tool::PhotoReview,
        )
        .map_err(UiMessage::FailedToStart)
    }

    fn spawn_script(
        script: &Path,
        args: &[String],
        cwd: PathBuf,
    ) -> std::result::Result<Self, UiMessage> {
        let name = script
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("script");
        let mut command = Command::new("bash");
        command.arg(script).args(args).current_dir(&cwd);
        Self::from_command(
            command,
            format!("bash {name}"),
            &cwd,
            name == PipelineStage::Review.script_name(),
        )
        .map_err(UiMessage::FailedToStart)
    }
}

fn pump_lines<R: Read>(reader: R, tx: &Sender<ConsoleLine>, stderr: bool) {
    let mut reader = BufReader::new(reader);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) => break,
            Ok(_) => {
                while matches!(buffer.last(), Some(&b'\n') | Some(&b'\r')) {
                    buffer.pop();
                }
                let line = String::from_utf8_lossy(&buffer).into_owned();
                if tx.send(ConsoleLine::raw(line, stderr)).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

pub struct PhototoolApp {
    lang: Lang,
    font_warning: bool,
    tool: Tool,
    forms: Forms,
    working_directory: String,
    show_pipeline: bool,
    pipeline: PipelineForm,
    pipeline_root: Option<PathBuf>,
    console: Vec<ConsoleLine>,
    status: RunStatus,
    task: Option<RunningTask>,
}

impl PhototoolApp {
    pub fn new(cc: &CreationContext<'_>) -> Self {
        let mut app = Self::initial();
        app.font_warning = i18n::install_cjk_font(&cc.egui_ctx).is_none();
        app
    }

    fn initial() -> Self {
        let working_directory = std::env::current_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        Self {
            lang: Lang::default(),
            font_warning: false,
            tool: Tool::ArwFocus,
            forms: Forms::default(),
            working_directory,
            show_pipeline: true,
            pipeline: PipelineForm::default(),
            pipeline_root: pipeline::find_script_root(),
            console: Vec::new(),
            status: RunStatus::Idle,
            task: None,
        }
    }

    fn start_task(&mut self) {
        if self.task.is_some() {
            return;
        }
        let tool = self.tool;
        let args = self.forms.args(tool);
        let cwd = if self.working_directory.trim().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(self.working_directory.trim())
        };
        let command_line = format!("$ {} {}", tool.crate_name(), args.join(" "));
        match RunningTask::spawn(tool, args, cwd) {
            Ok(task) => {
                self.console.push(ConsoleLine::raw(command_line, false));
                self.task = Some(task);
            }
            Err(message) => self.fail(message),
        }
    }

    fn start_pipeline(&mut self, stage: PipelineStage) {
        if self.task.is_some() {
            return;
        }
        let root = match self.pipeline_root.clone() {
            Some(root) => root,
            None => {
                self.fail(UiMessage::Key(Key::ScriptsNotFound));
                return;
            }
        };
        let script = root.join(stage.script_name());
        let args = match self.pipeline.args_for_gui(stage, Some(&root)) {
            Ok(args) => args,
            Err(error) => {
                self.fail(UiMessage::Pipeline(error));
                return;
            }
        };
        let command_line = format!("$ bash {} {}", script.display(), args.join(" "));
        match RunningTask::spawn_script(&script, &args, root) {
            Ok(task) => {
                self.console.push(ConsoleLine::raw(command_line, false));
                self.task = Some(task);
            }
            Err(message) => self.fail(message),
        }
    }

    fn fail(&mut self, message: UiMessage) {
        self.status = RunStatus::Failed {
            message: message.clone(),
        };
        self.console.push(ConsoleLine::message(message, true));
    }

    fn drain_task_events(&mut self) {
        let (monitor, label, cancelled) = {
            let Some(task) = &mut self.task else { return };
            // Check completion first so the final drain includes every console line.
            let monitor = task.monitor.take_if(|monitor| monitor.is_finished());
            self.console.extend(task.output.try_iter());
            let Some(monitor) = monitor else { return };
            (monitor, task.label.clone(), task.cancel.is_none())
        };
        let result = match monitor.join() {
            Ok(result) => result,
            Err(_) => {
                self.fail(UiMessage::Key(Key::TaskMonitorPanicked));
                self.task = None;
                return;
            }
        };
        match result {
            Ok((_, elapsed)) if cancelled => {
                self.status = RunStatus::Cancelled { elapsed };
                self.console.push(ConsoleLine::Cancelled { label, elapsed });
            }
            Ok((status, elapsed)) => {
                let code = status.code();
                self.status = RunStatus::Finished { code, elapsed };
                self.console.push(ConsoleLine::Exited {
                    label,
                    exit: code,
                    elapsed,
                });
            }
            Err(error) => {
                self.fail(UiMessage::FailedToWait {
                    label,
                    error: error.to_string(),
                });
            }
        }
        self.task = None;
    }

    fn status_text(&self, i18n: I18n) -> (String, Color32) {
        if let Some(task) = &self.task {
            return (
                i18n.running(&task.label, task.started.elapsed(), task.cancel.is_none()),
                Color32::YELLOW,
            );
        }
        match &self.status {
            RunStatus::Idle => (i18n.text(Key::Idle).to_owned(), Color32::GRAY),
            RunStatus::Finished { code, elapsed } => {
                let color = if code == &Some(0) {
                    Color32::LIGHT_GREEN
                } else {
                    Color32::LIGHT_RED
                };
                (i18n.finished(*code, *elapsed), color)
            }
            RunStatus::Cancelled { elapsed } => (i18n.cancelled(*elapsed), Color32::LIGHT_RED),
            RunStatus::Failed { message } => (message.render(i18n), Color32::LIGHT_RED),
        }
    }

    fn draw_pipeline(&mut self, ui: &mut egui::Ui, i18n: I18n) {
        ui.heading(i18n.text(Key::ThreeStagePipeline));
        ui.label(i18n.text(Key::PipelineDescription));
        match &self.pipeline_root {
            Some(root) => {
                ui.horizontal(|ui| {
                    ui.label(i18n.text(Key::Scripts));
                    ui.monospace(root.display().to_string());
                });
            }
            None => {
                ui.colored_label(Color32::LIGHT_RED, i18n.text(Key::ScriptsNotFound));
            }
        }
        ui.separator();

        ui.heading(i18n.text(Key::PickHeading));
        ui.label(i18n.text(Key::PickDescription));
        path_field(ui, i18n, Key::PickSources, &mut self.pipeline.pick_sources);
        let can_run = self.pipeline_root.is_some() && self.task.is_none();
        if ui
            .add_enabled(can_run, egui::Button::new(i18n.text(Key::RunPick)))
            .clicked()
        {
            self.start_pipeline(PipelineStage::Pick);
        }
        ui.separator();

        ui.heading(i18n.text(Key::FlowHeading));
        ui.label(i18n.text(Key::FlowDescription));
        path_field(ui, i18n, Key::FlowInputs, &mut self.pipeline.flow_inputs);
        text_field(ui, i18n, Key::RunOutput, &mut self.pipeline.flow_out);
        jobs_field(ui, i18n, &mut self.pipeline.flow_jobs);
        checkbox(
            ui,
            i18n,
            Key::NewOutputDirectory,
            &mut self.pipeline.flow_new_out,
        );
        force_checkbox(ui, i18n, &mut self.pipeline.flow_force);
        checkbox(
            ui,
            i18n,
            Key::VerboseLiveLogs,
            &mut self.pipeline.flow_verbose,
        );
        checkbox(
            ui,
            i18n,
            Key::FaceWhiteBalance,
            &mut self.pipeline.flow_face_wb,
        );
        let can_run = self.pipeline_root.is_some() && self.task.is_none();
        if ui
            .add_enabled(can_run, egui::Button::new(i18n.text(Key::RunFlow)))
            .clicked()
        {
            self.start_pipeline(PipelineStage::Flow);
        }
        ui.separator();

        ui.heading(i18n.text(Key::ReviewHeading));
        ui.label(i18n.text(Key::ReviewDescription));
        text_field(ui, i18n, Key::RunDirectory, &mut self.pipeline.review_run);
        text_field(ui, i18n, Key::Destination, &mut self.pipeline.review_dest);
        let can_run = self.pipeline_root.is_some() && self.task.is_none();
        if ui
            .add_enabled(can_run, egui::Button::new(i18n.text(Key::RunReview)))
            .clicked()
        {
            self.start_pipeline(PipelineStage::Review);
        }
    }

    fn draw_form(&mut self, ui: &mut egui::Ui, i18n: I18n) {
        match self.tool {
            Tool::ArwFocus => {
                let form = &mut self.forms.arw_focus;
                path_field(ui, i18n, Key::InputRawPaths, &mut form.paths);
                text_field(ui, i18n, Key::Tolerance, &mut form.tol);
                text_field(ui, i18n, Key::ScrfdScore, &mut form.score);
                text_field(ui, i18n, Key::ModelFile, &mut form.model);
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
                checkbox(ui, i18n, Key::RealRawDevelopment, &mut form.raw);
                text_field(ui, i18n, Key::DevelopRecipe, &mut form.develop_recipe);
            }
            Tool::CpDedup => {
                let form = &mut self.forms.cp_dedup;
                path_field(ui, i18n, Key::SourcesDestination, &mut form.paths);
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
            }
            Tool::PhotoDevelop => {
                let form = &mut self.forms.photo_develop;
                path_field(ui, i18n, Key::InputRawPaths, &mut form.inputs);
                text_field(ui, i18n, Key::OutputDirectory, &mut form.output);
                text_field(ui, i18n, Key::RecipeJson, &mut form.recipe);
                text_field(ui, i18n, Key::JpegQuality, &mut form.quality);
                checkbox(ui, i18n, Key::DryRun, &mut form.dry_run);
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
                checkbox(ui, i18n, Key::StatsJsonOnly, &mut form.stats);
            }
            Tool::PhotoRate => {
                let form = &mut self.forms.photo_rate;
                path_field(ui, i18n, Key::InputRawJpeg, &mut form.paths);
                text_field(ui, i18n, Key::OutputDirectory, &mut form.output);
                text_field(ui, i18n, Key::NimaModel, &mut form.model);
                checkbox(ui, i18n, Key::DryRun, &mut form.dry_run);
                checkbox(ui, i18n, Key::NoScorePrefix, &mut form.no_prefix);
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
                checkbox(ui, i18n, Key::RealRawDevelopment, &mut form.raw);
                text_field(ui, i18n, Key::DevelopRecipe, &mut form.develop_recipe);
            }
            Tool::PhotoRetouch => {
                let form = &mut self.forms.photo_retouch;
                path_field(ui, i18n, Key::InputRawJpeg, &mut form.paths);
                text_field(ui, i18n, Key::OutputDirectory, &mut form.output);
                text_field(ui, i18n, Key::NimaModel, &mut form.model);
                text_field(ui, i18n, Key::Beauty, &mut form.beauty);
                checkbox(ui, i18n, Key::FaceWhiteBalance, &mut form.face_wb);
                text_field(ui, i18n, Key::Eyes, &mut form.eyes);
                text_field(ui, i18n, Key::Background, &mut form.background);
                text_field(ui, i18n, Key::Alpha, &mut form.alpha);
                text_field(ui, i18n, Key::ReportJsonl, &mut form.report_jsonl);
                checkbox(ui, i18n, Key::DryRun, &mut form.dry_run);
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
                checkbox(ui, i18n, Key::RealRawDevelopment, &mut form.raw);
                text_field(ui, i18n, Key::DevelopRecipe, &mut form.develop_recipe);
                checkbox(ui, i18n, Key::SaveRecipe, &mut form.save_recipe);
            }
            Tool::PhotoFlow => {
                let form = &mut self.forms.photo_flow;
                path_field(ui, i18n, Key::InputRawJpeg, &mut form.paths);
                text_field(ui, i18n, Key::RunOutputDirectory, &mut form.out);
                jobs_field(ui, i18n, &mut form.jobs);
                force_checkbox(ui, i18n, &mut form.force);
                checkbox(ui, i18n, Key::RealRawDevelopment, &mut form.raw);
                text_field(ui, i18n, Key::DevelopRecipe, &mut form.develop_recipe);
                text_field(ui, i18n, Key::Alpha, &mut form.alpha);
                text_field(ui, i18n, Key::Beauty, &mut form.beauty);
                checkbox(ui, i18n, Key::FaceWhiteBalance, &mut form.face_wb);
                text_field(ui, i18n, Key::Eyes, &mut form.eyes);
                text_field(ui, i18n, Key::Background, &mut form.background);
                text_field(ui, i18n, Key::NimaModel, &mut form.model);
            }
            Tool::PhotoReview => {
                let form = &mut self.forms.photo_review;
                text_field(ui, i18n, Key::PhotoFlowRunDirectory, &mut form.run_dir);
                text_field(ui, i18n, Key::ReviewDestination, &mut form.dest);
                ui.label(i18n.text(Key::ReviewFormDescription));
            }
        }
    }
}

fn text_field(ui: &mut egui::Ui, i18n: I18n, key: Key, value: &mut String) {
    ui.horizontal(|ui| {
        ui.label(i18n.text(key));
        ui.text_edit_singleline(value);
    });
}

fn path_field(ui: &mut egui::Ui, i18n: I18n, key: Key, value: &mut String) {
    ui.label(i18n.text(key));
    ui.add(
        egui::TextEdit::multiline(value)
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .font(egui::TextStyle::Monospace),
    );
}

fn checkbox(ui: &mut egui::Ui, i18n: I18n, key: Key, value: &mut bool) {
    ui.checkbox(value, i18n.text(key));
}

fn jobs_field(ui: &mut egui::Ui, i18n: I18n, jobs: &mut String) {
    text_field(ui, i18n, Key::Jobs, jobs);
}

fn force_checkbox(ui: &mut egui::Ui, i18n: I18n, force: &mut bool) {
    ui.checkbox(force, i18n.text(Key::Force))
        .on_hover_text(i18n.text(Key::ForceTooltip));
}

fn language_selector(ui: &mut egui::Ui, lang: &mut Lang) {
    let i18n = I18n::new(*lang);
    ui.horizontal(|ui| {
        ui.label(i18n.text(Key::LanguageLabel));
        egui::ComboBox::from_id_salt("phototool_language")
            .selected_text(lang.label())
            .show_ui(ui, |ui| {
                for candidate in Lang::ALL {
                    ui.selectable_value(lang, candidate, candidate.label());
                }
            });
    });
}

impl App for PhototoolApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut Frame) {
        let ctx = ui.ctx().clone();
        self.drain_task_events();

        egui::Panel::top("phototool_top").show(ui, |ui| {
            language_selector(ui, &mut self.lang);
            let i18n = I18n::new(self.lang);
            if self.font_warning {
                ui.colored_label(Color32::LIGHT_RED, i18n.text(Key::CjkFontWarning));
            }
            ui.horizontal(|ui| {
                ui.label(i18n.text(Key::WorkingDirectory));
                ui.add(
                    egui::TextEdit::singleline(&mut self.working_directory)
                        .desired_width(520.0)
                        .font(egui::TextStyle::Monospace),
                );
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .selectable_label(self.show_pipeline, i18n.text(Key::PipelineTab))
                    .clicked()
                {
                    self.show_pipeline = true;
                }
                for tool in Tool::ALL {
                    if ui
                        .selectable_label(
                            !self.show_pipeline && self.tool == tool,
                            tool.crate_name(),
                        )
                        .clicked()
                    {
                        self.show_pipeline = false;
                        self.tool = tool;
                    }
                }
            });
            ui.horizontal(|ui| {
                let running = self.task.is_some();
                if self.show_pipeline {
                    ui.label(i18n.text(Key::RunPipelineStageBelow));
                } else {
                    let label = i18n.run_tool(self.tool.crate_name());
                    if ui.add_enabled(!running, egui::Button::new(label)).clicked() {
                        self.start_task();
                    }
                }
                if let Some(task) = &mut self.task {
                    if ui
                        .add_enabled(
                            task.cancel.is_some(),
                            egui::Button::new(i18n.text(Key::Cancel)),
                        )
                        .clicked()
                    {
                        task.cancel();
                    }
                    ui.spinner();
                }
                let (status, color) = self.status_text(i18n);
                ui.colored_label(color, status);
            });
        });

        egui::Panel::bottom("phototool_console")
            .resizable(true)
            .default_size(240.0)
            .show(ui, |ui| {
                let i18n = I18n::new(self.lang);
                ui.horizontal(|ui| {
                    ui.heading(i18n.text(Key::OutputConsole));
                    if ui.button(i18n.text(Key::Clear)).clicked() {
                        self.console.clear();
                    }
                });
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &self.console {
                            let text = line.render(i18n);
                            if line.stderr() {
                                ui.colored_label(Color32::LIGHT_RED, text);
                            } else {
                                ui.monospace(text);
                            }
                        }
                    });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let i18n = I18n::new(self.lang);
                if self.show_pipeline {
                    self.draw_pipeline(ui, i18n);
                } else {
                    self.draw_form(ui, i18n);
                }
            });
        });

        if self.task.is_some() {
            ctx.request_repaint_after(REPAINT_INTERVAL);
        }
    }
}

pub fn run() -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("phototool")
            .with_inner_size([1100.0, 900.0]),
        ..Default::default()
    };
    eframe::run_native(
        "phototool",
        options,
        Box::new(|cc| Ok(Box::new(PhototoolApp::new(cc)))),
    )
    .map_err(|error| anyhow!("failed to start native GUI: {error}"))
    .with_context(|| "phototool GUI exited with an error")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(line: &ConsoleLine) -> String {
        line.render(I18n::new(Lang::English))
    }

    fn line_is_stderr(line: &ConsoleLine) -> bool {
        line.stderr()
    }

    #[test]
    fn durations_show_whole_seconds_minutes_and_hours() {
        let i18n = I18n::new(Lang::English);
        assert_eq!(i18n.duration(Duration::from_millis(999)), "0s");
        assert_eq!(i18n.duration(Duration::from_secs(59)), "59s");
        assert_eq!(i18n.duration(Duration::from_secs(60)), "1m 00s");
        assert_eq!(i18n.duration(Duration::from_secs(3599)), "59m 59s");
        assert_eq!(i18n.duration(Duration::from_secs(3600)), "1h 00m 00s");
        assert_eq!(i18n.duration(Duration::from_secs(90061)), "25h 01m 01s");
    }

    #[test]
    fn pump_lines_keeps_stdout_and_stderr_text() {
        let (tx, rx) = mpsc::channel();
        pump_lines(&b"first\nsecond\r\n"[..], &tx, false);
        pump_lines(&b"last"[..], &tx, true);
        drop(tx);
        let lines: Vec<_> = rx
            .try_iter()
            .map(|line| (line_text(&line), line_is_stderr(&line)))
            .collect();
        assert_eq!(
            lines,
            [
                ("first".into(), false),
                ("second".into(), false),
                ("last".into(), true)
            ]
        );
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("phototool-gui-{tag}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn wait_until(app: &mut PhototoolApp, done: impl Fn(&PhototoolApp) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.drain_task_events();
            if done(app) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out: {:?}", app.console);
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn running_a_script_streams_output_and_exit_code() {
        let dir = TestDir::new("exit");
        std::fs::write(
            dir.0.join("flow.sh"),
            "printf 'out\\n'\nprintf 'err\\n' >&2\nexit 7\n",
        )
        .unwrap();
        let mut app = PhototoolApp::initial();
        app.pipeline_root = Some(dir.0.clone());
        app.start_pipeline(PipelineStage::Flow);
        wait_until(&mut app, |app| app.task.is_none());

        assert!(
            app.console
                .iter()
                .any(|line| line_text(line) == "out" && !line_is_stderr(line))
        );
        assert!(
            app.console
                .iter()
                .any(|line| line_text(line) == "err" && line_is_stderr(line))
        );
        let RunStatus::Finished {
            code: Some(7),
            elapsed,
        } = app.status
        else {
            panic!("unexpected result: {:?}", app.status);
        };
        let i18n = I18n::new(Lang::English);
        let duration = i18n.duration(elapsed);
        assert_eq!(
            app.status_text(i18n).0,
            format!("Finished (exit 7) ({duration})")
        );
        assert_eq!(
            line_text(app.console.last().unwrap()),
            format!("[bash flow.sh exited: 7] ({duration})")
        );
    }

    #[cfg(unix)]
    fn assert_stopped(pid: u32) {
        let probe = Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap();
        assert!(!probe.status.success(), "process {pid} still exists");
    }

    #[cfg(unix)]
    #[test]
    fn dropping_a_running_task_reaps_the_child() {
        let dir = TestDir::new("drop");
        let mut command = Command::new("bash");
        command
            .current_dir(&dir.0)
            .args(["-c", "echo $$; exec sleep 30"]);
        let task = RunningTask::from_command(command, "probe".into(), &dir.0, false).unwrap();
        let pid = task
            .output
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .render(I18n::new(Lang::English))
            .parse()
            .unwrap();
        drop(task);
        assert_stopped(pid);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_stops_script_and_descendant_then_allows_another_run() {
        let dir = TestDir::new("cancel");
        let script = dir.0.join("flow.sh");
        // The trap reaps sleep and deliberately exits successfully on TERM.
        std::fs::write(
            &script,
            r#"
            trap 'wait "$sleeper"; exit 0' TERM
            sleep 30 &
            sleeper=$!
            echo "$sleeper"
            wait "$sleeper"
        "#,
        )
        .unwrap();
        let mut app = PhototoolApp::initial();
        app.pipeline_root = Some(dir.0.clone());
        app.start_pipeline(PipelineStage::Flow);
        wait_until(&mut app, |app| {
            app.console
                .iter()
                .any(|line| line_text(line).parse::<u32>().is_ok())
        });
        let sleeper = app
            .console
            .iter()
            .find_map(|line| line_text(line).parse::<u32>().ok())
            .unwrap();
        let i18n = I18n::new(Lang::English);
        assert!(
            app.status_text(i18n)
                .0
                .starts_with("Running bash flow.sh... (")
        );
        let task = app.task.as_mut().unwrap();
        let started = task.started;
        task.cancel();
        task.cancel();
        assert!(app.status_text(i18n).0.starts_with("Cancelling "));
        app.start_pipeline(PipelineStage::Flow);
        assert_eq!(app.task.as_ref().unwrap().started, started);

        wait_until(&mut app, |app| app.task.is_none());
        let RunStatus::Cancelled { elapsed } = app.status else {
            panic!("unexpected result: {:?}", app.status);
        };
        let duration = i18n.duration(elapsed);
        assert_eq!(app.status_text(i18n).0, format!("Cancelled ({duration})"));
        assert_eq!(
            line_text(app.console.last().unwrap()),
            format!("[Cancelled bash flow.sh] ({duration})")
        );
        assert_stopped(sleeper);

        std::fs::write(&script, "exit 0\n").unwrap();
        app.start_pipeline(PipelineStage::Flow);
        wait_until(&mut app, |app| app.task.is_none());
        assert!(matches!(
            app.status,
            RunStatus::Finished { code: Some(0), .. }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn review_cancel_closes_pipe_for_cleanup_before_forcing_exit() {
        let dir = TestDir::new("review");
        let script = dir.0.join("review.sh");
        std::fs::write(
            &script,
            r#"
            test "$PHOTOTOOL_REVIEW_PIPE" = 1 || exit 1
            echo ready
            read -r line || echo closed > cleaned
        "#,
        )
        .unwrap();
        let mut app = PhototoolApp::initial();
        app.task = Some(RunningTask::spawn_script(&script, &[], dir.0.clone()).unwrap());
        wait_until(&mut app, |app| {
            app.console.iter().any(|line| line_text(line) == "ready")
        });
        assert!(!dir.0.join("cleaned").exists());
        app.task.as_mut().unwrap().cancel();
        wait_until(&mut app, |app| app.task.is_none());
        assert!(matches!(app.status, RunStatus::Cancelled { .. }));
        assert!(dir.0.join("cleaned").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn cancel_forces_a_worker_that_ignores_term_to_exit() {
        let dir = TestDir::new("force");
        let mut command = Command::new("bash");
        command
            .current_dir(&dir.0)
            .args(["-c", "trap '' TERM; echo ready; exec sleep 30"]);
        let mut app = PhototoolApp::initial();
        app.task = Some(RunningTask::from_command(command, "probe".into(), &dir.0, false).unwrap());
        wait_until(&mut app, |app| {
            app.console.iter().any(|line| line_text(line) == "ready")
        });
        app.task.as_mut().unwrap().cancel();
        wait_until(&mut app, |app| app.task.is_none());
        assert!(matches!(app.status, RunStatus::Cancelled { .. }));
    }
}
