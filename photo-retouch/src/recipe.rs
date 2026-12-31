//! 可回放的修图配方。
//!
//! `--save-recipe` 写出的 sidecar 固定包含 `version`、`source`、`develop`、
//! `alpha`、`beauty`、`eyes`、`background`、`auto`，仅在禁用人脸白平衡时
//! 额外写入 `face_wb: false`。当前写入版本 2，同时兼容 version 1。

use std::path::PathBuf;

use photo_develop::DevelopRecipe;
use serde::{Deserialize, Serialize};

/// 当前修图配方格式版本。新写入固定为 2；读取仍接受 1。
pub const RECIPE_VERSION: u32 = 2;
const MIN_RECIPE_VERSION: u32 = 1;

fn default_face_wb() -> bool {
    true
}

fn is_enabled(value: &bool) -> bool {
    *value
}

/// 一次成功 JPEG 输出对应的无损参数化配方。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetouchRecipe {
    /// 配方格式版本；当前写入 2，读取兼容 1。
    pub version: u32,
    /// 实际用于检测、评分和最终修图的输入路径。
    pub source: PathBuf,
    /// `--raw` 时记录完整显影配方；未使用真实 RAW 时为 null。
    pub develop: Option<DevelopRecipe>,
    /// 最终使用的全局 auto 强度。
    pub alpha: f32,
    /// 基础美颜强度。
    pub beauty: f32,
    /// 是否启用人脸白平衡。旧配方默认开启，开启时保持原有 JSON 格式。
    #[serde(default = "default_face_wb", skip_serializing_if = "is_enabled")]
    pub face_wb: bool,
    /// 眼睛柔和提亮强度；version 1 缺少该字段时按 0.0。
    #[serde(default)]
    pub eyes: f32,
    /// 人像周围背景压暗强度；version 1 缺少该字段时按 0.0。
    #[serde(default)]
    pub background: f32,
    /// true 表示 alpha 由 NIMA 自动选择，false 表示 `--alpha` 手动固定。
    pub auto: bool,
}

impl RetouchRecipe {
    /// 从严格 JSON 解析并校验版本与参数范围。
    pub fn from_json_str(json: &str) -> std::result::Result<Self, String> {
        let recipe: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        recipe.validate()?;
        Ok(recipe)
    }

    /// 序列化为便于人工编辑和提取 `develop` 的 JSON。
    pub fn to_json_pretty(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }

    /// 校验格式版本以及 alpha/beauty/eyes/background/develop 参数。
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !(MIN_RECIPE_VERSION..=RECIPE_VERSION).contains(&self.version) {
            return Err(format!(
                "不支持的修图配方版本 {}，当前支持 {MIN_RECIPE_VERSION}..={RECIPE_VERSION}",
                self.version
            ));
        }
        for (name, value) in [
            ("alpha", self.alpha),
            ("beauty", self.beauty),
            ("eyes", self.eyes),
            ("background", self.background),
        ] {
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err(format!("修图配方 {name} 必须在 0.0..=1.0 之间：{value}"));
            }
        }
        if let Some(develop) = &self.develop {
            develop.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_keeps_all_fields() {
        let recipe = RetouchRecipe {
            version: RECIPE_VERSION,
            source: PathBuf::from("picked/DSC00298.ARW"),
            develop: Some(DevelopRecipe {
                exposure_ev: 0.3,
                sharpen: 0.2,
                ..DevelopRecipe::default()
            }),
            alpha: 0.75,
            beauty: 0.5,
            face_wb: false,
            eyes: 0.35,
            background: 0.25,
            auto: true,
        };
        let json = recipe.to_json_pretty().unwrap();
        let parsed = RetouchRecipe::from_json_str(&json).unwrap();
        assert_eq!(parsed, recipe);
        assert!(json.contains("\"face_wb\": false"));
        assert!(json.contains("\"version\": 2"));
        assert!(json.contains("\"exposure_ev\": 0.3"));
    }

    #[test]
    fn non_raw_recipe_uses_null_develop() {
        let recipe = RetouchRecipe {
            version: RECIPE_VERSION,
            source: PathBuf::from("picked/DSC00298.JPG"),
            develop: None,
            alpha: 0.5,
            beauty: 0.0,
            face_wb: true,
            eyes: 0.0,
            background: 0.0,
            auto: false,
        };
        let json = recipe.to_json_pretty().unwrap();
        assert!(json.contains("\"develop\": null"));
        assert!(!json.contains("face_wb"));
        assert_eq!(RetouchRecipe::from_json_str(&json).unwrap(), recipe);
    }

    #[test]
    fn rejects_unknown_fields_and_bad_values() {
        let base = r#"{
            "version": 1,
            "source": "a.jpg",
            "develop": null,
            "alpha": 0.5,
            "beauty": 0.5,
            "auto": false
        }"#;
        let v1 = RetouchRecipe::from_json_str(base).unwrap();
        assert_eq!(v1.version, 1);
        assert!(v1.face_wb);
        assert_eq!(v1.eyes, 0.0);
        assert_eq!(v1.background, 0.0);
        assert!(
            RetouchRecipe::from_json_str(&base.replace("\"version\": 1", "\"version\": 2")).is_ok()
        );

        let unknown = base.replace('}', "    ,\"extra\": 1\n}");
        assert!(RetouchRecipe::from_json_str(&unknown).is_err());

        let version = base.replace("\"version\": 1", "\"version\": 3");
        assert!(RetouchRecipe::from_json_str(&version).is_err());

        let alpha = base.replace("\"alpha\": 0.5", "\"alpha\": 1.5");
        assert!(RetouchRecipe::from_json_str(&alpha).is_err());

        let eyes = base.replace("\"auto\": false", "\"eyes\": 1.5, \"auto\": false");
        assert!(RetouchRecipe::from_json_str(&eyes).is_err());

        let background = base.replace("\"auto\": false", "\"background\": -0.1, \"auto\": false");
        assert!(RetouchRecipe::from_json_str(&background).is_err());

        let bad_develop = base.replace("\"develop\": null", "\"develop\": {\"exposure_ev\": 9}");
        assert!(RetouchRecipe::from_json_str(&bad_develop).is_err());

        let unknown_develop = base.replace("\"develop\": null", "\"develop\": {\"exposure\": 1}");
        assert!(RetouchRecipe::from_json_str(&unknown_develop).is_err());
    }
}
