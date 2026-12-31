use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use eframe::egui::{Context, FontData, FontFamily, FontInsert, FontPriority, InsertFontFamily};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    ZhCn,
    English,
}

impl Lang {
    pub const ALL: [Self; 2] = [Self::ZhCn, Self::English];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ZhCn => "中文",
            Self::English => "English",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    LanguageLabel,
    CjkFontWarning,
    WorkingDirectory,
    PipelineTab,
    Run,
    RunPipelineStageBelow,
    Cancel,
    OutputConsole,
    Clear,
    ThreeStagePipeline,
    PipelineDescription,
    Scripts,
    ScriptsNotFound,
    PickHeading,
    PickDescription,
    PickSources,
    RunPick,
    FlowHeading,
    FlowDescription,
    FlowInputs,
    RunOutput,
    Jobs,
    NewOutputDirectory,
    Force,
    ForceTooltip,
    VerboseLiveLogs,
    FaceWhiteBalance,
    RunFlow,
    ReviewHeading,
    ReviewDescription,
    RunDirectory,
    Destination,
    ReviewDestination,
    ReviewStatePath,
    RunReview,
    InputRawPaths,
    Tolerance,
    ScrfdScore,
    ModelFile,
    NimaModel,
    Verbose,
    RealRawDevelopment,
    DevelopRecipe,
    SourcesDestination,
    InputRawJpeg,
    OutputDirectory,
    RecipeJson,
    JpegQuality,
    DryRun,
    RatePreview,
    RateMove,
    RatePreviewHint,
    RateMoveWarning,
    RateInput,
    RateArchive,
    RateInvalidOptions,
    StatsJsonOnly,
    NoScorePrefix,
    Beauty,
    Eyes,
    Background,
    Alpha,
    ReportJsonl,
    SaveRecipe,
    RunOutputDirectory,
    PhotoFlowRunDirectory,
    ReviewFormDescription,
    Running,
    Cancelling,
    Idle,
    Completed,
    PartialFailure,
    ExecutionFailed,
    ExitCode,
    Signal,
    PublishedKept,
    ResultDirectory,
    TerminatedBySignal,
    Cancelled,
    FailedToStart,
    FailedToLocateExecutable,
    FailedToWait,
    TaskMonitorPanicked,
    ReviewDestinationNoRoot,
    ReviewDestinationNoFlow,
    InvalidUtf8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct I18n {
    pub lang: Lang,
}

impl I18n {
    pub const fn new(lang: Lang) -> Self {
        Self { lang }
    }

    pub const fn text(self, key: Key) -> &'static str {
        translate(self.lang, key)
    }

    pub fn duration(self, duration: Duration) -> String {
        let seconds = duration.as_secs();
        match self.lang {
            Lang::ZhCn => match seconds {
                0..60 => format!("{seconds}秒"),
                60..3600 => format!("{}分 {:02}秒", seconds / 60, seconds % 60),
                _ => format!(
                    "{}时 {:02}分 {:02}秒",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                ),
            },
            Lang::English => match seconds {
                0..60 => format!("{seconds}s"),
                60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
                _ => format!(
                    "{}h {:02}m {:02}s",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                ),
            },
        }
    }

    pub fn run_tool(self, crate_name: &str) -> String {
        format!("{} {crate_name}", self.text(Key::Run))
    }

    pub fn running(self, label: &str, elapsed: Duration, cancelling: bool) -> String {
        let action = if cancelling {
            self.text(Key::Cancelling)
        } else {
            self.text(Key::Running)
        };
        format!("{action} {label}... ({})", self.duration(elapsed))
    }

    pub fn failed_to_start(self, label: &str, cwd: &str, error: &str) -> String {
        match self.lang {
            Lang::ZhCn => format!("启动 {label} 失败，目录 {cwd}：{error}"),
            Lang::English => format!("failed to start {label} in {cwd}: {error}"),
        }
    }

    pub fn failed_to_locate_executable(self, error: &str) -> String {
        match self.lang {
            Lang::ZhCn => format!("无法定位 phototool 可执行文件：{error}"),
            Lang::English => format!("failed to locate the phototool executable: {error}"),
        }
    }

    pub fn failed_to_wait(self, label: &str, error: &str) -> String {
        match self.lang {
            Lang::ZhCn => format!("等待 {label} 结束失败：{error}"),
            Lang::English => format!("Failed to wait for {label}: {error}"),
        }
    }

    pub fn review_destination_no_root(self) -> &'static str {
        self.text(Key::ReviewDestinationNoRoot)
    }

    pub fn review_destination_no_flow(self, root: &str) -> String {
        match self.lang {
            Lang::ZhCn => format!(
                "填写了 review 目标目录，但 {root} 下的 rundata 中不存在 flow 或 flow_* 目录"
            ),
            Lang::English => format!(
                "review destination was given, but no rundata/flow or rundata/flow_* directory exists under {root}"
            ),
        }
    }

    pub fn invalid_utf8(self, path: &str) -> String {
        match self.lang {
            Lang::ZhCn => format!("flow 目录不是有效的 UTF-8：{path}"),
            Lang::English => format!("flow directory is not valid UTF-8: {path}"),
        }
    }
}

impl Default for I18n {
    fn default() -> Self {
        Self::new(Lang::default())
    }
}

pub const fn translate(lang: Lang, key: Key) -> &'static str {
    match (lang, key) {
        (Lang::ZhCn, Key::LanguageLabel) => "语言 / Language",
        (Lang::English, Key::LanguageLabel) => "语言 / Language",
        (Lang::ZhCn, Key::CjkFontWarning) => {
            "未找到中文字体，中文可能显示为方框。请安装系统中文字体后重启。 / No CJK system font was found."
        }
        (Lang::English, Key::CjkFontWarning) => {
            "No CJK system font was found. Chinese text may appear as boxes. Install a system CJK font and restart."
        }
        (Lang::ZhCn, Key::WorkingDirectory) => "工作目录（单工具标签页）：",
        (Lang::English, Key::WorkingDirectory) => "Working directory (single-tool tabs):",
        (Lang::ZhCn, Key::PipelineTab) => "流水线",
        (Lang::English, Key::PipelineTab) => "Pipeline",
        (Lang::ZhCn, Key::Run) => "运行",
        (Lang::English, Key::Run) => "Run",
        (Lang::ZhCn, Key::RunPipelineStageBelow) => "请在下方运行流水线阶段。",
        (Lang::English, Key::RunPipelineStageBelow) => "Run a pipeline stage below.",
        (Lang::ZhCn, Key::Cancel) => "取消",
        (Lang::English, Key::Cancel) => "Cancel",
        (Lang::ZhCn, Key::OutputConsole) => "输出控制台",
        (Lang::English, Key::OutputConsole) => "Output console",
        (Lang::ZhCn, Key::Clear) => "清空",
        (Lang::English, Key::Clear) => "Clear",
        (Lang::ZhCn, Key::ThreeStagePipeline) => "三阶段流水线",
        (Lang::English, Key::ThreeStagePipeline) => "Three-stage pipeline",
        (Lang::ZhCn, Key::PipelineDescription) => {
            "运行仓库或发布包根目录中的 pick.sh、flow.sh 和 review.sh。每个阶段都在独立子进程中运行，输出显示在下方控制台。"
        }
        (Lang::English, Key::PipelineDescription) => {
            "Runs the pick.sh, flow.sh and review.sh scripts from the repository/package root. Each stage runs in its own subprocess and its output appears in the console below."
        }
        (Lang::ZhCn, Key::Scripts) => "脚本：",
        (Lang::English, Key::Scripts) => "Scripts:",
        (Lang::ZhCn, Key::ScriptsNotFound) => {
            "未找到 pick.sh/flow.sh/review.sh。请从仓库根目录或发布包根目录启动 phototool。"
        }
        (Lang::English, Key::ScriptsNotFound) => {
            "Scripts not found. Start phototool from the repository root or the release-package root."
        }
        (Lang::ZhCn, Key::PickHeading) => "1. Pick — 相机 → rundata/picked/",
        (Lang::English, Key::PickHeading) => "1. Pick — camera → rundata/picked/",
        (Lang::ZhCn, Key::PickDescription) => "运行 pick.sh。来源留空时使用 /Volumes/*/DCIM。",
        (Lang::English, Key::PickDescription) => {
            "Runs pick.sh. Leave the sources blank to use /Volumes/*/DCIM."
        }
        (Lang::ZhCn, Key::PickSources) => "源 RAW 路径（每行一个，留空 = 自动）",
        (Lang::English, Key::PickSources) => "Source RAW paths (one per line; blank = auto)",
        (Lang::ZhCn, Key::RunPick) => "运行 pick.sh",
        (Lang::English, Key::RunPick) => "Run pick.sh",
        (Lang::ZhCn, Key::FlowHeading) => "2. Flow — rundata/picked/ → rundata/flow/（始终 --raw）",
        (Lang::English, Key::FlowHeading) => {
            "2. Flow — rundata/picked/ → rundata/flow/ (always --raw)"
        }
        (Lang::ZhCn, Key::FlowDescription) => {
            "运行 flow.sh。输入留空使用 rundata/picked/，输出留空则复用 rundata/flow/。同名文件会添加后缀，manifest.json 会保留旧项目。使用“新建输出目录”可选择 rundata/flow_N。"
        }
        (Lang::English, Key::FlowDescription) => {
            "Runs flow.sh. Leave inputs blank for rundata/picked/ and output blank to reuse rundata/flow/. Colliding files get suffixes and manifest.json keeps old items. Use New output directory to opt into rundata/flow_N."
        }
        (Lang::ZhCn, Key::FlowInputs) => "Flow 输入（每行一个，留空 = rundata/picked/）",
        (Lang::English, Key::FlowInputs) => "Flow inputs (one per line; blank = rundata/picked/)",
        (Lang::ZhCn, Key::RunOutput) => "运行输出（-o；留空 = rundata/flow/）",
        (Lang::English, Key::RunOutput) => "Run output (-o; blank = rundata/flow/)",
        (Lang::ZhCn, Key::Jobs) => "任务数（1-16，留空 = 默认 1）",
        (Lang::English, Key::Jobs) => "Jobs (1-16, empty = default 1)",
        (Lang::ZhCn, Key::NewOutputDirectory) => "新建输出目录（--new-out）",
        (Lang::English, Key::NewOutputDirectory) => "New output directory (--new-out)",
        (Lang::ZhCn, Key::Force) => "强制（--force）",
        (Lang::English, Key::Force) => "Force (--force)",
        (Lang::ZhCn, Key::ForceTooltip) => "重新处理所有输入组并保留之前的结果。",
        (Lang::English, Key::ForceTooltip) => {
            "Reprocess all input groups and keep previous results."
        }
        (Lang::ZhCn, Key::VerboseLiveLogs) => "详细实时日志（--verbose）",
        (Lang::English, Key::VerboseLiveLogs) => "Verbose live logs (--verbose)",
        (Lang::ZhCn, Key::FaceWhiteBalance) => "基于人脸的白平衡",
        (Lang::English, Key::FaceWhiteBalance) => "Face-based white balance",
        (Lang::ZhCn, Key::RunFlow) => "运行 flow.sh",
        (Lang::English, Key::RunFlow) => "Run flow.sh",
        (Lang::ZhCn, Key::ReviewHeading) => "3. Review — 调整并导出",
        (Lang::English, Key::ReviewHeading) => "3. Review — adjust and export",
        (Lang::ZhCn, Key::ReviewDescription) => {
            "运行 review.sh。run 留空时使用最新的 rundata/flow 或 rundata/flow_N，目标目录留空时使用 rundata/favorites/。在 After 上调整滑块、液化、修复和光影，评分并导出 JPEG。决策和编辑自动保存为本地明文，含目标绝对路径。仅 id 和目标指纹匹配时恢复，评分和导出提示不保留。状态文件须在 run 外，输入和 run 保持原样。"
        }
        (Lang::English, Key::ReviewDescription) => {
            "Runs review.sh. Leave the run blank for the latest rundata/flow or rundata/flow_N and the destination blank for rundata/favorites/. Adjust After with sliders, Liquify, Heal and Dodge & Burn, score and export JPEGs. Decisions, edits and absolute target paths are saved locally in plain text outside the run. Restore requires matching IDs and target fingerprints. Scores and export notices expire. Inputs and run stay unchanged."
        }
        (Lang::ZhCn, Key::RunDirectory) => "运行目录（留空 = 最新 rundata/flow 目录）",
        (Lang::English, Key::RunDirectory) => "Run directory (blank = latest rundata/flow dir)",
        (Lang::ZhCn, Key::Destination) => "目标目录（留空 = rundata/favorites/）",
        (Lang::English, Key::Destination) => "Destination (blank = rundata/favorites/)",
        (Lang::ZhCn, Key::ReviewStatePath) => {
            "状态文件（--state，默认与 run 同级的 <run>.review.json）"
        }
        (Lang::English, Key::ReviewStatePath) => {
            "State file (--state, default <run>.review.json beside run)"
        }
        (Lang::ZhCn, Key::ReviewDestination) => "目标目录（--dest，默认 rundata/favorites/）",
        (Lang::English, Key::ReviewDestination) => {
            "Destination (--dest, default rundata/favorites/)"
        }
        (Lang::ZhCn, Key::RunReview) => "运行 review.sh",
        (Lang::English, Key::RunReview) => "Run review.sh",
        (Lang::ZhCn, Key::InputRawPaths) => "输入 RAW 文件或目录（每行一个）",
        (Lang::English, Key::InputRawPaths) => "Input RAW files or directories (one per line)",
        (Lang::ZhCn, Key::Tolerance) => "容差（--tol）",
        (Lang::English, Key::Tolerance) => "Tolerance (--tol)",
        (Lang::ZhCn, Key::ScrfdScore) => "SCRFD 分数（--score）",
        (Lang::English, Key::ScrfdScore) => "SCRFD score (--score)",
        (Lang::ZhCn, Key::ModelFile) => "模型文件（--model）",
        (Lang::English, Key::ModelFile) => "Model file (--model)",
        (Lang::ZhCn, Key::NimaModel) => "NIMA 模型（--model）",
        (Lang::English, Key::NimaModel) => "NIMA model (--model)",
        (Lang::ZhCn, Key::Verbose) => "详细输出（--verbose）",
        (Lang::English, Key::Verbose) => "Verbose (--verbose)",
        (Lang::ZhCn, Key::RealRawDevelopment) => "真实 RAW 显影（--raw）",
        (Lang::English, Key::RealRawDevelopment) => "Real RAW development (--raw)",
        (Lang::ZhCn, Key::DevelopRecipe) => "显影配方（--develop-recipe）",
        (Lang::English, Key::DevelopRecipe) => "Develop recipe (--develop-recipe)",
        (Lang::ZhCn, Key::SourcesDestination) => "源文件和目标目录（每行一个）",
        (Lang::English, Key::SourcesDestination) => {
            "Sources + destination directory (one per line)"
        }
        (Lang::ZhCn, Key::InputRawJpeg) => "输入 RAW / JPEG 文件或目录（每行一个）",
        (Lang::English, Key::InputRawJpeg) => {
            "Input RAW / JPEG files or directories (one per line)"
        }
        (Lang::ZhCn, Key::OutputDirectory) => "输出目录（-o）",
        (Lang::English, Key::OutputDirectory) => "Output directory (-o)",
        (Lang::ZhCn, Key::RecipeJson) => "配方 JSON（--recipe）",
        (Lang::English, Key::RecipeJson) => "Recipe JSON (--recipe)",
        (Lang::ZhCn, Key::JpegQuality) => "JPEG 质量（--quality）",
        (Lang::English, Key::JpegQuality) => "JPEG quality (--quality)",
        (Lang::ZhCn, Key::DryRun) => "试运行（--dry-run）",
        (Lang::English, Key::DryRun) => "Dry run (--dry-run)",
        (Lang::ZhCn, Key::RatePreview) => "仅评分并预览",
        (Lang::English, Key::RatePreview) => "Score and preview only",
        (Lang::ZhCn, Key::RateMove) => "评分并移动原文件",
        (Lang::English, Key::RateMove) => "Score and move original files",
        (Lang::ZhCn, Key::RatePreviewHint) => "仅预览归档计划，不创建目录或移动文件。",
        (Lang::English, Key::RatePreviewHint) => {
            "Preview the archive plan without creating folders or moving files."
        }
        (Lang::ZhCn, Key::RateMoveWarning) => "将移动原文件。取消不会把已归档的文件移回原处。",
        (Lang::English, Key::RateMoveWarning) => {
            "Original files will move. Cancelling will not move archived files back."
        }
        (Lang::ZhCn, Key::RateInput) => "输入",
        (Lang::English, Key::RateInput) => "Input",
        (Lang::ZhCn, Key::RateArchive) => "归档目标（按分数分入 1–10 子目录）",
        (Lang::English, Key::RateArchive) => "Archive destination (score folders 1–10)",
        (Lang::ZhCn, Key::RateInvalidOptions) => "参数无效，无法预览归档路径。",
        (Lang::English, Key::RateInvalidOptions) => "Check the options to preview archive paths.",
        (Lang::ZhCn, Key::StatsJsonOnly) => "仅输出 Stats JSON（--stats）",
        (Lang::English, Key::StatsJsonOnly) => "Stats JSON only (--stats)",
        (Lang::ZhCn, Key::NoScorePrefix) => "不添加分数前缀（--no-prefix）",
        (Lang::English, Key::NoScorePrefix) => "No score prefix (--no-prefix)",
        (Lang::ZhCn, Key::Beauty) => "美颜（--beauty）",
        (Lang::English, Key::Beauty) => "Beauty (--beauty)",
        (Lang::ZhCn, Key::Eyes) => "眼周（--eyes）",
        (Lang::English, Key::Eyes) => "Eyes (--eyes)",
        (Lang::ZhCn, Key::Background) => "背景（--background）",
        (Lang::English, Key::Background) => "Background (--background)",
        (Lang::ZhCn, Key::Alpha) => "修图强度（--alpha）",
        (Lang::English, Key::Alpha) => "Alpha (--alpha)",
        (Lang::ZhCn, Key::ReportJsonl) => "Report JSONL（--report-jsonl）",
        (Lang::English, Key::ReportJsonl) => "Report JSONL (--report-jsonl)",
        (Lang::ZhCn, Key::SaveRecipe) => "保存配方（--save-recipe）",
        (Lang::English, Key::SaveRecipe) => "Save recipe (--save-recipe)",
        (Lang::ZhCn, Key::RunOutputDirectory) => "运行输出目录（-o）",
        (Lang::English, Key::RunOutputDirectory) => "Run output directory (-o)",
        (Lang::ZhCn, Key::PhotoFlowRunDirectory) => "photo-flow 运行目录",
        (Lang::English, Key::PhotoFlowRunDirectory) => "photo-flow run directory",
        (Lang::ZhCn, Key::ReviewFormDescription) => {
            "在 After 上调整滑块、液化、修复和光影，评分并导出 JPEG。决策和编辑自动保存为本地明文，含目标绝对路径。仅 id 和目标指纹匹配时恢复，评分和导出提示不保留。状态文件须在 run 外，输入和 run 保持原样。"
        }
        (Lang::English, Key::ReviewFormDescription) => {
            "Adjust After with sliders, Liquify, Heal and Dodge & Burn, score and export JPEGs. Decisions, edits and absolute target paths are saved locally in plain text outside the run. Restore requires matching IDs and target fingerprints. Scores and export notices expire. Inputs and run stay unchanged."
        }
        (Lang::ZhCn, Key::Running) => "运行中",
        (Lang::English, Key::Running) => "Running",
        (Lang::ZhCn, Key::Cancelling) => "正在停止",
        (Lang::English, Key::Cancelling) => "Stopping",
        (Lang::ZhCn, Key::Idle) => "空闲",
        (Lang::English, Key::Idle) => "Idle",
        (Lang::ZhCn, Key::Completed) => "已完成",
        (Lang::English, Key::Completed) => "Completed",
        (Lang::ZhCn, Key::PartialFailure) => "部分失败",
        (Lang::English, Key::PartialFailure) => "Partial failure",
        (Lang::ZhCn, Key::ExecutionFailed) => "执行失败",
        (Lang::English, Key::ExecutionFailed) => "Failed",
        (Lang::ZhCn, Key::ExitCode) => "退出码",
        (Lang::English, Key::ExitCode) => "exit",
        (Lang::ZhCn, Key::Signal) => "信号",
        (Lang::English, Key::Signal) => "signal",
        (Lang::ZhCn, Key::PublishedKept) => "，已发布的文件保留",
        (Lang::English, Key::PublishedKept) => ". Published files are kept.",
        (Lang::ZhCn, Key::ResultDirectory) => "输出目录",
        (Lang::English, Key::ResultDirectory) => "Output directory",
        (Lang::ZhCn, Key::TerminatedBySignal) => "被信号终止",
        (Lang::English, Key::TerminatedBySignal) => "Terminated by signal",
        (Lang::ZhCn, Key::Cancelled) => "已取消",
        (Lang::English, Key::Cancelled) => "Cancelled",
        (Lang::ZhCn, Key::FailedToStart) => "启动失败",
        (Lang::English, Key::FailedToStart) => "failed to start",
        (Lang::ZhCn, Key::FailedToLocateExecutable) => "无法定位 phototool 可执行文件",
        (Lang::English, Key::FailedToLocateExecutable) => {
            "failed to locate the phototool executable"
        }
        (Lang::ZhCn, Key::FailedToWait) => "等待任务结束失败",
        (Lang::English, Key::FailedToWait) => "Failed to wait for",
        (Lang::ZhCn, Key::TaskMonitorPanicked) => "任务监控线程发生 panic",
        (Lang::English, Key::TaskMonitorPanicked) => "task monitor panicked",
        (Lang::ZhCn, Key::ReviewDestinationNoRoot) => {
            "填写了 review 目标目录，但没有找到包含 pick.sh/flow.sh/review.sh 的目录"
        }
        (Lang::English, Key::ReviewDestinationNoRoot) => {
            "review destination was given, but no pick.sh/flow.sh/review.sh directory was found"
        }
        (Lang::ZhCn, Key::ReviewDestinationNoFlow) => {
            "review 目标目录已填写，但没有可用的 flow 目录"
        }
        (Lang::English, Key::ReviewDestinationNoFlow) => {
            "review destination was given, but no flow directory is available"
        }
        (Lang::ZhCn, Key::InvalidUtf8) => "flow 目录不是有效的 UTF-8",
        (Lang::English, Key::InvalidUtf8) => "flow directory is not valid UTF-8",
    }
}

pub fn cjk_font_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    #[cfg(target_os = "macos")]
    {
        candidates.extend(
            [
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
                "/System/Library/Fonts/STHeiti Medium.ttc",
                "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
                "/System/Library/Fonts/Supplemental/Songti.ttc",
                "/System/Library/Fonts/Supplemental/PingFang.ttc",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
    }

    #[cfg(target_os = "linux")]
    {
        candidates.extend(
            [
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.otf",
                "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.otf",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
                "/usr/share/fonts/truetype/arphic/uming.ttc",
                "/usr/share/fonts/truetype/arphic/ukai.ttc",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
    }

    #[cfg(target_os = "windows")]
    {
        let windows = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        candidates.extend([
            windows.join("Fonts/msyh.ttc"),
            windows.join("Fonts/msyh.ttf"),
            windows.join("Fonts/simhei.ttf"),
            windows.join("Fonts/simsun.ttc"),
        ]);
    }

    candidates
}

pub fn install_cjk_font(ctx: &Context) -> Option<PathBuf> {
    install_cjk_font_from_candidates(ctx, &cjk_font_candidates())
}

fn install_cjk_font_from_candidates(ctx: &Context, candidates: &[PathBuf]) -> Option<PathBuf> {
    for path in candidates {
        let Ok(bytes) = fs::read(path) else { continue };
        if bytes.is_empty() {
            continue;
        }
        ctx.add_font(FontInsert::new(
            "phototool-cjk",
            FontData::from_owned(bytes),
            vec![
                InsertFontFamily {
                    family: FontFamily::Proportional,
                    priority: FontPriority::Lowest,
                },
                InsertFontFamily {
                    family: FontFamily::Monospace,
                    priority: FontPriority::Lowest,
                },
            ],
        ));
        return Some(path.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_language_is_simplified_chinese() {
        assert_eq!(Lang::default(), Lang::ZhCn);
        assert_eq!(I18n::default().text(Key::PipelineTab), "流水线");
    }

    #[test]
    fn translations_are_deterministic_and_change_with_language() {
        let zh = I18n::new(Lang::ZhCn);
        let en = I18n::new(Lang::English);
        assert_eq!(zh.text(Key::LanguageLabel), "语言 / Language");
        assert_eq!(en.text(Key::LanguageLabel), "语言 / Language");
        assert_eq!(zh.text(Key::RunPick), "运行 pick.sh");
        assert_eq!(en.text(Key::RunPick), "Run pick.sh");
        assert_ne!(
            zh.text(Key::PipelineDescription),
            en.text(Key::PipelineDescription)
        );
        assert_eq!(
            zh.text(Key::RunPick),
            I18n::new(Lang::ZhCn).text(Key::RunPick)
        );
    }

    #[test]
    fn missing_font_candidates_are_ignored_without_panicking() {
        let ctx = Context::default();
        let missing = PathBuf::from("/definitely/missing/phototool-cjk-font.ttc");
        assert_eq!(install_cjk_font_from_candidates(&ctx, &[missing]), None);
    }
}
