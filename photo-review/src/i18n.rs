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
    DodgeBurn,
    Dodge,
    Burn,
    ResetDodgeBurn,
    DodgeBurnHint,
    StateSaved,
    StatePending,
    StateReadError,
    StateVersionError,
    StateInvalid,
    StateWriteError,
    StateChanged,
    BrushRadius,
    BrushStrength,
    UndoStroke,
    ResetLiquify,
    ResetHeal,
    BrushHint,
    HealHint,
    HealNoTexture,
    HealOriginalExport,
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
    TargetMissing,
    TargetNotSet,
    TargetConflict,
    PreviewUnavailable,
    Unavailable,
    PreviousEdits,
    MigrateEdits,
    DiscardEdits,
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

    pub fn brush_count(self, brush: Key, count: usize) -> String {
        let name = self.text(brush);
        match self.lang {
            Lang::ZhCn => format!("{name}（{count}）"),
            Lang::English => format!("{name} ({count})"),
        }
    }

    pub fn undo_stroke(self, brush: Key, count: usize) -> String {
        let label = self.brush_count(brush, count);
        match self.lang {
            Lang::ZhCn => format!("{}{label}", self.text(Key::UndoStroke)),
            Lang::English => format!("{} {label}", self.text(Key::UndoStroke)),
        }
    }

    pub fn brush_history_hint(self, brush: Key) -> String {
        let name = self.text(brush);
        match self.lang {
            Lang::ZhCn => {
                format!("括号内是当前照片的{name}笔数。撤销移除最后一笔，重置清空全部{name}笔画。")
            }
            Lang::English => format!(
                "The count shows {name} strokes on this photo. Undo removes the last stroke. Reset clears all {name} strokes."
            ),
        }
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
        (Lang::ZhCn, Key::DodgeBurn) => "光影",
        (Lang::English, Key::DodgeBurn) => "Dodge & Burn",
        (Lang::ZhCn, Key::Dodge) => "减淡（提亮）",
        (Lang::English, Key::Dodge) => "Dodge",
        (Lang::ZhCn, Key::Burn) => "加深（压暗）",
        (Lang::English, Key::Burn) => "Burn",
        (Lang::ZhCn, Key::ResetDodgeBurn) => "重置光影",
        (Lang::English, Key::ResetDodgeBurn) => "Reset Dodge & Burn",
        (Lang::ZhCn, Key::DodgeBurnHint) => {
            "在调整后图像上左键单击或拖动，松开完成一笔。重复涂抹可叠加效果。"
        }
        (Lang::English, Key::DodgeBurnHint) => {
            "Left-click or drag on After. Release to finish a stroke. Paint again to build up the effect."
        }
        (Lang::ZhCn, Key::StateSaved) => "编辑已保存",
        (Lang::English, Key::StateSaved) => "Edits saved",
        (Lang::ZhCn, Key::StatePending) => "编辑待保存",
        (Lang::English, Key::StatePending) => "Edits pending",
        (Lang::ZhCn, Key::StateReadError) => "无法读取审阅状态，已停用自动保存",
        (Lang::English, Key::StateReadError) => "Cannot read review state. Autosave disabled",
        (Lang::ZhCn, Key::StateVersionError) => "不支持此审阅状态版本，已停用自动保存",
        (Lang::English, Key::StateVersionError) => {
            "Unsupported review state version. Autosave disabled"
        }
        (Lang::ZhCn, Key::StateInvalid) => "审阅状态损坏或记录无效，已停用自动保存",
        (Lang::English, Key::StateInvalid) => {
            "Corrupt review state or invalid records. Autosave disabled"
        }
        (Lang::ZhCn, Key::StateWriteError) => "审阅状态保存失败",
        (Lang::English, Key::StateWriteError) => "Failed to save review state",
        (Lang::ZhCn, Key::StateChanged) => "状态文件已在外部更改，已停用自动保存",
        (Lang::English, Key::StateChanged) => "State file changed externally. Autosave disabled",
        (Lang::ZhCn, Key::BrushRadius) => "画笔半径（相对长边）",
        (Lang::English, Key::BrushRadius) => "Brush radius (% of long edge)",
        (Lang::ZhCn, Key::BrushStrength) => "画笔强度",
        (Lang::English, Key::BrushStrength) => "Brush strength",
        (Lang::ZhCn, Key::UndoStroke) => "撤销",
        (Lang::English, Key::UndoStroke) => "Undo",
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
        (Lang::ZhCn, Key::HealNoTexture) => {
            "预览未找到可用纹理或修复未改变像素。请缩小半径或分段涂抹。已保留笔画，全尺寸会重新取样。"
        }
        (Lang::English, Key::HealNoTexture) => {
            "No usable texture or no pixel change in the preview. Try a smaller radius or shorter strokes. Strokes are saved for full-resolution sampling."
        }
        (Lang::ZhCn, Key::HealOriginalExport) => "全尺寸修复未生效，已按原样导出 JPEG。",
        (Lang::English, Key::HealOriginalExport) => {
            "No Heal strokes took effect at full resolution. Exported the original JPEG."
        }
        (Lang::ZhCn, Key::NoBrushPreview) => "缺少调整后预览，无法使用画笔。",
        (Lang::English, Key::NoBrushPreview) => "The brush requires an After preview.",
        (Lang::ZhCn, Key::LiquifyViewHint) => {
            "左键画 After（调整后），左拖 Before（调整前）也可平移。滚轮缩放，右键或中键拖动同步平移。"
        }
        (Lang::English, Key::LiquifyViewHint) => {
            "Paint on After with the left button. Left-drag Before to pan. Use the wheel to zoom or drag either image with the right or middle button to pan both."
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
        (Lang::ZhCn, Key::Reset) => "重置六项调整",
        (Lang::English, Key::Reset) => "Reset all six adjustments",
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
        (Lang::ZhCn, Key::TargetNotSet) => "清单中没有成片路径，无法评分或导出。",
        (Lang::English, Key::TargetNotSet) => {
            "No target in the manifest. Scoring and export disabled."
        }
        (Lang::ZhCn, Key::TargetMissing) => "成片缺失，无法评分或导出。请恢复以下文件后按 F5",
        (Lang::English, Key::TargetMissing) => {
            "Photo missing. Scoring and export disabled. Restore this file and press F5"
        }
        (Lang::ZhCn, Key::TargetConflict) => {
            "多个条目共用同一成片，已禁用评分和导出。请为以下 ID 重新生成独立成片"
        }
        (Lang::English, Key::TargetConflict) => {
            "Entries share a target. Scoring and export disabled. Regenerate separate photos for these IDs"
        }
        (Lang::ZhCn, Key::PreviewUnavailable) => {
            "成片已变化或无法生成预览。已停用编辑、评分和导出，请检查成片后按 F5。"
        }
        (Lang::English, Key::PreviewUnavailable) => {
            "Target changed or preview failed. Editing, scoring and export disabled. Check the JPEG and press F5."
        }
        (Lang::ZhCn, Key::Unavailable) => "不可用",
        (Lang::English, Key::Unavailable) => "Unavailable",
        (Lang::ZhCn, Key::PreviousEdits) => {
            "来源或成片已变化或无法核实。旧编辑和决策已隔离。迁移将替换当前编辑和决策。"
        }
        (Lang::English, Key::PreviousEdits) => {
            "Source or target changed or could not be verified. Old edits and decision are set aside. Migration replaces the current edits and decision."
        }
        (Lang::ZhCn, Key::MigrateEdits) => "迁移旧编辑",
        (Lang::English, Key::MigrateEdits) => "Migrate old edits",
        (Lang::ZhCn, Key::DiscardEdits) => "丢弃旧编辑",
        (Lang::English, Key::DiscardEdits) => "Discard old edits",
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
    fn brush_counts_reset_scope_and_pan_instructions_are_bilingual() {
        let zh = I18n::default();
        let en = I18n::new(Lang::English);
        assert_eq!(zh.undo_stroke(Key::Liquify, 2), "撤销液化（2）");
        assert_eq!(zh.undo_stroke(Key::Heal, 1), "撤销修复（1）");
        assert_eq!(zh.undo_stroke(Key::DodgeBurn, 3), "撤销光影（3）");
        assert_eq!(en.undo_stroke(Key::Liquify, 2), "Undo Liquify (2)");
        assert_eq!(en.undo_stroke(Key::Heal, 1), "Undo Heal (1)");
        assert_eq!(en.undo_stroke(Key::DodgeBurn, 3), "Undo Dodge & Burn (3)");
        assert_eq!(zh.text(Key::Reset), "重置六项调整");
        assert_eq!(en.text(Key::Reset), "Reset all six adjustments");
        assert!(zh.text(Key::LiquifyViewHint).contains("左拖 Before"));
        assert!(en.text(Key::LiquifyViewHint).contains("Left-drag Before"));
        for t in [zh, en] {
            assert!(t.text(Key::LiquifyViewHint).contains("After"));
            for tool in [Key::Liquify, Key::Heal, Key::DodgeBurn] {
                assert!(t.brush_history_hint(tool).contains(t.text(tool)));
            }
        }
    }

    #[test]
    fn brush_and_state_labels_are_localized() {
        for key in [
            Key::DodgeBurn,
            Key::Dodge,
            Key::Burn,
            Key::ResetDodgeBurn,
            Key::DodgeBurnHint,
            Key::StateSaved,
            Key::StatePending,
            Key::StateReadError,
            Key::StateVersionError,
            Key::StateInvalid,
            Key::StateWriteError,
            Key::StateChanged,
        ] {
            let zh = translate(Lang::ZhCn, key);
            let en = translate(Lang::English, key);
            assert!(!zh.is_empty() && !en.is_empty());
            assert_ne!(zh, en);
        }
    }

    #[test]
    fn missing_font_candidates_are_ignored_without_panicking() {
        let ctx = Context::default();
        let missing = PathBuf::from("/definitely/missing/photo-review-cjk-font.ttc");
        assert_eq!(install_cjk_font_from_candidates(&ctx, &[missing]), None);
    }
}
