//! Native egui launcher. The GUI never calls a tool's `run` directly: every
//! task is a `phototool` worker subprocess so ORT and tool state stay isolated.

use std::io::{self, BufRead, BufReader, Read};
#[cfg(unix)]
use std::os::unix::{
    net::UnixStream,
    process::{CommandExt, ExitStatusExt},
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use clap::Parser;
use eframe::egui::{self, Color32};
use eframe::{App, CreationContext, Frame};

use crate::form::{Forms, Tool};
use crate::i18n::{self, I18n, Key, Lang};
use crate::pipeline::{self, PipelineError, PipelineForm, PipelineStage};
use crate::worker::{self, ParsedTool, WORKER_ENV};

const REPAINT_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
enum ConsoleLine {
    Raw { text: String, stderr: bool },
    Message { message: UiMessage, stderr: bool },
    Result(TaskResult),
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
            Self::Result(result) => !result.exit.success(),
        }
    }

    fn render(&self, i18n: I18n) -> String {
        match self {
            Self::Raw { text, .. } => text.clone(),
            Self::Message { message, .. } => message.render(i18n),
            Self::Result(result) => format!("[{}]", result.render(i18n)),
        }
    }
}

#[derive(Debug, Clone)]
enum UiMessage {
    Key(Key),
    FailedToStart(TaskStartError),
    FailedToLocateExecutable(String),
    FailedToWait { label: String, error: String },
    MonitorPanicked(String),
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
            Self::MonitorPanicked(label) => {
                format!("{label} {}", i18n.text(Key::TaskMonitorPanicked))
            }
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
    Finished(TaskResult),
    Failed { message: UiMessage },
}

#[derive(Debug, Clone, Copy)]
enum TaskExit {
    Natural(ExitStatus),
    Cancelled(ExitStatus),
}

impl TaskExit {
    fn success(self) -> bool {
        matches!(self, Self::Natural(status) if status.success())
    }

    fn key(self, label: &str) -> Key {
        match self {
            Self::Cancelled(_) => Key::Cancelled,
            Self::Natural(status) if status.success() => Key::Completed,
            Self::Natural(status)
                if status.code() == Some(1)
                    && matches!(
                        Tool::from_crate_name(label),
                        Some(
                            Tool::PhotoDevelop
                                | Tool::PhotoRate
                                | Tool::PhotoRetouch
                                | Tool::PhotoFlow
                        )
                    ) =>
            {
                Key::PartialFailure
            }
            Self::Natural(_) => Key::ExecutionFailed,
        }
    }
}

#[derive(Debug, Clone)]
struct TaskResult {
    label: String,
    exit: TaskExit,
    elapsed: Duration,
    directory: Option<PathBuf>,
}

impl TaskResult {
    fn render(&self, i18n: I18n) -> String {
        let (TaskExit::Natural(status) | TaskExit::Cancelled(status)) = self.exit;
        let detail = match status.code() {
            Some(code) => format!("{} {code}", i18n.text(Key::ExitCode)),
            #[cfg(unix)]
            None if let Some(signal) = status.signal() => {
                format!("{} {signal}", i18n.text(Key::Signal))
            }
            None => i18n.text(Key::TerminatedBySignal).to_owned(),
        };
        let key = self.exit.key(&self.label);
        let mut text = format!(
            "{} {} ({detail}, {})",
            i18n.text(key),
            self.label,
            i18n.duration(self.elapsed)
        );
        if key == Key::Cancelled {
            text.push_str(i18n.text(Key::PublishedKept));
        }
        with_directory(text, self.directory.as_deref(), i18n)
    }
}

fn with_directory(mut text: String, directory: Option<&Path>, i18n: I18n) -> String {
    if let Some(dir) = directory {
        text.push_str(&format!(
            "  {} {}",
            i18n.text(Key::ResultDirectory),
            dir.display()
        ));
    }
    text
}

// Resolve the launch arguments once. Edited fields, blank defaults and tab changes
// after launch must not change the directory reported for this job.
fn output_directory(tool: Tool, args: &[String], cwd: &Path) -> Option<PathBuf> {
    let argv: Vec<_> = args.iter().map(Into::into).collect();
    let dir = match worker::parse_tool_args(tool, &argv).ok()? {
        ParsedTool::PhotoDevelop(a) if !a.dry_run && !a.stats => a.output,
        ParsedTool::PhotoRate(a) if !a.dry_run => a.output,
        ParsedTool::PhotoRetouch(a) if !a.dry_run => a.output,
        ParsedTool::PhotoFlow(a) if !a.new_out => a.out.unwrap_or_else(|| "rundata/flow".into()),
        ParsedTool::CpDedup(a) if a.paths.len() >= 2 => a.paths.last()?.clone(),
        _ => return None,
    };
    std::path::absolute(cwd.join(dir)).ok()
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopMode {
    Signal,
    Worker,
    Review,
}

const POLL: Duration = Duration::from_millis(25);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

fn terminate(child: &mut Child, mode: StopMode) -> io::Result<TaskExit> {
    if let Some(status) = child.try_wait()? {
        return Ok(TaskExit::Natural(status));
    }
    #[cfg(unix)]
    let (term, kill) = {
        // Keep the leader unreaped until both signals have been sent, so the
        // group ID cannot be reused even if bash exits before its children.
        let group = format!("-{}", child.id());
        let signal = |name: &str| {
            Command::new("/bin/kill")
                .args([name, "--", &group])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        let term = signal("-TERM");
        if term {
            thread::sleep(Duration::from_millis(200));
        }
        (term, signal("-KILL"))
    };
    #[cfg(windows)]
    let tree_killed = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &child.id().to_string()])
        .output()
        .is_ok_and(|o| o.status.success());
    let direct = child.kill().is_ok();
    let status = child.wait()?;
    #[cfg(unix)]
    let interrupted = match status.signal() {
        Some(15) => term,
        Some(9) => kill || direct,
        // A script can explicitly trap TERM, reap its children and exit 0.
        None => term && mode == StopMode::Signal && status.success(),
        _ => false,
    };
    #[cfg(windows)]
    let interrupted = tree_killed || direct;
    #[cfg(not(any(unix, windows)))]
    let interrupted = direct;
    Ok(if interrupted || acknowledged(mode, status) {
        TaskExit::Cancelled(status)
    } else {
        TaskExit::Natural(status)
    })
}

fn acknowledged(mode: StopMode, status: ExitStatus) -> bool {
    match mode {
        StopMode::Worker => status.code() == Some(i32::from(photo_develop::stop::CANCELLED)),
        StopMode::Review => status.success(),
        StopMode::Signal => false,
    }
}

fn wait_for_task(
    child: &mut Child,
    requests: Receiver<()>,
    mode: StopMode,
) -> io::Result<TaskExit> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(TaskExit::Natural(status));
        }
        if !matches!(
            requests.recv_timeout(POLL),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
    // A queued cancel may have raced with exit, even when a descendant still
    // owns the output streams. Sample the leader before doing anything to it.
    if let Some(status) = child.try_wait()? {
        return Ok(TaskExit::Natural(status));
    }
    if mode != StopMode::Signal && child.stdin.take().is_some() {
        let deadline = Instant::now() + STOP_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Ok(if acknowledged(mode, status) {
                    TaskExit::Cancelled(status)
                } else {
                    TaskExit::Natural(status)
                });
            }
            thread::sleep(POLL);
        }
    }
    terminate(child, mode)
}

struct RunningTask {
    label: String,
    started: Instant,
    output: Receiver<ConsoleLine>,
    cancel: Option<Sender<()>>,
    monitor: Option<JoinHandle<io::Result<(TaskExit, Duration)>>>,
    directory: Option<PathBuf>,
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
    fn cancel(&mut self) -> bool {
        if self.cancel.as_ref().is_some_and(|tx| tx.send(()).is_ok()) {
            self.cancel = None;
            return true;
        }
        false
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
        let mode = if review {
            command.env("PHOTOTOOL_REVIEW_PIPE", "1");
            StopMode::Review
        } else if Tool::from_crate_name(&label).is_some_and(worker::cooperative) {
            command.env(worker::STOP_PIPE, "1");
            StopMode::Worker
        } else {
            StopMode::Signal
        };
        #[cfg(unix)]
        let readers = (
            stdout.try_clone().map_err(start_error)?,
            stderr.try_clone().map_err(start_error)?,
        );
        let started = Instant::now();
        let mut child = command
            .stdin(if mode != StopMode::Signal {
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
            let out_tx = tx.clone();
            let out = thread::spawn(move || pump_lines(stdout, &out_tx, false));
            let err = thread::spawn(move || pump_lines(stderr, &tx, true));
            let result = wait_for_task(&mut child, requests, mode);
            let elapsed = started.elapsed();
            // A descendant can keep the streams open after the leader exits.
            // Bound the final drain independently of the task's exit status.
            let deadline = Instant::now() + Duration::from_millis(250);
            while !(out.is_finished() && err.is_finished()) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            #[cfg(unix)]
            {
                let _ = readers.0.shutdown(std::net::Shutdown::Read);
                let _ = readers.1.shutdown(std::net::Shutdown::Read);
                let _ = out.join();
                let _ = err.join();
            }
            result.map(|exit| (exit, elapsed))
        });

        Ok(Self {
            label,
            started,
            output,
            cancel: Some(cancel),
            monitor: Some(monitor),
            directory: None,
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
        let mut task = Self::from_command(
            command,
            tool.crate_name().to_owned(),
            &cwd,
            tool == Tool::PhotoReview,
        )
        .map_err(UiMessage::FailedToStart)?;
        task.directory = output_directory(tool, &args, &cwd);
        Ok(task)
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
        let mut task = Self::from_command(
            command,
            format!("bash {name}"),
            &cwd,
            name == PipelineStage::Review.script_name(),
        )
        .map_err(UiMessage::FailedToStart)?;
        task.directory = match name {
            "flow.sh" => output_directory(Tool::PhotoFlow, args, &cwd),
            "pick.sh" => std::path::absolute(cwd.join("rundata/picked")).ok(),
            _ => None,
        };
        Ok(task)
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

// Couple each editor's ID to the field it edits, independently of layout
// order and translations. The enclosing page supplies the rest of the ID.
macro_rules! field {
    ($form:expr, $field:ident) => {
        (stringify!($field), &mut $form.$field)
    };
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

    fn worker_directory(&self) -> PathBuf {
        if self.working_directory.trim().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(self.working_directory.trim())
        }
    }

    fn show_rate_paths(&self, ui: &mut egui::Ui, i18n: I18n, args: photo_rate::Args) {
        if args.dry_run {
            ui.label(i18n.text(Key::RatePreviewHint));
        } else {
            ui.colored_label(ui.visuals().warn_fg_color, i18n.text(Key::RateMoveWarning));
        }
        let cwd = self.worker_directory();
        let cwd = std::path::absolute(&cwd).unwrap_or(cwd);
        ui.label(format!(
            "{}  {}",
            i18n.text(Key::RateArchive),
            cwd.join(args.output).display()
        ));
        egui::ScrollArea::vertical()
            .max_height(64.0)
            .show(ui, |ui| {
                for path in args.paths {
                    ui.label(format!(
                        "{}  {}",
                        i18n.text(Key::RateInput),
                        cwd.join(path).display()
                    ));
                }
            });
    }

    fn start_task(&mut self) {
        if self.task.is_some() {
            return;
        }
        let tool = self.tool;
        let args = self.forms.args(tool);
        let cwd = self.worker_directory();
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
        let (monitor, label, directory) = {
            let Some(task) = &mut self.task else { return };
            // Check completion first so the final drain includes every console line.
            let monitor = task.monitor.take_if(|monitor| monitor.is_finished());
            self.console.extend(task.output.try_iter());
            let Some(monitor) = monitor else { return };
            (monitor, task.label.clone(), task.directory.take())
        };
        let result = match monitor.join() {
            Ok(result) => result,
            Err(_) => {
                self.fail(UiMessage::MonitorPanicked(label));
                self.task = None;
                return;
            }
        };
        match result {
            Ok((exit, elapsed)) => {
                let result = TaskResult {
                    label,
                    exit,
                    elapsed,
                    directory,
                };
                self.status = RunStatus::Finished(result.clone());
                self.console.push(ConsoleLine::Result(result));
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
            let text = i18n.running(&task.label, task.started.elapsed(), task.cancel.is_none());
            return (
                with_directory(text, task.directory.as_deref(), i18n),
                Color32::YELLOW,
            );
        }
        match &self.status {
            RunStatus::Idle => (i18n.text(Key::Idle).to_owned(), Color32::GRAY),
            RunStatus::Finished(result) => {
                let color = if result.exit.success() {
                    Color32::LIGHT_GREEN
                } else {
                    Color32::LIGHT_RED
                };
                (result.render(i18n), color)
            }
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
        path_field(
            ui,
            i18n,
            Key::PickSources,
            field!(self.pipeline, pick_sources),
        );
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
        path_field(
            ui,
            i18n,
            Key::FlowInputs,
            field!(self.pipeline, flow_inputs),
        );
        text_field(ui, i18n, Key::RunOutput, field!(self.pipeline, flow_out));
        text_field(ui, i18n, Key::Jobs, field!(self.pipeline, flow_jobs));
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
        text_field(
            ui,
            i18n,
            Key::RunDirectory,
            field!(self.pipeline, review_run),
        );
        text_field(
            ui,
            i18n,
            Key::Destination,
            field!(self.pipeline, review_dest),
        );
        text_field(
            ui,
            i18n,
            Key::ReviewStatePath,
            field!(self.pipeline, review_state),
        );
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
                path_field(ui, i18n, Key::InputRawPaths, field!(form, paths));
                text_field(ui, i18n, Key::Tolerance, field!(form, tol));
                text_field(ui, i18n, Key::ScrfdScore, field!(form, score));
                text_field(ui, i18n, Key::ModelFile, field!(form, model));
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
                checkbox(ui, i18n, Key::RealRawDevelopment, &mut form.raw);
                text_field(ui, i18n, Key::DevelopRecipe, field!(form, develop_recipe));
            }
            Tool::CpDedup => {
                let form = &mut self.forms.cp_dedup;
                path_field(ui, i18n, Key::SourcesDestination, field!(form, paths));
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
            }
            Tool::PhotoDevelop => {
                let form = &mut self.forms.photo_develop;
                path_field(ui, i18n, Key::InputRawPaths, field!(form, inputs));
                text_field(ui, i18n, Key::OutputDirectory, field!(form, output));
                text_field(ui, i18n, Key::RecipeJson, field!(form, recipe));
                text_field(ui, i18n, Key::JpegQuality, field!(form, quality));
                checkbox(ui, i18n, Key::DryRun, &mut form.dry_run);
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
                checkbox(ui, i18n, Key::StatsJsonOnly, &mut form.stats);
            }
            Tool::PhotoRate => {
                let form = &mut self.forms.photo_rate;
                path_field(ui, i18n, Key::InputRawJpeg, field!(form, paths));
                text_field(ui, i18n, Key::OutputDirectory, field!(form, output));
                text_field(ui, i18n, Key::NimaModel, field!(form, model));
                checkbox(ui, i18n, Key::DryRun, &mut form.dry_run);
                checkbox(ui, i18n, Key::NoScorePrefix, &mut form.no_prefix);
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
                checkbox(ui, i18n, Key::RealRawDevelopment, &mut form.raw);
                text_field(ui, i18n, Key::DevelopRecipe, field!(form, develop_recipe));
            }
            Tool::PhotoRetouch => {
                let form = &mut self.forms.photo_retouch;
                path_field(ui, i18n, Key::InputRawJpeg, field!(form, paths));
                text_field(ui, i18n, Key::OutputDirectory, field!(form, output));
                text_field(ui, i18n, Key::NimaModel, field!(form, model));
                text_field(ui, i18n, Key::Beauty, field!(form, beauty));
                checkbox(ui, i18n, Key::FaceWhiteBalance, &mut form.face_wb);
                text_field(ui, i18n, Key::Eyes, field!(form, eyes));
                text_field(ui, i18n, Key::Background, field!(form, background));
                text_field(ui, i18n, Key::Alpha, field!(form, alpha));
                text_field(ui, i18n, Key::ReportJsonl, field!(form, report_jsonl));
                checkbox(ui, i18n, Key::DryRun, &mut form.dry_run);
                checkbox(ui, i18n, Key::Verbose, &mut form.verbose);
                checkbox(ui, i18n, Key::RealRawDevelopment, &mut form.raw);
                text_field(ui, i18n, Key::DevelopRecipe, field!(form, develop_recipe));
                checkbox(ui, i18n, Key::SaveRecipe, &mut form.save_recipe);
            }
            Tool::PhotoFlow => {
                let form = &mut self.forms.photo_flow;
                path_field(ui, i18n, Key::InputRawJpeg, field!(form, paths));
                text_field(ui, i18n, Key::RunOutputDirectory, field!(form, out));
                text_field(ui, i18n, Key::Jobs, field!(form, jobs));
                force_checkbox(ui, i18n, &mut form.force);
                checkbox(ui, i18n, Key::RealRawDevelopment, &mut form.raw);
                text_field(ui, i18n, Key::DevelopRecipe, field!(form, develop_recipe));
                text_field(ui, i18n, Key::Alpha, field!(form, alpha));
                text_field(ui, i18n, Key::Beauty, field!(form, beauty));
                checkbox(ui, i18n, Key::FaceWhiteBalance, &mut form.face_wb);
                text_field(ui, i18n, Key::Eyes, field!(form, eyes));
                text_field(ui, i18n, Key::Background, field!(form, background));
                text_field(ui, i18n, Key::NimaModel, field!(form, model));
            }
            Tool::PhotoReview => {
                let form = &mut self.forms.photo_review;
                text_field(ui, i18n, Key::PhotoFlowRunDirectory, field!(form, run_dir));
                text_field(ui, i18n, Key::ReviewDestination, field!(form, dest));
                text_field(ui, i18n, Key::ReviewStatePath, field!(form, state));
                ui.label(i18n.text(Key::ReviewFormDescription));
            }
        }
    }
}

fn text_field(
    ui: &mut egui::Ui,
    i18n: I18n,
    key: Key,
    (field, value): (&'static str, &mut String),
) {
    ui.horizontal(|ui| {
        ui.label(i18n.text(key));
        ui.add(egui::TextEdit::singleline(value).id_salt(field));
    });
}

fn path_field(
    ui: &mut egui::Ui,
    i18n: I18n,
    key: Key,
    (field, value): (&'static str, &mut String),
) {
    ui.label(i18n.text(key));
    ui.add(
        egui::TextEdit::multiline(value)
            .id_salt(field)
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .font(egui::TextStyle::Monospace),
    );
}

fn checkbox(ui: &mut egui::Ui, i18n: I18n, key: Key, value: &mut bool) {
    ui.checkbox(value, i18n.text(key));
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
                        .id_salt("working_directory")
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
            // Let the worker's parser expand blank paths and determine whether
            // it will actually move files, even for inputs starting with '-'.
            let rating = !self.show_pipeline && self.tool == Tool::PhotoRate;
            let rate_args = if rating {
                let argv = std::iter::once(self.tool.crate_name().to_owned())
                    .chain(self.forms.photo_rate.args());
                photo_rate::Args::try_parse_from(argv).ok()
            } else {
                None
            };
            ui.horizontal_wrapped(|ui| {
                let running = self.task.is_some();
                if self.show_pipeline {
                    ui.label(i18n.text(Key::RunPipelineStageBelow));
                } else {
                    let label = if rating {
                        let preview = rate_args
                            .as_ref()
                            .map_or(self.forms.photo_rate.dry_run, |a| a.dry_run);
                        i18n.text(if preview {
                            Key::RatePreview
                        } else {
                            Key::RateMove
                        })
                        .to_owned()
                    } else {
                        i18n.run_tool(self.tool.crate_name())
                    };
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
            if let Some(args) = rate_args {
                self.show_rate_paths(ui, i18n, args);
            } else if rating {
                ui.label(i18n.text(Key::RateInvalidOptions));
            }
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
                    ui.push_id("pipeline", |ui| self.draw_pipeline(ui, i18n));
                } else {
                    ui.push_id(self.tool.crate_name(), |ui| self.draw_form(ui, i18n));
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

    use egui::{
        Event, Modifiers,
        accesskit::{self, TreeUpdate},
    };

    fn launcher_frame(
        ctx: &egui::Context,
        app: &mut PhototoolApp,
        events: Vec<Event>,
    ) -> TreeUpdate {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100., 1100.),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut Frame::_new_kittest()));
        output.textures_delta.clear();
        output.platform_output.accesskit_update.unwrap()
    }

    fn click_widget(
        ctx: &egui::Context,
        app: &mut PhototoolApp,
        matches: impl Fn(&accesskit::Node) -> bool,
    ) {
        let tree = launcher_frame(ctx, app, vec![]);
        let rect = tree
            .nodes
            .iter()
            .find(|(_, node)| matches(node))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let pos = egui::pos2(
            (rect.x0 + rect.x1) as f32 / 2.,
            (rect.y0 + rect.y1) as f32 / 2.,
        );
        for pressed in [true, false] {
            launcher_frame(
                ctx,
                app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    }

    #[test]
    fn every_form_has_distinct_language_independent_editor_ids() {
        use std::collections::HashSet;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = PhototoolApp::initial();
        let mut seen = HashSet::new();
        let mut working_dir = None;
        for page in std::iter::once(None).chain(Tool::ALL.map(Some)) {
            app.show_pipeline = page.is_none();
            if let Some(tool) = page {
                app.tool = tool;
            }
            let [zh, en] = Lang::ALL.map(|lang| {
                app.lang = lang;
                let tree = launcher_frame(&ctx, &mut app, vec![]);
                tree.nodes
                    .into_iter()
                    .filter(|(_, n)| {
                        matches!(
                            n.role(),
                            accesskit::Role::MultilineTextInput | accesskit::Role::TextInput
                        )
                    })
                    .map(|(id, n)| (n.bounds().unwrap().y0 as i32, id))
                    .collect::<Vec<_>>()
            });
            let ids = |nodes: &[(i32, accesskit::NodeId)]| {
                nodes.iter().map(|&(_, id)| id).collect::<HashSet<_>>()
            };
            assert_eq!(ids(&zh), ids(&en));
            let top = zh.iter().min_by_key(|(y, _)| y).unwrap().1;
            assert_eq!(*working_dir.get_or_insert(top), top);
            for (_, id) in zh {
                if id != top {
                    assert!(seen.insert(id), "reused editor ID on {page:?}");
                }
            }
        }
        assert_eq!(seen.len(), 42);
    }

    #[test]
    fn path_edits_selection_and_history_stay_with_their_form_across_tabs_and_languages() {
        use egui::Key::{A, ArrowLeft, Z};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = PhototoolApp::initial();
        app.forms.photo_retouch.paths = "originals".into();
        app.forms.photo_rate.paths = "rate_only".into();
        launcher_frame(&ctx, &mut app, vec![]);
        let tab = |app: &mut PhototoolApp, tool: Tool| {
            click_widget(&ctx, app, |node| node.label() == Some(tool.crate_name()));
            assert_eq!((app.show_pipeline, app.tool), (false, tool));
        };
        let focus_path = |app: &mut PhototoolApp| {
            click_widget(&ctx, app, |node| {
                node.role() == accesskit::Role::MultilineTextInput
            });
            ctx.memory(|m| m.focused().unwrap())
        };
        let press = |app: &mut PhototoolApp, key, modifiers| {
            let events = [true, false].map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
            launcher_frame(&ctx, app, events.into());
        };
        let selection = |id| {
            let range = egui::TextEdit::load_state(&ctx, id)
                .unwrap()
                .cursor
                .char_range()
                .unwrap()
                .as_sorted_char_range();
            range.start.0..range.end.0
        };
        tab(&mut app, Tool::PhotoRetouch);
        let retouch = focus_path(&mut app);
        press(&mut app, A, Modifiers::COMMAND);
        assert_eq!(selection(retouch), 0..9);
        launcher_frame(&ctx, &mut app, vec![Event::Text("retouched".into())]);

        tab(&mut app, Tool::PhotoRate);
        let rate = focus_path(&mut app);
        assert_ne!(retouch, rate);
        press(&mut app, Z, Modifiers::COMMAND);
        assert_eq!(app.forms.photo_rate.paths, "rate_only");
        press(&mut app, A, Modifiers::COMMAND);
        launcher_frame(&ctx, &mut app, vec![Event::Text("归档".into())]);
        press(&mut app, ArrowLeft, Modifiers::SHIFT);
        assert_eq!(selection(rate), 1..2);
        assert_eq!(selection(retouch), 9..9);
        app.lang = Lang::English;
        let tree = launcher_frame(&ctx, &mut app, vec![]);
        assert_eq!(tree.focus, rate.accesskit_id());
        assert_eq!(selection(rate), 1..2);
        press(&mut app, Z, Modifiers::COMMAND);
        assert_eq!(app.forms.photo_rate.paths, "rate_only");
        assert_eq!(app.forms.photo_retouch.paths, "retouched");
        tab(&mut app, Tool::PhotoRetouch);
        assert_eq!(focus_path(&mut app), retouch);
        press(&mut app, Z, Modifiers::COMMAND);
        assert_eq!(app.forms.photo_retouch.paths, "originals");
        tab(&mut app, Tool::PhotoRate);
        ctx.memory_mut(|m| m.request_focus(rate));
        press(&mut app, Z, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(app.forms.photo_rate.paths, "归档");
        assert_eq!(selection(rate), 1..2);
        assert_eq!(app.forms.photo_retouch.paths, "originals");
    }

    #[test]
    fn rate_preview_and_move_show_worker_paths_and_consequences_in_both_languages() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = PhototoolApp::initial();
        app.show_pipeline = false;
        app.tool = Tool::PhotoRate;
        let cwd = std::env::current_dir().unwrap().join("photos");
        app.working_directory = cwd.display().to_string();
        assert!(!app.forms.photo_rate.dry_run);
        for lang in Lang::ALL {
            app.lang = lang;
            let t = I18n::new(lang);
            for dry_run in [false, true] {
                app.forms.photo_rate.dry_run = dry_run;
                app.forms.photo_rate.output.clear();
                app.forms.photo_rate.paths = " \n".into();
                let tree = launcher_frame(&ctx, &mut app, vec![]);
                for (button, hint, shown) in [
                    (Key::RateMove, Key::RateMoveWarning, !dry_run),
                    (Key::RatePreview, Key::RatePreviewHint, dry_run),
                ] {
                    assert_eq!(
                        tree.nodes
                            .iter()
                            .any(|(_, n)| n.label() == Some(t.text(button))),
                        shown
                    );
                    assert_eq!(
                        tree.nodes
                            .iter()
                            .any(|(_, n)| n.value() == Some(t.text(hint))),
                        shown
                    );
                    assert_ne!(
                        I18n::default().text(button),
                        I18n::new(Lang::English).text(button)
                    );
                    assert_ne!(
                        I18n::default().text(hint),
                        I18n::new(Lang::English).text(hint)
                    );
                }
                let check = |tree: &TreeUpdate, key, path: &str| {
                    let expected = format!("{}  {}", t.text(key), cwd.join(path).display());
                    assert!(
                        tree.nodes.iter().any(|(_, n)| n.value() == Some(&expected)),
                        "{expected}"
                    );
                };
                check(&tree, Key::RateInput, "rundata/picked");
                check(&tree, Key::RateArchive, "rundata/rated");
                app.forms.photo_rate.paths = " card 1 \n /other/file.jpg ".into();
                app.forms.photo_rate.output = " sorted ".into();
                let tree = launcher_frame(&ctx, &mut app, vec![]);
                check(&tree, Key::RateInput, "card 1");
                check(&tree, Key::RateInput, "/other/file.jpg");
                check(&tree, Key::RateArchive, "sorted");
            }
            // A literal "--" ends option parsing. Do not promise a dry run
            // when clap would treat the subsequent -n as an input path.
            app.forms.photo_rate.paths = "album\n--".into();
            let tree = launcher_frame(&ctx, &mut app, vec![]);
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(t.text(Key::RateMove)))
            );
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some(t.text(Key::RateMoveWarning)))
            );
        }
    }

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
        let i18n = I18n::new(Lang::English);
        let text = app.status_text(i18n).0;
        assert!(text.starts_with("Failed bash flow.sh (exit 7,"), "{text}");
        assert_eq!(line_text(app.console.last().unwrap()), format!("[{text}]"));
    }

    #[cfg(unix)]
    #[test]
    fn late_cancel_cannot_hide_natural_exit_before_event_drain() {
        let dir = TestDir::new("late");
        for (script, zh, en) in [
            (
                "exit 0",
                "已完成 bash flow.sh (退出码 0",
                "Completed bash flow.sh (exit 0",
            ),
            (
                "exit 7",
                "执行失败 bash flow.sh (退出码 7",
                "Failed bash flow.sh (exit 7",
            ),
            (
                "exit 1",
                "执行失败 bash flow.sh (退出码 1",
                "Failed bash flow.sh (exit 1",
            ),
            (
                "kill -TERM $$",
                "执行失败 bash flow.sh (信号 15",
                "Failed bash flow.sh (signal 15",
            ),
        ] {
            std::fs::write(dir.0.join("flow.sh"), format!("echo finished\n{script}\n")).unwrap();
            let mut app = PhototoolApp::initial();
            app.pipeline_root = Some(dir.0.clone());
            app.start_pipeline(PipelineStage::Flow);
            let task = app.task.as_mut().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !task.monitor.as_ref().unwrap().is_finished() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
            // No GUI event poll between natural exit and the user's click.
            assert!(!task.cancel());
            assert!(task.cancel.is_some());
            app.show_pipeline = false;
            app.tool = Tool::PhotoReview;
            app.drain_task_events();
            for (lang, expected) in [(Lang::ZhCn, zh), (Lang::English, en)] {
                app.lang = lang;
                let i18n = I18n::new(app.lang);
                let text = app.status_text(i18n).0;
                assert!(text.starts_with(expected), "{text}");
                assert_eq!(
                    app.console.last().unwrap().render(i18n),
                    format!("[{text}]")
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn worker_must_acknowledge_stop_and_keeps_its_own_name_and_directory() {
        let dir = TestDir::new("ack");
        for (code, expected) in [
            (0, "已完成"),
            (1, "部分失败"),
            (2, "执行失败"),
            (7, "执行失败"),
            (130, "已取消"),
        ] {
            let mut cmd = Command::new("bash");
            cmd.args(["-c", &format!(r#"test "$PHOTOTOOL_STOP_PIPE" = 1 || exit 3; echo ready; read -r line; exit {code}"#)]);
            let mut task =
                RunningTask::from_command(cmd, "photo-rate".into(), &dir.0, false).unwrap();
            task.directory =
                output_directory(Tool::PhotoRate, &["-o".into(), "my rated".into()], &dir.0);
            let mut app = PhototoolApp::initial();
            app.task = Some(task);
            wait_until(&mut app, |app| {
                app.console.iter().any(|line| line_text(line) == "ready")
            });
            assert!(app.task.as_mut().unwrap().cancel());
            assert!(
                app.status_text(I18n::default())
                    .0
                    .starts_with("正在停止 photo-rate")
            );
            app.tool = Tool::PhotoDevelop;
            app.forms.photo_rate.output = "unrelated".into();
            app.working_directory = "/edited".into();
            wait_until(&mut app, |app| app.task.is_none());
            let text = app.status_text(I18n::default()).0;
            assert!(
                text.starts_with(&format!("{expected} photo-rate (退出码 {code},")),
                "{text}"
            );
            assert!(text.contains("已发布的文件保留") == (code == 130));
            assert!(
                text.ends_with(&dir.0.join("my rated").display().to_string()),
                "{text}"
            );
            let mut en = I18n::new(Lang::English);
            assert!(app.status_text(en).0.contains("photo-rate"));
            en.lang = Lang::ZhCn;
            assert_eq!(app.status_text(en).0, text);
        }
    }

    #[test]
    fn directories_use_cli_defaults_and_skip_previews() {
        let cwd = std::env::current_dir().unwrap();
        for (tool, name) in [
            (Tool::PhotoDevelop, "developed"),
            (Tool::PhotoRetouch, "retouched"),
            (Tool::PhotoRate, "rated"),
        ] {
            assert_eq!(
                output_directory(tool, &[], &cwd),
                Some(cwd.join("rundata").join(name))
            );
            assert_eq!(output_directory(tool, &["-n".into()], &cwd), None);
        }
        assert_eq!(
            output_directory(Tool::PhotoDevelop, &["--stats".into()], &cwd),
            None
        );
        assert_eq!(
            output_directory(Tool::PhotoFlow, &["--new-out".into()], &cwd),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn inherited_output_stream_does_not_delay_exit_or_change_its_code() {
        let dir = TestDir::new("streams");
        let mut cmd = Command::new("bash");
        cmd.args(["-c", "sleep 3 & echo leader; exit 7"]);
        let mut app = PhototoolApp::initial();
        let started = Instant::now();
        app.task = Some(RunningTask::from_command(cmd, "probe".into(), &dir.0, false).unwrap());
        wait_until(&mut app, |app| app.task.is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(app.console.iter().any(|line| line_text(line) == "leader"));
        assert!(
            app.status_text(I18n::default())
                .0
                .contains("执行失败 probe (退出码 7")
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
        assert!(app.status_text(i18n).0.starts_with("Stopping "));
        app.start_pipeline(PipelineStage::Flow);
        assert_eq!(app.task.as_ref().unwrap().started, started);

        wait_until(&mut app, |app| app.task.is_none());
        let text = app.status_text(i18n).0;
        assert!(
            text.starts_with("Cancelled bash flow.sh (exit 0,"),
            "{text}"
        );
        assert_eq!(line_text(app.console.last().unwrap()), format!("[{text}]"));
        assert_stopped(sleeper);

        std::fs::write(&script, "exit 0\n").unwrap();
        app.start_pipeline(PipelineStage::Flow);
        wait_until(&mut app, |app| app.task.is_none());
        assert!(matches!(
            app.status,
            RunStatus::Finished(ref result) if result.exit.success()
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
        assert!(matches!(
            app.status,
            RunStatus::Finished(TaskResult {
                exit: TaskExit::Cancelled(_),
                ..
            })
        ));
        assert!(dir.0.join("cleaned").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_script_that_fails_while_stopping_keeps_its_failure() {
        let dir = TestDir::new("cancel-error");
        let mut command = Command::new("bash");
        command.args(["-c", "trap 'exit 7' TERM; echo ready; sleep 30 & wait"]);
        let mut app = PhototoolApp::initial();
        app.task =
            Some(RunningTask::from_command(command, "script".into(), &dir.0, false).unwrap());
        wait_until(&mut app, |app| {
            app.console.iter().any(|line| line_text(line) == "ready")
        });
        assert!(app.task.as_mut().unwrap().cancel());
        wait_until(&mut app, |app| app.task.is_none());
        assert!(
            app.status_text(I18n::default())
                .0
                .contains("执行失败 script (退出码 7")
        );
    }

    #[cfg(unix)]
    #[test]
    fn cancel_forces_a_worker_that_ignores_pipe_and_term_to_exit() {
        let dir = TestDir::new("force");
        let mut command = Command::new("bash");
        command
            .current_dir(&dir.0)
            .args(["-c", "trap '' TERM; echo ready; exec sleep 30"]);
        let mut app = PhototoolApp::initial();
        app.task = Some(
            RunningTask::from_command(command, "photo-retouch".into(), &dir.0, false).unwrap(),
        );
        wait_until(&mut app, |app| {
            app.console.iter().any(|line| line_text(line) == "ready")
        });
        let requested = Instant::now();
        assert!(app.task.as_mut().unwrap().cancel());
        wait_until(&mut app, |app| app.task.is_none());
        assert!(requested.elapsed() >= STOP_TIMEOUT);
        assert!(
            app.status_text(I18n::default())
                .0
                .contains("已取消 photo-retouch (信号 9")
        );
    }
}
