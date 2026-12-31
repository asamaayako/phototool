//! photo-rate：用 NIMA 给照片评分，映射到 1–10 后按分数移动到 rundata/rated/<分数>/。
//!
//! 同一个 stem 的 RAW 与 JPG 会成组处理：优先用 JPG 评分，没有 JPG 时读 RAW 的内嵌预览；
//! 移动时整组放进同一个分桶，文件名前面加两位分数方便排序。

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use arw_focus::{apply_orientation, parse_raw};
use clap::Parser;
use image::{DynamicImage, ImageDecoder};
use photo_develop::{DevelopRecipe, develop_file};
use walkdir::WalkDir;

use crate::model::AestheticModel;

#[derive(Parser, Debug)]
#[command(
    name = "photo-rate",
    version,
    about = "用 NIMA 模型评分并映射到 1–10，再按分数移动到 rundata/rated/1..10",
    long_about = "用 NIMA MobileNet 模型取原始期望分，再按固定区间 3.50–5.08 线性映射到 1–10（超出时夹到 1 或 10），按四舍五入后的映射分移动到目标目录的 1..10 子目录。\n\n输入为 RAW（.arw/.cr2/.cr3）或 JPEG（.jpg/.jpeg）文件/目录；默认输入当前目录的 rundata/picked/，默认输出到 rundata/rated/。同一个 stem 的 RAW 和 JPG 会自动成组：默认优先用 JPG 评分，没有 JPG 就读取 RAW 的内嵌 JPEG 预览；加 --raw 后改为优先用 photo-develop 解码真实传感器数据并显影，JPG 仍随组移动。整组文件会移动到同一个分桶，并在文件名前加两位分数前缀（例如 08_DSC00298.ARW）方便自然排序。\n\n--develop-recipe 只在 --raw 下生效，复用 photo-develop 的严格 JSON 配方；未知字段、越界值或非有限数会退出码 2。不加 --raw 时传 --develop-recipe 是参数错误。\n\nstdout 第一列是映射后的归档分；加 -v 可同时看到 NIMA 原始分。默认是移动文件，不是复制。目标同名文件不会被覆盖，会自动加 _1、_2 后缀。",
    after_help = "示例：\n  photo-rate                          # 处理 ./rundata/picked，移动到 ./rundata/rated\n  photo-rate rundata/picked -n                # 只评分，不移动\n  photo-rate photos --output rundata/rated --no-prefix\n  photo-rate a.ARW b.JPG --model /path/to/nima.onnx -v\n  photo-rate rundata/picked --raw --develop-recipe develop.json -n -v\n\n退出码：0 全部成功；1 有图片读取/评分/移动失败（其余仍处理）；2 参数错误或全局初始化失败。"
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

fn supported(path: &Path) -> bool {
    raw_extension(path) || jpg_extension(path)
}

#[derive(Debug)]
struct Group {
    files: Vec<PathBuf>,
}

fn group_key(path: &Path) -> (PathBuf, String) {
    let parent = path.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    (parent, stem)
}

fn collect_groups(paths: &[PathBuf], verbose: bool) -> Result<Vec<Group>> {
    let mut map: BTreeMap<(PathBuf, String), Vec<PathBuf>> = BTreeMap::new();

    let mut add = |path: &Path| {
        map.entry(group_key(path))
            .or_default()
            .push(path.to_path_buf());
    };

    for input in paths {
        if input.is_file() {
            if supported(input) {
                add(input);
            } else {
                bail!("不支持的文件类型：{}", input.display());
            }
        } else if input.is_dir() {
            for entry in WalkDir::new(input).sort_by_file_name() {
                let entry = entry.with_context(|| format!("遍历失败：{}", input.display()))?;
                if entry.file_type().is_file() && supported(entry.path()) {
                    add(entry.path());
                }
            }
        } else {
            bail!("路径不存在：{}", input.display());
        }
    }

    let mut groups: Vec<Group> = map
        .into_values()
        .map(|mut files| {
            files.sort();
            files.dedup();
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

fn unique_target(dir: &Path, name: &OsStr, reserved: &mut HashSet<PathBuf>) -> PathBuf {
    let mut candidate = dir.join(name);
    if !candidate.exists() && !reserved.contains(&candidate) {
        return candidate;
    }

    let name_path = Path::new(name);
    let stem = name_path.file_stem().unwrap_or_default();
    let ext = name_path.extension();
    for i in 1u64.. {
        let mut next = stem.to_os_string();
        next.push(format!("_{i}"));
        if let Some(ext) = ext {
            next.push(".");
            next.push(ext);
        }
        candidate = dir.join(next);
        if !candidate.exists() && !reserved.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("文件后缀编号不会耗尽")
}

fn move_file(src: &Path, dst: &Path) -> Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) => {
            // macOS/Linux 的 EXDEV：目标在不同文件系统时退化为复制再删除，并尽量保留 mtime。
            if err.raw_os_error() != Some(18) {
                return Err(err)
                    .with_context(|| format!("移动失败：{} -> {}", src.display(), dst.display()));
            }
            let modified = fs::metadata(src).ok().and_then(|m| m.modified().ok());
            if let Err(copy_err) = fs::copy(src, dst) {
                let _ = fs::remove_file(dst);
                return Err(copy_err).with_context(|| {
                    format!("跨文件系统复制失败：{} -> {}", src.display(), dst.display())
                });
            }
            if let Some(modified) = modified
                && let Ok(file) = File::options().write(true).open(dst)
            {
                let _ = file.set_modified(modified);
            }
            fs::remove_file(src)
                .with_context(|| format!("删除已复制文件失败：{}", src.display()))?;
            Ok(())
        }
    }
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
    let groups = collect_groups(&args.paths, args.verbose)?;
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

    let mut reserved = HashSet::new();
    let mut moved_files = 0usize;
    if args.dry_run {
        for group in &rated {
            for src in &group.files {
                let name = prefixed_name(
                    src.file_name().unwrap_or_default(),
                    group.bucket,
                    !args.no_prefix,
                );
                let dst = unique_target(
                    &args.output.join(group.bucket.to_string()),
                    &name,
                    &mut reserved,
                );
                reserved.insert(dst.clone());
                print_row(group.score, group.bucket, src, &dst);
                moved_files += 1;
            }
        }
        eprintln!(
            "photo-rate: dry-run：{} 组、{} 个文件，未创建目录或移动（评分来源：{}）",
            rated.len(),
            moved_files,
            rated
                .iter()
                .map(|g| g.score_source.display().to_string())
                .next()
                .unwrap_or_default()
        );
        return Ok(if had_error { 1 } else { 0 });
    }

    fs::create_dir_all(&args.output)
        .with_context(|| format!("创建输出目录失败：{}", args.output.display()))?;
    for bucket in 1u8..=10 {
        let dir = args.output.join(bucket.to_string());
        fs::create_dir_all(&dir).with_context(|| format!("创建输出目录失败：{}", dir.display()))?;
    }

    for group in &rated {
        let dir = args.output.join(group.bucket.to_string());
        for src in &group.files {
            let name = prefixed_name(
                src.file_name().unwrap_or_default(),
                group.bucket,
                !args.no_prefix,
            );
            let dst = unique_target(&dir, &name, &mut reserved);
            reserved.insert(dst.clone());
            match move_file(src, &dst) {
                Ok(()) => {
                    print_row(group.score, group.bucket, src, &dst);
                    moved_files += 1;
                }
                Err(err) => {
                    eprintln!("photo-rate: {err:#}");
                    had_error = true;
                }
            }
        }
    }

    eprintln!(
        "photo-rate: 完成 {} 组，移动 {} 个文件到 {}；失败={}",
        rated.len(),
        moved_files,
        args.output.display(),
        had_error
    );
    Ok(if had_error { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{OsStr, OsString};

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

        let groups = collect_groups(&[dir.path().to_path_buf()], false).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].files.len(), 2);
        assert!(groups[0].files.contains(&raw));
        assert!(groups[0].files.contains(&jpg));
    }
}
