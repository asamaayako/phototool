//! photo-rate：用 NIMA 给照片评分，映射到 1–10 后按分数移动到 rundata/rated/<分数>/。
//!
//! 同一个 stem 的 RAW 与 JPG 会成组处理：优先用 JPG 评分，没有 JPG 时读 RAW 的内嵌预览；
//! 移动时整组放进同一个分桶，文件名前面加两位分数方便排序。

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use arw_focus::{apply_orientation, parse_raw};
use clap::Parser;
use image::{DynamicImage, ImageDecoder};
use photo_develop::publication::{Pending, ReadyFile, StagedFile, same_file};
use photo_develop::{DevelopRecipe, develop_file, stop};
use walkdir::WalkDir;

use crate::model::AestheticModel;

// 直接共用同一份选名代码，避免评分库引入复制工具的依赖。
#[path = "../../cp-dedup/src/photo_groups.rs"]
mod photo_groups;
use photo_groups::{PhotoDir, publish_group, source_groups, supported};

#[derive(Parser, Debug)]
#[command(
    name = "photo-rate",
    version,
    about = "用 NIMA 模型评分并映射到 1–10，再按分数移动到 rundata/rated/1..10",
    long_about = "用 NIMA MobileNet 模型取原始期望分，再按固定区间 3.50–5.08 线性映射到 1–10（超出时夹到 1 或 10），按四舍五入后的映射分移动到目标目录的 1..10 子目录。\n\n输入为 RAW（.arw/.cr2/.cr3）或 JPEG（.jpg/.jpeg）文件/目录；默认输入当前目录的 rundata/picked/，默认输出到 rundata/rated/。同目录且 stem 忽略大小写相同的 RAW 和 JPG 会自动成组。显式输入不接受符号链接，请选择实体文件。默认优先用 JPG 评分，没有 JPG 就读取 RAW 的内嵌 JPEG 预览；加 --raw 后改为优先用 photo-develop 解码真实传感器数据并显影，JPG 仍随组移动。整组文件会移动到同一个分桶，并在文件名前加两位分数前缀（例如 08_DSC00298.ARW）方便自然排序。\n\n--develop-recipe 只在 --raw 下生效，复用 photo-develop 的严格 JSON 配方；未知字段、越界值或非有限数会退出码 2。不加 --raw 时传 --develop-recipe 是参数错误。\n\nstdout 第一列是映射后的归档分；加 -v 可同时看到 NIMA 原始分。默认是移动文件，不是复制。目标中任一 RAW/JPEG 占用同一 stem 时，整组统一加 _1、_2 后缀，不覆盖已有文件。",
    after_help = "示例：\n  photo-rate                          # 处理 ./rundata/picked，移动到 ./rundata/rated\n  photo-rate rundata/picked -n                # 只评分，不移动\n  photo-rate photos --output rundata/rated --no-prefix\n  photo-rate a.ARW b.JPG --model /path/to/nima.onnx -v\n  photo-rate rundata/picked --raw --develop-recipe develop.json -n -v\n\n退出码：0 全部成功；1 有图片读取/评分/移动失败（其余仍处理）；2 参数错误或全局初始化失败；130 已取消，已归档的文件保留。"
)]
pub struct Args {
    /// 输入 RAW / JPEG 文件或目录（可多个；默认 rundata/picked）
    #[arg(value_name = "PATH", default_value = "rundata/picked")]
    pub paths: Vec<PathBuf>,

    /// 输出目录（会在下面创建 1..10 子目录）
    #[arg(short, long, default_value = "rundata/rated", value_name = "DIR")]
    pub output: PathBuf,

    /// 自定义 NIMA ONNX 模型路径（默认使用内嵌模型）
    #[arg(long, value_name = "FILE")]
    pub model: Option<PathBuf>,

    /// 只评分和打印计划，不创建目录、不移动文件
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// 不在文件名前加两位分数前缀
    #[arg(long)]
    pub no_prefix: bool,

    /// 打印每组的评分来源、NIMA 原始分与映射分细节
    #[arg(short, long)]
    pub verbose: bool,

    /// 对含 RAW 的组改用 photo-develop 真实传感器显影图评分（优先于同组 JPG）
    #[arg(long)]
    pub raw: bool,

    /// photo-develop 的严格 JSON 配方；仅 --raw 下生效
    #[arg(long, value_name = "FILE", requires = "raw")]
    pub develop_recipe: Option<PathBuf>,
}

fn raw_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["arw", "cr2", "cr3"]
            .iter()
            .any(|ext| e.eq_ignore_ascii_case(ext))
    })
}

fn jpg_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
}

#[derive(Debug)]
struct Group {
    files: Vec<PathBuf>,
}

fn collect_groups(paths: &[PathBuf], output: &Path, verbose: bool) -> Result<Vec<Group>> {
    // 只排除本次输出下的 1..10，保留其他目录中同名的相册。
    let mut buckets = Vec::new();
    if output.try_exists()? {
        let root = output.canonicalize()?;
        buckets.extend((1..=10).map(|n| root.join(n.to_string())));
    }
    let mut files = Vec::new();
    for input in paths {
        let meta = input
            .symlink_metadata()
            .with_context(|| format!("无法读取输入路径：{}", input.display()))?;
        if meta.is_symlink() {
            bail!("输入是符号链接，请选择实体文件或目录：{}", input.display());
        }
        if meta.is_file() {
            if supported(input) {
                files.push(input.clone());
            } else {
                bail!("不支持的文件类型：{}", input.display());
            }
        } else if meta.is_dir() {
            let root = input.canonicalize()?;
            let mut entries = WalkDir::new(input).sort_by_file_name().into_iter();
            while let Some(entry) = entries.next() {
                let entry = entry.with_context(|| format!("遍历失败：{}", input.display()))?;
                if entry.file_type().is_dir() && !buckets.is_empty() {
                    let dir = root.join(entry.path().strip_prefix(input)?);
                    if buckets.iter().any(|bucket| dir.starts_with(bucket)) {
                        entries.skip_current_dir();
                        continue;
                    }
                }
                if entry.file_type().is_file() && supported(entry.path()) {
                    files.push(entry.into_path());
                }
            }
        } else {
            bail!("不是普通文件或目录：{}", input.display());
        }
    }

    let mut groups: Vec<Group> = source_groups(files)
        .into_iter()
        .map(|mut files| {
            files.sort();
            Group { files }
        })
        .collect();
    groups.sort_by(|a, b| a.files[0].cmp(&b.files[0]));

    if groups.is_empty() {
        bail!("没有找到可评分的图片（支持 .arw/.cr2/.cr3/.jpg/.jpeg）");
    }
    if verbose {
        eprintln!("photo-rate: 找到 {} 组图片", groups.len());
    }
    Ok(groups)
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
    let mut img = DynamicImage::from_decoder(decoder)
        .with_context(|| format!("解码图片失败：{}", path.display()))?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn load_raw_preview(path: &Path) -> Result<DynamicImage> {
    let mut file =
        File::open(path).with_context(|| format!("打开 RAW 失败：{}", path.display()))?;
    let meta =
        parse_raw(&mut file).with_context(|| format!("解析 RAW 失败：{}", path.display()))?;
    let preview = meta.preview.context("RAW 没有内嵌 JPEG 预览，无法评分")?;
    let mut jpeg = vec![0u8; preview.len];
    file.seek(SeekFrom::Start(preview.offset as u64))
        .with_context(|| format!("定位 RAW 预览失败：{}", path.display()))?;
    file.read_exact(&mut jpeg)
        .with_context(|| format!("读取 RAW 预览失败：{}", path.display()))?;
    let img = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
        .with_context(|| format!("解码 RAW 预览失败：{}", path.display()))?;
    Ok(apply_orientation(img, meta.orientation))
}

fn load_image(path: &Path) -> Result<DynamicImage> {
    if raw_extension(path) {
        load_raw_preview(path)
    } else {
        load_plain_image(path)
    }
}

fn load_developed_raw(path: &Path, recipe: &DevelopRecipe) -> Result<DynamicImage> {
    let image = develop_file(path, recipe)
        .with_context(|| format!("真实显影 RAW 失败：{}", path.display()))?;
    image
        .to_dynamic_image()
        .with_context(|| format!("转换显影图像失败：{}", path.display()))
}

/// 评分候选顺序：默认 JPG 优先；`--raw` 时 RAW 优先，仍允许回退到组内 JPG。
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

/// 按模式选择评分来源；返回实际用于评分的图片。
fn load_group_image(
    files: &[PathBuf],
    raw: bool,
    recipe: &DevelopRecipe,
) -> Result<(DynamicImage, PathBuf)> {
    let mut errors = Vec::new();
    for path in scoring_candidates(files, raw) {
        let result = if raw && raw_extension(path) {
            load_developed_raw(path, recipe)
        } else {
            load_image(path)
        };
        match result {
            Ok(img) => return Ok((img, path.clone())),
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

/// 当前 NIMA 样本的原始分主要集中在 3.50–5.08。
/// 固定把这段区间线性拉宽到 1–10，避免普遍挤在 4/5 两档。
const SPREAD_LOW: f32 = 3.50;
const SPREAD_HIGH: f32 = 5.08;

/// 把 NIMA 原始期望分映射到 1–10；超出锚点范围的值夹到两端。
pub fn spread_score(score: f32) -> f32 {
    let t = (score - SPREAD_LOW) / (SPREAD_HIGH - SPREAD_LOW);
    (1.0 + t * 9.0).clamp(1.0, 10.0)
}

fn bucket_for(score: f32) -> u8 {
    spread_score(score).round().clamp(1.0, 10.0) as u8
}

fn prefixed_name(file_name: &OsStr, bucket: u8, prefix: bool) -> OsString {
    if !prefix {
        return file_name.to_os_string();
    }
    let mut name = OsString::from(format!("{bucket:02}_"));
    name.push(file_name);
    name
}

fn create_bucket(dir: &Path) -> Result<()> {
    if let Err(e) = fs::create_dir(dir)
        && (e.kind() != io::ErrorKind::AlreadyExists
            || !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
    {
        return Err(e)
            .with_context(|| format!("创建归档分桶失败，请确认是普通目录：{}", dir.display()));
    }
    Ok(())
}

const PENDING: &str = ".photo-rate.pending";

/// 即使所有源文件已删，或残留成员会被重新评到另一个分桶，启动时也能发现中断。
fn check_pending(output: &Path) -> Result<()> {
    for bucket in 1..=10 {
        Pending::check_on_start(&output.join(bucket.to_string()), PENDING)?;
    }
    Ok(())
}

fn stage_copy(input: &File, dst: &Path) -> Result<ReadyFile> {
    let meta = input.metadata()?;
    let mut staged = StagedFile::create(dst)?;
    let output = staged.file();
    // 限制一次复制量，慢盘上也能在组提交前响应取消。
    let mut copied = 0;
    loop {
        stop::checkpoint()?;
        let n = io::copy(&mut input.take(1024 * 1024), output)?;
        if n == 0 {
            break;
        }
        copied += n;
        if copied > meta.len() {
            break;
        }
    }
    if copied != meta.len() {
        bail!("复制期间源文件大小发生变化");
    }
    if let Ok(modified) = meta.modified() {
        let _ = output.set_modified(modified);
    }
    output.set_permissions(meta.permissions())?;
    Ok(staged.finish()?)
}

struct Member {
    source: fs::Metadata,
    staged: ReadyFile,
}

impl Member {
    fn prepare(src: &Path, dst: &Path) -> Result<Self> {
        let source = src.symlink_metadata()?;
        if !source.is_file() {
            bail!("归档前无法确认实体文件 {}", src.display());
        }
        let input = File::open(src)?;
        if !same_file(&input.metadata()?, &source) {
            bail!("归档源文件已被替换：{}", src.display());
        }
        // 同卷只增加临时链接。跨卷先复制到分桶内，绝不向正式路径直接复制。
        let staged = match StagedFile::create_with(dst, |tmp| {
            let file = input.try_clone()?;
            fs::hard_link(src, tmp)?;
            Ok(file)
        }) {
            Ok(link) => link.finish()?,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::CrossesDevices
                        | io::ErrorKind::Unsupported
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::TooManyLinks
                ) =>
            {
                stage_copy(&input, dst)?
            }
            Err(e) => return Err(e.into()),
        };
        Ok(Self { source, staged })
    }

    fn verify_source(&self, src: &Path) -> Result<()> {
        let current = src.symlink_metadata()?;
        if !same_file(&self.source, &current)
            || self.source.len() != current.len()
            || self.source.modified().ok() != current.modified().ok()
        {
            bail!("归档期间源文件发生变化：{}", src.display());
        }
        Ok(())
    }
}

/// 返回 false 表示尚未发布任何成员，可以整组重新选名。
fn commit_group(files: &[PathBuf], targets: &[PathBuf], members: &[Member]) -> Result<bool> {
    let marker = targets[0].with_file_name(PENDING);
    let mut details = String::from("photo-rate (bytes, source -> target)\n");
    for ((src, dst), member) in files.iter().zip(targets).zip(members) {
        member.verify_source(src)?;
        details.push_str(&format!(
            "{} {:?} -> {:?}\n",
            member.source.len(),
            std::path::absolute(src)?,
            std::path::absolute(dst)?
        ));
    }
    stop::checkpoint()?;
    let pending = Pending::begin(&marker, &details)?;
    // 普通取消推迟到组边界。强杀或 I/O 错误时，标记覆盖发布和删除源文件两个阶段。
    let mut published = 0;
    let result = publish_group(files, targets, |i, dst| {
        members[i].staged.publish(dst)?;
        published += 1;
        Ok(())
    });
    if published == 0 {
        pending.clear()?;
        return result;
    }
    result.with_context(|| format!("归档未完成，源文件保留，请核对 {}", marker.display()))?;
    for ((src, dst), member) in files.iter().zip(targets).zip(members) {
        let paused = || format!("归档暂停，请核对 {}", marker.display());
        member.staged.verify(dst).with_context(paused)?;
        member.verify_source(src).with_context(paused)?;
        fs::remove_file(src).with_context(|| {
            format!(
                "已发布至 {}，删除源文件 {} 失败，归档暂停，请核对 {}",
                dst.display(),
                src.display(),
                marker.display()
            )
        })?;
    }
    pending.clear()?;
    Ok(true)
}

fn archive_group(
    dir: &mut PhotoDir,
    files: &[PathBuf],
    bucket: u8,
    prefix: bool,
    dry_run: bool,
) -> Result<Vec<PathBuf>> {
    let names: Vec<_> = files
        .iter()
        .map(|src| PathBuf::from(prefixed_name(src.file_name().unwrap(), bucket, prefix)))
        .collect();
    let (mut targets, _) = dir.plan(&names, |_| Ok(false))?;
    if dry_run {
        return Ok(targets);
    }
    Pending::check(&targets[0].with_file_name(PENDING))?;
    let mut members = Vec::new();
    for (src, dst) in files.iter().zip(&targets) {
        stop::checkpoint()?;
        members.push(
            Member::prepare(src, dst)
                .with_context(|| format!("暂存失败 {} -> {}", src.display(), dst.display()))?,
        );
    }
    while !commit_group(files, &targets, &members)? {
        (targets, _) = dir.plan(&names, |_| Ok(false))?;
    }
    Ok(targets)
}

fn print_row(score: f32, bucket: u8, src: &Path, dst: &Path) {
    println!(
        "{score:.2}\t{bucket}\t{}\t->\t{}",
        src.display(),
        dst.display()
    );
}

pub fn run(args: Args) -> Result<u8> {
    if args.develop_recipe.is_some() && !args.raw {
        bail!("--develop-recipe 只能在 --raw 下使用");
    }
    let develop_recipe = load_develop_recipe(args.develop_recipe.as_deref())?;
    check_pending(&args.output)?;
    let groups = collect_groups(&args.paths, &args.output, args.verbose)?;
    let model_bytes = match args.model.as_ref() {
        Some(path) => {
            Some(fs::read(path).with_context(|| format!("读取模型失败：{}", path.display()))?)
        }
        None => None,
    };
    let mut model = AestheticModel::new(model_bytes.as_deref())?;

    struct RatedGroup {
        files: Vec<PathBuf>,
        /// 映射后的归档分（1–10），不是 NIMA 原始分。
        score: f32,
        bucket: u8,
        score_source: PathBuf,
    }

    let mut rated: Vec<RatedGroup> = Vec::new();
    let mut had_error = false;
    for group in &groups {
        if stop::requested() {
            return Ok(stop::cancelled(&args.output));
        }
        let (img, score_source) = match load_group_image(&group.files, args.raw, &develop_recipe) {
            Ok(value) => value,
            Err(err) => {
                eprintln!("photo-rate: 跳过 {}：{err:#}", group.files[0].display());
                had_error = true;
                continue;
            }
        };
        match model.score(&img) {
            Ok(result) => {
                let score = spread_score(result.score);
                let bucket = bucket_for(result.score);
                if args.verbose {
                    eprintln!(
                        "photo-rate: NIMA {:.2} -> 映射 {:.2} -> {} 分（评分用 {}；NIMA 原始和 {:.4}，{}）",
                        result.score,
                        score,
                        bucket,
                        score_source.display(),
                        result.raw_sum,
                        if result.raw_is_probabilities {
                            "直接作为概率"
                        } else {
                            "做了 softmax"
                        }
                    );
                }
                rated.push(RatedGroup {
                    files: group.files.clone(),
                    score,
                    bucket,
                    score_source,
                });
            }
            Err(err) => {
                eprintln!("photo-rate: 评分失败 {}：{err:#}", group.files[0].display());
                had_error = true;
            }
        }
    }

    if rated.is_empty() {
        eprintln!("photo-rate: 没有图片评分成功");
        return Ok(1);
    }

    if stop::requested() {
        return Ok(stop::cancelled(&args.output));
    }
    if !args.dry_run {
        fs::create_dir_all(&args.output)
            .with_context(|| format!("创建输出目录失败：{}", args.output.display()))?;
        for bucket in 1u8..=10 {
            create_bucket(&args.output.join(bucket.to_string()))?;
        }
    }

    // 所有进程按分数升序锁定本次用到的分桶，避免相互等待。试运行只读目录。
    let mut dirs = BTreeMap::new();
    for bucket in 1u8..=10 {
        if rated.iter().any(|g| g.bucket == bucket) {
            let path = args.output.join(bucket.to_string());
            let dir = PhotoDir::open(&path, args.dry_run)
                .with_context(|| format!("检查归档路径失败：{}", path.display()))?;
            Pending::check(&path.join(PENDING))?;
            dirs.insert(bucket, dir);
        }
    }

    let mut moved_files = 0usize;
    let mut completed_groups = 0usize;
    for group in &rated {
        if stop::requested() {
            return Ok(stop::cancelled(&args.output));
        }
        let dir = dirs.get_mut(&group.bucket).unwrap();
        let targets = match archive_group(
            dir,
            &group.files,
            group.bucket,
            !args.no_prefix,
            args.dry_run,
        ) {
            Ok(paths) => paths,
            Err(err) if err.is::<stop::Cancelled>() => return Ok(stop::cancelled(&args.output)),
            Err(err) => {
                eprintln!("photo-rate: {err:#}");
                had_error = true;
                continue;
            }
        };
        for (src, dst) in group.files.iter().zip(&targets) {
            print_row(group.score, group.bucket, src, dst);
            moved_files += 1;
        }
        completed_groups += 1;
    }
    if args.dry_run {
        eprintln!(
            "photo-rate: dry-run：{completed_groups} 组、{moved_files} 个文件，未创建目录或移动（评分来源：{}）",
            rated[0].score_source.display()
        );
    } else {
        eprintln!(
            "photo-rate: 完成 {completed_groups} 组，移动 {moved_files} 个文件到 {}；失败={had_error}",
            args.output.display()
        );
    }
    Ok(if had_error { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::photo_groups::group_key;
    use super::*;
    use std::ffi::{OsStr, OsString};

    #[test]
    fn concurrent_claim_after_planning_retries_without_overwriting() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let source = dir.join("card/photo.jpg");
        fs::create_dir(dir.join("card")).unwrap();
        fs::write(&source, b"original").unwrap();
        let files = [source];
        let mut targets = PhotoDir::open(dir, false).unwrap();
        let planned = archive_group(
            &mut PhotoDir::open(dir, true).unwrap(),
            &files,
            1,
            false,
            true,
        )
        .unwrap();
        fs::write(&planned[0], b"concurrent").unwrap();
        let actual = archive_group(&mut targets, &files, 1, false, false).unwrap();
        assert_eq!(actual, [dir.join("photo_1.jpg")]);
        assert_eq!(fs::read(&actual[0]).unwrap(), b"original");
        assert_eq!(fs::read(&planned[0]).unwrap(), b"concurrent");
    }

    #[test]
    fn archive_rechecks_late_companion_collision_before_publishing_any_member() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("rated");
        fs::create_dir(&dir).unwrap();
        let files = [temp.path().join("x.ARW"), temp.path().join("x.JPG")];
        for file in &files {
            fs::write(file, b"source").unwrap();
        }
        let mut targets = PhotoDir::open(&dir, false).unwrap();
        // 模拟不参加目录锁的写入者，在目录索引建好后抢占第二个路径。
        fs::write(dir.join("x.JPG"), b"winner").unwrap();
        let paths = archive_group(&mut targets, &files, 1, false, false).unwrap();
        assert_eq!(paths, [dir.join("x_1.ARW"), dir.join("x_1.JPG")]);
        assert!(!dir.join("x.ARW").exists());
        assert_eq!(fs::read(dir.join("x.JPG")).unwrap(), b"winner");
    }

    #[test]
    fn partial_archive_reports_both_sets_and_keeps_the_sources() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("rated");
        fs::create_dir(&dir).unwrap();
        let files = [temp.path().join("x.ARW"), temp.path().join("x.JPG")];
        let targets = [dir.join("x.ARW"), dir.join("x.JPG")];
        for file in &files {
            fs::write(file, b"source").unwrap();
        }
        let members: Vec<_> = files
            .iter()
            .zip(&targets)
            .map(|(src, dst)| Member::prepare(src, dst).unwrap())
            .collect();
        let second = dir
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| members[1].staged.verify(path).is_ok())
            .unwrap();
        fs::remove_file(second).unwrap();
        let error = commit_group(&files, &targets, &members).unwrap_err();
        drop(members);
        let marker = fs::read_to_string(dir.join(PENDING)).unwrap();
        assert!(marker.contains("x.ARW") && marker.contains("x.JPG"));
        assert!(Pending::check(&dir.join(PENDING)).is_err());
        let message = format!("{error:#}");
        for detail in ["已发布", "x.ARW", "未发布", "x.JPG"] {
            assert!(message.contains(detail), "{message}");
        }
        for file in &files {
            assert_eq!(fs::read(file).unwrap(), b"source");
        }
        assert_eq!(fs::read(dir.join("x.ARW")).unwrap(), b"source");
        assert!(!dir.join("x.JPG").exists());
        assert!(!dir.join("x_1.JPG").exists());
    }

    #[cfg(unix)]
    #[test]
    fn bucket_cannot_redirect_archiving_through_a_symlink() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("1");
        create_bucket(&dir).unwrap();
        create_bucket(&dir).unwrap();
        symlink(&dir, temp.path().join("2")).unwrap();
        symlink("missing", temp.path().join("3")).unwrap();
        assert!(create_bucket(&temp.path().join("2")).is_err());
        assert!(create_bucket(&temp.path().join("3")).is_err());
        assert!(!temp.path().join("missing").exists());
    }

    #[cfg(unix)]
    #[test]
    fn live_and_dangling_links_occupy_names_for_planning_and_publication() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let name = OsStr::new("photo.jpg");
        let source = dir.join("card/photo.jpg");
        fs::create_dir(dir.join("card")).unwrap();
        fs::write(&source, b"original").unwrap();
        fs::write(dir.join("other"), b"untouched").unwrap();
        symlink("other", dir.join(name)).unwrap();
        symlink("missing", dir.join("photo_1.jpg")).unwrap();
        let files = [source];
        let planned = archive_group(
            &mut PhotoDir::open(dir, true).unwrap(),
            &files,
            1,
            false,
            true,
        )
        .unwrap();
        assert_eq!(planned, [dir.join("photo_2.jpg")]);
        assert_eq!(
            archive_group(
                &mut PhotoDir::open(dir, false).unwrap(),
                &files,
                1,
                false,
                false
            )
            .unwrap(),
            planned
        );
        assert_eq!(fs::read(&planned[0]).unwrap(), b"original");
        assert_eq!(fs::read_link(dir.join(name)).unwrap(), Path::new("other"));
        assert_eq!(
            fs::read_link(dir.join("photo_1.jpg")).unwrap(),
            Path::new("missing")
        );
        assert_eq!(fs::read(dir.join("other")).unwrap(), b"untouched");
        assert!(!dir.join("missing").exists());
    }

    #[test]
    fn staged_copy_retries_and_cleans_only_its_own_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("bucket");
        fs::create_dir(&dir).unwrap();
        let source = temp.path().join("original.jpg");
        let part = dir.join(format!(".photo-{}-0.part", std::process::id()));
        fs::write(&source, b"original").unwrap();
        fs::write(&part, b"existing").unwrap();
        fs::write(dir.join("photo.jpg"), b"winner").unwrap();
        assert_eq!(
            stage_copy(&File::open(&source).unwrap(), &dir.join("photo.jpg"))
                .unwrap()
                .publish(&dir.join("photo.jpg"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        let actual = dir.join("photo_1.jpg");
        stage_copy(&File::open(&source).unwrap(), &actual)
            .unwrap()
            .publish(&actual)
            .unwrap();
        assert_eq!(fs::read(&actual).unwrap(), b"original");
        assert_eq!(
            actual.metadata().unwrap().modified().unwrap(),
            source.metadata().unwrap().modified().unwrap()
        );
        assert_eq!(fs::read(dir.join("photo.jpg")).unwrap(), b"winner");
        assert!(stage_copy(&File::open(&source).unwrap(), &dir.join("absent/photo.jpg")).is_err());
        assert_eq!(fs::read(source).unwrap(), b"original");
        assert_eq!(fs::read(&part).unwrap(), b"existing");
        assert_eq!(dir.read_dir().unwrap().count(), 3);
    }

    #[test]
    fn exclusive_copy_preserves_collisions_and_removes_partial_files() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("input");
        let dst = temp.path().join("output");
        fs::write(&src, b"input").unwrap();
        fs::write(&dst, b"occupied").unwrap();
        assert_eq!(
            stage_copy(&File::open(&src).unwrap(), &dst)
                .unwrap()
                .publish(&dst)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&dst).unwrap(), b"occupied");
        fs::remove_file(&dst).unwrap();
        assert!(stage_copy(&File::open(temp.path()).unwrap(), &dst).is_err());
        assert!(!dst.exists());
        stage_copy(&File::open(&src).unwrap(), &dst)
            .unwrap()
            .publish(&dst)
            .unwrap();
        assert_eq!(fs::read(dst).unwrap(), b"input");
    }

    #[cfg(unix)]
    #[test]
    fn source_deletion_failure_is_paused_after_publication() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let card = temp.path().join("card");
        let bucket = temp.path().join("rated/1");
        fs::create_dir(&card).unwrap();
        fs::create_dir_all(&bucket).unwrap();
        let raw = card.join("a.ARW");
        let jpg = card.join("a.JPG");
        fs::write(&raw, b"raw").unwrap();
        fs::write(&jpg, b"jpeg").unwrap();
        fs::set_permissions(&card, fs::Permissions::from_mode(0o555)).unwrap();
        // A privileged user may still be able to unlink files in this directory.
        if File::create_new(card.join("probe")).is_ok() {
            fs::set_permissions(&card, fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let result = archive_group(
            &mut PhotoDir::open(&bucket, false).unwrap(),
            &[raw.clone(), jpg.clone()],
            1,
            false,
            false,
        );
        fs::set_permissions(&card, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
        assert_eq!(fs::read(&raw).unwrap(), b"raw");
        assert_eq!(fs::read(&jpg).unwrap(), b"jpeg");
        assert_eq!(fs::read(bucket.join("a.ARW")).unwrap(), b"raw");
        assert_eq!(fs::read(bucket.join("a.JPG")).unwrap(), b"jpeg");
        assert!(check_pending(&temp.path().join("rated")).is_err());
        assert_eq!(bucket.read_dir().unwrap().count(), 3);
    }

    #[test]
    fn spreads_and_clamps_buckets() {
        assert!((spread_score(SPREAD_LOW) - 1.0).abs() < 1e-6);
        assert!((spread_score(SPREAD_HIGH) - 10.0).abs() < 1e-6);
        assert!((spread_score(4.29) - 5.5).abs() < 1e-4);
        assert_eq!(bucket_for(0.1), 1);
        assert_eq!(bucket_for(3.50), 1);
        assert_eq!(bucket_for(4.43), 6);
        assert_eq!(bucket_for(5.08), 10);
        assert_eq!(bucket_for(8.5), 10);
        assert_eq!(bucket_for(12.0), 10);
    }

    #[test]
    fn prefixes_scores_for_natural_sort() {
        let name = OsStr::new("DSC00298.ARW");
        assert_eq!(
            prefixed_name(name, 8, true),
            OsString::from("08_DSC00298.ARW")
        );
        assert_eq!(
            prefixed_name(name, 10, true),
            OsString::from("10_DSC00298.ARW")
        );
        assert_eq!(
            prefixed_name(name, 8, false),
            OsString::from("DSC00298.ARW")
        );
    }

    #[test]
    fn groups_same_stem_case_insensitively() {
        assert_eq!(
            group_key(Path::new("/photos/IMG_001.ARW")),
            group_key(Path::new("/photos/img_001.jpg"))
        );
        assert_ne!(
            group_key(Path::new("/photos/IMG_001.ARW")),
            group_key(Path::new("/other/IMG_001.ARW"))
        );
    }

    fn write_test_jpeg(path: &Path) {
        use image::{ImageEncoder, Rgb, RgbImage};

        let image = RgbImage::from_pixel(4, 3, Rgb([120, 80, 40]));
        let file = fs::File::create(path).unwrap();
        let writer = std::io::BufWriter::new(file);
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(writer, 90);
        encoder
            .write_image(image.as_raw(), 4, 3, image::ExtendedColorType::Rgb8)
            .unwrap();
    }

    #[test]
    fn raw_mode_prefers_raw_but_default_keeps_jpg_first() {
        let jpg = PathBuf::from("/photos/DSC00298.JPG");
        let raw = PathBuf::from("/photos/DSC00298.ARW");
        let files = vec![jpg.clone(), raw.clone()];

        assert_eq!(scoring_candidates(&files, false), vec![&jpg, &raw]);
        assert_eq!(scoring_candidates(&files, true), vec![&raw, &jpg]);
    }

    #[test]
    fn raw_mode_falls_back_to_jpg_when_raw_cannot_decode() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("DSC00298.ARW");
        let jpg = dir.path().join("DSC00298.JPG");
        fs::write(&raw, b"not a raw").unwrap();
        write_test_jpeg(&jpg);

        let files = vec![raw, jpg.clone()];
        let (image, source) = load_group_image(&files, true, &DevelopRecipe::default()).unwrap();
        assert_eq!(source, jpg);
        assert_eq!((image.width(), image.height()), (4, 3));

        let (_, default_source) =
            load_group_image(&files, false, &DevelopRecipe::default()).unwrap();
        assert_eq!(default_source, jpg);
    }

    #[test]
    fn develop_recipe_reuses_photo_develop_validation() {
        let dir = tempfile::tempdir().unwrap();
        let valid = dir.path().join("valid.json");
        fs::write(
            &valid,
            r#"{"exposure_ev":1.25,"temperature":-0.5,"sharpen":0.2}"#,
        )
        .unwrap();
        let recipe = load_develop_recipe(Some(&valid)).unwrap();
        assert_eq!(recipe.exposure_ev, 1.25);
        assert_eq!(recipe.temperature, -0.5);
        assert_eq!(recipe.sharpen, 0.2);
        assert_eq!(recipe.contrast, 0.0);

        for (name, json) in [
            ("unknown.json", r#"{"exposure":1}"#),
            ("range.json", r#"{"exposure_ev":9}"#),
            ("nonfinite.json", r#"{"exposure_ev":1e400}"#),
        ] {
            let path = dir.path().join(name);
            fs::write(&path, json).unwrap();
            let error = load_develop_recipe(Some(&path)).unwrap_err();
            assert!(
                format!("{error:#}").contains(name),
                "error should mention {name}: {error:#}"
            );
        }
    }

    #[test]
    fn cli_defaults_use_rundata() {
        let args = Args::try_parse_from(["photo-rate"]).unwrap();
        assert_eq!(args.paths, vec![PathBuf::from("rundata/picked")]);
        assert_eq!(args.output, PathBuf::from("rundata/rated"));
    }

    #[test]
    fn raw_and_develop_recipe_flags_are_opt_in() {
        let defaults = Args::try_parse_from(["photo-rate"]).unwrap();
        assert!(!defaults.raw);
        assert!(defaults.develop_recipe.is_none());

        assert!(Args::try_parse_from(["photo-rate", "--develop-recipe", "recipe.json"]).is_err());
        let raw = Args::try_parse_from(["photo-rate", "--raw", "--develop-recipe", "recipe.json"])
            .unwrap();
        assert!(raw.raw);
        assert_eq!(raw.develop_recipe, Some(PathBuf::from("recipe.json")));
    }

    #[test]
    fn raw_and_jpg_stay_in_one_group() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("DSC00298.ARW");
        let jpg = dir.path().join("DSC00298.JPG");
        fs::write(&raw, b"raw").unwrap();
        write_test_jpeg(&jpg);

        let groups = collect_groups(
            &[dir.path().to_path_buf()],
            &dir.path().join("rated"),
            false,
        )
        .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].files.len(), 2);
        assert!(groups[0].files.contains(&raw));
        assert!(groups[0].files.contains(&jpg));
    }
}
