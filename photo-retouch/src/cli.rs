//! photo-retouch：本地 CPU、NIMA 引导的确定性自动修图。
//!
//! 读取 JPEG 或 RAW 内嵌 JPEG 预览，按固定四档强度生成候选，用 NIMA 选择
//! 分数最高的候选，最后把同一套参数应用到全尺寸图并写出 JPEG。

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::process::Command;

use crate::{
    ALPHAS, Candidate, RECIPE_VERSION, RetouchParams, RetouchRecipe, Scorer, apply_auto,
    apply_portrait_effects, apply_white_balance, beautify, derive_params, face_white_balance_gains,
    make_candidates, proxy_image, select_best, stage_jpeg, unique_target,
    unique_target_with_recipe,
};
use anyhow::{Context, Result, bail};
use arw_focus::detect::{Detector, Face};
use arw_focus::{apply_orientation, parse_raw};
use clap::Parser;
use image::{DynamicImage, ImageDecoder, ImageFormat, RgbImage};
use photo_develop::publication::{Pending, ReadyFile, StagedFile};
use photo_develop::{DevelopRecipe, develop_file, stop};
use photo_rate::model::AestheticModel;
use serde::Serialize;

const DEFAULT_INPUT: &str = "rundata/picked";
const DEFAULT_OUTPUT: &str = "rundata/retouched";
/// 内部检测 worker 的开关。NIMA 与 SCRFD 各自持有 ort Environment，
/// 而 ort 2.0 每个进程只允许一个 Environment，因此检测在子进程中完成。
const DETECT_WORKER_ENV: &str = "PHOTO_RETOUCH_DETECT_WORKER";
/// 内部检测 worker 的真实 RAW 开关与显影配方；仅父进程设置。
const RAW_WORKER_ENV: &str = "PHOTO_RETOUCH_RAW_WORKER";
const DEVELOP_RECIPE_WORKER_ENV: &str = "PHOTO_RETOUCH_DEVELOP_RECIPE";
const GROUP_SEPARATOR: char = '\u{1f}';

#[derive(Parser, Debug)]
#[command(
    name = "photo-retouch",
    version,
    about = "用 NIMA 引导的确定性自动修图，读入 JPEG / RAW 预览，输出修好的 JPEG",
    long_about = "读取 JPEG（.jpg/.jpeg）或 RAW（.arw/.cr2/.cr3）的内嵌 JPEG 预览，按固定四档强度生成确定性修图候选，用 NIMA 期望分选择最优候选，再把同一套参数应用到全尺寸图像并写出 JPEG。\n\n同一个 stem 的 RAW 与 JPG 会成组处理：默认优先用 JPG，没有可读 JPG 时使用 RAW 内嵌预览；加 --raw 后改为优先用 photo-develop 解码真实传感器数据并显影，检测、NIMA 和最终修图都使用该全分辨率图。每组输出一张 JPEG。默认输入当前目录的 rundata/picked/，默认输出到 rundata/retouched/。输出名为 <原stem>_retouched.jpg，重名自动加 _1、_2，绝不覆盖已有文件。\n\n统计和 NIMA 评分使用最长边不超过 512 的代理图；最终修图应用到全尺寸图。默认启用强度 0.5 的基础美颜：启用人像效果时，默认从检测到的人脸皮肤估计白平衡并把 RGB 增益应用到整图（可用 --no-face-wb 单独关闭），再在皮肤区域做磨皮和轻微提亮；美颜本身不改变眼睛、眉毛、嘴部和区域外像素，白平衡则会影响整图；三者都为 0 时不检测人脸也不做白平衡。可用 --beauty 0 关闭，也可指定 0.0..=1.0。可另加 --eyes 0.0..=1.0 对五点关键点眼周轻微提亮，加 --background 0.0..=1.0 用人脸区域启发式压暗背景；两者默认关闭，--background 不是精确抠图。默认不读取/显影 RAW 传感器数据；只有 --raw 才启用真实 RAW 显影。不进行液化或生成像素。\n\n--alpha 可手动固定全局 auto 强度，跳过 NIMA 自动选档且不加载 NIMA 模型；--save-recipe 在每次成功输出 JPEG 时写出同名 JSON 配方（version 2，读取兼容 version 1），记录完整显影参数、alpha、beauty、人脸白平衡开关、eyes、background 与是否自动选档，便于回放。以上均为显式开关，默认行为不变。",
    after_help = "示例：\n  photo-retouch                              # 处理 ./rundata/picked，写到 ./rundata/retouched\n  photo-retouch rundata/picked -o /tmp/retouched -v  # 查看 4 个候选分和参数\n  photo-retouch a.ARW b.JPG -n               # 只评分和打印计划，不创建目录\n  photo-retouch photos --model /path/to/nima.onnx\n  photo-retouch rundata/picked --raw --develop-recipe develop.json --save-recipe\n  photo-retouch rundata/picked --raw --develop-recipe develop.json --alpha 0.75 --beauty 0.5 --eyes 0.6 --background 0.4\n\n退出码：0 全部成功；1 有单组读取/评分/写入失败（其余继续处理）；2 参数错误或全局初始化失败；130 已取消，已发布的文件保留。"
)]
pub struct Args {
    /// 输入 RAW / JPEG 文件或目录（递归；支持 .arw/.cr2/.cr3/.jpg/.jpeg；默认 rundata/picked）
    #[arg(value_name = "PATH", default_value = DEFAULT_INPUT)]
    pub paths: Vec<PathBuf>,

    /// 输出 JPEG 目录
    #[arg(short, long, default_value = DEFAULT_OUTPUT, value_name = "DIR")]
    pub output: PathBuf,

    /// 自定义 NIMA ONNX 模型路径（默认使用 photo-rate 内嵌模型）
    #[arg(long, value_name = "FILE")]
    pub model: Option<PathBuf>,

    /// 基础美颜强度 0.0..=1.0；0 关闭基础美颜（眼睛/背景仍会触发检测）
    #[arg(
        long,
        default_value_t = 0.5,
        value_name = "AMOUNT",
        value_parser = parse_beauty
    )]
    pub beauty: f32,

    /// 关闭默认启用的人脸白平衡，跳过肤色估计和整图校正，保留其他人像效果
    #[arg(long = "no-face-wb", action = clap::ArgAction::SetFalse)]
    pub face_wb: bool,

    /// 只计算并打印选择结果，不创建目录、不写文件
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// 额外打印 4 个候选 NIMA 分和共享修图参数
    #[arg(short, long)]
    pub verbose: bool,

    /// 对含 RAW 的组改用 photo-develop 真实传感器显影图（检测、评分和最终修图都用它）
    #[arg(long)]
    pub raw: bool,

    /// photo-develop 的严格 JSON 配方；仅 --raw 下生效
    #[arg(long, value_name = "FILE", requires = "raw")]
    pub develop_recipe: Option<PathBuf>,

    /// 手动固定全局 auto 强度 0.0..=1.0；不加载 NIMA、不自动选档
    #[arg(long, value_name = "ALPHA", value_parser = parse_alpha)]
    pub alpha: Option<f32>,

    /// 每次成功输出 JPEG 时同时写同名 JSON 配方；dry-run 不写
    #[arg(long)]
    pub save_recipe: bool,

    /// 每组结果写一行机器可读 JSON；仅显式指定时创建，dry-run 不写
    #[arg(long, value_name = "FILE")]
    pub report_jsonl: Option<PathBuf>,

    /// 眼睛柔和提亮强度 0.0..=1.0；0 关闭，依赖五点关键点
    #[arg(
        long,
        default_value_t = 0.0,
        value_name = "AMOUNT",
        value_parser = parse_effect_amount
    )]
    pub eyes: f32,

    /// 人像周围背景压暗/轻暗角强度 0.0..=1.0；基于人脸区域启发式，非精确抠图
    #[arg(
        long,
        default_value_t = 0.0,
        value_name = "AMOUNT",
        value_parser = parse_effect_amount
    )]
    pub background: f32,
}

fn parse_beauty(value: &str) -> std::result::Result<f32, String> {
    let amount = value
        .parse::<f32>()
        .map_err(|_| format!("美颜强度必须是 0.0..=1.0 的数字：{value}"))?;
    if !amount.is_finite() || !(0.0..=1.0).contains(&amount) {
        return Err(format!("美颜强度必须在 0.0..=1.0 之间：{value}"));
    }
    Ok(amount)
}

fn parse_alpha(value: &str) -> std::result::Result<f32, String> {
    let alpha = value
        .parse::<f32>()
        .map_err(|_| format!("alpha 必须是 0.0..=1.0 的数字：{value}"))?;
    if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
        return Err(format!("alpha 必须在 0.0..=1.0 之间：{value}"));
    }
    Ok(alpha)
}

fn parse_effect_amount(value: &str) -> std::result::Result<f32, String> {
    let amount = value
        .parse::<f32>()
        .map_err(|_| format!("强度必须是 0.0..=1.0 的数字：{value}"))?;
    if !amount.is_finite() || !(0.0..=1.0).contains(&amount) {
        return Err(format!("强度必须在 0.0..=1.0 之间：{value}"));
    }
    Ok(amount)
}

fn detection_required(args: &Args) -> bool {
    args.beauty > 0.0 || args.eyes > 0.0 || args.background > 0.0
}

fn portrait_needed(args: &Args) -> bool {
    args.eyes > 0.0 || args.background > 0.0
}

#[path = "../../shared/flow_preview.rs"]
mod preview;
use preview::PixelSource;
#[path = "../../shared/retouch_inputs.rs"]
mod inputs;
use inputs::{Group, jpg_extension, raw_extension};

fn emit_faces(index: usize, faces: &[Face]) {
    println!("G\t{index}\t{}", faces.len());
    for face in faces {
        let mut fields = vec![format!("F\t{index}"), face.score.to_string()];
        fields.extend(face.bbox.iter().map(|value| value.to_string()));
        fields.extend(face.kps.iter().flatten().map(|value| value.to_string()));
        println!("{}", fields.join("\t"));
    }
}

fn emit_detection_error(index: usize, error: &anyhow::Error) {
    let message = format!("{error:#}").replace(['\t', '\n', '\r'], " ");
    println!("E\t{index}\t{message}");
}

/// 子进程入口：只加载 SCRFD，按组检测并把归一化人脸写到 stdout。
///
/// 若父进程开启 `--raw`，这里会用 photo-develop 解码真实传感器数据；
/// 该进程不会初始化 NIMA，只初始化一个 ORT Environment。
fn detection_worker() -> Result<u8> {
    let raw = std::env::var(RAW_WORKER_ENV).is_ok_and(|value| value == "1");
    let develop_recipe = match std::env::var_os(DEVELOP_RECIPE_WORKER_ENV) {
        Some(path) => load_develop_recipe(Some(&PathBuf::from(path)))?,
        None => DevelopRecipe::default(),
    };
    let manifests: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut detector = Detector::new(None).context("加载人脸检测模型失败")?;
    for (index, manifest) in manifests.iter().enumerate() {
        if stop::requested() {
            return Ok(stop::CANCELLED);
        }
        let files: Vec<PathBuf> = manifest
            .split(GROUP_SEPARATOR)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .collect();
        let group = Group { files };
        match load_group_image_mode(&group.files, raw, &develop_recipe) {
            Ok((image, ..)) => match detector.detect(&image, 0.5) {
                Ok(faces) => emit_faces(index, &faces),
                Err(error) => emit_detection_error(index, &error),
            },
            Err(error) => emit_detection_error(index, &error),
        }
    }
    let _ = std::io::stdout().flush();
    Ok(0)
}

/// 在独立子进程中运行 Detector，返回与 `groups` 一一对应的检测结果。
fn detect_groups(
    groups: &[Group],
    raw: bool,
    develop_recipe: Option<&Path>,
) -> Result<Vec<std::result::Result<Vec<Face>, String>>> {
    // 测试二进制的入口是 libtest，不会执行 main() 里的 worker 分支。
    // 因此测试中进程内串行使用同一个 Detector；生产二进制仍走下面的子进程隔离。
    #[cfg(test)]
    {
        detect_groups_in_process(groups, raw, develop_recipe)
    }
    #[cfg(not(test))]
    {
        let executable = std::env::current_exe().context("定位当前可执行文件失败")?;
        let separator = GROUP_SEPARATOR.to_string();
        let manifests: Vec<String> = groups
            .iter()
            .map(|group| {
                group
                    .files
                    .iter()
                    .map(|path| path.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(&separator)
            })
            .collect();
        let mut command = Command::new(executable);
        command
            .args(&manifests)
            .env(DETECT_WORKER_ENV, "1")
            .env(RAW_WORKER_ENV, if raw { "1" } else { "0" });
        if raw {
            if let Some(path) = develop_recipe {
                command.env(DEVELOP_RECIPE_WORKER_ENV, path.as_os_str());
            } else {
                command.env_remove(DEVELOP_RECIPE_WORKER_ENV);
            }
        } else {
            command.env_remove(DEVELOP_RECIPE_WORKER_ENV);
        }
        let output = command.output().context("启动人脸检测子进程失败")?;
        if output.status.code() == Some(i32::from(stop::CANCELLED)) && stop::requested() {
            return Err(stop::Cancelled.into());
        }
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("人脸检测子进程失败：{}", stderr.trim());
        }
        if !output.stderr.is_empty() {
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
        }

        let mut faces: Vec<Option<Vec<Face>>> = vec![None; groups.len()];
        let mut errors: Vec<Option<String>> = vec![None; groups.len()];
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if line.trim().is_empty()
                || line.starts_with("running ")
                || line.starts_with("test result:")
            {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            match fields.first().copied() {
                Some("G") if fields.len() == 3 => {
                    let index: usize = fields[1].parse().context("解析人脸检测组号失败")?;
                    let count: usize = fields[2].parse().context("解析人脸数量失败")?;
                    let slot = faces.get_mut(index).context("人脸检测组号越界")?;
                    *slot = Some(Vec::with_capacity(count));
                }
                Some("F") if fields.len() == 17 => {
                    let index: usize = fields[1].parse().context("解析人脸检测组号失败")?;
                    let score: f32 = fields[2].parse().context("解析人脸分数失败")?;
                    let mut bbox = [0.0f32; 4];
                    for (slot, value) in bbox.iter_mut().zip(&fields[3..7]) {
                        *slot = value.parse().context("解析人脸框失败")?;
                    }
                    let mut kps = [[0.0f32; 2]; 5];
                    for (slot, value) in kps.iter_mut().flatten().zip(&fields[7..17]) {
                        *slot = value.parse().context("解析人脸关键点失败")?;
                    }
                    let slot = faces.get_mut(index).context("人脸检测组号越界")?;
                    slot.get_or_insert_with(Vec::new)
                        .push(Face { bbox, score, kps });
                }
                Some("E") if fields.len() >= 3 => {
                    let index: usize = fields[1].parse().context("解析人脸检测组号失败")?;
                    let slot = errors.get_mut(index).context("人脸检测组号越界")?;
                    *slot = Some(fields[2..].join("\t"));
                }
                _ => bail!("人脸检测子进程返回了无法解析的数据：{line}"),
            }
        }

        let mut results = Vec::with_capacity(groups.len());
        for index in 0..groups.len() {
            if let Some(error) = errors[index].take() {
                results.push(Err(error));
            } else if let Some(faces) = faces[index].take() {
                results.push(Ok(faces));
            } else {
                results.push(Err("人脸检测子进程未返回该组结果".to_string()));
            }
        }
        Ok(results)
    }
}

#[cfg(test)]
fn detect_groups_in_process(
    groups: &[Group],
    raw: bool,
    develop_recipe: Option<&Path>,
) -> Result<Vec<std::result::Result<Vec<Face>, String>>> {
    use std::sync::{Mutex, OnceLock};

    static TEST_DETECTOR: OnceLock<Mutex<Option<Detector>>> = OnceLock::new();

    let recipe = load_develop_recipe(develop_recipe)?;
    let detector_slot = TEST_DETECTOR.get_or_init(|| Mutex::new(None));
    let mut detector = detector_slot
        .lock()
        .map_err(|_| anyhow::anyhow!("人脸检测器锁已损坏"))?;
    if detector.is_none() {
        *detector = Some(Detector::new(None).context("加载人脸检测模型失败")?);
    }
    let detector = detector.as_mut().expect("detector initialized");
    let mut results = Vec::with_capacity(groups.len());
    for group in groups {
        results.push(
            load_group_image_mode(&group.files, raw, &recipe)
                .and_then(|(image, ..)| detector.detect(&image, 0.5))
                .map_err(|error| format!("{error:#}")),
        );
    }
    Ok(results)
}

fn load_plain_image(path: &Path) -> Result<DynamicImage> {
    let reader = image::ImageReader::open(path)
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

fn load_raw_preview(path: &Path) -> Result<DynamicImage> {
    let mut file =
        File::open(path).with_context(|| format!("打开 RAW 失败：{}", path.display()))?;
    let meta =
        parse_raw(&mut file).with_context(|| format!("解析 RAW 失败：{}", path.display()))?;
    let preview = meta.preview.context("RAW 没有内嵌 JPEG 预览，无法修图")?;
    let mut jpeg = vec![0u8; preview.len];
    file.seek(SeekFrom::Start(preview.offset as u64))
        .with_context(|| format!("定位 RAW 预览失败：{}", path.display()))?;
    file.read_exact(&mut jpeg)
        .with_context(|| format!("读取 RAW 预览失败：{}", path.display()))?;
    let image = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg)
        .with_context(|| format!("解码 RAW 预览失败：{}", path.display()))?;
    Ok(apply_orientation(image, meta.orientation))
}

fn load_developed_raw(path: &Path, recipe: &DevelopRecipe) -> Result<DynamicImage> {
    let image = develop_file(path, recipe)
        .with_context(|| format!("真实显影 RAW 失败：{}", path.display()))?;
    image
        .to_dynamic_image()
        .with_context(|| format!("转换显影图像失败：{}", path.display()))
}

/// 默认优先 JPG，`--raw` 时优先真实显影 RAW。
fn scoring_candidates(files: &[PathBuf], raw: bool) -> Vec<&PathBuf> {
    let mut candidates: Vec<&PathBuf> = if raw {
        files.iter().filter(|path| raw_extension(path)).collect()
    } else {
        files.iter().filter(|path| jpg_extension(path)).collect()
    };
    if raw {
        candidates.extend(files.iter().filter(|path| jpg_extension(path)));
    } else {
        candidates.extend(files.iter().filter(|path| raw_extension(path)));
    }
    candidates
}

/// 按模式选择修图来源；`--raw` 不会退回使用 RAW 内嵌预览。
fn load_group_image_mode(
    files: &[PathBuf],
    raw: bool,
    recipe: &DevelopRecipe,
) -> Result<(DynamicImage, PathBuf, PixelSource)> {
    let mut errors = Vec::new();
    for path in scoring_candidates(files, raw) {
        let (result, pixels) = if jpg_extension(path) {
            (load_plain_image(path), PixelSource::Jpeg)
        } else if raw {
            (load_developed_raw(path, recipe), PixelSource::DevelopedRaw)
        } else {
            (load_raw_preview(path), PixelSource::EmbeddedPreview)
        };
        match result {
            Ok(image) => return Ok((image, path.clone(), pixels)),
            Err(err) => errors.push(format!("{}: {err:#}", path.display())),
        }
    }
    bail!("组内没有可读的图片：{}", errors.join("；"));
}

fn load_develop_recipe(path: Option<&Path>) -> Result<DevelopRecipe> {
    let Some(path) = path else {
        return Ok(DevelopRecipe::default());
    };
    let json = fs::read_to_string(path)
        .with_context(|| format!("读取显影配方失败：{}", path.display()))?;
    DevelopRecipe::from_json_str(&json)
        .with_context(|| format!("解析显影配方失败：{}", path.display()))
}

struct NimaScorer<'a> {
    model: &'a mut AestheticModel,
}

impl Scorer for NimaScorer<'_> {
    fn score(&mut self, image: &RgbImage) -> Result<f32> {
        let image = DynamicImage::ImageRgb8(image.clone());
        Ok(self.model.score(&image)?.score)
    }
}

struct GroupResult {
    source: PathBuf,
    pixel_source: PixelSource,
    target: PathBuf,
    before_score: f32,
    selected_score: f32,
    alpha: f32,
    beauty: f32,
    eyes: f32,
    background: f32,
    faces: usize,
    params: RetouchParams,
    scores: Vec<f32>,
    auto: bool,
}

/// `--report-jsonl` 的单行记录。字段固定，未知数值写 null。
#[derive(Debug, Serialize)]
struct ReportRecord {
    source: PathBuf,
    pixel_source: Option<PixelSource>,
    target: Option<PathBuf>,
    status: &'static str,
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

impl ReportRecord {
    fn success(result: &GroupResult, recipe: Option<serde_json::Value>) -> Self {
        Self {
            source: result.source.clone(),
            pixel_source: Some(result.pixel_source),
            target: Some(result.target.clone()),
            status: "ok",
            nima_before: result.auto.then_some(result.before_score),
            nima_after: result.auto.then_some(result.selected_score),
            alpha: Some(result.alpha),
            beauty: Some(result.beauty),
            eyes: Some(result.eyes),
            background: Some(result.background),
            faces: Some(result.faces),
            auto: Some(result.auto),
            recipe,
            error: None,
        }
    }

    fn failure(source: PathBuf, args: &Args, error: String) -> Self {
        Self {
            source,
            pixel_source: None,
            target: None,
            status: "error",
            nima_before: None,
            nima_after: None,
            alpha: args.alpha,
            beauty: Some(args.beauty),
            eyes: Some(args.eyes),
            background: Some(args.background),
            faces: None,
            auto: Some(args.alpha.is_none()),
            recipe: None,
            error: Some(error),
        }
    }
}

/// 只在整批（包括失败行）完成后发布报告，取消留下的半份报告不能被 Flow 读取。
struct ReportWriter {
    path: PathBuf,
    staging: StagedFile,
}

fn require_vacant(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(_) => bail!("目标已存在：{}", path.display()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("检查目标失败：{}", path.display())),
    }
}

impl ReportWriter {
    fn create(path: &Path) -> Result<Self> {
        require_vacant(path).context("无法创建 JSONL 报告")?;
        Ok(Self {
            path: path.to_owned(),
            staging: StagedFile::create(path)
                .with_context(|| format!("创建 JSONL 报告失败：{}", path.display()))?,
        })
    }

    fn write(&mut self, record: &ReportRecord) -> Result<()> {
        let mut line = serde_json::to_vec(record).context("序列化 JSONL 报告失败")?;
        line.push(b'\n');
        self.staging
            .file()
            .write_all(&line)
            .context("写入 JSONL 报告失败")
    }

    fn publish(self) -> Result<()> {
        self.staging
            .finish()?
            .publish(&self.path)
            .with_context(|| format!("发布 JSONL 报告失败：{}", self.path.display()))
    }
}

const PENDING: &str = ".photo-retouch.pending";

fn publish_pair(
    jpeg: &ReadyFile,
    target: &Path,
    recipe: &RetouchRecipe,
    recipe_path: &Path,
) -> Result<()> {
    let mut json = StagedFile::create(recipe_path)?;
    writeln!(json.file(), "{}", recipe.to_json_pretty()?).context("写入配方失败")?;
    let json = json.finish()?;
    let marker = target.with_file_name(PENDING);
    let details = format!(
        "photo-retouch\nsource {:?}\nrecipe {:?}\njpeg {:?}\n",
        std::path::absolute(&recipe.source)?,
        std::path::absolute(recipe_path)?,
        std::path::absolute(target)?,
    );
    // 选名与全尺寸编码之间可能有其他写入者占用 JPEG，不能给它补上本组配方。
    require_vacant(target)?;
    stop::checkpoint()?;
    let pending = Pending::begin(&marker, &details)?;
    // 从这里到 clear 不响应普通取消。先配方，再成片；第二步失败保留标记和已发布文件。
    if let Err(e) = json.publish(recipe_path) {
        pending.clear()?;
        return Err(e).with_context(|| format!("发布配方失败：{}", recipe_path.display()));
    }
    jpeg.publish(target).with_context(|| {
        format!(
            "配方已发布，成片发布失败 {}，请检查未完成标记 {}",
            target.display(),
            marker.display()
        )
    })?;
    json.verify(recipe_path)?;
    jpeg.verify(target)?;
    pending.clear()
}

fn process_group(
    group: &Group,
    args: &Args,
    model: Option<&mut AestheticModel>,
    develop_recipe: &DevelopRecipe,
    faces: &[Face],
    reserved: &mut HashSet<PathBuf>,
    before_dir: Option<&Path>,
) -> Result<GroupResult> {
    let (image, source, pixel_source) =
        load_group_image_mode(&group.files, args.raw, develop_recipe)?;
    let full = image.to_rgb8();
    let proxy = proxy_image(&full, crate::PROXY_MAX_EDGE);
    // 白平衡只从人脸皮肤估计，但增益应用到整张图；无脸时不改。
    let white_balance = if args.face_wb {
        face_white_balance_gains(&proxy, faces)
    } else {
        None
    };
    if args.verbose {
        match white_balance {
            Some(gains) => eprintln!(
                "photo-retouch: 人脸白平衡增益 r={:.4} g={:.4} b={:.4}",
                gains[0], gains[1], gains[2]
            ),
            None if !args.face_wb => eprintln!("photo-retouch: 人脸白平衡已禁用（--no-face-wb）"),
            None => eprintln!("photo-retouch: 未检测到可用于人脸白平衡的皮肤"),
        }
    }
    let balanced_proxy = match white_balance {
        Some(gains) => apply_white_balance(&proxy, gains),
        None => proxy.clone(),
    };
    let params = derive_params(&balanced_proxy)?;
    let auto_proxy = apply_auto(&balanced_proxy, &params);

    let (target, recipe_path) = if args.save_recipe {
        let (target, recipe) = unique_target_with_recipe(&args.output, &source, reserved);
        (target, Some(recipe))
    } else {
        (unique_target(&args.output, &source, reserved), None)
    };

    let (alpha, before_score, selected_score, scores, auto) = if let Some(alpha) = args.alpha {
        // 手动强度：不调用 NIMA、不生成候选，仍按相同参数做最终修图。
        (alpha, 0.0, 0.0, Vec::new(), false)
    } else {
        let model = model.context("内部错误：自动选档缺少 NIMA 模型")?;
        let candidates: [Candidate; 4] = if args.beauty > 0.0 || portrait_needed(args) {
            ALPHAS.map(|alpha| Candidate {
                alpha,
                image: apply_local_effects(
                    &crate::blend(&balanced_proxy, &auto_proxy, alpha),
                    faces,
                    args,
                ),
            })
        } else {
            make_candidates(&balanced_proxy, &auto_proxy)
        };

        let selection = {
            let mut scorer = NimaScorer { model };
            select_best(&candidates, &mut scorer)?
        };
        let has_base_effect = white_balance.is_some() || args.beauty > 0.0 || portrait_needed(args);
        let before_score = if has_base_effect {
            let mut scorer = NimaScorer { model };
            scorer.score(&proxy)?
        } else {
            selection.scores[0]
        };
        let selected_index = selection.index;
        let alpha = candidates[selected_index].alpha;
        debug_assert!(ALPHAS.contains(&alpha));
        (
            alpha,
            before_score,
            selection.selected_score(),
            selection.scores,
            true,
        )
    };

    if !args.dry_run {
        let balanced_full = match white_balance {
            Some(gains) => apply_white_balance(&full, gains),
            None => full.clone(),
        };
        let auto_full = apply_auto(&balanced_full, &params);
        let blended = crate::blend(&balanced_full, &auto_full, alpha);
        let final_image = apply_local_effects(&blended, faces, args);
        stop::checkpoint()?;
        let jpeg = stage_jpeg(&target, &final_image)?;
        // 让同一目录中只写 JPEG 的任务也避开尚未提交的配方。
        #[cfg(unix)]
        let _lock = {
            let dir = File::open(&args.output)?;
            dir.lock()?;
            dir
        };
        Pending::check(&args.output.join(PENDING))?;
        stop::checkpoint()?;

        if let Some(recipe_path) = &recipe_path {
            let recipe = RetouchRecipe {
                version: RECIPE_VERSION,
                source: source.clone(),
                develop: args.raw.then_some(*develop_recipe),
                alpha,
                beauty: args.beauty,
                face_wb: args.face_wb,
                eyes: args.eyes,
                background: args.background,
                auto,
            };
            publish_pair(&jpeg, &target, &recipe, recipe_path)?;
        } else {
            jpeg.publish(&target)
                .with_context(|| format!("发布 JPEG 失败：{}", target.display()))?;
        }
        #[cfg(unix)]
        drop(_lock);
        // 复用已摆正、尚未应用白平衡和修图参数的 RAW 图像。仅 Flow 提供临时目录。
        if pixel_source != PixelSource::Jpeg
            && let Some(dir) = before_dir
            && let Some(name) = target.file_name()
            && let Err(error) = preview::save_thumbnail(&image, &dir.join(name))
        {
            eprintln!("photo-retouch: 生成 RAW before 失败：{error:#}");
        }
    }
    reserved.insert(target.clone());
    if let Some(recipe_path) = &recipe_path {
        reserved.insert(recipe_path.clone());
    }

    Ok(GroupResult {
        source,
        pixel_source,
        target,
        before_score,
        selected_score,
        alpha,
        beauty: args.beauty,
        eyes: args.eyes,
        background: args.background,
        faces: faces.len(),
        params,
        scores,
        auto,
    })
}

fn apply_local_effects(image: &RgbImage, faces: &[Face], args: &Args) -> RgbImage {
    let image = if args.beauty > 0.0 {
        beautify(image, faces, args.beauty)
    } else {
        image.clone()
    };
    if portrait_needed(args) {
        apply_portrait_effects(&image, faces, args.eyes, args.background)
    } else {
        image
    }
}

fn print_verbose(result: &GroupResult) {
    eprintln!(
        "photo-retouch: 基础美颜：强度 {:.2}，检测到 {} 张人脸",
        result.beauty, result.faces
    );
    if result.eyes > 0.0 || result.background > 0.0 {
        eprintln!(
            "photo-retouch: 人像局部：眼睛={:.2}，背景={:.2}（背景为人脸区域启发式）",
            result.eyes, result.background
        );
    }
    if result.auto {
        let candidates = ALPHAS
            .iter()
            .zip(&result.scores)
            .map(|(alpha, score)| format!("α={alpha:.2}:{score:.2}"))
            .collect::<Vec<_>>()
            .join("，");
        eprintln!(
            "photo-retouch: {} 候选 NIMA：{candidates}",
            result.source.display()
        );
    } else {
        eprintln!(
            "photo-retouch: {} 手动 alpha={:.2}，跳过 NIMA 自动选档",
            result.source.display(),
            result.alpha
        );
    }
    eprintln!(
        "photo-retouch: 共享参数：black={:.5} white={:.5} gamma={:.4} saturation={:.2} unsharp=r{:.1}/p{:.0}/t{}",
        result.params.black_point,
        result.params.white_point,
        result.params.gamma,
        result.params.saturation,
        result.params.unsharp_radius,
        result.params.unsharp_percent,
        result.params.unsharp_threshold
    );
}

// 仅 Flow 传入已校验的清单。无论文件是否仍在、条目是否成功，都不能复用旧路径。
fn flow_reservations(path: &Path) -> Result<HashSet<PathBuf>> {
    #[derive(serde::Deserialize)]
    struct History {
        items: Vec<Item>,
    }
    #[derive(serde::Deserialize)]
    struct Item {
        target: Option<PathBuf>,
        recipe: Option<PathBuf>,
    }
    let root = path.parent().context("历史清单路径没有父目录")?;
    let bytes = fs::read(path).with_context(|| format!("读取历史清单失败：{}", path.display()))?;
    let history: History = serde_json::from_slice(&bytes)
        .with_context(|| format!("解析历史清单失败：{}", path.display()))?;
    Ok(history
        .items
        .into_iter()
        .flat_map(|item| [item.target, item.recipe])
        .flatten()
        .map(|file| crate::reservation_key(&root.join(file)))
        .collect())
}

pub fn run(args: Args) -> Result<u8> {
    // ORT 2.0 每进程只允许一个 Environment：检测 worker 在子进程中只初始化
    // SCRFD，不加载 NIMA。这里必须先于正常修图逻辑分派。
    if std::env::var(DETECT_WORKER_ENV).is_ok_and(|value| value == "1") {
        let _ = std::io::stdout().flush();
        return detection_worker();
    }
    if args.develop_recipe.is_some() && !args.raw {
        bail!("--develop-recipe 只能在 --raw 下使用");
    }
    let develop_recipe = load_develop_recipe(args.develop_recipe.as_deref())?;
    let mut reserved = match std::env::var_os("PHOTO_FLOW_MANIFEST") {
        Some(path) => flow_reservations(Path::new(&path))?,
        None => HashSet::new(),
    };
    inputs::check_output(&args.paths, &args.output)?;
    Pending::check_on_start(&args.output, PENDING)?;
    let groups = inputs::collect_groups(&args.paths)?;
    if args.verbose {
        eprintln!("photo-retouch: {} 组输入，准备处理", groups.len());
    }
    let mut report = match args.report_jsonl.as_deref() {
        Some(path) if !args.dry_run => {
            reserved.insert(crate::reservation_key(path));
            Some(ReportWriter::create(path)?)
        }
        _ => None,
    };
    let before_dir = report
        .as_ref()
        .and_then(|_| std::env::var_os(preview::BEFORE_DIR_ENV))
        .map(PathBuf::from);
    if stop::requested() {
        return Ok(stop::cancelled(&args.output));
    }
    let mut model = if args.alpha.is_none() {
        let model_bytes = match args.model.as_ref() {
            Some(path) => {
                Some(fs::read(path).with_context(|| format!("读取模型失败：{}", path.display()))?)
            }
            None => None,
        };
        Some(AestheticModel::new(model_bytes.as_deref())?)
    } else {
        None
    };
    let detection = if detection_required(&args) {
        if args.verbose {
            eprintln!(
                "photo-retouch: 正在检测人脸（{} 组），完成后开始逐组修图……",
                groups.len()
            );
        }
        let detection = match detect_groups(&groups, args.raw, args.develop_recipe.as_deref()) {
            Err(e) if e.is::<stop::Cancelled>() => return Ok(stop::cancelled(&args.output)),
            result => result?,
        };
        if args.verbose {
            eprintln!("photo-retouch: 人脸检测完成");
        }
        Some(detection)
    } else {
        None
    };

    if !args.dry_run {
        fs::create_dir_all(&args.output)
            .with_context(|| format!("创建输出目录失败：{}", args.output.display()))?;
    }

    let mut had_error = false;
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    for (index, group) in groups.iter().enumerate() {
        if stop::requested() {
            return Ok(stop::cancelled(&args.output));
        }
        let faces: &[Face] = match detection.as_ref() {
            Some(results) => match &results[index] {
                Ok(faces) => faces,
                Err(message) => {
                    let message = message.clone();
                    eprintln!(
                        "photo-retouch: 跳过 {}：{message}",
                        group.files[0].display()
                    );
                    if let Some(report) = report.as_mut() {
                        report.write(&ReportRecord::failure(
                            group.files[0].clone(),
                            &args,
                            message,
                        ))?;
                    }
                    had_error = true;
                    failed += 1;
                    continue;
                }
            },
            None => &[],
        };
        match process_group(
            group,
            &args,
            model.as_mut(),
            &develop_recipe,
            faces,
            &mut reserved,
            before_dir.as_deref(),
        ) {
            Ok(result) => {
                if args.verbose {
                    print_verbose(&result);
                }
                if result.auto {
                    let effects = if portrait_needed(&args) {
                        format!(
                            "\teyes={:.2}\tbackground={:.2}",
                            result.eyes, result.background
                        )
                    } else {
                        String::new()
                    };
                    println!(
                        "{} -> {}\tNIMA {:.2} -> {:.2}\talpha={:.2}\tbeauty={:.2} faces={}{effects}",
                        result.source.display(),
                        result.target.display(),
                        result.before_score,
                        result.selected_score,
                        result.alpha,
                        result.beauty,
                        result.faces
                    );
                } else {
                    let effects = if portrait_needed(&args) {
                        format!(
                            "\teyes={:.2}\tbackground={:.2}",
                            result.eyes, result.background
                        )
                    } else {
                        String::new()
                    };
                    println!(
                        "{} -> {}\talpha={:.2}\tbeauty={:.2} faces={}{effects}",
                        result.source.display(),
                        result.target.display(),
                        result.alpha,
                        result.beauty,
                        result.faces
                    );
                }
                if let Some(report) = report.as_mut() {
                    let recipe = if args.save_recipe {
                        Some(
                            serde_json::to_value(RetouchRecipe {
                                version: RECIPE_VERSION,
                                source: result.source.clone(),
                                develop: args.raw.then_some(develop_recipe),
                                alpha: result.alpha,
                                beauty: result.beauty,
                                face_wb: args.face_wb,
                                eyes: result.eyes,
                                background: result.background,
                                auto: result.auto,
                            })
                            .context("序列化 JSONL 配方失败")?,
                        )
                    } else {
                        None
                    };
                    report.write(&ReportRecord::success(&result, recipe))?;
                }
                succeeded += 1;
            }
            Err(err) if err.is::<stop::Cancelled>() => return Ok(stop::cancelled(&args.output)),
            Err(err) => {
                let message = format!("{err:#}");
                eprintln!(
                    "photo-retouch: 跳过 {}：{message}",
                    group.files[0].display()
                );
                if let Some(report) = report.as_mut() {
                    report.write(&ReportRecord::failure(
                        group.files[0].clone(),
                        &args,
                        message,
                    ))?;
                }
                had_error = true;
                failed += 1;
            }
        }
    }

    if let Some(report) = report {
        report.publish()?;
    }
    if args.dry_run {
        eprintln!(
            "photo-retouch: dry-run：成功计算 {}/{} 组，未创建目录或写入文件",
            succeeded,
            groups.len()
        );
    } else {
        eprintln!(
            "photo-retouch: 完成 {}/{} 组，输出到 {}；失败={} 组",
            succeeded,
            groups.len(),
            args.output.display(),
            failed
        );
    }
    Ok(if had_error { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write_jpeg;
    use image::Rgb;
    use tempfile::TempDir;

    fn test_image() -> RgbImage {
        RgbImage::from_fn(16, 12, |x, y| {
            Rgb([
                (20 + x * 8) as u8,
                (30 + y * 10) as u8,
                (90 + x * 4 + y * 3) as u8,
            ])
        })
    }

    fn write_source(dir: &Path, name: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        write_jpeg(&path, &test_image()).unwrap();
        path
    }

    fn parse_args(args: &[&str]) -> std::result::Result<Args, clap::Error> {
        Args::try_parse_from(args)
    }

    #[test]
    fn cli_new_flags_are_opt_in_and_validated() {
        let no_args = parse_args(&["photo-retouch"]).unwrap();
        assert_eq!(no_args.paths, vec![PathBuf::from("rundata/picked")]);
        assert_eq!(no_args.output, PathBuf::from("rundata/retouched"));

        let defaults = parse_args(&["photo-retouch", "photo.jpg"]).unwrap();
        assert!(defaults.face_wb);
        assert!(!defaults.raw);
        assert!(!defaults.save_recipe);
        assert!(defaults.report_jsonl.is_none());
        assert_eq!(defaults.alpha, None);
        assert_eq!(defaults.develop_recipe, None);
        assert_eq!(defaults.eyes, 0.0);
        assert_eq!(defaults.background, 0.0);
        assert!(detection_required(&defaults));

        let no_wb = parse_args(&["photo-retouch", "photo.jpg", "--no-face-wb"]).unwrap();
        assert!(!no_wb.face_wb);
        assert!(detection_required(&no_wb));

        let disabled = parse_args(&["photo-retouch", "photo.jpg", "--beauty", "0"]).unwrap();
        assert!(!detection_required(&disabled));

        assert!(parse_args(&["photo-retouch", "photo.jpg", "--develop-recipe", "d.json"]).is_err());
        for flag in ["--alpha", "--eyes", "--background"] {
            for value in ["-0.1", "1.1", "NaN", "abc"] {
                assert!(
                    parse_args(&["photo-retouch", "photo.jpg", flag, value]).is_err(),
                    "{flag} {value} 应被拒绝"
                );
            }
        }

        let portrait = parse_args(&[
            "photo-retouch",
            "photo.jpg",
            "--beauty",
            "0",
            "--eyes",
            "0.4",
            "--background",
            "0.3",
        ])
        .unwrap();
        assert!(detection_required(&portrait));
        assert!(portrait_needed(&portrait));
        assert_eq!(portrait.eyes, 0.4);
        assert_eq!(portrait.background, 0.3);

        let enabled = parse_args(&[
            "photo-retouch",
            "photo.jpg",
            "--raw",
            "--develop-recipe",
            "d.json",
            "--alpha",
            "0.75",
            "--save-recipe",
        ])
        .unwrap();
        assert!(enabled.raw);
        assert!(enabled.save_recipe);
        assert_eq!(enabled.alpha, Some(0.75));
        assert_eq!(enabled.develop_recipe, Some(PathBuf::from("d.json")));
    }

    #[test]
    fn disabling_face_wb_keeps_beauty_and_grades_the_original_proxy() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("skin.jpg");
        write_jpeg(&source, &RgbImage::from_pixel(96, 96, Rgb([200, 170, 120]))).unwrap();
        let full = load_plain_image(&source).unwrap().to_rgb8();
        let group = Group {
            files: vec![source],
        };
        let faces = [Face {
            bbox: [0.2, 0.2, 0.8, 0.8],
            score: 0.99,
            kps: [
                [0.35, 0.4],
                [0.65, 0.4],
                [0.5, 0.55],
                [0.4, 0.7],
                [0.6, 0.7],
            ],
        }];
        // 固定 alpha 为 0，成片仅保留白平衡和美颜，不需要 NIMA。
        let mut args = parse_args(&["photo-retouch", "--alpha", "0"]).unwrap();
        args.output = temp.path().to_owned();
        let render = |args: &Args| {
            process_group(
                &group,
                args,
                None,
                &DevelopRecipe::default(),
                &faces,
                &mut HashSet::new(),
                None,
            )
            .unwrap()
        };
        let enabled = render(&args);
        args.face_wb = false;
        let disabled = render(&args);

        assert_eq!(disabled.params, derive_params(&full).unwrap());
        assert_ne!(enabled.params, disabled.params);
        let expected = temp.path().join("beauty-only.jpg");
        write_jpeg(&expected, &beautify(&full, &faces, args.beauty)).unwrap();
        let output = fs::read(disabled.target).unwrap();
        assert_eq!(output, fs::read(expected).unwrap());
        assert_ne!(output, fs::read(enabled.target).unwrap());
    }

    #[test]
    fn raw_mode_changes_only_candidate_order() {
        let files = vec![PathBuf::from("x.JPG"), PathBuf::from("x.ARW")];
        assert_eq!(
            scoring_candidates(&files, false),
            vec![&files[0], &files[1]]
        );
        assert_eq!(scoring_candidates(&files, true), vec![&files[1], &files[0]]);
    }

    #[test]
    fn raw_mode_falls_back_to_jpg_only_after_real_raw_failure() {
        let temp = TempDir::new().unwrap();
        let jpg = write_source(temp.path(), "sample.jpg");
        let raw = temp.path().join("sample.ARW");
        fs::write(&raw, b"not a raw file").unwrap();
        let files = vec![jpg.clone(), raw];

        let (_, default_source, _) =
            load_group_image_mode(&files, false, &DevelopRecipe::default()).unwrap();
        assert_eq!(default_source, jpg);

        let (_, raw_source, pixels) =
            load_group_image_mode(&files, true, &DevelopRecipe::default()).unwrap();
        assert_eq!(raw_source, jpg);
        assert_eq!(pixels, PixelSource::Jpeg);
    }

    #[test]
    fn recursive_retouch_rejects_overlaps_and_skips_flow_runs() {
        let temp = TempDir::new().unwrap();
        let input = temp.path().join("photos");
        let original = write_source(&input.join("day1"), "original.jpg");
        let old_run = input.join("old-run");
        let target = write_source(&old_run.join("retouched"), "finished.jpg");
        write_source(&old_run.join("thumbs"), "0001-after.jpg");
        fs::write(old_run.join("manifest.json"), r#"{"version":1,"items":[]}"#).unwrap();
        let bytes = fs::read(&target).unwrap();
        let retouch = |src: &Path, out: &Path| {
            run(parse_args(&[
                "photo-retouch",
                src.to_str().unwrap(),
                "-o",
                out.to_str().unwrap(),
                "--alpha",
                "0",
                "--beauty",
                "0",
            ])
            .unwrap())
        };
        for out in [&input, temp.path(), &input.join("out")] {
            let error = retouch(&input, out).unwrap_err().to_string();
            assert!(
                error.contains("输入目录") && error.contains("输出目录"),
                "{error}"
            );
        }
        assert!(!input.join("out").exists());
        let out = temp.path().join("retouched");
        for count in 1..=3 {
            assert_eq!(retouch(&input, &out).unwrap(), 0);
            assert_eq!(fs::read_dir(&out).unwrap().count(), count);
        }
        assert_eq!(retouch(&target, &out).unwrap(), 0);
        assert!(out.join("finished_retouched.jpg").is_file());
        assert_eq!(fs::read(target).unwrap(), bytes);
        assert!(original.is_file());
    }

    #[test]
    fn late_jpeg_collision_cannot_attach_a_recipe_to_the_winner() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path();
        let target = dir.join("sample_retouched.jpg");
        let recipe_path = target.with_extension("json");
        let jpeg = stage_jpeg(&target, &test_image()).unwrap();
        fs::write(&target, b"concurrent").unwrap();
        let recipe = RetouchRecipe {
            version: RECIPE_VERSION,
            source: dir.join("sample.jpg"),
            develop: None,
            alpha: 0.0,
            beauty: 0.0,
            face_wb: true,
            eyes: 0.0,
            background: 0.0,
            auto: false,
        };
        assert!(publish_pair(&jpeg, &target, &recipe, &recipe_path).is_err());
        drop(jpeg);
        assert_eq!(fs::read(&target).unwrap(), b"concurrent");
        assert_eq!(dir.read_dir().unwrap().count(), 1);
    }

    #[test]
    fn interruption_after_recipe_publication_keeps_the_marker_and_blocks_reuse() {
        let temp = TempDir::new().unwrap();
        let out = temp.path().join("out");
        fs::create_dir(&out).unwrap();
        let target = out.join("sample_retouched.jpg");
        let json = target.with_extension("json");
        let source = write_source(temp.path(), "sample.jpg");
        let jpeg = stage_jpeg(&target, &test_image()).unwrap();
        // Simulate an I/O failure on the second link, after both encoders succeeded.
        let part = out.read_dir().unwrap().next().unwrap().unwrap().path();
        fs::remove_file(part).unwrap();
        let recipe = RetouchRecipe {
            version: RECIPE_VERSION,
            source: source.clone(),
            develop: None,
            alpha: 0.0,
            beauty: 0.0,
            face_wb: true,
            eyes: 0.0,
            background: 0.0,
            auto: false,
        };
        assert!(publish_pair(&jpeg, &target, &recipe, &json).is_err());
        assert!(!target.exists());
        assert_eq!(
            RetouchRecipe::from_json_str(&fs::read_to_string(&json).unwrap()).unwrap(),
            recipe
        );
        let marker = fs::read_to_string(out.join(PENDING)).unwrap();
        for path in [&source, &target, &json] {
            assert!(marker.contains(path.to_str().unwrap()));
        }
        assert_eq!(out.read_dir().unwrap().count(), 2);
        assert!(Pending::check(&out.join(PENDING)).is_err());
    }

    #[test]
    fn report_collision_at_publication_never_removes_the_winner() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("report.jsonl");
        let mut report = ReportWriter::create(&path).unwrap();
        let args = parse_args(&["photo-retouch"]).unwrap();
        report
            .write(&ReportRecord::failure(
                "broken.jpg".into(),
                &args,
                "error".into(),
            ))
            .unwrap();
        assert!(!path.exists());
        fs::write(&path, b"winner").unwrap();
        assert!(report.publish().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"winner");
        assert_eq!(temp.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn manual_alpha_skips_missing_nima_model_and_writes_recipe() {
        let temp = TempDir::new().unwrap();
        let source = write_source(temp.path(), "sample.jpg");
        let output = temp.path().join("out");
        let missing_model = temp.path().join("missing-nima.onnx");
        let args = parse_args(&[
            "photo-retouch",
            source.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--model",
            missing_model.to_str().unwrap(),
            "--alpha",
            "0.75",
            "--beauty",
            "0",
            "--save-recipe",
        ])
        .unwrap();

        assert_eq!(run(args).unwrap(), 0);
        let jpeg = output.join("sample_retouched.jpg");
        let sidecar = output.join("sample_retouched.json");
        assert!(jpeg.is_file());
        let recipe = RetouchRecipe::from_json_str(&fs::read_to_string(&sidecar).unwrap()).unwrap();
        assert_eq!(recipe.version, RECIPE_VERSION);
        assert_eq!(recipe.source, source);
        assert_eq!(recipe.develop, None);
        assert_eq!(recipe.alpha, 0.75);
        assert_eq!(recipe.beauty, 0.0);
        assert_eq!(recipe.eyes, 0.0);
        assert_eq!(recipe.background, 0.0);
        assert!(!recipe.auto);
    }

    #[test]
    fn raw_recipe_sidecar_contains_full_develop_recipe() {
        let temp = TempDir::new().unwrap();
        let source = write_source(temp.path(), "sample.jpg");
        let output = temp.path().join("out");
        let develop = DevelopRecipe {
            exposure_ev: 0.3,
            sharpen: 0.2,
            ..DevelopRecipe::default()
        };
        let develop_path = temp.path().join("develop.json");
        fs::write(
            &develop_path,
            serde_json::to_string_pretty(&develop).unwrap(),
        )
        .unwrap();
        let args = parse_args(&[
            "photo-retouch",
            source.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--raw",
            "--develop-recipe",
            develop_path.to_str().unwrap(),
            "--alpha",
            "0.5",
            "--beauty",
            "0",
            "--eyes",
            "0.4",
            "--background",
            "0.3",
            "--save-recipe",
        ])
        .unwrap();

        assert_eq!(run(args).unwrap(), 0);
        let recipe = RetouchRecipe::from_json_str(
            &fs::read_to_string(output.join("sample_retouched.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(recipe.version, 2);
        assert_eq!(recipe.develop, Some(develop));
        assert_eq!(recipe.eyes, 0.4);
        assert_eq!(recipe.background, 0.3);
        assert!(!recipe.auto);
    }

    #[test]
    fn flow_reserves_missing_targets_and_recipes_independently() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("manifest.json");
        fs::write(
            &path,
            r#"{"version":1,"items":[
            {"target":"./retouched/sample_retouched.jpg","recipe":null},
            {"target":null,"recipe":"retouched/sample_retouched_1.json","status":"failed"}
        ]}"#,
        )
        .unwrap();
        let output = temp.path().join("retouched");
        let reserved = flow_reservations(&path).unwrap();
        let (jpg, json) = unique_target_with_recipe(&output, Path::new("sample.jpg"), &reserved);
        assert_eq!(jpg, output.join("sample_retouched_2.jpg"));
        assert_eq!(json, output.join("sample_retouched_2.json"));
        assert!(!output.exists());
    }

    #[test]
    fn save_recipe_uses_safe_pair_and_dry_run_writes_nothing() {
        let temp = TempDir::new().unwrap();
        let source = write_source(temp.path(), "sample.jpg");
        let output = temp.path().join("out");
        fs::create_dir_all(&output).unwrap();
        let existing = output.join("sample_retouched.json");
        fs::write(&existing, b"keep me").unwrap();

        let args = parse_args(&[
            "photo-retouch",
            source.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--alpha",
            "0.5",
            "--beauty",
            "0",
            "--save-recipe",
        ])
        .unwrap();
        assert_eq!(run(args).unwrap(), 0);
        assert_eq!(fs::read(&existing).unwrap(), b"keep me");
        assert!(output.join("sample_retouched_1.jpg").is_file());
        assert!(output.join("sample_retouched_1.json").is_file());
        assert!(!output.join("sample_retouched.jpg").exists());

        let dry_output = temp.path().join("dry-out");
        let dry_args = parse_args(&[
            "photo-retouch",
            source.to_str().unwrap(),
            "-o",
            dry_output.to_str().unwrap(),
            "--alpha",
            "0.5",
            "--beauty",
            "0",
            "--save-recipe",
            "--dry-run",
        ])
        .unwrap();
        assert_eq!(run(dry_args).unwrap(), 0);
        assert!(!dry_output.exists());
    }

    #[test]
    fn portrait_recipe_replay_is_byte_identical() {
        let temp = TempDir::new().unwrap();
        let source = write_source(temp.path(), "sample.jpg");
        let render = |name: &str| {
            let output = temp.path().join(name);
            let args = parse_args(&[
                "photo-retouch",
                source.to_str().unwrap(),
                "-o",
                output.to_str().unwrap(),
                "--alpha",
                "0.75",
                "--beauty",
                "0",
                "--eyes",
                "0.6",
                "--background",
                "0.4",
                "--save-recipe",
            ])
            .unwrap();
            assert_eq!(run(args).unwrap(), 0);
            let recipe = RetouchRecipe::from_json_str(
                &fs::read_to_string(output.join("sample_retouched.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(recipe.version, 2);
            assert_eq!(recipe.eyes, 0.6);
            assert_eq!(recipe.background, 0.4);
            fs::read(output.join("sample_retouched.jpg")).unwrap()
        };

        let first = render("first-portrait");
        let second = render("second-portrait");
        assert_eq!(first, second);
    }

    #[test]
    fn report_jsonl_writes_success_and_failure_records() {
        let temp = TempDir::new().unwrap();
        let source = write_source(temp.path(), "sample.jpg");
        let broken = temp.path().join("broken.jpg");
        fs::write(&broken, b"not a jpeg").unwrap();
        let output = temp.path().join("out");
        let report = temp.path().join("report.jsonl");
        let args = parse_args(&[
            "photo-retouch",
            source.to_str().unwrap(),
            broken.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--no-face-wb",
            "--alpha",
            "0.5",
            "--beauty",
            "0",
            "--save-recipe",
            "--report-jsonl",
            report.to_str().unwrap(),
        ])
        .unwrap();

        assert_eq!(run(args).unwrap(), 1);
        let text = fs::read_to_string(&report).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);

        let ok: serde_json::Value = lines
            .iter()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|record| record["status"] == "ok")
            .expect("缺少成功记录");
        let object = ok.as_object().unwrap();
        assert_eq!(object.len(), 14);
        assert_eq!(ok["pixel_source"], "jpeg");
        for key in [
            "source",
            "target",
            "status",
            "nima_before",
            "nima_after",
            "alpha",
            "beauty",
            "eyes",
            "background",
            "faces",
            "auto",
            "recipe",
            "error",
        ] {
            assert!(object.contains_key(key), "缺少字段 {key}");
        }
        assert_eq!(ok["status"], "ok");
        assert_eq!(ok["source"], source.to_string_lossy().as_ref());
        assert_eq!(
            ok["target"],
            output
                .join("sample_retouched.jpg")
                .to_string_lossy()
                .as_ref()
        );
        assert!(ok["nima_before"].is_null());
        assert!(ok["nima_after"].is_null());
        assert_eq!(ok["alpha"], 0.5);
        assert_eq!(ok["faces"], 0);
        assert_eq!(ok["auto"], false);
        assert_eq!(ok["recipe"]["alpha"], 0.5);
        assert_eq!(ok["recipe"]["face_wb"], false);
        let sidecar = fs::read_to_string(output.join("sample_retouched.json")).unwrap();
        assert!(!RetouchRecipe::from_json_str(&sidecar).unwrap().face_wb);
        assert_eq!(ok["recipe"]["develop"], serde_json::Value::Null);
        assert!(ok["error"].is_null());

        let failed: serde_json::Value = lines
            .iter()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|record| record["status"] == "error")
            .expect("缺少失败记录");
        assert_eq!(failed["status"], "error");
        assert!(failed["pixel_source"].is_null());
        assert_eq!(failed["source"], broken.to_string_lossy().as_ref());
        assert!(failed["target"].is_null());
        assert!(failed["nima_before"].is_null());
        assert!(failed["faces"].is_null());
        assert!(failed["recipe"].is_null());
        assert!(
            failed["error"]
                .as_str()
                .is_some_and(|error| !error.is_empty())
        );
    }

    #[test]
    fn report_jsonl_existing_file_is_global_error_and_dry_run_skips_it() {
        let temp = TempDir::new().unwrap();
        let source = write_source(temp.path(), "sample.jpg");
        let output = temp.path().join("out");
        let report = temp.path().join("report.jsonl");
        fs::write(&report, b"keep me").unwrap();

        let args = parse_args(&[
            "photo-retouch",
            source.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--alpha",
            "0.5",
            "--beauty",
            "0",
            "--report-jsonl",
            report.to_str().unwrap(),
        ])
        .unwrap();
        assert!(run(args).is_err());
        assert_eq!(fs::read(&report).unwrap(), b"keep me");

        let dry_report = temp.path().join("dry.jsonl");
        let dry_output = temp.path().join("dry-out");
        let dry_args = parse_args(&[
            "photo-retouch",
            source.to_str().unwrap(),
            "-o",
            dry_output.to_str().unwrap(),
            "--alpha",
            "0.5",
            "--beauty",
            "0",
            "--dry-run",
            "--report-jsonl",
            dry_report.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(run(dry_args).unwrap(), 0);
        assert!(!dry_report.exists());
        assert!(!dry_output.exists());
    }
}
