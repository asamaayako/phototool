//! SCRFD-10G 人脸检测（CPU，ONNX Runtime）。
//! 输出只保留归一化坐标（相对显示空间整图）的人脸框与五点关键点。

use anyhow::{Context, Result, bail};
use image::DynamicImage;
use image::imageops::FilterType;
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

/// 默认内嵌模型：InsightFace buffalo_l 的 det_10g.onnx
pub const DEFAULT_MODEL: &[u8] = include_bytes!("../models/det_10g.onnx");

pub const MAX_SIDE: f32 = 1280.0;

#[derive(Debug, Clone)]
pub struct Face {
    /// [x1, y1, x2, y2] 归一化（显示空间）
    pub bbox: [f32; 4],
    pub score: f32,
    /// 5 点关键点，归一化（显示空间）：左眼、右眼、鼻尖、左嘴角、右嘴角
    pub kps: [[f32; 2]; 5],
}

pub struct Detector {
    session: Session,
    _env: Environment,
}

impl Detector {
    /// `model` 为 None 时使用内嵌模型。
    pub fn new(model: Option<&[u8]>) -> Result<Self> {
        let env = ort::init().build().context("初始化 onnxruntime 环境")?;
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(8);
        let mut builder = Session::builder(&env)?
            // ort 2.0 默认 MaxEfficiency：macOS 上会自动挂 CoreML EP，但 SCRFD 的动态输出形状会被 CoreML 拒绝；
            // PreferCPU 不会自动注册任何加速 EP，再显式指定 CPU
            .with_auto_device(ort::session::builder::AutoDevicePolicy::PreferCPU)
            .map_err(|e| anyhow::anyhow!("设置 onnxruntime 设备策略失败：{e}"))?
            .with_execution_providers([ort::ep::CPU::default().build()])
            .map_err(|e| anyhow::anyhow!("设置 onnxruntime 执行提供器失败：{e}"))?
            .with_intra_threads(threads)
            .map_err(|e| anyhow::anyhow!("设置 onnxruntime 线程数失败：{e}"))?;
        let session = builder
            .commit_from_memory(model.unwrap_or(DEFAULT_MODEL))
            .context("加载 SCRFD ONNX 模型")?;
        Ok(Self { session, _env: env })
    }

    /// 在已经摆正的图像上做 SCRFD 推理。
    /// 返回的所有坐标都以原图宽高归一化到 [0,1]（padding 区域不计入）。
    pub fn detect(&mut self, img: &DynamicImage, score_threshold: f32) -> Result<Vec<Face>> {
        let orig_w = img.width();
        let orig_h = img.height();
        if orig_w == 0 || orig_h == 0 {
            bail!("空图像");
        }
        let max_side = orig_w.max(orig_h) as f32;
        let scale = MAX_SIDE / max_side;
        let gw = ((orig_w as f32 * scale).round() as usize).max(1);
        let gh = ((orig_h as f32 * scale).round() as usize).max(1);
        let pad_w = gw.next_multiple_of(32);
        let pad_h = gh.next_multiple_of(32);

        let resized = img
            .resize_exact(gw as u32, gh as u32, FilterType::Triangle)
            .to_rgb8();

        // SCRFD 预处理：RGB、NCHW、mean=127.5 std=128；padding 是黑色（归一化后为 -0.99609375）
        let pad_val = (0.0 - 127.5) / 128.0;
        let plane = pad_h * pad_w;
        let mut data = vec![pad_val; 3 * plane];
        for (x, y, px) in resized.enumerate_pixels() {
            let idx = y as usize * pad_w + x as usize;
            data[idx] = (px[0] as f32 - 127.5) / 128.0;
            data[plane + idx] = (px[1] as f32 - 127.5) / 128.0;
            data[2 * plane + idx] = (px[2] as f32 - 127.5) / 128.0;
        }

        let input =
            Tensor::from_array(([1usize, 3, pad_h, pad_w], data)).context("构造 SCRFD 输入张量")?;
        let outputs = self
            .session
            .run(ort::inputs![input])
            .context("SCRFD 推理失败")?;

        if outputs.len() < 9 {
            bail!("SCRFD 输出数量异常：{}（预期 9）", outputs.len());
        }

        let mut candidates: Vec<Face> = Vec::new();
        for (idx, stride) in [8usize, 16usize, 32usize].into_iter().enumerate() {
            let (_, scores) = outputs[idx].try_extract_tensor::<f32>()?;
            let (_, bboxes) = outputs[idx + 3].try_extract_tensor::<f32>()?;
            let (_, kpss) = outputs[idx + 6].try_extract_tensor::<f32>()?;

            let fh = pad_h / stride;
            let fw = pad_w / stride;
            let n_anchor = fh * fw * 2;
            if scores.len() != n_anchor
                || bboxes.len() != n_anchor * 4
                || kpss.len() != n_anchor * 10
            {
                continue;
            }

            let s = stride as f32;
            for j in 0..n_anchor {
                let score = scores[j];
                if score < score_threshold {
                    continue;
                }
                let cell = j / 2;
                let gx = (cell % fw) as f32 * s;
                let gy = (cell / fw) as f32 * s;

                let b = &bboxes[j * 4..j * 4 + 4];
                let mut x1 = gx - b[0] * s;
                let mut y1 = gy - b[1] * s;
                let mut x2 = gx + b[2] * s;
                let mut y2 = gy + b[3] * s;
                x1 = x1.clamp(0.0, pad_w as f32);
                y1 = y1.clamp(0.0, pad_h as f32);
                x2 = x2.clamp(0.0, pad_w as f32);
                y2 = y2.clamp(0.0, pad_h as f32);
                if x2 <= x1 || y2 <= y1 {
                    continue;
                }

                let k = &kpss[j * 10..j * 10 + 10];
                let mut kps = [[0f32; 2]; 5];
                for (n, slot) in kps.iter_mut().enumerate() {
                    slot[0] = gx + k[n * 2] * s;
                    slot[1] = gy + k[n * 2 + 1] * s;
                }

                // chip 坐标 -> 归一化（相对未加 padding 的缩放图尺寸）
                let norm = |p: [f32; 2]| -> [f32; 2] { [p[0] / gw as f32, p[1] / gh as f32] };
                let mut box_n = [0f32; 4];
                box_n[0] = x1 / gw as f32;
                box_n[1] = y1 / gh as f32;
                box_n[2] = x2 / gw as f32;
                box_n[3] = y2 / gh as f32;
                for kp in kps.iter_mut() {
                    *kp = norm(*kp);
                }

                candidates.push(Face {
                    bbox: box_n,
                    score,
                    kps,
                });
            }
        }

        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut kept: Vec<Face> = Vec::new();
        for c in candidates {
            if kept.iter().all(|k| iou(&k.bbox, &c.bbox) <= 0.4) {
                kept.push(c);
            }
        }
        Ok(kept)
    }
}

fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let ix1 = a[0].max(b[0]);
    let iy1 = a[1].max(b[1]);
    let ix2 = a[2].min(b[2]);
    let iy2 = a[3].min(b[3]);
    let iw = (ix2 - ix1).max(0.0);
    let ih = (iy2 - iy1).max(0.0);
    let inter = iw * ih;
    if inter <= 0.0 {
        return 0.0;
    }
    let area_a = (a[2] - a[0]).max(0.0) * (a[3] - a[1]).max(0.0);
    let area_b = (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0);
    inter / (area_a + area_b - inter)
}
