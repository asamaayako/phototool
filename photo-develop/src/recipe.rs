//! 可复用、可校验的 JSON 显影配方。

use serde::{Deserialize, Deserializer, Serialize};

/// 相对显影调整。所有字段默认都是 `0.0`。
///
/// 这些字段是相对调整量，不是绝对相机参数：例如 `temperature = 0` 表示
/// 保留 rawler 解出的 as-shot 白平衡，并不代表某个 Kelvin 色温。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct DevelopRecipe {
    /// 曝光补偿，单位 EV，范围 `-5.0..=5.0`；在线性光下乘以 `2^EV`。
    pub exposure_ev: f32,
    /// 对比度，范围 `-1.0..=1.0`；围绕显示中灰调整。
    pub contrast: f32,
    /// 高光，范围 `-1.0..=1.0`；负值压暗高光，正值提亮高光。
    pub highlights: f32,
    /// 阴影，范围 `-1.0..=1.0`；正值提亮阴影，负值压暗阴影。
    pub shadows: f32,
    /// 饱和度，范围 `-1.0..=1.0`；`-1` 为灰度，`1` 为两倍色度。
    pub saturation: f32,
    /// 相对冷暖，范围 `-1.0..=1.0`；负值偏冷，正值偏暖，`0` 为 as-shot。
    pub temperature: f32,
    /// 相对绿/品红偏移，范围 `-1.0..=1.0`；负值偏绿，正值偏品红。
    pub tint: f32,
    /// 降噪强度，范围 `0.0..=1.0`；`0` 关闭。
    pub denoise: f32,
    /// 锐化强度，范围 `0.0..=1.0`；`0` 关闭。
    pub sharpen: f32,
}

impl Default for DevelopRecipe {
    fn default() -> Self {
        Self {
            exposure_ev: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            saturation: 0.0,
            temperature: 0.0,
            tint: 0.0,
            denoise: 0.0,
            sharpen: 0.0,
        }
    }
}

impl DevelopRecipe {
    /// 校验所有字段均为有限数且位于文档声明的范围内。
    ///
    /// 反序列化也会调用它；直接构造结构体的调用方同样应先调用此方法。
    pub fn validate(&self) -> Result<(), String> {
        check_finite("exposure_ev", self.exposure_ev)?;
        check_finite("contrast", self.contrast)?;
        check_finite("highlights", self.highlights)?;
        check_finite("shadows", self.shadows)?;
        check_finite("saturation", self.saturation)?;
        check_finite("temperature", self.temperature)?;
        check_finite("tint", self.tint)?;
        check_finite("denoise", self.denoise)?;
        check_finite("sharpen", self.sharpen)?;

        check_range("exposure_ev", self.exposure_ev, -5.0, 5.0)?;
        check_range("contrast", self.contrast, -1.0, 1.0)?;
        check_range("highlights", self.highlights, -1.0, 1.0)?;
        check_range("shadows", self.shadows, -1.0, 1.0)?;
        check_range("saturation", self.saturation, -1.0, 1.0)?;
        check_range("temperature", self.temperature, -1.0, 1.0)?;
        check_range("tint", self.tint, -1.0, 1.0)?;
        check_range("denoise", self.denoise, 0.0, 1.0)?;
        check_range("sharpen", self.sharpen, 0.0, 1.0)?;
        Ok(())
    }

    /// 从严格 JSON 解析；缺省字段使用默认值。
    pub fn from_json_str(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

fn check_finite(name: &str, value: f32) -> Result<(), String> {
    if !value.is_finite() {
        return Err(format!("配方字段 {name} 必须是有限数，实际为 {value}"));
    }
    Ok(())
}

fn check_range(name: &str, value: f32, min: f32, max: f32) -> Result<(), String> {
    if !(min..=max).contains(&value) {
        return Err(format!(
            "配方字段 {name} 超出范围 {min}..={max}，实际为 {value}"
        ));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RecipeData {
    exposure_ev: f32,
    contrast: f32,
    highlights: f32,
    shadows: f32,
    saturation: f32,
    temperature: f32,
    tint: f32,
    denoise: f32,
    sharpen: f32,
}

impl Default for RecipeData {
    fn default() -> Self {
        Self::from(DevelopRecipe::default())
    }
}

impl From<DevelopRecipe> for RecipeData {
    fn from(recipe: DevelopRecipe) -> Self {
        Self {
            exposure_ev: recipe.exposure_ev,
            contrast: recipe.contrast,
            highlights: recipe.highlights,
            shadows: recipe.shadows,
            saturation: recipe.saturation,
            temperature: recipe.temperature,
            tint: recipe.tint,
            denoise: recipe.denoise,
            sharpen: recipe.sharpen,
        }
    }
}

impl From<RecipeData> for DevelopRecipe {
    fn from(data: RecipeData) -> Self {
        Self {
            exposure_ev: data.exposure_ev,
            contrast: data.contrast,
            highlights: data.highlights,
            shadows: data.shadows,
            saturation: data.saturation,
            temperature: data.temperature,
            tint: data.tint,
            denoise: data.denoise,
            sharpen: data.sharpen,
        }
    }
}

impl<'de> Deserialize<'de> for DevelopRecipe {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let data = RecipeData::deserialize(deserializer)?;
        let recipe = Self::from(data);
        recipe.validate().map_err(serde::de::Error::custom)?;
        Ok(recipe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_all_zero() {
        let recipe = DevelopRecipe::default();
        assert_eq!(
            recipe,
            DevelopRecipe {
                exposure_ev: 0.0,
                contrast: 0.0,
                highlights: 0.0,
                shadows: 0.0,
                saturation: 0.0,
                temperature: 0.0,
                tint: 0.0,
                denoise: 0.0,
                sharpen: 0.0,
            }
        );
        assert!(recipe.validate().is_ok());
    }

    #[test]
    fn missing_fields_use_defaults_and_roundtrip() {
        let recipe: DevelopRecipe = serde_json::from_str(r#"{"exposure_ev": 1.25}"#).unwrap();
        assert_eq!(recipe.exposure_ev, 1.25);
        assert_eq!(recipe.contrast, 0.0);
        assert_eq!(recipe.sharpen, 0.0);

        let json = serde_json::to_string(&recipe).unwrap();
        let parsed: DevelopRecipe = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, recipe);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let error = serde_json::from_str::<DevelopRecipe>(r#"{"exposure": 1}"#).unwrap_err();
        assert!(error.to_string().contains("unknown field"), "{error}");
    }

    #[test]
    fn out_of_range_fields_are_rejected() {
        for json in [
            r#"{"exposure_ev": 5.1}"#,
            r#"{"contrast": -1.1}"#,
            r#"{"highlights": 2}"#,
            r#"{"shadows": -2}"#,
            r#"{"saturation": 1.5}"#,
            r#"{"temperature": -1.5}"#,
            r#"{"tint": 2}"#,
            r#"{"denoise": -0.1}"#,
            r#"{"sharpen": 1.1}"#,
        ] {
            assert!(
                serde_json::from_str::<DevelopRecipe>(json).is_err(),
                "should reject {json}"
            );
        }
    }

    #[test]
    fn non_finite_values_are_rejected() {
        assert!(serde_json::from_str::<DevelopRecipe>(r#"{"exposure_ev": 1e400}"#).is_err());

        for recipe in [
            DevelopRecipe {
                exposure_ev: f32::NAN,
                ..DevelopRecipe::default()
            },
            DevelopRecipe {
                denoise: f32::INFINITY,
                ..DevelopRecipe::default()
            },
        ] {
            assert!(recipe.validate().is_err());
        }
    }

    #[test]
    fn range_boundaries_are_accepted() {
        let json = r#"{
            "exposure_ev": 5,
            "contrast": -1,
            "highlights": 1,
            "shadows": -1,
            "saturation": 1,
            "temperature": -1,
            "tint": 1,
            "denoise": 0,
            "sharpen": 1
        }"#;
        assert!(serde_json::from_str::<DevelopRecipe>(json).is_ok());
    }
}
