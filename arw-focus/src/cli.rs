//! arw-focus：按「AF 对焦点/合焦框是否落在瞳孔/眼睛上」筛选 Sony ARW / Canon CR2 / CR3 原片。
//! stdout 只输出符合标准的文件路径，一行一个；日志/错误走 stderr。

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::apply_orientation;
use crate::detect::{Detector, Face};
use crate::raw::{FocusArea, parse_raw};
use crate::tiff::orient_norm;
use anyhow::{Context, Result, bail};
use clap::Parser;
use photo_develop::{DevelopRecipe, develop_file};
use walkdir::WalkDir;

#[derive(Parser, Debug)]
#[command(
    name = "arw-focus",
    version,
    about = "筛选 AF 对焦点/合焦框落在眼睛（瞳孔）上的 Sony ARW / Canon CR2 / CR3 原片，输出符合条件的文件路径",
    long_about = "筛选 AF 对焦点/合焦框落在眼睛（瞳孔）上的 Sony ARW / Canon CR2 / CR3 原片，输出符合条件的文件路径。\n\n输入为 .arw/.cr2/.cr3 文件或目录（可多个；目录递归查找，扩展名不区分大小写）。stdout 每行输出一个 PASS 路径，日志和错误只走 stderr；筛选本身不写文件。默认用内嵌 JPEG 预览检测人脸；--raw 改用 photo-develop 真实传感器显影图，且显影失败不会回退预览。",
    after_help = "判定：Sony ARW 读 FocusLocation (0x2027) 作为 AF 点；Canon CR2/CR3 读 AFInfo2/AFInfo3（0x0026/0x003C）的合焦框。AF 点/框边缘到最近眼睛的距离 <= 两眼间距 × --tol 即 PASS。无对焦区域、无内嵌预览或无可用人眼则 FAIL；多个对焦区域/多张脸时任意一只眼满足阈值即 PASS。--raw 下无内嵌预览也可工作，但真实显影失败按单图失败处理。\n\n示例：\n  arw-focus ~/Pictures/2026-12 > picked.txt\n  arw-focus a.ARW b.CR2 b.CR3 photos/ --tol 0.12 -v\n  arw-focus a.ARW --raw --develop-recipe develop.json\n  arw-focus /Volumes/CAMERA/DCIM | cp-dedup --verified ./rundata/picked\n\n退出码：0 正常（没有 PASS 也是 0）；1 路径不存在、单个文件处理失败或模型加载失败；2 参数错误。"
)]
pub struct Args {
    /// 输入 RAW 文件或文件夹（可多个；文件夹递归查找 .arw/.cr2/.cr3）
    #[arg(required = true, value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// 判定阈值：AF 点/框边缘到最近眼睛关键点的距离，单位为「两眼间距」的倍数（必须 > 0）
    #[arg(long, default_value_t = 0.18)]
    pub tol: f32,

    /// SCRFD 人脸置信度阈值（0~1）
    #[arg(long, default_value_t = 0.5)]
    pub score: f32,

    /// 把每张图的判定细节打印到 stderr（stdout 仍只有路径）
    #[arg(short, long)]
    pub verbose: bool,

    /// 自定义 SCRFD ONNX 模型路径（默认使用内嵌的 det_10g.onnx）
    #[arg(long, value_name = "FILE")]
    pub model: Option<PathBuf>,

    /// 用 photo-develop 真实传感器显影图检测与判焦（优先于内嵌预览；失败不回退）
    #[arg(long)]
    pub raw: bool,

    /// photo-develop 的严格 JSON 显影配方；仅 --raw 下有效
    #[arg(long, value_name = "FILE", requires = "raw")]
    pub develop_recipe: Option<PathBuf>,
}

fn is_raw(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["arw", "cr2", "cr3"]
            .iter()
            .any(|ext| e.eq_ignore_ascii_case(ext))
    })
}

fn load_develop_recipe(path: Option<&Path>) -> Result<DevelopRecipe> {
    let Some(path) = path else {
        return Ok(DevelopRecipe::default());
    };
    let json = std::fs::read_to_string(path)
        .with_context(|| format!("读取显影配方失败：{}", path.display()))?;
    DevelopRecipe::from_json_str(&json)
        .with_context(|| format!("解析显影配方失败：{}", path.display()))
}

fn load_developed_image(path: &Path, recipe: &DevelopRecipe) -> Result<image::DynamicImage> {
    let image = develop_file(path, recipe)
        .with_context(|| format!("真实显影 RAW 失败：{}", path.display()))?;
    image
        .to_dynamic_image()
        .with_context(|| format!("转换显影图像失败：{}", path.display()))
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

#[derive(Clone, Copy, Debug)]
struct FocusMatch {
    ratio: f32,
    score: f32,
    eye: [f32; 2],
    idx: usize,
    distance: f32,
}

impl FocusMatch {
    fn passes(self, tol: f32) -> bool {
        self.ratio <= tol
    }
}

fn best_focus(
    areas: &[FocusArea],
    faces: &[Face],
    orientation: u16,
    (dw, dh): (f32, f32),
) -> Option<FocusMatch> {
    let mut best: Option<FocusMatch> = None;
    for (idx, area) in areas.iter().enumerate() {
        if area.full_w == 0 || area.full_h == 0 {
            continue;
        }
        for face in faces {
            let eyes = [face.kps[0], face.kps[1]];
            let [le, re] = eyes;
            // 检测图像素只用于过滤过小的人眼。每个 AF 区域有自己的参考尺寸。
            let display_dist = ((le[0] - re[0]) * dw).hypot((le[1] - re[1]) * dh);
            if display_dist < 1.5 {
                continue;
            }
            let sensor = eyes.map(|[x, y]| {
                let (sx, sy) = display_to_sensor(x, y, orientation);
                (sx * area.full_w as f32, sy * area.full_h as f32)
            });
            let [(lx, ly), (rx, ry)] = sensor;
            let eye_dist = (lx - rx).hypot(ly - ry);
            if !eye_dist.is_finite() || eye_dist == 0.0 {
                continue;
            }
            for (eye, (x, y)) in eyes.into_iter().zip(sensor) {
                let distance = distance_to_area(area, x, y);
                let ratio = distance / eye_dist;
                if best.is_none_or(|m| ratio < m.ratio) {
                    best = Some(FocusMatch {
                        ratio,
                        score: face.score,
                        eye,
                        idx,
                        distance,
                    });
                }
            }
        }
    }
    best
}

fn check_raw(
    path: &Path,
    detector: &mut Option<Detector>,
    args: &Args,
    develop_recipe: &DevelopRecipe,
) -> Result<bool> {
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

    // 默认路径仍按原逻辑只读内嵌预览；--raw 直接使用 photo-develop 已摆正的最终图。
    let mut preview_info = None;
    let mut developed_info = None;
    let img = if args.raw {
        let image = load_developed_image(path, develop_recipe)?;
        developed_info = Some((image.width(), image.height()));
        image
    } else {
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
        preview_info = Some((meta.bytes_read, preview.len as u64));
        apply_orientation(img, meta.orientation)
    };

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

    let best = best_focus(&meta.focus, &faces, meta.orientation, (dw, dh));
    let passed = best.is_some_and(|m| m.passes(args.tol));

    if args.verbose {
        let read_total = meta.bytes_read + preview_info.map_or(0, |(_, len)| len);
        let af_desc = match meta.focus.len() {
            1 => format!("AF=({:.4}, {:.4}) ", area_centers[0][0], area_centers[0][1]),
            n => format!("AF区域={n} "),
        };
        let detail = match best {
            Some(FocusMatch {
                ratio,
                score,
                eye,
                idx,
                distance,
            }) => format!(
                "最近眼睛=({:.4}, {:.4}) 距离 = {ratio:.3} × 眼距（AF区#{}，{distance:.1}px，脸分 {score:.2}）",
                eye[0],
                eye[1],
                idx + 1
            ),
            None => "没检测到可用的人眼".to_string(),
        };
        if let Some((width, height)) = developed_info {
            eprintln!(
                "{}: 真实显影 {}x{}；整文件 {:.1} KB {}方向={} 人脸={} {detail} => {}",
                path.display(),
                width,
                height,
                file_len as f64 / 1024.0,
                af_desc,
                meta.orientation,
                faces.len(),
                if passed { "PASS" } else { "FAIL" }
            );
        } else {
            eprintln!(
                "{}: 读入 {:.1} KB（元数据 {} B、预览 {:.1} KB；整文件 {:.1} KB） {}方向={} 人脸={} {detail} => {}",
                path.display(),
                read_total as f64 / 1024.0,
                preview_info.map_or(0, |(bytes, _)| bytes),
                preview_info.map_or(0, |(_, len)| len) as f64 / 1024.0,
                file_len as f64 / 1024.0,
                af_desc,
                meta.orientation,
                faces.len(),
                if passed { "PASS" } else { "FAIL" }
            );
        }
    }

    Ok(passed)
}

pub fn run(args: Args) -> Result<u8> {
    if args.tol.is_nan() || args.tol <= 0.0 {
        bail!("--tol 必须大于 0");
    }
    if !(0.0..=1.0).contains(&args.score) {
        bail!("--score 必须在 0~1 之间");
    }
    if args.develop_recipe.is_some() && !args.raw {
        bail!("--develop-recipe 只能在 --raw 下使用");
    }
    let develop_recipe = load_develop_recipe(args.develop_recipe.as_deref())?;

    let (files, mut had_error) = collect_files(&args.paths, args.verbose);
    if args.verbose {
        eprintln!("arw-focus: 找到 {} 个 RAW", files.len());
    }

    let mut detector: Option<Detector> = None;
    let mut stdout = io::stdout().lock();
    for file in files {
        match check_raw(&file, &mut detector, &args, &develop_recipe) {
            Ok(true) => {
                if let Err(e) = writeln!(stdout, "{}", file.display()) {
                    eprintln!("arw-focus: 写标准输出失败：{e}");
                    had_error = true;
                    break;
                }
                if let Err(e) = stdout.flush() {
                    eprintln!("arw-focus: 刷新标准输出失败：{e}");
                    had_error = true;
                    break;
                }
            }
            Ok(false) => {}
            Err(e) => {
                eprintln!("arw-focus: {e:#}");
                had_error = true;
            }
        }
    }

    Ok(if had_error { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(left: [f32; 2], right: [f32; 2]) -> Face {
        Face {
            bbox: [0.; 4],
            score: 0.9,
            kps: [left, right, [0.; 2], [0.; 2], [0.; 2]],
        }
    }

    #[test]
    fn focus_ratio_is_independent_of_preview_size_and_includes_threshold() {
        let faces = [face([0.4, 0.25], [0.5, 0.25])];
        let tol = Args::try_parse_from(["arw-focus", "x.ARW"]).unwrap().tol;
        assert_eq!(tol, 0.18);
        for size in [(1500., 1000.), (6000., 4000.)] {
            for (offset, pass) in [(60, true), (108, true), (109, false)] {
                let point = FocusArea::point(6000, 4000, 2400 - offset, 1000);
                let m = best_focus(&[point], &faces, 1, size).unwrap();
                assert!((m.ratio - offset as f32 / 600.).abs() < 1e-6, "{m:?}");
                assert_eq!(m.passes(tol), pass);
            }
        }
    }

    #[test]
    fn focus_compares_ratios_across_different_af_reference_sizes() {
        let faces = [face([0.4, 0.25], [0.5, 0.25])];
        // 90 / 600 优于 30 / 150，不能直接比较两套参考尺寸中的绝对距离。
        let areas = [
            FocusArea::point(6000, 4000, 2310, 1000),
            FocusArea::point(1500, 1000, 570, 250),
        ];
        let m = best_focus(&areas, &faces, 1, (1500., 1000.)).unwrap();
        assert_eq!((m.idx, m.distance, m.ratio), (0, 90., 0.15));
    }

    #[test]
    fn focus_rotates_both_eyes_back_for_points_and_boxes() {
        // 传感器两眼在 (1500, 1500)、(2250, 2000)，逐项给出旋正后的坐标。
        for (orientation, left, right) in [
            (6, [0.625, 0.25], [0.5, 0.375]),
            (8, [0.375, 0.75], [0.5, 0.625]),
        ] {
            let faces = [face(left, right)];
            let point = FocusArea::point(6000, 4000, 2450, 2000);
            let rect = FocusArea {
                w: 240.,
                h: 60.,
                ..point
            };
            for size in [(1000., 1500.), (4000., 6000.)] {
                let far = best_focus(&[point], &faces, orientation, size).unwrap();
                assert!(!far.passes(0.18));
                let near = best_focus(&[point, rect], &faces, orientation, size).unwrap();
                assert_eq!((near.idx, near.eye, near.distance), (1, right, 80.));
                assert!((near.ratio - 80. / 750_f32.hypot(500.)).abs() < 1e-6);
                assert!(near.passes(0.18));
                let inside = FocusArea { w: 420., ..rect };
                assert_eq!(
                    best_focus(&[inside], &faces, orientation, size)
                        .unwrap()
                        .ratio,
                    0.
                );
            }
        }
    }

    #[test]
    fn focus_filters_tiny_eyes_in_display_pixels_and_skips_invalid_areas() {
        let areas = [
            FocusArea::point(0, 4000, 0, 0),
            FocusArea::point(6000, 4000, 1500, 2000),
        ];
        let faces = [face([0.25, 0.5], [0.375, 0.5])];
        assert!(best_focus(&areas, &faces, 1, (11., 8.)).is_none());
        let m = best_focus(&areas, &faces, 1, (12., 8.)).unwrap();
        assert_eq!((m.idx, m.ratio), (1, 0.));
    }

    #[test]
    fn cli_raw_flags_are_opt_in_and_recipe_requires_raw() {
        let defaults = Args::try_parse_from(["arw-focus", "photo.ARW"]).unwrap();
        assert!(!defaults.raw);
        assert_eq!(defaults.develop_recipe, None);

        let raw = Args::try_parse_from([
            "arw-focus",
            "photo.ARW",
            "--raw",
            "--develop-recipe",
            "develop.json",
        ])
        .unwrap();
        assert!(raw.raw);
        assert_eq!(raw.develop_recipe, Some(PathBuf::from("develop.json")));

        assert!(
            Args::try_parse_from(["arw-focus", "photo.ARW", "--develop-recipe", "develop.json"])
                .is_err()
        );
    }

    #[test]
    fn develop_recipe_reuses_strict_validation() {
        let dir = tempfile::tempdir().unwrap();
        let valid = dir.path().join("valid.json");
        std::fs::write(&valid, r#"{"exposure_ev": 0.3}"#).unwrap();
        let recipe = load_develop_recipe(Some(&valid)).unwrap();
        assert_eq!(recipe.exposure_ev, 0.3);

        let unknown = dir.path().join("unknown.json");
        std::fs::write(&unknown, r#"{"exposure": 1}"#).unwrap();
        assert!(load_develop_recipe(Some(&unknown)).is_err());
        assert!(load_develop_recipe(Some(dir.path())).is_err());
    }

    #[test]
    fn raw_development_failure_is_explicit_and_does_not_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("broken.ARW");
        std::fs::write(&raw, b"not a raw").unwrap();
        let error = load_developed_image(&raw, &DevelopRecipe::default()).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("真实显影 RAW 失败"), "{message}");
        assert!(message.contains("broken.ARW"), "{message}");
    }

    #[test]
    fn raw_flag_does_not_change_input_extension_filter() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.ARW"), b"a").unwrap();
        std::fs::write(dir.path().join("b.CR2"), b"b").unwrap();
        std::fs::write(dir.path().join("c.cr3"), b"c").unwrap();
        std::fs::write(dir.path().join("d.JPG"), b"d").unwrap();
        let (files, had_error) = collect_files(&[dir.path().to_path_buf()], false);
        assert!(!had_error);
        assert_eq!(files.len(), 3);
        assert!(files.iter().all(|path| is_raw(path)));
    }
}
