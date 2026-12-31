//! photo-flow：批量编排 `photo-retouch` 的本地 CPU 修图工作流。
//!
//! 递归收集输入、按 parent+stem 分组，调用同目录的 `photo-retouch` 生成
//! 全尺寸结果与配方，再补齐 before/after 缩略图与 RAW 统计，最终写入一个
//! 自包含 run 目录。检测和 NIMA 都复用
//! `photo-retouch` 子进程，不重新实现，也不联网。

use std::collections::HashSet;
use std::fs::{self, OpenOptions, TryLockError};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::thread;

use anyhow::{Context, Result, bail};
use clap::Parser;
use image::{DynamicImage, ImageDecoder, ImageReader};
use serde::{Deserialize, Serialize};

pub const DEFAULT_INPUT: &str = "rundata/picked";
pub const DEFAULT_OUT_BASE: &str = "rundata/flow";
#[path = "../../shared/flow_preview.rs"]
mod preview;
pub use preview::{PixelSource, THUMB_MAX_EDGE};
pub const MANIFEST_FILE: &str = "manifest.json";
pub const REPORT_FILE: &str = "retouch-report.jsonl";
pub const MANIFEST_VERSION: u32 = 1;

/// 与 photo-rate 的固定锚点保持一致，用于把 NIMA 原分映射成 1–10 参考分。
const PHOTO_RATE_LOW: f32 = 3.50;
const PHOTO_RATE_HIGH: f32 = 5.08;

fn photo_rate_score(score: f32) -> f32 {
    let t = (score - PHOTO_RATE_LOW) / (PHOTO_RATE_HIGH - PHOTO_RATE_LOW);
    (1.0 + t * 9.0).clamp(1.0, 10.0)
}

#[derive(Parser, Debug)]
#[command(
    name = "photo-flow",
    version,
    about = "批量运行 photo-retouch，生成自包含 run 目录和 manifest.json",
    long_about = "默认读取 ./rundata/picked，按所在目录 + 小写 stem 对 RAW/JPG 分组，调用同目录的 photo-retouch 完成检测、NIMA 选档、局部效果与全尺寸输出，再生成 before/after 缩略图、RAW 显影统计和 manifest.json；manifest 同时记录 NIMA 原始分与按 photo-rate 3.50–5.08 区间映射到 1–10 的参考分。\n\n--jobs <N> 只在 photo-retouch 完成后并行生成缩略图、RAW 统计和清单条目（1–16，默认 1）。条目和编号始终按报告顺序排列，调整并发数不影响增量复用。\n\nphoto-flow 不重新实现检测或 NIMA，不移动、不改写输入，不联网。--raw、--develop-recipe、--alpha、--beauty、--no-face-wb、--eyes、--background、--model 原样透传给 photo-retouch；默认 beauty 0.5。每组强制 --save-recipe，并写 retouch-report.jsonl（重名时用 retouch-report_1.jsonl 等）。\n\n默认增量复用 ./rundata/flow。输入组和参数相同、状态为 ok 且全尺寸结果和两张缩略图仍在时跳过该组。全部跳过时不启动 photo-retouch，不写新报告或清单。--force 可重新处理全部输入组。图片和配方重名时由 photo-retouch 加 _1、_2 后缀，manifest 保留旧项并追加新项，缩略图使用新的 item id，绝不覆盖旧文件。需要每次新建独立目录时显式加 --new-out（默认以 rundata/flow 为基名，自动选下一个未使用的 rundata/flow_1、rundata/flow_2……；与 --out 同用时把 --out 当基名）。-v/--verbose 会实时转发 photo-retouch 的详细日志。单组失败继续，manifest 仍写出，退出码 1；参数或全局错误退出码 2。",
    after_help = "示例：\n  photo-flow                              # 处理 ./rundata/picked，写入/续写 ./rundata/flow\n  photo-flow rundata/picked -o /tmp/run           # 指定并复用 run 目录\n  photo-flow rundata/picked --force               # 强制重跑全部组，保留历史结果\n  photo-flow rundata/picked --new-out             # 主动新建下一个 flow_*\n  photo-flow rundata/picked -v                    # 实时显示检测与逐组日志\n  photo-flow rundata/picked --raw --develop-recipe develop.json\n  photo-flow rundata/picked --alpha 0.75 --beauty 0.5 --eyes 0.6 --background 0.4\n\n退出码：0 全部成功；1 有单组失败（manifest 仍写出）；2 参数或全局错误。"
)]
pub struct Args {
    /// 输入 RAW / JPEG 文件或目录（递归；默认 rundata/picked）
    #[arg(value_name = "PATH", default_value = DEFAULT_INPUT)]
    pub paths: Vec<PathBuf>,

    /// run 输出目录；默认 rundata/flow，已存在则复用并做碰撞安全写入
    #[arg(short, long, value_name = "DIR")]
    pub out: Option<PathBuf>,

    /// 主动新建独立目录：以 rundata/flow（或 --out 指定值）为基名，自动选下一个未使用的目录
    #[arg(long)]
    pub new_out: bool,

    /// 强制重新处理所有输入组，保留旧结果并追加新项
    #[arg(long)]
    pub force: bool,

    /// 修图后并行处理的组数上限（1–16）
    #[arg(
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u8).range(1..=16)
    )]
    pub jobs: u8,

    /// 实时显示 photo-retouch 的详细日志（透传 -v）
    #[arg(short, long)]
    pub verbose: bool,

    /// 透传 photo-retouch：含 RAW 的组用 photo-develop 真实显影图
    #[arg(long)]
    pub raw: bool,

    /// 透传 photo-retouch：photo-develop 严格 JSON 配方；仅 --raw 下生效
    #[arg(long, value_name = "FILE", requires = "raw")]
    pub develop_recipe: Option<PathBuf>,

    /// 透传 photo-retouch：手动固定全局 auto 强度 0.0..=1.0，跳过 NIMA
    #[arg(long, value_name = "ALPHA", value_parser = parse_unit)]
    pub alpha: Option<f32>,

    /// 透传 photo-retouch：基础美颜强度 0.0..=1.0，默认 0.5
    #[arg(long, default_value_t = 0.5, value_name = "AMOUNT", value_parser = parse_unit)]
    pub beauty: f32,

    /// 透传 photo-retouch：关闭默认启用的人脸白平衡，保留其他人像效果
    #[arg(long = "no-face-wb", action = clap::ArgAction::SetFalse)]
    pub face_wb: bool,

    /// 透传 photo-retouch：眼周柔和提亮强度 0.0..=1.0，默认 0
    #[arg(long, default_value_t = 0.0, value_name = "AMOUNT", value_parser = parse_unit)]
    pub eyes: f32,

    /// 透传 photo-retouch：背景压暗强度 0.0..=1.0，默认 0
    #[arg(long, default_value_t = 0.0, value_name = "AMOUNT", value_parser = parse_unit)]
    pub background: f32,

    /// 透传 photo-retouch：自定义 NIMA ONNX 模型路径
    #[arg(long, value_name = "FILE")]
    pub model: Option<PathBuf>,
}

fn parse_unit(value: &str) -> std::result::Result<f32, String> {
    let amount = value
        .parse::<f32>()
        .map_err(|_| format!("必须是 0.0..=1.0 的数字：{value}"))?;
    if !amount.is_finite() || !(0.0..=1.0).contains(&amount) {
        return Err(format!("必须在 0.0..=1.0 之间：{value}"));
    }
    Ok(amount)
}

#[path = "../../shared/retouch_inputs.rs"]
mod inputs;
pub use inputs::{Group, collect_groups, group_key, jpg_extension, raw_extension};

impl Group {
    pub fn jpgs(&self) -> impl Iterator<Item = &PathBuf> {
        self.files.iter().filter(|path| jpg_extension(path))
    }

    pub fn raws(&self) -> impl Iterator<Item = &PathBuf> {
        self.files.iter().filter(|path| raw_extension(path))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub items: Vec<ManifestItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestItem {
    pub id: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_source: Option<PixelSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Fingerprint>,
    pub target: Option<String>,
    pub recipe: Option<String>,
    pub before_thumb: Option<String>,
    pub after_thumb: Option<String>,
    pub nima_before: Option<f32>,
    pub nima_after: Option<f32>,
    #[serde(default)]
    pub photo_rate_before: Option<f32>,
    #[serde(default)]
    pub photo_rate_after: Option<f32>,
    pub alpha: Option<f32>,
    pub beauty: Option<f32>,
    pub eyes: Option<f32>,
    pub background: Option<f32>,
    pub faces: Option<usize>,
    pub auto: Option<bool>,
    pub raw_stats: Option<serde_json::Value>,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct FileStamp {
    path: String,
    size: u64,
    modified: std::time::Duration,
}

impl FileStamp {
    fn read(path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        let metadata = path.metadata()?;
        Ok(Self {
            path: path.to_str().context("指纹路径不是 UTF-8")?.to_owned(),
            size: metadata.len(),
            modified: metadata.modified()?.duration_since(std::time::UNIX_EPOCH)?,
        })
    }
}

// 记录请求参数。报告中的 alpha 可能是 NIMA 选出的值，不能直接用它匹配手动参数。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct RetouchSettings {
    raw: bool,
    develop_recipe: Option<FileStamp>,
    alpha: Option<f32>,
    beauty: f32,
    face_wb: bool,
    eyes: f32,
    background: f32,
    model: Option<FileStamp>,
}

impl RetouchSettings {
    fn read(args: &Args) -> Result<Self> {
        Ok(Self {
            raw: args.raw,
            develop_recipe: args
                .develop_recipe
                .as_deref()
                .map(FileStamp::read)
                .transpose()?,
            alpha: args.alpha,
            beauty: args.beauty,
            face_wb: args.face_wb,
            eyes: args.eyes,
            background: args.background,
            model: args.model.as_deref().map(FileStamp::read).transpose()?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fingerprint {
    inputs: Vec<FileStamp>,
    settings: RetouchSettings,
}

impl Fingerprint {
    fn read(group: &Group, settings: &RetouchSettings) -> Result<Self> {
        let mut inputs = group
            .files
            .iter()
            .map(|file| FileStamp::read(file))
            .collect::<Result<Vec<_>>>()?;
        inputs.sort();
        Ok(Self {
            inputs,
            settings: settings.clone(),
        })
    }
}

impl ManifestItem {
    fn is_complete(&self, root: &Path) -> bool {
        self.status == "ok"
            && [&self.target, &self.before_thumb, &self.after_thumb]
                .into_iter()
                .all(|file| file.as_ref().is_some_and(|path| root.join(path).is_file()))
    }
}

struct PendingGroup {
    group: Group,
    fingerprint: Option<Fingerprint>,
}

fn pending_groups(
    groups: Vec<Group>,
    args: &Args,
    root: &Path,
    manifest: Option<&Manifest>,
) -> Vec<PendingGroup> {
    // 无法取得指纹时照常交给 photo-retouch 处理，不能误用旧结果。
    let settings = RetouchSettings::read(args).ok();
    let mut completed = HashSet::new();
    if !args.force
        && let (Some(manifest), Some(settings)) = (manifest, &settings)
    {
        for item in &manifest.items {
            let Some(fp) = &item.fingerprint else {
                continue;
            };
            if &fp.settings == settings && item.is_complete(root) {
                completed.insert(&fp.inputs);
            }
        }
    }

    let mut pending = Vec::new();
    for group in groups {
        let fingerprint = settings
            .as_ref()
            .and_then(|s| Fingerprint::read(&group, s).ok());
        if fingerprint
            .as_ref()
            .is_some_and(|fp| completed.contains(&fp.inputs))
        {
            continue;
        }
        pending.push(PendingGroup { group, fingerprint });
    }
    pending
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportLine {
    source: PathBuf,
    #[serde(default)]
    pixel_source: Option<PixelSource>,
    target: Option<PathBuf>,
    status: String,
    nima_before: Option<f32>,
    nima_after: Option<f32>,
    alpha: Option<f32>,
    beauty: Option<f32>,
    eyes: Option<f32>,
    background: Option<f32>,
    faces: Option<usize>,
    auto: Option<bool>,
    recipe: Option<serde_json::Value>,
    error: Option<String>,
}

// 只有独占创建成功的目录才有清理权。即使上一次运行中断，也不接管其目录。
struct ScratchDir {
    path: PathBuf,
    is_job: bool,
}

impl ScratchDir {
    fn in_run(root: &Path) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        let random = RandomState::new();
        for attempt in 0u64.. {
            let path = root.join(format!(".photo-flow-{:016x}", random.hash_one(attempt)));
            match builder.create(&path) {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        is_job: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        // 父目录只在空时删除，不能连带清理未成功领取的任务目录。
        let result = if self.is_job {
            fs::remove_dir_all(&self.path)
        } else {
            fs::remove_dir(&self.path)
        };
        if let Err(e) = result {
            eprintln!("photo-flow: 清理临时目录失败 {}：{e}", self.path.display());
        }
    }
}

struct RunPaths {
    root: PathBuf,
    retouched: PathBuf,
    thumbs: PathBuf,
    // 子目录需先于 temp 父目录释放。
    raw_previews: Option<ScratchDir>,
    temp: OnceLock<io::Result<ScratchDir>>,
    report: PathBuf,
}

impl RunPaths {
    fn new(root: PathBuf, report: PathBuf) -> Self {
        Self {
            retouched: root.join("retouched"),
            thumbs: root.join("thumbs"),
            raw_previews: None,
            temp: OnceLock::new(),
            report,
            root,
        }
    }

    fn before_dir(&self, id: &str) -> Result<ScratchDir> {
        let root = self
            .temp
            .get_or_init(|| ScratchDir::in_run(&self.root))
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{}：{e}", self.root.display()))?;
        let path = root.path.join(format!("before-{id}"));
        fs::create_dir(&path).with_context(|| path.display().to_string())?;
        Ok(ScratchDir { path, is_job: true })
    }
}

/// 主动新建目录时，取 base 或下一个未使用的 `<base>_1`、`<base>_2`……
/// 只在 `--new-out` 路径下调用；默认输出固定复用 rundata/flow。
pub fn next_out_dir(base: &Path) -> PathBuf {
    if fs::symlink_metadata(base).is_err() {
        return base.to_path_buf();
    }
    let name = base
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(DEFAULT_OUT_BASE);
    let parent = base.parent().unwrap_or_else(|| Path::new(""));
    for index in 1u32.. {
        let candidate = parent.join(format!("{name}_{index}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    unreachable!("u32 范围内一定存在未使用目录")
}

fn next_report_path(root: &Path) -> PathBuf {
    let first = root.join(REPORT_FILE);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    for index in 1u32.. {
        let candidate = root.join(format!("retouch-report_{index}.jsonl"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    unreachable!("u32 范围内一定存在未使用报告名")
}

struct ExistingManifest {
    parsed: Manifest,
    original: String,
}

fn load_manifest(root: &Path) -> Result<Option<ExistingManifest>> {
    let path = root.join(MANIFEST_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path)
        .with_context(|| format!("读取已有 manifest 失败：{}", path.display()))?;
    let manifest: Manifest = serde_json::from_str(&text)
        .with_context(|| format!("解析已有 manifest 失败：{}", path.display()))?;
    if manifest.version != MANIFEST_VERSION {
        bail!(
            "已有 manifest 版本为 {}，只支持版本 {}：{}",
            manifest.version,
            MANIFEST_VERSION,
            path.display()
        );
    }
    let mut ids = HashSet::new();
    for item in &manifest.items {
        if !ids.insert(item.id.clone()) {
            bail!("已有 manifest 的 item id 重复：{}", item.id);
        }
    }
    Ok(Some(ExistingManifest {
        parsed: manifest,
        original: text,
    }))
}

// 校验和增量匹配使用强类型清单。追加时保留锁内读取的原始 v1 字段，
// 包括旧条目和指纹中的扩展，不将未知字段用于路径或复用决策。
fn merge_manifest(existing: Option<ExistingManifest>, items: Vec<ManifestItem>) -> Result<String> {
    let Some(previous) = existing else {
        return Ok(serde_json::to_string_pretty(&Manifest {
            version: MANIFEST_VERSION,
            items,
        })?);
    };
    let mut document: serde_json::Value = serde_json::from_str(&previous.original)?;
    let history = document["items"]
        .as_array_mut()
        .context("manifest.items 不是数组")?;
    for item in items {
        history.push(serde_json::to_value(item)?);
    }
    Ok(serde_json::to_string_pretty(&document)?)
}

/// 新项从已有数字 id、已有缩略图数字前缀的最大值之后开始，避免旧项被覆盖。
fn next_item_start(manifest: Option<&Manifest>, root: &Path) -> Result<u64> {
    let mut max_id = 0u64;
    if let Some(manifest) = manifest {
        for item in &manifest.items {
            if let Ok(number) = item.id.parse::<u64>() {
                max_id = max_id.max(number);
            }
        }
    }
    if let Ok(entries) = fs::read_dir(root.join("thumbs")) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some((prefix, _)) = name.split_once('-')
                && let Ok(number) = prefix.parse::<u64>()
            {
                max_id = max_id.max(number);
            }
        }
    }
    max_id.checked_add(1).context("item id 已用尽")
}

fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).with_context(|| format!("解析路径失败：{}", path.display()))
}

fn sibling_binary(name: &str) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("定位 photo-flow 可执行文件失败")?;
    let dir = exe
        .parent()
        .context("photo-flow 可执行文件路径没有父目录")?;
    let candidate = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if !candidate.is_file() {
        bail!("同目录缺少 {name}：{}", candidate.display());
    }
    Ok(candidate)
}

fn format_amount(value: f32) -> String {
    format!("{value}")
}

fn forward(stdout: &[u8], stderr: &[u8]) {
    let _ = std::io::stdout().write_all(stdout);
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().write_all(stderr);
    let _ = std::io::stderr().flush();
}

fn forward_stderr(stderr: &[u8]) {
    let _ = std::io::stderr().write_all(stderr);
    let _ = std::io::stderr().flush();
}

fn retouch_command(retouch: &Path, args: &Args, paths: &RunPaths) -> Command {
    let mut command = Command::new(retouch);
    command
        .args(&args.paths)
        .arg("-o")
        .arg(&paths.retouched)
        .arg("--save-recipe")
        .arg("--report-jsonl")
        .arg(&paths.report)
        .arg("--beauty")
        .arg(format_amount(args.beauty))
        .arg("--eyes")
        .arg(format_amount(args.eyes))
        .arg("--background")
        .arg(format_amount(args.background));
    if !args.face_wb {
        command.arg("--no-face-wb");
    }
    if args.raw {
        command.arg("--raw");
    }
    if let Some(recipe) = &args.develop_recipe {
        command.arg("--develop-recipe").arg(recipe);
    }
    if let Some(alpha) = args.alpha {
        command.arg("--alpha").arg(format_amount(alpha));
    }
    if let Some(model) = &args.model {
        command.arg("--model").arg(model);
    }
    if args.verbose {
        command.arg("-v");
    }
    command
}

/// 返回 true 表示 photo-retouch 有单组失败（退出码 1）。
fn run_retouch(retouch: &Path, args: &Args, paths: &RunPaths, has_history: bool) -> Result<bool> {
    let mut command = retouch_command(retouch, args, paths);
    // 单写锁覆盖子进程和清单替换。只传清单路径，不把整批历史文件名塞进 argv。
    if has_history {
        command.env("PHOTO_FLOW_MANIFEST", paths.root.join(MANIFEST_FILE));
    } else {
        command.env_remove("PHOTO_FLOW_MANIFEST");
    }
    if let Some(dir) = &paths.raw_previews {
        command.env(preview::BEFORE_DIR_ENV, &dir.path);
    } else {
        command.env_remove(preview::BEFORE_DIR_ENV);
    }
    let status = if args.verbose {
        // 让子进程直接继承终端，检测和逐组日志才能实时出现。
        command
            .status()
            .with_context(|| format!("启动 photo-retouch 失败：{}", retouch.display()))?
    } else {
        let output = command
            .output()
            .with_context(|| format!("启动 photo-retouch 失败：{}", retouch.display()))?;
        forward(&output.stdout, &output.stderr);
        output.status
    };
    match status.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        Some(code) => bail!("photo-retouch 全局失败，退出码 {code}"),
        None => bail!("photo-retouch 被信号终止：{status}"),
    }
}

fn parse_report(text: &str) -> Result<Vec<ReportLine>> {
    let mut records = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record: ReportLine = serde_json::from_str(line)
            .with_context(|| format!("解析 JSONL 报告第 {} 行失败", index + 1))?;
        if record.status != "ok" && record.status != "error" {
            bail!(
                "JSONL 报告第 {} 行 status 非法：{}",
                index + 1,
                record.status
            );
        }
        records.push(record);
    }
    Ok(records)
}

fn relative_display(path: &Path, root: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative.to_string_lossy().replace('\\', "/")
}

fn same_group(source: &Path, group: &Group) -> bool {
    let key = group_key(source);
    group.files.iter().any(|file| group_key(file) == key)
}

fn load_oriented(path: &Path) -> Result<DynamicImage> {
    let reader = ImageReader::open(path)
        .with_context(|| format!("打开图片失败：{}", path.display()))?
        .with_guessed_format()
        .with_context(|| format!("识别图片格式失败：{}", path.display()))?;
    let mut decoder = reader
        .into_decoder()
        .with_context(|| format!("创建图片解码器失败：{}", path.display()))?;
    let orientation = decoder
        .orientation()
        .with_context(|| format!("读取图片方向失败：{}", path.display()))?;
    let mut image = DynamicImage::from_decoder(decoder)
        .with_context(|| format!("解码图片失败：{}", path.display()))?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn write_thumbnail(source: &Path, dest: &Path) -> Result<()> {
    preview::save_thumbnail(&load_oriented(source)?, dest)
}

fn thumbnail_or_warn(
    source: &Path,
    dest: &Path,
    root: &Path,
    stderr: &mut dyn Write,
) -> Option<String> {
    match write_thumbnail(source, dest) {
        Ok(()) => Some(relative_display(dest, root)),
        Err(error) => {
            let _ = writeln!(
                stderr,
                "photo-flow: 无法生成 before 缩略图 {}：{error:#}",
                source.display()
            );
            None
        }
    }
}

fn fetch_stats(
    develop: &Path,
    raw: &Path,
    recipe: Option<&Path>,
    stderr: &mut dyn Write,
) -> Option<serde_json::Value> {
    let mut command = Command::new(develop);
    command.arg(raw).arg("--stats");
    if let Some(recipe) = recipe {
        command.arg("--recipe").arg(recipe);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            let _ = writeln!(
                stderr,
                "photo-flow: 启动 photo-develop --stats 失败 {}：{error}",
                raw.display()
            );
            return None;
        }
    };
    if !output.status.success() {
        let _ = stderr.write_all(&output.stderr);
        let _ = stderr.flush();
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let value: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    value.is_object().then_some(value)
}

/// 每组独占一个显影目录，缩略图完成或显影失败后立即释放全尺寸临时图。
fn develop_before(
    develop: &Path,
    raw: &Path,
    recipe: Option<&Path>,
    paths: &RunPaths,
    id: &str,
    stderr: &mut dyn Write,
) -> Option<String> {
    let job = match paths.before_dir(id) {
        Ok(job) => job,
        Err(e) => {
            let _ = writeln!(stderr, "photo-flow: 创建临时显影目录失败：{e:#}");
            return None;
        }
    };
    let mut command = Command::new(develop);
    command.arg(raw).arg("-o").arg(&job.path);
    if let Some(recipe) = recipe {
        command.arg("--recipe").arg(recipe);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            let _ = writeln!(
                stderr,
                "photo-flow: 启动 photo-develop 显影失败 {}：{error}",
                raw.display()
            );
            return None;
        }
    };
    if !output.status.success() {
        let _ = stderr.write_all(&output.stderr);
        let _ = stderr.flush();
        return None;
    }
    // photo-develop 对每个成功输入向 stdout 输出一行目标路径。
    let reported = String::from_utf8_lossy(&output.stdout);
    let jpg = Path::new(reported.trim_end_matches(['\r', '\n']));
    if jpg.parent() != Some(&job.path)
        || !jpg_extension(jpg)
        || !jpg.symlink_metadata().is_ok_and(|meta| meta.is_file())
    {
        let _ = writeln!(
            stderr,
            "photo-flow: 显影未返回有效的临时 JPEG：{}",
            raw.display()
        );
        return None;
    }
    let dest = paths.thumbs.join(format!("{id}-before.jpg"));
    thumbnail_or_warn(jpg, &dest, &paths.root, stderr)
}

fn raw_stats_for(
    develop: Option<&Path>,
    group: &Group,
    recipe: Option<&Path>,
    stderr: &mut dyn Write,
) -> Option<serde_json::Value> {
    let develop = develop?;
    let mut first = None;
    for (index, raw) in group.raws().enumerate() {
        let stats = fetch_stats(develop, raw, recipe, stderr);
        if index == 0 {
            first = stats;
        }
    }
    first
}

fn before_thumbnail(
    paths: &RunPaths,
    record: &ReportLine,
    args: &Args,
    develop: Option<&Path>,
    id: &str,
    stderr: &mut dyn Write,
) -> Option<String> {
    // 旧 JSONL 没有 pixel_source，按当时的选片规则兼容 JPEG 和 --raw。
    let pixels = record.pixel_source.unwrap_or_else(|| {
        if jpg_extension(&record.source) {
            PixelSource::Jpeg
        } else if args.raw {
            PixelSource::DevelopedRaw
        } else {
            PixelSource::EmbeddedPreview
        }
    });
    let dest = paths.thumbs.join(format!("{id}-before.jpg"));
    if pixels == PixelSource::Jpeg {
        return thumbnail_or_warn(&record.source, &dest, &paths.root, stderr);
    }

    // 只从本次独占的目录按成片文件名取图，不接受报告指定的任意暂存路径。
    if let Some(dir) = &paths.raw_previews
        && let Some(name) = record.target.as_deref().and_then(Path::file_name)
    {
        let staged = dir.path.join(name);
        if staged.symlink_metadata().is_ok_and(|m| m.is_file()) {
            let result = fs::read(&staged)
                .with_context(|| format!("读取 RAW before 失败：{}", staged.display()))
                .and_then(|bytes| preview::write_encoded(&bytes, &dest));
            return match result {
                Ok(()) => Some(relative_display(&dest, &paths.root)),
                Err(e) => {
                    let _ = writeln!(stderr, "photo-flow: 无法生成 before 缩略图：{e:#}");
                    None
                }
            };
        }
    }
    if pixels == PixelSource::DevelopedRaw {
        return develop_before(
            develop?,
            &record.source,
            args.develop_recipe.as_deref(),
            paths,
            id,
            stderr,
        );
    }
    if record.status == "ok" {
        let _ = writeln!(
            stderr,
            "photo-flow: 缺少 RAW 内嵌预览缩略图，请检查配套的 photo-retouch：{}",
            record.source.display()
        );
    }
    None
}

fn build_item(
    paths: &RunPaths,
    args: &Args,
    develop: Option<&Path>,
    pending: PendingGroup,
    record: &ReportLine,
    id: &str,
    stderr: &mut dyn Write,
) -> ManifestItem {
    let mut status = if record.status == "ok" {
        "ok".to_string()
    } else {
        "failed".to_string()
    };
    let mut error = record.error.clone();

    let target = record
        .target
        .as_ref()
        .map(|path| relative_display(path, &paths.root));
    let mut recipe_rel = None;
    let mut after_thumb = None;

    if record.status == "ok" {
        match record.target.as_deref() {
            Some(target_path) if target_path.is_file() => {
                let recipe_path = target_path.with_extension("json");
                if recipe_path.is_file() {
                    recipe_rel = Some(relative_display(&recipe_path, &paths.root));
                } else if record.recipe.is_some() {
                    status = "failed".to_string();
                    error = Some(format!("缺少配方文件：{}", recipe_path.display()));
                } else {
                    status = "failed".to_string();
                    error = Some("photo-retouch 未返回配方".to_string());
                }
                let dest = paths.thumbs.join(format!("{id}-after.jpg"));
                match write_thumbnail(target_path, &dest) {
                    Ok(()) => after_thumb = Some(format!("thumbs/{id}-after.jpg")),
                    Err(thumbnail_error) => {
                        status = "failed".to_string();
                        error = Some(format!("生成 after 缩略图失败：{thumbnail_error:#}"));
                    }
                }
            }
            Some(target_path) => {
                status = "failed".to_string();
                error = Some(format!("修图结果不存在：{}", target_path.display()));
            }
            None => {
                status = "failed".to_string();
                error = Some("photo-retouch 未报告目标路径".to_string());
            }
        }
    }

    let before_thumb = before_thumbnail(paths, record, args, develop, id, stderr);

    let raw_stats = raw_stats_for(
        develop,
        &pending.group,
        args.develop_recipe.as_deref(),
        stderr,
    );

    ManifestItem {
        id: id.to_string(),
        source: record.source.to_string_lossy().replace('\\', "/"),
        pixel_source: record.pixel_source,
        fingerprint: pending.fingerprint,
        target,
        recipe: recipe_rel,
        before_thumb,
        after_thumb,
        nima_before: record.nima_before,
        nima_after: record.nima_after,
        photo_rate_before: record.nima_before.map(photo_rate_score),
        photo_rate_after: record.nima_after.map(photo_rate_score),
        alpha: record.alpha,
        beauty: record.beauty,
        eyes: record.eyes,
        background: record.background,
        faces: record.faces,
        auto: record.auto,
        raw_stats,
        status,
        error,
    }
}

fn build_items(
    paths: &RunPaths,
    args: &Args,
    develop: Option<&Path>,
    pending: Vec<PendingGroup>,
    report: &[ReportLine],
    first_id: u64,
) -> Result<Vec<ManifestItem>> {
    let jobs = usize::from(args.jobs).min(pending.len());
    let tasks = pending.into_iter().zip(report).enumerate();
    let build = |(index, (group, record)), stderr: &mut dyn Write| {
        let id = format!("{:04}", first_id + index as u64);
        build_item(paths, args, develop, group, record, &id, stderr)
    };
    if jobs <= 1 {
        return Ok(tasks
            .map(|task| build(task, &mut std::io::stderr()))
            .collect());
    }

    // 锁只用于领取下一组及其独占的结果槽，显影与缩略图生成均在锁外进行。
    let mut results = vec![None; tasks.len()];
    let queue = Mutex::new(tasks.zip(&mut results));
    thread::scope(|scope| -> Result<()> {
        for _ in 0..jobs {
            thread::Builder::new()
                .spawn_scoped(scope, || {
                    loop {
                        let next = queue.lock().unwrap().next();
                        let Some((task, slot)) = next else { break };
                        let mut stderr = Vec::new();
                        let item = build(task, &mut stderr);
                        *slot = Some((item, stderr));
                    }
                })
                .context("启动后处理线程失败")?;
        }
        Ok(())
    })?;

    // 与报告顺序一致，即使较晚的组先完成，也不打乱告警或清单。
    Ok(results
        .into_iter()
        .map(|result| {
            let (item, stderr) = result.expect("每个待处理组均已完成");
            if !stderr.is_empty() {
                forward_stderr(&stderr);
            }
            item
        })
        .collect())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("创建文件失败：{}", path.display()))?;
    let mut writer = BufWriter::new(file);
    writer
        .write_all(bytes)
        .with_context(|| format!("写入文件失败：{}", path.display()))?;
    writer
        .flush()
        .with_context(|| format!("刷新文件失败：{}", path.display()))?;
    Ok(())
}

#[derive(Debug)]
struct RunLock {
    _file: fs::File,
}

impl RunLock {
    fn acquire(root: &Path) -> Result<Self> {
        let path = root.join(".photo-flow.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("创建 run 锁失败：{}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => {
                bail!("另一个 photo-flow 正在使用 run 目录：{}", root.display())
            }
            Err(TryLockError::Error(error)) => {
                Err(error).with_context(|| format!("锁定 run 目录失败：{}", path.display()))
            }
        }
    }
}

fn write_manifest(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("manifest 路径没有父目录")?;
    for attempt in 0u32.. {
        let temp = parent.join(format!(
            ".manifest.json.tmp-{}-{attempt}",
            std::process::id()
        ));
        if temp.exists() {
            continue;
        }
        write_new(&temp, bytes)?;
        match fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(error)
                    .with_context(|| format!("替换 manifest 失败：{}", path.display()));
            }
        }
    }
    unreachable!("u32 范围内一定存在未使用临时文件名")
}

struct RunSummary {
    added: usize,
    failed: usize,
    skipped: usize,
}

impl RunSummary {
    fn from_items(items: &[ManifestItem], skipped: usize) -> Self {
        Self {
            added: items.len(),
            failed: items.iter().filter(|item| item.status == "failed").count(),
            skipped,
        }
    }

    fn format(&self, root: &Path, report: Option<&Path>) -> String {
        let report = report.map_or_else(
            || "本次未生成".to_owned(),
            |path| path.display().to_string(),
        );
        format!(
            "photo-flow: 处理 {} 组，跳过 {} 组，本次新增 {} 项，成功 {} 项，失败 {} 项\n  输出目录：{}\n  JSONL 报告：{}\n  manifest：{}",
            self.added,
            self.skipped,
            self.added,
            self.added - self.failed,
            self.failed,
            root.display(),
            report,
            root.join(MANIFEST_FILE).display(),
        )
    }
}

pub fn run(mut args: Args) -> Result<u8> {
    let base = args
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_OUT_BASE));
    let base = absolute(&base)?;
    inputs::check_output(&args.paths, &base)?;
    let root = if args.new_out {
        let next = next_out_dir(&base);
        if next != base {
            inputs::check_output(&args.paths, &next)?;
        }
        next
    } else {
        base
    };
    if root.exists() && !root.is_dir() {
        bail!("输出路径存在但不是目录：{}", root.display());
    }
    // 复用旧 run 时，子目录可能通过链接指回输入树。
    for child in ["retouched", "thumbs"] {
        let path = root.join(child);
        if path.is_symlink() {
            inputs::check_output(&args.paths, &path)?;
        }
    }
    let groups = collect_groups(&args.paths)?;
    fs::create_dir_all(&root).with_context(|| format!("创建 run 目录失败：{}", root.display()))?;
    let _run_lock = RunLock::acquire(&root)?;

    let existing = load_manifest(&root)?;
    let existing_manifest = existing.as_ref().map(|m| &m.parsed);
    if args.verbose {
        let count = existing_manifest.map_or(0, |manifest| manifest.items.len());
        eprintln!(
            "photo-flow: {} 组输入，run 目录 {}（已有 manifest {} 项）",
            groups.len(),
            root.display(),
            count
        );
    }
    let total = groups.len();
    let pending = pending_groups(groups, &args, &root, existing_manifest);
    let skipped = total - pending.len();
    if pending.is_empty() {
        let summary = RunSummary::from_items(&[], skipped);
        let _ = writeln!(std::io::stderr(), "{}", summary.format(&root, None));
        return Ok(0);
    }
    if skipped > 0 {
        // 部分命中时不能再传原目录，否则子进程会重新扫描已跳过的组。
        args.paths = pending
            .iter()
            .flat_map(|p| p.group.files.iter().cloned())
            .collect();
    }

    let first_id = next_item_start(existing_manifest, &root)?;
    first_id
        .checked_add((pending.len() - 1) as u64)
        .context("item id 已用尽")?;
    let report = next_report_path(&root);
    let mut paths = RunPaths::new(root, report);

    let retouch = sibling_binary("photo-retouch")?;
    let develop = sibling_binary("photo-develop").ok();
    if pending.iter().any(|p| p.group.raws().next().is_some()) {
        paths.raw_previews = Some(paths.before_dir("retouch")?);
        if develop.is_none() {
            eprintln!("photo-flow: 同目录未找到 photo-develop，raw_stats 将为 null");
        }
    }

    let child_had_failure = run_retouch(&retouch, &args, &paths, existing_manifest.is_some())?;
    let report_text = fs::read_to_string(&paths.report)
        .with_context(|| format!("读取 JSONL 报告失败：{}", paths.report.display()))?;
    let report = parse_report(&report_text)?;
    if report.len() != pending.len() {
        bail!(
            "JSONL 报告有 {} 条记录，但待处理的分组有 {} 个",
            report.len(),
            pending.len()
        );
    }
    for (index, record) in report.iter().enumerate() {
        if !same_group(&record.source, &pending[index].group) {
            bail!(
                "JSONL 报告第 {} 行与输入分组不一致：{}",
                index + 1,
                record.source.display()
            );
        }
    }

    fs::create_dir_all(&paths.thumbs)
        .with_context(|| format!("创建缩略图目录失败：{}", paths.thumbs.display()))?;

    let items = build_items(
        &paths,
        &args,
        develop.as_deref(),
        pending,
        &report,
        first_id,
    )?;

    let summary = RunSummary::from_items(&items, skipped);
    let manifest_json = merge_manifest(existing, items).context("序列化 manifest 失败")?;
    write_manifest(&paths.root.join(MANIFEST_FILE), manifest_json.as_bytes())?;

    let failed = child_had_failure || summary.failed > 0;
    let _ = writeln!(
        std::io::stderr(),
        "{}",
        summary.format(&paths.root, Some(&paths.report))
    );
    Ok(if failed { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use image::{ExtendedColorType, ImageEncoder, Rgb};
    use std::fs::File;
    use tempfile::TempDir;

    fn write_jpeg(path: &Path, width: u32, height: u32) {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        });
        let file = File::create(path).unwrap();
        let mut writer = BufWriter::new(file);
        JpegEncoder::new_with_quality(&mut writer, 90)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        writer.flush().unwrap();
    }

    fn write_solid_jpeg(path: &Path, color: [u8; 3]) {
        let image = image::RgbImage::from_pixel(100, 100, Rgb(color));
        let file = File::create(path).unwrap();
        let mut writer = BufWriter::new(file);
        JpegEncoder::new_with_quality(&mut writer, 90)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        writer.flush().unwrap();
    }

    fn sample_item(id: &str) -> ManifestItem {
        ManifestItem {
            id: id.to_owned(),
            source: format!("{id}.JPG"),
            pixel_source: None,
            fingerprint: None,
            target: None,
            recipe: None,
            before_thumb: None,
            after_thumb: None,
            nima_before: None,
            nima_after: None,
            photo_rate_before: None,
            photo_rate_after: None,
            alpha: None,
            beauty: None,
            eyes: None,
            background: None,
            faces: None,
            auto: None,
            raw_stats: None,
            status: "failed".to_owned(),
            error: None,
        }
    }

    #[test]
    fn summary_counts_only_new_successes_on_reuse() {
        let root = PathBuf::from("flow");
        let paths = RunPaths::new(root.clone(), root.join("retouch-report_1.jsonl"));
        let mut item = sample_item("0002");
        item.status = "ok".to_owned();
        let summary = RunSummary::from_items(&[item], 2).format(&paths.root, Some(&paths.report));
        assert_eq!(
            summary,
            format!(
                "photo-flow: 处理 1 组，跳过 2 组，本次新增 1 项，成功 1 项，失败 0 项\n  输出目录：flow\n  JSONL 报告：{}\n  manifest：{}",
                root.join("retouch-report_1.jsonl").display(),
                root.join(MANIFEST_FILE).display(),
            )
        );
    }

    #[test]
    fn summary_counts_mixed_item_results() {
        let paths = RunPaths::new("flow".into(), Path::new("flow").join(REPORT_FILE));
        let mut ok = sample_item("0001");
        ok.status = "ok".to_owned();
        let items = [ok, sample_item("0002"), sample_item("0003")];
        let summary = RunSummary::from_items(&items, 0).format(&paths.root, Some(&paths.report));
        assert!(summary.contains("本次新增 3 项，成功 1 项，失败 2 项"));
    }

    #[test]
    fn skipped_summary_does_not_claim_a_new_report() {
        let temp = TempDir::new().unwrap();
        let base = temp.path().join("flow");
        fs::create_dir(&base).unwrap();
        let root = next_out_dir(&base);
        let summary = RunSummary::from_items(&[], 3).format(&root, None);
        assert!(summary.contains("处理 0 组，跳过 3 组"));
        assert!(summary.contains("本次新增 0 项，成功 0 项，失败 0 项"));
        assert!(summary.contains(&format!("输出目录：{}", root.display())));
        assert!(summary.contains("JSONL 报告：本次未生成"));
        assert!(summary.contains(&format!("manifest：{}", root.join(MANIFEST_FILE).display())));
    }

    #[test]
    fn cli_defaults_and_validation_match_retouch() {
        assert_eq!(DEFAULT_INPUT, "rundata/picked");
        assert_eq!(DEFAULT_OUT_BASE, "rundata/flow");
        let no_args = Args::try_parse_from(["photo-flow"]).unwrap();
        assert_eq!(no_args.paths, vec![PathBuf::from("rundata/picked")]);
        let defaults = Args::try_parse_from(["photo-flow", "photo.jpg"]).unwrap();
        assert_eq!(defaults.paths, vec![PathBuf::from("photo.jpg")]);
        assert_eq!(defaults.out, None);
        assert_eq!(defaults.jobs, 1);
        assert_eq!(defaults.beauty, 0.5);
        assert_eq!(defaults.eyes, 0.0);
        assert_eq!(defaults.background, 0.0);
        assert_eq!(defaults.alpha, None);
        assert!(!defaults.raw);
        assert!(!defaults.new_out);
        assert!(!defaults.force);
        assert!(!defaults.verbose);

        assert!(
            Args::try_parse_from(["photo-flow", "photo.jpg", "--develop-recipe", "d.json"])
                .is_err()
        );
        for flag in ["--alpha", "--beauty", "--eyes", "--background"] {
            for value in ["-0.1", "1.1", "NaN", "abc"] {
                assert!(
                    Args::try_parse_from(["photo-flow", "photo.jpg", flag, value]).is_err(),
                    "{flag} {value} 应被拒绝"
                );
            }
        }
        let raw = Args::try_parse_from([
            "photo-flow",
            "photo.jpg",
            "--raw",
            "--develop-recipe",
            "d.json",
            "--beauty",
            "0",
        ])
        .unwrap();
        assert!(raw.raw);
        assert_eq!(raw.develop_recipe, Some(PathBuf::from("d.json")));

        let verbose = Args::try_parse_from(["photo-flow", "photo.jpg", "-v", "--new-out"]).unwrap();
        assert!(verbose.verbose);
        assert!(verbose.new_out);
    }

    #[test]
    fn jobs_are_bounded_and_local_to_flow() {
        for value in ["0", "17", "256", "-1", "1.5", "abc", ""] {
            let error = Args::try_parse_from(["photo-flow", "--jobs", value]).unwrap_err();
            assert_eq!(error.exit_code(), 2, "--jobs {value}");
        }
        let args = Args::try_parse_from(["photo-flow", "--jobs", "16"]).unwrap();
        assert_eq!(args.jobs, 16);
        let paths = RunPaths::new("flow".into(), "flow/report.jsonl".into());
        let command = retouch_command(Path::new("photo-retouch"), &args, &paths);
        assert!(!command.get_args().any(|arg| arg == "--jobs"));
    }

    #[test]
    fn next_out_dir_is_only_used_for_new_out() {
        let temp = TempDir::new().unwrap();
        let base = temp.path().join("flow");
        assert_eq!(next_out_dir(&base), base);
        fs::create_dir(&base).unwrap();
        assert_eq!(next_out_dir(&base), temp.path().join("flow_1"));
        fs::write(temp.path().join("flow_1"), b"file").unwrap();
        assert_eq!(next_out_dir(&base), temp.path().join("flow_2"));

        let nested = temp.path().join("rundata").join("flow");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            next_out_dir(&nested),
            temp.path().join("rundata").join("flow_1")
        );
    }

    #[test]
    fn manifest_merge_keeps_old_items_and_continues_ids() {
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let thumbs = root.join("thumbs");
        fs::create_dir(&thumbs).unwrap();
        fs::write(thumbs.join("0007-before.jpg"), b"thumb").unwrap();

        let existing = Manifest {
            version: MANIFEST_VERSION,
            items: vec![sample_item("0002")],
        };
        assert_eq!(next_item_start(Some(&existing), root).unwrap(), 8);

        fs::write(
            root.join(MANIFEST_FILE),
            serde_json::to_vec(&existing).unwrap(),
        )
        .unwrap();
        let json = merge_manifest(load_manifest(root).unwrap(), vec![sample_item("0008")]).unwrap();
        let merged: Manifest = serde_json::from_str(&json).unwrap();
        assert_eq!(merged.version, MANIFEST_VERSION);
        let ids: Vec<&str> = merged.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["0002", "0008"]);

        let json = merge_manifest(None, vec![sample_item("0001")]).unwrap();
        let first: Manifest = serde_json::from_str(&json).unwrap();
        assert_eq!(first.items.len(), 1);

        fs::write(thumbs.join(format!("{}-before.jpg", u64::MAX)), b"old").unwrap();
        assert!(next_item_start(None, root).is_err());
    }

    #[test]
    fn report_names_and_manifest_replace_without_collision() {
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        assert_eq!(next_report_path(root), root.join(REPORT_FILE));
        fs::write(root.join(REPORT_FILE), b"old").unwrap();
        assert_eq!(next_report_path(root), root.join("retouch-report_1.jsonl"));
        fs::write(root.join("retouch-report_1.jsonl"), b"old").unwrap();
        assert_eq!(next_report_path(root), root.join("retouch-report_2.jsonl"));

        let manifest = root.join(MANIFEST_FILE);
        write_manifest(&manifest, b"first").unwrap();
        write_manifest(&manifest, b"second").unwrap();
        assert_eq!(fs::read(&manifest).unwrap(), b"second");
        assert!(!root.read_dir().unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".manifest.json.tmp-")
        }));
    }

    #[test]
    fn existing_job_directory_is_never_claimed_or_cleaned() {
        let temp = TempDir::new().unwrap();
        let paths = RunPaths::new(temp.path().into(), temp.path().join(REPORT_FILE));
        let job = paths.before_dir("0001").unwrap();
        let other = job.path.with_file_name("before-0002");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("sentinel"), b"other").unwrap();
        assert!(paths.before_dir("0002").is_err());
        drop(job);
        drop(paths);
        assert_eq!(fs::read(other.join("sentinel")).unwrap(), b"other");
    }

    #[test]
    fn run_lock_rejects_a_second_writer_until_released() {
        let temp = TempDir::new().unwrap();
        let first = RunLock::acquire(temp.path()).unwrap();
        assert!(RunLock::acquire(temp.path()).is_err());
        drop(first);
        assert!(RunLock::acquire(temp.path()).is_ok());
    }

    #[test]
    fn load_manifest_rejects_bad_version_and_duplicate_ids() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join(MANIFEST_FILE);
        fs::write(&path, r#"{"version":2,"items":[]}"#).unwrap();
        assert!(load_manifest(temp.path()).is_err());

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            items: vec![sample_item("0001"), sample_item("0001")],
        };
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(load_manifest(temp.path()).is_err());
    }

    #[test]
    fn photo_rate_reference_maps_nima_to_one_to_ten() {
        assert!((photo_rate_score(3.50) - 1.0).abs() < 1e-6);
        assert!((photo_rate_score(5.08) - 10.0).abs() < 1e-6);
        assert!((photo_rate_score(4.29) - 5.5).abs() < 1e-4);
        assert!((photo_rate_score(0.1) - 1.0).abs() < 1e-6);
        assert!((photo_rate_score(8.5) - 10.0).abs() < 1e-6);
    }

    #[test]
    fn grouping_matches_parent_and_lowercase_stem() {
        let temp = TempDir::new().unwrap();
        let sub = temp.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(temp.path().join("a.JPG"), b"x").unwrap();
        fs::write(temp.path().join("a.ARW"), b"x").unwrap();
        fs::write(temp.path().join("a.cr2"), b"x").unwrap();
        fs::write(sub.join("a.jpg"), b"x").unwrap();
        fs::write(sub.join("b.JPG"), b"x").unwrap();
        fs::write(sub.join("note.txt"), b"x").unwrap();

        let groups = collect_groups(&[temp.path().to_path_buf()]).unwrap();
        assert_eq!(groups.len(), 3);
        let first = groups
            .iter()
            .find(|group| group.files[0].ends_with("a.ARW"))
            .unwrap();
        assert_eq!(first.files.len(), 3);
        assert_eq!(first.jpgs().count(), 1);
        assert_eq!(first.raws().count(), 2);
        assert!(
            groups
                .iter()
                .any(|group| group.files == vec![sub.join("a.jpg")])
        );
        assert!(
            groups
                .iter()
                .any(|group| group.files == vec![sub.join("b.JPG")])
        );
    }

    #[test]
    fn report_parser_is_strict_jsonl() {
        let line = r#"{"source":"a.jpg","target":"out/a.jpg","status":"ok","nima_before":4.43,"nima_after":4.66,"alpha":1.0,"beauty":0.5,"eyes":0.0,"background":0.0,"faces":1,"auto":true,"recipe":{"version":2},"error":null}"#;
        let records = parse_report(&format!("{line}\n")).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].status, "ok");
        assert_eq!(records[0].nima_after, Some(4.66));

        assert!(parse_report("not json\n").is_err());
        let bad_status = line.replace("\"status\":\"ok\"", "\"status\":\"weird\"");
        assert!(parse_report(&bad_status).is_err());
        let extra = line.replace("\"error\":null", "\"error\":null,\"extra\":1");
        assert!(parse_report(&extra).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn before_thumbnail_uses_selected_source_not_sibling_jpeg() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let root = temp.path().join("run");
        fs::create_dir_all(root.join("retouched")).unwrap();
        fs::create_dir_all(root.join("thumbs")).unwrap();
        fs::create_dir_all(root.join(".tmp")).unwrap();
        let paths = RunPaths::new(root.clone(), root.join("report.jsonl"));

        let jpg_source = temp.path().join("a.JPG");
        let raw_source = temp.path().join("a.ARW");
        let developed = temp.path().join("developed.jpg");
        write_solid_jpeg(&jpg_source, [0, 0, 255]);
        write_solid_jpeg(&developed, [255, 0, 0]);
        fs::write(&raw_source, b"fake raw").unwrap();

        let script = temp.path().join("photo-develop");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nif [ \"$2\" = \"-o\" ]; then\n  cp '{}' \"$3/fake.jpg\"\n  echo \"$3/fake.jpg\"\nfi\nexit 0\n",
                developed.display()
            ),
        )
        .unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();

        let group = Group {
            files: vec![jpg_source.clone(), raw_source.clone()],
        };
        let record = ReportLine {
            source: raw_source,
            pixel_source: None,
            target: None,
            status: "error".to_owned(),
            nima_before: None,
            nima_after: None,
            alpha: None,
            beauty: None,
            eyes: None,
            background: None,
            faces: None,
            auto: None,
            recipe: None,
            error: None,
        };
        let args =
            Args::try_parse_from(["photo-flow", jpg_source.to_str().unwrap(), "--raw"]).unwrap();
        let pending = PendingGroup {
            group,
            fingerprint: None,
        };
        let item = build_item(
            &paths,
            &args,
            Some(&script),
            pending,
            &record,
            "0001",
            &mut std::io::stderr(),
        );
        let thumb = image::open(root.join(item.before_thumb.unwrap())).unwrap();
        let pixel = thumb.to_rgb8();
        let center = pixel.get_pixel(pixel.width() / 2, pixel.height() / 2);
        assert!(
            center[0] > 200 && center[1] < 40 && center[2] < 40,
            "before 应来自 record.source 的显影图，而不是同组相机 JPG：{center:?}"
        );
    }

    #[test]
    fn retouch_command_only_disables_face_wb_on_request() {
        let paths = RunPaths::new("flow".into(), "flow/report.jsonl".into());
        for (argv, enabled) in [
            (vec!["photo-flow"], true),
            (vec!["photo-flow", "--no-face-wb"], false),
        ] {
            let args = Args::try_parse_from(argv).unwrap();
            assert_eq!(args.face_wb, enabled);
            let command = retouch_command(Path::new("photo-retouch"), &args, &paths);
            assert_eq!(
                command.get_args().any(|arg| arg == "--no-face-wb"),
                !enabled
            );
        }
    }

    #[test]
    fn thumbnail_collision_preserves_existing_bytes() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source.jpg");
        let dest = temp.path().join("after.jpg");
        write_jpeg(&source, 32, 16);
        fs::write(&dest, b"existing thumbnail").unwrap();
        let error = write_thumbnail(&source, &dest).unwrap_err();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&dest).unwrap(), b"existing thumbnail");
    }

    #[test]
    fn thumbnails_fit_longest_edge_480() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("wide.jpg");
        let dest = temp.path().join("thumb.jpg");
        write_jpeg(&source, 1000, 500);
        write_thumbnail(&source, &dest).unwrap();
        let thumb = image::open(&dest).unwrap();
        assert_eq!(thumb.width(), 480);
        assert_eq!(thumb.height(), 240);
        assert!(dest.is_file());
    }
}
