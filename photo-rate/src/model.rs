//! NIMA MobileNet 美学评分（CPU，ONNX Runtime）。

use anyhow::{Context, Result, bail};
use image::DynamicImage;
use image::imageops::{self, FilterType};
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::AutoDevicePolicy;
use ort::value::Tensor;

/// NIMA 的固定输入边长。
pub const SIDE: usize = 224;

/// 默认内嵌模型：OpenShoot 里的 NIMA MobileNet（1..10 分，10 个概率）。
pub const DEFAULT_MODEL: &[u8] = include_bytes!("../models/nima_mobilenet_aesthetic.onnx");

/// 一次推理的原始结果。
pub struct NimaScore {
    /// 按 (1..=10) 加权后的期望分。
    pub score: f32,
    /// 模型原始输出之和；用于确认输出已经是 softmax 概率。
    pub raw_sum: f32,
    /// 是否直接把原始输出当作概率（而不是再做一次 softmax）。
    pub raw_is_probabilities: bool,
}

pub struct AestheticModel {
    session: Session,
    _env: Environment,
}

impl AestheticModel {
    /// `model` 为 None 时使用内嵌模型。
    pub fn new(model: Option<&[u8]>) -> Result<Self> {
        let env = ort::init().build().context("初始化 onnxruntime 环境")?;
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(8);
        let mut builder = Session::builder(&env)?
            .with_auto_device(AutoDevicePolicy::PreferCPU)
            .map_err(|e| anyhow::anyhow!("设置 onnxruntime 设备策略失败：{e}"))?
            .with_execution_providers([ort::ep::CPU::default().build()])
            .map_err(|e| anyhow::anyhow!("设置 onnxruntime 执行提供器失败：{e}"))?
            .with_intra_threads(threads)
            .map_err(|e| anyhow::anyhow!("设置 onnxruntime 线程数失败：{e}"))?;
        let session = builder
            .commit_from_memory(model.unwrap_or(DEFAULT_MODEL))
            .context("加载 NIMA ONNX 模型")?;
        Ok(Self { session, _env: env })
    }

    /// 给已经摆正的图像打 1..=10 分。
    pub fn score(&mut self, img: &DynamicImage) -> Result<NimaScore> {
        if img.width() == 0 || img.height() == 0 {
            bail!("空图像");
        }
        // NIMA 官方 MobileNet 预处理：直接缩到 224x224，RGB 平面转 NHWC，
        // 像素值 x/127.5 - 1，落在 [-1, 1]。
        let rgb = img.to_rgb8();
        let resized = imageops::resize(&rgb, SIDE as u32, SIDE as u32, FilterType::Triangle);
        let mut data = Vec::with_capacity(SIDE * SIDE * 3);
        for p in resized.pixels() {
            data.push(p[0] as f32 / 127.5 - 1.0);
            data.push(p[1] as f32 / 127.5 - 1.0);
            data.push(p[2] as f32 / 127.5 - 1.0);
        }
        let input =
            Tensor::from_array(([1usize, SIDE, SIDE, 3], data)).context("构造 NIMA 输入张量")?;
        let outputs = self
            .session
            .run(ort::inputs![input])
            .context("NIMA 推理失败")?;
        let (_, values) = outputs[0]
            .try_extract_tensor::<f32>()
            .context("读取 NIMA 输出失败")?;
        if values.len() != 10 {
            bail!(
                "NIMA 输出维度异常：期望 10 个分数，实际 {} 个",
                values.len()
            );
        }
        if values.iter().any(|v| !v.is_finite()) {
            bail!("NIMA 输出包含非有限值");
        }
        let raw_sum: f32 = values.iter().sum();
        // 官方 NIMA 模型自带 Softmax；如果模型换成输出 logits 的版本，
        // 这里退化为自己做一次 softmax。
        let raw_is_probabilities = values.iter().all(|v| *v >= 0.0) && (raw_sum - 1.0).abs() < 0.05;
        let probs = if raw_is_probabilities {
            values.to_vec()
        } else {
            softmax(values)
        };
        let score = probs
            .iter()
            .enumerate()
            .map(|(i, p)| (i as f32 + 1.0) * p)
            .sum::<f32>();
        if !score.is_finite() {
            bail!("NIMA 分数不是有限值");
        }
        Ok(NimaScore {
            score,
            raw_sum,
            raw_is_probabilities,
        })
    }
}

fn softmax(values: &[f32]) -> Vec<f32> {
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let exp: Vec<f32> = values.iter().map(|v| (v - max).exp()).collect();
    let sum: f32 = exp.iter().sum();
    if sum > 0.0 && sum.is_finite() {
        exp.into_iter().map(|v| v / sum).collect()
    } else {
        vec![1.0 / values.len() as f32; values.len()]
    }
}
