//! arw-focus：按「AF 对焦点/合焦框是否落在瞳孔/眼睛上」筛选 Sony ARW / Canon CR2 / CR3 原片。
//! stdout 只输出符合标准的文件路径，一行一个；日志/错误走 stderr。

mod canon;
mod detect;
mod raw;
mod sony;
mod tiff;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::Parser;
use image::DynamicImage;
use walkdir::WalkDir;

use crate::detect::Detector;
use crate::raw::{FocusArea, parse_raw};
use crate::tiff::orient_norm;

#[derive(Parser, Debug)]
#[command(
    name = "arw-focus",
    version,
    about = "筛选 AF 对焦点/合焦框落在眼睛（瞳孔）上的 Sony ARW / Canon CR2 / CR3 原片，输出符合条件的文件路径",
    long_about = "筛选 AF 对焦点/合焦框落在眼睛（瞳孔）上的 Sony ARW / Canon CR2 / CR3 原片，输出符合条件的文件路径。\n\n输入为 .arw/.cr2/.cr3 文件或目录（可多个；目录递归查找，扩展名不区分大小写）。stdout 每行输出一个 PASS 路径，日志和错误只走 stderr；筛选本身不写文件。",
    after_help = "判定：Sony ARW 读 FocusLocation (0x2027) 作为 AF 点；Canon CR2/CR3 读 AFInfo2/AFInfo3（0x0026/0x003C）的合焦框。AF 点/框边缘到最近眼睛的距离 <= 两眼间距 × --tol 即 PASS。无对焦区域、无内嵌预览或无可用人眼则 FAIL；多个对焦区域/多张脸时任意一只眼满足阈值即 PASS。\n\n示例：\n  arw-focus ~/Pictures/2026-12 > picked.txt\n  arw-focus a.ARW b.CR2 b.CR3 photos/ --tol 0.12 -v\n  arw-focus /Volumes/CAMERA/DCIM | cp-dedup ./picked\n\n退出码：0 正常（没有 PASS 也是 0）；1 路径不存在、单个文件处理失败或模型加载失败；2 参数错误。"
)]
struct Args {
    /// 输入 RAW 文件或文件夹（可多个；文件夹递归查找 .arw/.cr2/.cr3）
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// 判定阈值：AF 点/框边缘到最近眼睛关键点的距离，单位为「两眼间距」的倍数（必须 > 0）
    #[arg(long, default_value_t = 0.18)]
    tol: f32,

    /// SCRFD 人脸置信度阈值（0~1）
    #[arg(long, default_value_t = 0.5)]
    score: f32,

    /// 把每张图的判定细节打印到 stderr（stdout 仍只有路径）
    #[arg(short, long)]
    verbose: bool,

    /// 自定义 SCRFD ONNX 模型路径（默认使用内嵌的 det_10g.onnx）
    #[arg(long, value_name = "FILE")]
    model: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(args) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("arw-focus: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn is_raw(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["arw", "cr2", "cr3"]
            .iter()
            .any(|ext| e.eq_ignore_ascii_case(ext))
    })
}

fn collect_files(paths: &[PathBuf], verbose: bool) -> (Vec<PathBuf>, bool) {
    let mut files = Vec::new();
    let mut had_error = false;

    for input in paths {
        if input.is_file() {
            if is_raw(input) {
                files.push(input.clone());
            } else if verbose {
                eprintln!("arw-focus: 跳过非 RAW 文件：{}", input.display());
            }
        } else if input.is_dir() {
            for entry in WalkDir::new(input).sort_by_file_name() {
                match entry {
                    Ok(e) => {
                        if e.file_type().is_file() && is_raw(e.path()) {
                            files.push(e.path().to_path_buf());
                        }
                    }
                    Err(err) => {
                        eprintln!("arw-focus: 遍历失败：{err}");
                        had_error = true;
                    }
                }
            }
        } else {
            eprintln!("arw-focus: 路径不存在：{}", input.display());
            had_error = true;
        }
    }

    (files, had_error)
}

fn apply_orientation(img: DynamicImage, orientation: u16) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate90().flipv(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// 显示空间归一化坐标 -> 传感器空间归一化坐标。
fn display_to_sensor(nx: f32, ny: f32, orientation: u16) -> (f32, f32) {
    let inverse = match orientation {
        6 => 8,
        8 => 6,
        other => other,
    };
    orient_norm(nx, ny, inverse)
}

/// 眼睛到 AF 区域（点区域 w=h=0）的最近距离，单位都是传感器像素。
fn distance_to_area(area: &FocusArea, x: f32, y: f32) -> f32 {
    let dx = ((x - area.cx).abs() - area.w * 0.5).max(0.0);
    let dy = ((y - area.cy).abs() - area.h * 0.5).max(0.0);
    dx.hypot(dy)
}

fn check_raw(path: &Path, detector: &mut Option<Detector>, args: &Args) -> Result<bool> {
    let mut file = File::open(path).with_context(|| format!("打开失败：{}", path.display()))?;
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let meta =
        parse_raw(&mut file).with_context(|| format!("解析 RAW 失败：{}", path.display()))?;

    if meta.focus.is_empty() {
        if args.verbose {
            eprintln!("{}: 不存在对焦区域", path.display());
        }
        return Ok(false);
    }
    let Some(preview) = meta.preview else {
        if args.verbose {
            eprintln!("{}: 找不到内嵌 JPEG 预览", path.display());
        }
        return Ok(false);
    };

    // 只 seek 读内嵌 JPEG 预览这一段，不读整张 RAW
    let mut jpeg = vec![0u8; preview.len];
    file.seek(SeekFrom::Start(preview.offset as u64))
        .with_context(|| format!("定位预览失败：{}", path.display()))?;
    file.read_exact(&mut jpeg)
        .with_context(|| format!("读取预览失败：{}", path.display()))?;
    let img = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
        .context("解码内嵌 JPEG 预览失败")?;
    let img = apply_orientation(img, meta.orientation);

    if detector.is_none() {
        let model = match args.model.as_ref() {
            Some(p) => {
                Some(std::fs::read(p).with_context(|| format!("读取模型失败：{}", p.display()))?)
            }
            None => None,
        };
        *detector = Some(Detector::new(model.as_deref())?);
    }
    let det = detector.as_mut().expect("detector 已初始化");
    let faces = det.detect(&img, args.score)?;

    let (dw, dh) = (img.width() as f32, img.height() as f32);

    // 每个对焦区域在显示空间的中心，仅用于 verbose 展示。
    let area_centers: Vec<[f32; 2]> = meta
        .focus
        .iter()
        .map(|area| {
            let nx = area.cx / area.full_w.max(1) as f32;
            let ny = area.cy / area.full_h.max(1) as f32;
            let (x, y) = orient_norm(nx, ny, meta.orientation);
            [x, y]
        })
        .collect();

    // 找离 AF 区域最近的任意一只眼（任意一张脸），距离用「两眼间距」归一化。
    // (distance / eye_dist, face score, eye, area index, distance in px)
    let mut best: Option<(f32, f32, [f32; 2], usize, f32)> = None;
    for (idx, area) in meta.focus.iter().enumerate() {
        if area.full_w == 0 || area.full_h == 0 {
            continue;
        }
        let fw = area.full_w as f32;
        let fh = area.full_h as f32;
        for face in &faces {
            let le = face.kps[0];
            let re = face.kps[1];
            let eye_dist = ((le[0] - re[0]) * dw).hypot((le[1] - re[1]) * dh);
            if eye_dist < 1.5 {
                continue;
            }
            for eye in [le, re] {
                let (sx, sy) = display_to_sensor(eye[0], eye[1], meta.orientation);
                let distance = distance_to_area(area, sx * fw, sy * fh);
                let ratio = distance / eye_dist;
                if best.is_none_or(|(br, _, _, _, _)| ratio < br) {
                    best = Some((ratio, face.score, eye, idx, distance));
                }
            }
        }
    }

    let passed = best.is_some_and(|(ratio, _, _, _, _)| ratio <= args.tol);

    if args.verbose {
        let read_total = meta.bytes_read + preview.len as u64;
        let af_desc = match meta.focus.len() {
            1 => format!("AF=({:.4}, {:.4}) ", area_centers[0][0], area_centers[0][1]),
            n => format!("AF区域={n} "),
        };
        let detail = match best {
            Some((ratio, score, eye, idx, distance)) => format!(
                "最近眼睛=({:.4}, {:.4}) 距离 = {ratio:.3} × 眼距（AF区#{}，{distance:.1}px，脸分 {score:.2}）",
                eye[0],
                eye[1],
                idx + 1
            ),
            None => "没检测到可用的人眼".to_string(),
        };
        eprintln!(
            "{}: 读入 {:.1} KB（元数据 {} B、预览 {:.1} KB；整文件 {:.1} KB） {}方向={} 人脸={} {detail} => {}",
            path.display(),
            read_total as f64 / 1024.0,
            meta.bytes_read,
            preview.len as f64 / 1024.0,
            file_len as f64 / 1024.0,
            af_desc,
            meta.orientation,
            faces.len(),
            if passed { "PASS" } else { "FAIL" }
        );
    }

    Ok(passed)
}

fn run(args: Args) -> Result<u8> {
    if !(args.tol > 0.0) {
        bail!("--tol 必须大于 0");
    }
    if !(0.0..=1.0).contains(&args.score) {
        bail!("--score 必须在 0~1 之间");
    }

    let (files, mut had_error) = collect_files(&args.paths, args.verbose);
    if args.verbose {
        eprintln!("arw-focus: 找到 {} 个 RAW", files.len());
    }

    let mut detector: Option<Detector> = None;
    for file in files {
        match check_raw(&file, &mut detector, &args) {
            Ok(true) => println!("{}", file.display()),
            Ok(false) => {}
            Err(e) => {
                eprintln!("arw-focus: {e:#}");
                had_error = true;
            }
        }
    }

    Ok(if had_error { 1 } else { 0 })
}
