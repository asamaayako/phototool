use std::fs;
use std::path::PathBuf;

use cp_dedup::CopyOutcome;
use eframe::egui::{Context, FontData, FontFamily, FontInsert, FontPriority, InsertFontFamily};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    ZhCn,
    English,
}

impl Lang {
    pub const ALL: [Self; 2] = [Self::ZhCn, Self::English];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ZhCn => "中文",
            Self::English => "English",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    LanguageLabel,
    CjkFontWarning,
    AppTitle,
    EmptyManifestCount,
    AdjustAfter,
    Adjust,
    Liquify,
    Heal,
    BrushRadius,
    BrushStrength,
    UndoStroke,
    ResetLiquify,
    ResetHeal,
    BrushHint,
    HealHint,
    NoBrushPreview,
    LiquifyViewHint,
    Exposure,
    Contrast,
    Saturation,
    Temperature,
    Tint,
    Sharpness,
    Reset,
    ScoreAfter,
    AdjustedNima,
    PhotoRate,
    NoCurrentScore,
    NoItemsManifest,
    Item,
    Accepted,
    Rejected,
    Remaining,
    AcceptedEarlier,
    CurrentAccepted,
    CurrentRejected,
    Source,
    Target,
    NullValue,
    Status,
    Error,
    TargetError,
    Manifest,
    Recipe,
    RecipeFile,
    Zoom,
    Fit,
    WheelZoomPan,
    Before,
    AfterThumbnail,
    NoImage,
    Refresh,
    OutputDirectory,
    Prev,
    Next,
    Export,
    Reject,
    LastExport,
    CancellingClosing,
    RefreshFailed,
    WorkerStoppedUnexpected,
    WorkerStopped,
    PreviousVersion,
    Nima,
    Alpha,
    Beauty,
    Eyes,
    Background,
    Faces,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct I18n {
    pub lang: Lang,
}

impl I18n {
    pub const fn new(lang: Lang) -> Self {
        Self { lang }
    }

    pub const fn text(self, key: Key) -> &'static str {
        translate(self.lang, key)
    }

    pub fn item(self, index: usize, total: usize, id: &str) -> String {
        match self.lang {
            Lang::ZhCn => format!("项目 {index} / {total}（ID {id}）"),
            Lang::English => format!("Item {index} / {total}  (id {id})"),
        }
    }

    pub fn counts(self, accepted: usize, rejected: usize, remaining: usize) -> String {
        match self.lang {
            Lang::ZhCn => format!(
                "{} {accepted}  {} {rejected}  {} {remaining}",
                self.text(Key::Accepted),
                self.text(Key::Rejected),
                self.text(Key::Remaining)
            ),
            Lang::English => format!(
                "{} {accepted}  {} {rejected}  {} {remaining}",
                self.text(Key::Accepted),
                self.text(Key::Rejected),
                self.text(Key::Remaining)
            ),
        }
    }

    pub fn manifest_scores(
        self,
        nima_before: &str,
        nima_after: &str,
        photo_rate_before: &str,
        photo_rate_after: &str,
    ) -> String {
        match self.lang {
            Lang::ZhCn => format!(
                "{}（before → after）    NIMA：{nima_before} → {nima_after}    photo-rate：{photo_rate_before} → {photo_rate_after}",
                self.text(Key::Manifest)
            ),
            Lang::English => format!(
                "Manifest (before -> after)    NIMA: {nima_before} -> {nima_after}    photo-rate: {photo_rate_before} -> {photo_rate_after}"
            ),
        }
    }

    pub fn recipe_summary(
        self,
        alpha: &str,
        beauty: &str,
        eyes: &str,
        background: &str,
        faces: &str,
        auto: &str,
    ) -> String {
        format!(
            "{}={alpha} {}={beauty} {}={eyes} {}={background} {}={faces} {}={auto}",
            self.text(Key::Alpha),
            self.text(Key::Beauty),
            self.text(Key::Eyes),
            self.text(Key::Background),
            self.text(Key::Faces),
            self.text(Key::Auto)
        )
    }

    pub fn zoom(self, zoom: f32) -> String {
        match self.lang {
            Lang::ZhCn => format!("缩放：{zoom:.2}x"),
            Lang::English => format!("Zoom: {zoom:.2}x"),
        }
    }

    pub fn busy(self, label: &str) -> String {
        format!("{label}...")
    }

    pub fn adjusted_nima(self, raw: f32) -> String {
        match self.lang {
            Lang::ZhCn => format!("调整后 NIMA  {raw:.3}"),
            Lang::English => format!("Adjusted NIMA  {raw:.3}"),
        }
    }

    pub fn photo_rate_score(self, value: f32) -> String {
        format!("photo-rate  {value:.2} / 10")
    }

    pub fn previous_version(self, id: &str, detail: String) -> String {
        match self.lang {
            Lang::ZhCn => format!("项目 {id}（之前的版本）：{detail}"),
            Lang::English => format!("Item {id} (previous version): {detail}"),
        }
    }

    pub fn completion_score(self, raw: f32) -> String {
        format!("{} {raw:.3}", self.text(Key::Nima))
    }

    pub fn copy_outcome(self, outcome: CopyOutcome) -> &'static str {
        match (self.lang, outcome) {
            (Lang::ZhCn, CopyOutcome::Copied) => "已复制",
            (Lang::ZhCn, CopyOutcome::Skipped) => "已跳过",
            (Lang::English, CopyOutcome::Copied) => "Copied",
            (Lang::English, CopyOutcome::Skipped) => "Skipped",
        }
    }

    pub fn completion_export(self, outcome: CopyOutcome, path: &str) -> String {
        format!("{}  {path}", self.copy_outcome(outcome))
    }

    pub fn refresh_failed(self, detail: &str) -> String {
        format!("{}：{detail}", self.text(Key::RefreshFailed))
    }
}

impl Default for I18n {
    fn default() -> Self {
        Self::new(Lang::default())
    }
}

pub const fn translate(lang: Lang, key: Key) -> &'static str {
    match (lang, key) {
        (Lang::ZhCn, Key::LanguageLabel) => "语言 / Language",
        (Lang::English, Key::LanguageLabel) => "语言 / Language",
        (Lang::ZhCn, Key::CjkFontWarning) => {
            "未找到中文字体，中文可能显示为方框。请安装系统中文字体后重启。 / No CJK system font was found."
        }
        (Lang::English, Key::CjkFontWarning) => {
            "No CJK system font was found. Chinese text may appear as boxes. Install a system CJK font and restart."
        }
        (Lang::ZhCn, Key::AppTitle) => "photo-review",
        (Lang::English, Key::AppTitle) => "photo-review",
        (Lang::ZhCn, Key::EmptyManifestCount) => "0 / 0",
        (Lang::English, Key::EmptyManifestCount) => "0 / 0",
        (Lang::ZhCn, Key::AdjustAfter) => "调整 after",
        (Lang::English, Key::AdjustAfter) => "Adjust after",
        (Lang::ZhCn, Key::Adjust) => "调整",
        (Lang::English, Key::Adjust) => "Adjust",
        (Lang::ZhCn, Key::Liquify) => "液化",
        (Lang::English, Key::Liquify) => "Liquify",
        (Lang::ZhCn, Key::Heal) => "修复",
        (Lang::English, Key::Heal) => "Heal",
        (Lang::ZhCn, Key::BrushRadius) => "画笔半径（相对长边）",
        (Lang::English, Key::BrushRadius) => "Brush radius (% of long edge)",
        (Lang::ZhCn, Key::BrushStrength) => "画笔强度",
        (Lang::English, Key::BrushStrength) => "Brush strength",
        (Lang::ZhCn, Key::UndoStroke) => "撤销上一笔",
        (Lang::English, Key::UndoStroke) => "Undo stroke",
        (Lang::ZhCn, Key::ResetLiquify) => "重置液化",
        (Lang::English, Key::ResetLiquify) => "Reset Liquify",
        (Lang::ZhCn, Key::ResetHeal) => "重置修复",
        (Lang::English, Key::ResetHeal) => "Reset Heal",
        (Lang::ZhCn, Key::BrushHint) => {
            "在调整后图像上按住左键拖动，沿拖动方向推移像素。松开左键完成一笔。"
        }
        (Lang::English, Key::BrushHint) => {
            "Left-drag on After to push pixels. Release to finish one stroke."
        }
        (Lang::ZhCn, Key::HealHint) => {
            "在调整后图像上左键单击或涂抹污点，用周围纹理修复。松开左键完成一笔。"
        }
        (Lang::English, Key::HealHint) => {
            "Left-click or drag over a spot on After to heal it with nearby texture. Release to finish one stroke."
        }
        (Lang::ZhCn, Key::NoBrushPreview) => "缺少调整后预览，无法使用画笔。",
        (Lang::English, Key::NoBrushPreview) => "The brush requires an After preview.",
        (Lang::ZhCn, Key::LiquifyViewHint) => "滚轮缩放，右键或中键拖动平移（两侧同步）",
        (Lang::English, Key::LiquifyViewHint) => {
            "Wheel to zoom, right- or middle-drag to pan both images"
        }
        (Lang::ZhCn, Key::Exposure) => "曝光（EV）",
        (Lang::English, Key::Exposure) => "Exposure (EV)",
        (Lang::ZhCn, Key::Contrast) => "对比度",
        (Lang::English, Key::Contrast) => "Contrast",
        (Lang::ZhCn, Key::Saturation) => "饱和度",
        (Lang::English, Key::Saturation) => "Saturation",
        (Lang::ZhCn, Key::Temperature) => "色温（冷 → 暖）",
        (Lang::English, Key::Temperature) => "Temperature (cool to warm)",
        (Lang::ZhCn, Key::Tint) => "色调（绿 → 品红）",
        (Lang::English, Key::Tint) => "Tint (green to magenta)",
        (Lang::ZhCn, Key::Sharpness) => "锐度",
        (Lang::English, Key::Sharpness) => "Sharpness",
        (Lang::ZhCn, Key::Reset) => "重置",
        (Lang::English, Key::Reset) => "Reset",
        (Lang::ZhCn, Key::ScoreAfter) => "评分 after",
        (Lang::English, Key::ScoreAfter) => "Score after",
        (Lang::ZhCn, Key::AdjustedNima) => "调整后 NIMA",
        (Lang::English, Key::AdjustedNima) => "Adjusted NIMA",
        (Lang::ZhCn, Key::PhotoRate) => "photo-rate",
        (Lang::English, Key::PhotoRate) => "photo-rate",
        (Lang::ZhCn, Key::NoCurrentScore) => "调整后的 after 尚无当前分数",
        (Lang::English, Key::NoCurrentScore) => "Adjusted after has no current score",
        (Lang::ZhCn, Key::NoItemsManifest) => "manifest 中没有项目。",
        (Lang::English, Key::NoItemsManifest) => "No items in manifest.",
        (Lang::ZhCn, Key::Item) => "项目",
        (Lang::English, Key::Item) => "Item",
        (Lang::ZhCn, Key::Accepted) => "已接受",
        (Lang::English, Key::Accepted) => "Accepted",
        (Lang::ZhCn, Key::Rejected) => "已拒绝",
        (Lang::English, Key::Rejected) => "Rejected",
        (Lang::ZhCn, Key::Remaining) => "剩余",
        (Lang::English, Key::Remaining) => "Remaining",
        (Lang::ZhCn, Key::AcceptedEarlier) => "之前已接受，当前未导出",
        (Lang::English, Key::AcceptedEarlier) => "Accepted earlier - export not current",
        (Lang::ZhCn, Key::CurrentAccepted) => "当前：已接受",
        (Lang::English, Key::CurrentAccepted) => "Current: accepted",
        (Lang::ZhCn, Key::CurrentRejected) => "当前：已拒绝",
        (Lang::English, Key::CurrentRejected) => "Current: rejected",
        (Lang::ZhCn, Key::Source) => "来源",
        (Lang::English, Key::Source) => "source",
        (Lang::ZhCn, Key::Target) => "目标",
        (Lang::English, Key::Target) => "target",
        (Lang::ZhCn, Key::NullValue) => "<null>",
        (Lang::English, Key::NullValue) => "<null>",
        (Lang::ZhCn, Key::Status) => "状态",
        (Lang::English, Key::Status) => "status",
        (Lang::ZhCn, Key::Error) => "错误",
        (Lang::English, Key::Error) => "error",
        (Lang::ZhCn, Key::TargetError) => "目标错误",
        (Lang::English, Key::TargetError) => "target error",
        (Lang::ZhCn, Key::Manifest) => "清单",
        (Lang::English, Key::Manifest) => "Manifest",
        (Lang::ZhCn, Key::Recipe) => "配方",
        (Lang::English, Key::Recipe) => "Recipe",
        (Lang::ZhCn, Key::RecipeFile) => "配方文件",
        (Lang::English, Key::RecipeFile) => "recipe file",
        (Lang::ZhCn, Key::Zoom) => "缩放",
        (Lang::English, Key::Zoom) => "Zoom",
        (Lang::ZhCn, Key::Fit) => "适合窗口",
        (Lang::English, Key::Fit) => "Fit",
        (Lang::ZhCn, Key::WheelZoomPan) => "滚轮：缩放，拖动：平移（两侧同步）",
        (Lang::English, Key::WheelZoomPan) => "wheel: zoom, drag: pan (both sides)",
        (Lang::ZhCn, Key::Before) => "调整前",
        (Lang::English, Key::Before) => "Before",
        (Lang::ZhCn, Key::AfterThumbnail) => "调整后 - 缩略图预览",
        (Lang::English, Key::AfterThumbnail) => "After - thumbnail preview",
        (Lang::ZhCn, Key::NoImage) => "没有图像",
        (Lang::English, Key::NoImage) => "No image",
        (Lang::ZhCn, Key::Refresh) => "刷新（F5）",
        (Lang::English, Key::Refresh) => "Refresh (F5)",
        (Lang::ZhCn, Key::OutputDirectory) => "输出目录",
        (Lang::English, Key::OutputDirectory) => "Output directory",
        (Lang::ZhCn, Key::Prev) => "上一个",
        (Lang::English, Key::Prev) => "Prev",
        (Lang::ZhCn, Key::Next) => "下一个",
        (Lang::English, Key::Next) => "Next",
        (Lang::ZhCn, Key::Export) => "导出（A）",
        (Lang::English, Key::Export) => "Export (A)",
        (Lang::ZhCn, Key::Reject) => "拒绝（R）",
        (Lang::English, Key::Reject) => "Reject (R)",
        (Lang::ZhCn, Key::LastExport) => "上次导出",
        (Lang::English, Key::LastExport) => "Last export",
        (Lang::ZhCn, Key::CancellingClosing) => "正在取消并关闭",
        (Lang::English, Key::CancellingClosing) => "Cancelling and closing",
        (Lang::ZhCn, Key::RefreshFailed) => "刷新失败",
        (Lang::English, Key::RefreshFailed) => "Refresh failed",
        (Lang::ZhCn, Key::WorkerStoppedUnexpected) => "图像工作线程意外停止",
        (Lang::English, Key::WorkerStoppedUnexpected) => "Image worker stopped unexpectedly",
        (Lang::ZhCn, Key::WorkerStopped) => "图像工作线程已停止",
        (Lang::English, Key::WorkerStopped) => "Image worker stopped",
        (Lang::ZhCn, Key::PreviousVersion) => "之前的版本",
        (Lang::English, Key::PreviousVersion) => "previous version",
        (Lang::ZhCn, Key::Nima) => "NIMA",
        (Lang::English, Key::Nima) => "NIMA",
        (Lang::ZhCn, Key::Alpha) => "alpha",
        (Lang::English, Key::Alpha) => "alpha",
        (Lang::ZhCn, Key::Beauty) => "beauty",
        (Lang::English, Key::Beauty) => "beauty",
        (Lang::ZhCn, Key::Eyes) => "eyes",
        (Lang::English, Key::Eyes) => "eyes",
        (Lang::ZhCn, Key::Background) => "background",
        (Lang::English, Key::Background) => "background",
        (Lang::ZhCn, Key::Faces) => "faces",
        (Lang::English, Key::Faces) => "faces",
        (Lang::ZhCn, Key::Auto) => "auto",
        (Lang::English, Key::Auto) => "auto",
    }
}

pub fn cjk_font_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    #[cfg(target_os = "macos")]
    {
        candidates.extend(
            [
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
                "/System/Library/Fonts/STHeiti Medium.ttc",
                "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
                "/System/Library/Fonts/Supplemental/Songti.ttc",
                "/System/Library/Fonts/Supplemental/PingFang.ttc",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
    }

    #[cfg(target_os = "linux")]
    {
        candidates.extend(
            [
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.otf",
                "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.otf",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
                "/usr/share/fonts/truetype/arphic/uming.ttc",
                "/usr/share/fonts/truetype/arphic/ukai.ttc",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
    }

    #[cfg(target_os = "windows")]
    {
        let windows = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        candidates.extend([
            windows.join("Fonts/msyh.ttc"),
            windows.join("Fonts/msyh.ttf"),
            windows.join("Fonts/simhei.ttf"),
            windows.join("Fonts/simsun.ttc"),
        ]);
    }

    candidates
}

pub fn install_cjk_font(ctx: &Context) -> Option<PathBuf> {
    install_cjk_font_from_candidates(ctx, &cjk_font_candidates())
}

fn install_cjk_font_from_candidates(ctx: &Context, candidates: &[PathBuf]) -> Option<PathBuf> {
    for path in candidates {
        let Ok(bytes) = fs::read(path) else { continue };
        if bytes.is_empty() {
            continue;
        }
        ctx.add_font(FontInsert::new(
            "photo-review-cjk",
            FontData::from_owned(bytes),
            vec![
                InsertFontFamily {
                    family: FontFamily::Proportional,
                    priority: FontPriority::Lowest,
                },
                InsertFontFamily {
                    family: FontFamily::Monospace,
                    priority: FontPriority::Lowest,
                },
            ],
        ));
        return Some(path.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_language_is_simplified_chinese() {
        assert_eq!(Lang::default(), Lang::ZhCn);
        assert_eq!(I18n::default().text(Key::AdjustAfter), "调整 after");
    }

    #[test]
    fn translations_are_deterministic_and_change_with_language() {
        let zh = I18n::new(Lang::ZhCn);
        let en = I18n::new(Lang::English);
        assert_eq!(zh.text(Key::LanguageLabel), "语言 / Language");
        assert_eq!(en.text(Key::LanguageLabel), "语言 / Language");
        assert_eq!(zh.text(Key::ScoreAfter), "评分 after");
        assert_eq!(en.text(Key::ScoreAfter), "Score after");
        assert_eq!(zh.text(Key::Liquify), "液化");
        assert_eq!(en.text(Key::Liquify), "Liquify");
        assert_eq!(zh.text(Key::Heal), "修复");
        assert_eq!(en.text(Key::Heal), "Heal");
        assert_eq!(zh.text(Key::ResetHeal), "重置修复");
        assert_eq!(en.text(Key::ResetHeal), "Reset Heal");
        assert_ne!(zh.text(Key::HealHint), en.text(Key::HealHint));
        assert_ne!(zh.text(Key::AdjustAfter), en.text(Key::AdjustAfter));
        assert_eq!(
            zh.text(Key::ScoreAfter),
            I18n::new(Lang::ZhCn).text(Key::ScoreAfter)
        );
    }

    #[test]
    fn missing_font_candidates_are_ignored_without_panicking() {
        let ctx = Context::default();
        let missing = PathBuf::from("/definitely/missing/photo-review-cjk-font.ttc");
        assert_eq!(install_cjk_font_from_candidates(&ctx, &[missing]), None);
    }
}
