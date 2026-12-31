//! photo-develop 的命令行入口。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{
    DevelopRecipe, develop_file, is_raw_path, measure_image, stop, unique_output_path, write_jpeg,
};
use anyhow::{Context, Result, bail};
use clap::Parser;
use walkdir::WalkDir;

const DEFAULT_INPUT: &str = "rundata/picked";
const DEFAULT_OUTPUT: &str = "rundata/developed";
const DEFAULT_QUALITY: u8 = 95;

const LONG_ABOUT: &str = r#"从相机传感器 RAW（ARW/CR2/CR3）解码完整分辨率图像，按可选 JSON 配方显影，并写成正立的 8-bit sRGB JPEG。

输入可以是一张或多张 RAW，也可以是目录；目录会递归扫描，只收录扩展名大小写不敏感的 .arw、.cr2、.cr3 文件。不会处理同名 JPG 或其他 sidecar。默认输入是 rundata/picked/，默认输出目录是 rundata/developed/。

输出名为 <stem>_developed.jpg。目标已存在或同一批输入出现相同输出名时，自动使用 _1、_2 等后缀，永不覆盖。成功文件的路径逐行写 stdout，便于管道；错误和诊断写 stderr。

不加 --recipe 时使用全零配方，并保留 rawler 解出的 as-shot 白平衡。配方的 temperature/tint 是相对调整（-1..1，0 表示不偏移），不是 Kelvin 绝对色温。未知字段、非有限数或越界值都会被拒绝，退出码 2。

处理顺序：rawler 线性解码/去马赛克/白平衡/校准 → 曝光等浮点调整 → sRGB 伽马 → 显示端色调/色彩/降噪/锐化近似 → 应用 EXIF 方向 → JPEG。JPEG 内不再保留旋转 EXIF 标签。rawler 0.8 为 pre-1.0，部分格式特性仍在演进，请按样片验证输出。"#;

const AFTER_HELP: &str = r#"示例:
  photo-develop
      显影 rundata/picked/ 下所有 RAW 到 rundata/developed/（默认质量 95）
  photo-develop DSC00001.ARW -o rendered --recipe recipe.json --quality 95
  photo-develop rundata/picked/ /Volumes/card/DCIM -n -v
      只列出 planned output，不创建任何文件或目录
  photo-develop broken.ARW good.CR3 -o rendered
      broken.ARW 记为单个失败，但继续处理 good.CR3

配方 JSON 示例:
  {
    "exposure_ev": 0.3,
    "contrast": 0.1,
    "highlights": -0.2,
    "shadows": 0.15,
    "saturation": 0.05,
    "temperature": 0.0,
    "tint": 0.0,
    "denoise": 0.1,
    "sharpen": 0.2
  }

退出码:
  0  所有输入均成功
  1  一个或多个图片失败，但已继续处理剩余输入
  2  参数、配方或全局初始化错误（如质量越界、配方非法、无法准备输出目录）
  130  已取消，已发布的文件保留

退出码 2 时不会把单个图片失败伪装成全局错误；反过来，退出码 1 也不表示批处理未完成。"#;

#[derive(Debug, Parser)]
#[command(
    name = "photo-develop",
    version,
    about = "把 ARW/CR2/CR3 传感器数据显影为完整分辨率 sRGB JPEG",
    long_about = LONG_ABOUT,
    after_help = AFTER_HELP,
    arg_required_else_help = false,
)]
pub struct Args {
    /// RAW 文件或目录；目录递归收集 .arw/.cr2/.cr3，缺省为 rundata/picked
    #[arg(value_name = "INPUT")]
    pub inputs: Vec<PathBuf>,

    /// 输出目录
    #[arg(short, long, value_name = "DIR", default_value = DEFAULT_OUTPUT)]
    pub output: PathBuf,

    /// 严格 JSON 配方文件；缺省使用全零配方
    #[arg(long, value_name = "FILE")]
    pub recipe: Option<PathBuf>,

    /// JPEG 质量，范围 1..=100
    #[arg(long, value_name = "1-100", default_value_t = DEFAULT_QUALITY)]
    pub quality: u8,

    /// 只报告计划输出，不创建输出目录或文件
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// 向 stderr 输出每张输入的处理进度和错误
    #[arg(short, long)]
    pub verbose: bool,

    /// 只输出每张真实显影图的 JSON 指标；不写 JPEG、不创建输出目录，忽略 -o
    #[arg(long)]
    pub stats: bool,
}

#[derive(Debug)]
struct InputImage {
    source: PathBuf,
    target: PathBuf,
}

pub fn run(args: Args) -> Result<u8> {
    if let Err(error) = validate_quality(args.quality) {
        eprintln!("{error}");
        return Ok(2);
    }
    let recipe = match load_recipe(args.recipe.as_deref()) {
        Ok(recipe) => recipe,
        Err(error) => {
            eprintln!("{error:#}");
            return Ok(2);
        }
    };
    let inputs = match collect_inputs(&args.inputs) {
        Ok(inputs) => inputs,
        Err(error) => {
            eprintln!("{error:#}");
            return Ok(2);
        }
    };

    if inputs.is_empty() {
        if args.verbose {
            eprintln!("未找到支持的 RAW 输入");
        }
        return Ok(0);
    }

    if args.stats {
        return Ok(run_stats(&inputs, &recipe, args.verbose));
    }

    if !args.dry_run
        && let Err(error) = fs::create_dir_all(&args.output)
    {
        eprintln!("创建输出目录失败 {}: {error}", args.output.display());
        return Ok(2);
    }

    let jobs = reserve_outputs(&inputs, &args.output);
    if args.dry_run {
        for job in &jobs {
            if stop::requested() {
                return Ok(stop::CANCELLED);
            }
            if args.verbose {
                eprintln!(
                    "planned: {} -> {}",
                    job.source.display(),
                    job.target.display()
                );
            }
            println!("{}", job.target.display());
        }
        return Ok(0);
    }

    // 每张全分辨率浮点图像会占数百 MB，串行处理可避免批处理放大内存峰值。
    let mut failures = 0usize;
    for job in &jobs {
        if stop::requested() {
            return Ok(stop::cancelled(&args.output));
        }
        if args.verbose {
            eprintln!("developing {}", job.source.display());
        }
        match develop_file(&job.source, &recipe) {
            Ok(image) => match write_jpeg(&job.target, &image, args.quality) {
                Ok(()) => {
                    if args.verbose {
                        eprintln!(
                            "done {} ({}x{}, {} bytes)",
                            job.target.display(),
                            image.width,
                            image.height,
                            fs::metadata(&job.target)
                                .map(|meta| meta.len())
                                .unwrap_or(0)
                        );
                    }
                    println!("{}", job.target.display());
                }
                Err(error) if error.is::<stop::Cancelled>() => {
                    return Ok(stop::cancelled(&args.output));
                }
                Err(error) => {
                    failures += 1;
                    eprintln!("{}: {error:#}", job.target.display());
                }
            },
            Err(error) => {
                failures += 1;
                eprintln!("{}: {error:#}", job.source.display());
            }
        }
    }

    if failures > 0 {
        eprintln!("失败 {failures}/{} 张，成功项仍已写出", jobs.len());
        Ok(1)
    } else {
        Ok(0)
    }
}

fn run_stats(inputs: &[PathBuf], recipe: &DevelopRecipe, verbose: bool) -> u8 {
    let stdout = std::io::stdout();
    let mut writer = std::io::BufWriter::new(stdout.lock());
    let mut failures = 0usize;
    for source in inputs {
        if stop::requested() {
            return stop::CANCELLED;
        }
        if verbose {
            eprintln!("stats {}", source.display());
        }
        match develop_file(source, recipe) {
            Ok(image) => {
                let stats = measure_image(source, &image);
                match serde_json::to_string(&stats) {
                    Ok(json) => {
                        use std::io::Write;
                        if let Err(error) = writeln!(writer, "{json}") {
                            eprintln!("写入统计结果失败：{error}");
                            return 1;
                        }
                    }
                    Err(error) => {
                        failures += 1;
                        eprintln!("{}: 序列化统计失败：{error}", source.display());
                    }
                }
            }
            Err(error) => {
                failures += 1;
                eprintln!("{}: {error:#}", source.display());
            }
        }
    }
    use std::io::Write;
    if let Err(error) = writer.flush() {
        eprintln!("刷新统计输出失败：{error}");
        return 1;
    }
    if failures > 0 {
        eprintln!("失败 {failures}/{} 张", inputs.len());
        1
    } else {
        0
    }
}

fn validate_quality(quality: u8) -> Result<()> {
    if !(1..=100).contains(&quality) {
        bail!("JPEG quality 必须在 1..=100，实际为 {quality}");
    }
    Ok(())
}

fn load_recipe(path: Option<&Path>) -> Result<DevelopRecipe> {
    let Some(path) = path else {
        return Ok(DevelopRecipe::default());
    };
    let json =
        fs::read_to_string(path).with_context(|| format!("读取配方失败：{}", path.display()))?;
    serde_json::from_str(&json).with_context(|| format!("解析配方失败：{}", path.display()))
}

fn collect_inputs(inputs: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let roots = if inputs.is_empty() {
        vec![PathBuf::from(DEFAULT_INPUT)]
    } else {
        inputs.to_vec()
    };

    let mut files = Vec::new();
    for root in roots {
        if root.is_file() {
            if is_raw_path(&root) {
                files.push(root);
            } else {
                bail!("输入文件不是受支持的 RAW：{}", root.display());
            }
            continue;
        }
        if !root.is_dir() {
            bail!("输入不存在或不是目录：{}", root.display());
        }
        for entry in WalkDir::new(&root).follow_links(false) {
            let entry = entry.with_context(|| format!("遍历输入目录失败：{}", root.display()))?;
            if entry.file_type().is_file() && is_raw_path(entry.path()) {
                files.push(entry.into_path());
            }
        }
    }

    files.sort();
    files.dedup();
    Ok(files)
}

fn reserve_outputs(inputs: &[PathBuf], output_dir: &Path) -> Vec<InputImage> {
    let mut reserved = HashSet::new();
    inputs
        .iter()
        .map(|source| {
            let target = unique_output_path(output_dir, source, &mut reserved);
            InputImage {
                source: source.clone(),
                target,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_has_documented_defaults_and_options() {
        assert_eq!(DEFAULT_INPUT, "rundata/picked");
        assert_eq!(DEFAULT_OUTPUT, "rundata/developed");
        let args = Args::try_parse_from(["photo-develop"]).unwrap();
        assert_eq!(args.output, PathBuf::from("rundata/developed"));
        assert_eq!(args.quality, 95);
        assert!(!args.dry_run);
        assert!(!args.verbose);
        assert!(!args.stats);
        assert!(args.inputs.is_empty());
        assert!(args.recipe.is_none());

        let stats = Args::try_parse_from(["photo-develop", "--stats", "-o", "ignored"]).unwrap();
        assert!(stats.stats);
        assert_eq!(stats.output, PathBuf::from("ignored"));

        let args = Args::try_parse_from([
            "photo-develop",
            "--quality",
            "100",
            "-n",
            "-v",
            "picked",
            "-o",
            "out",
        ])
        .unwrap();
        assert_eq!(args.quality, 100);
        assert!(args.dry_run);
        assert!(args.verbose);
        assert_eq!(args.output, PathBuf::from("out"));
        assert_eq!(args.inputs, vec![PathBuf::from("picked")]);
    }

    #[test]
    fn help_contains_inputs_outputs_recipes_dry_run_and_exit_codes() {
        let mut command = <Args as clap::CommandFactory>::command();
        let help = command.render_long_help().to_string();
        for expected in [
            "RAW",
            "目录",
            "rundata/picked",
            "rundata/developed",
            "_1",
            "--recipe",
            "temperature",
            "Kelvin",
            "dry-run",
            "退出码",
            "0  所有输入均成功",
            "1  一个或多个图片失败",
            "2  参数、配方或全局初始化错误",
        ] {
            assert!(help.contains(expected), "help missing {expected:?}\n{help}");
        }
    }

    #[test]
    fn invalid_quality_is_rejected() {
        assert!(validate_quality(0).is_err());
        assert!(validate_quality(101).is_err());
        assert!(Args::try_parse_from(["photo-develop", "--quality", "256"]).is_err());
        assert!(validate_quality(1).is_ok());
        assert!(validate_quality(100).is_ok());
    }

    #[test]
    fn collect_inputs_is_recursive_filtered_and_deduplicated() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("picked");
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::write(root.join("a.ARW"), b"a").unwrap();
        fs::write(root.join("nested/b.cr3"), b"b").unwrap();
        fs::write(root.join("nested/c.Cr2"), b"c").unwrap();
        fs::write(root.join("nested/c.jpg"), b"jpg").unwrap();
        fs::write(root.join("other.tif"), b"tif").unwrap();

        let paths = collect_inputs(std::slice::from_ref(&root)).unwrap();
        assert_eq!(
            paths,
            vec![
                root.join("a.ARW"),
                root.join("nested/b.cr3"),
                root.join("nested/c.Cr2"),
            ]
        );
        assert!(collect_inputs(&[root.join("missing")]).is_err());
        assert!(collect_inputs(&[root.join("other.tif")]).is_err());
    }

    #[test]
    fn reserved_outputs_are_unique_for_same_stems() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("one/DSC0001.ARW");
        let b = dir.path().join("two/DSC0001.ARW");
        let jobs = reserve_outputs(&[a, b], dir.path());
        assert_eq!(jobs[0].target, dir.path().join("DSC0001_developed.jpg"));
        assert_eq!(jobs[1].target, dir.path().join("DSC0001_developed_1.jpg"));
    }
}
