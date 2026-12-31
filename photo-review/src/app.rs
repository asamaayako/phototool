use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, ColorImage, Context, TextureHandle, TextureOptions, Vec2,
};
use eframe::{App, CreationContext, Frame};

use crate::adjust::{MAX_RADIUS, MIN_RADIUS};
use crate::heal::Stroke;
use crate::i18n::{self, I18n, Key, Lang};
use crate::jobs::{CompletionDetail, CompletionNotice, Task, Worker};
use crate::liquify::{Push, WarpedImage};
use crate::{Decision, Edits, ManualAdjustments, ReviewItem, ReviewState};
use image::{ImageDecoder, RgbImage, imageops, math::Rect as PixelRect};

const THUMB_BOX: f32 = 480.0;
const MAX_THUMB_BYTES: u64 = 8 * 1024 * 1024;
const MAX_THUMB_PIXELS: u64 = 4 * 1024 * 1024;
const MAX_THUMB_SIDE: u32 = 32_768;
const PLACEHOLDER_HEIGHT: f32 = 300.0;
const MIN_ZOOM: f32 = 1.0;
const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEP: f32 = 1.25;
const WHEEL_ZOOM_SPEED: f32 = 0.002;

/// 两侧预览共用的视图：zoom 为相对 fit 的倍率，center 是图像归一化坐标。
/// 两侧使用同一个 UV 矩形，因此缩放和平移天然同步。
#[derive(Debug, Clone, Copy)]
struct ZoomPan {
    zoom: f32,
    center: egui::Pos2,
}

impl Default for ZoomPan {
    fn default() -> Self {
        Self {
            zoom: MIN_ZOOM,
            center: egui::pos2(0.5, 0.5),
        }
    }
}

impl ZoomPan {
    fn uv(&self) -> egui::Rect {
        let half = 0.5 / self.zoom;
        egui::Rect::from_min_max(
            egui::pos2(self.center.x - half, self.center.y - half),
            egui::pos2(self.center.x + half, self.center.y + half),
        )
    }

    fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.clamp_center();
    }

    fn clamp_center(&mut self) {
        let half = 0.5 / self.zoom;
        self.center.x = self.center.x.clamp(half, 1.0 - half);
        self.center.y = self.center.y.clamp(half, 1.0 - half);
    }

    /// 以指针所在的归一化点为锚点缩放，锚点在屏幕上保持不动。
    fn zoom_at(&mut self, anchor: egui::Pos2, relative: Vec2, new_zoom: f32) {
        self.zoom = new_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let half = 0.5 / self.zoom;
        self.center = egui::pos2(
            anchor.x + (0.5 - relative.x) * 2.0 * half,
            anchor.y + (0.5 - relative.y) * 2.0 * half,
        );
        self.clamp_center();
    }

    fn pan_by(&mut self, delta: Vec2, rect: egui::Rect) {
        if self.zoom <= MIN_ZOOM || rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let uv = self.uv();
        let dx = delta.x / rect.width() * uv.width();
        let dy = delta.y / rect.height() * uv.height();
        self.center.x -= dx;
        self.center.y -= dy;
        self.clamp_center();
    }

    fn handle_input(&mut self, ui: &mut egui::Ui, response: &egui::Response, allow_primary: bool) {
        if allow_primary && response.double_clicked() {
            *self = Self::default();
        }
        if (allow_primary && response.dragged_by(egui::PointerButton::Primary))
            || response.dragged_by(egui::PointerButton::Secondary)
            || response.dragged_by(egui::PointerButton::Middle)
        {
            self.pan_by(response.drag_delta(), response.rect);
        }
        if !response.hovered() {
            return;
        }

        // ScrollArea 在内容渲染之后才消费滚轮，所以在这里清掉 delta，
        // 就能让图片区域滚轮只缩放、不把页面一起滚走。
        let scroll = ui.input_mut(|input| {
            let delta = input.smooth_scroll_delta.y;
            if delta != 0.0 {
                input.smooth_scroll_delta = Vec2::ZERO;
            }
            delta
        });
        if scroll == 0.0 {
            return;
        }
        let Some(pointer) = response.hover_pos() else {
            return;
        };
        let rect = response.rect;
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let pointer = rect.clamp(pointer);
        let relative = (pointer - rect.min) / rect.size();
        let anchor = egui::emath::RectTransform::from_to(rect, self.uv()) * pointer;
        let new_zoom = self.zoom * (scroll * WHEEL_ZOOM_SPEED).exp();
        self.zoom_at(anchor, relative, new_zoom);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Mode {
    #[default]
    Adjust,
    Liquify,
    Heal,
}

struct BrushDrag {
    last: Option<egui::Pos2>,
    started: bool,
    unhealed: Option<(PixelRect, RgbImage)>,
}

#[derive(Clone, Copy)]
struct BrushSettings {
    radius_percent: f32,
    strength_percent: f32,
}

struct Brush {
    liquify: BrushSettings,
    heal: BrushSettings,
    drag: Option<BrushDrag>,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            liquify: BrushSettings {
                radius_percent: 10.0,
                strength_percent: 55.0,
            },
            heal: BrushSettings {
                radius_percent: 5.0,
                strength_percent: 100.0,
            },
            drag: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    None,
    Score,
    Export,
    Reject,
    Prev,
    Next,
    Refresh,
}

#[derive(Default)]
struct ThumbPair {
    before: Option<TextureHandle>,
    after: Option<TextureHandle>,
    original_after: Option<RgbImage>,
    warp: Option<WarpedImage>,
    preview: Option<RgbImage>,
}

impl ThumbPair {
    fn load(ctx: &Context, run_dir: &Path, item: &ReviewItem, edits: &Edits) -> Self {
        let max_side = ctx.input(|input| input.max_texture_side.min(THUMB_BOX as usize)) as u32;
        let decode = |relative: &str| decode_thumbnail(run_dir, relative, max_side);
        let before = item
            .item
            .before_thumb
            .as_deref()
            .and_then(decode)
            .map(|rgb| ctx.load_texture("before", color_image(&rgb), TextureOptions::LINEAR));
        let mut pair = Self {
            before,
            original_after: item.item.after_thumb.as_deref().and_then(decode),
            ..Default::default()
        };
        pair.update_after(ctx, edits);
        pair
    }

    fn update_after(&mut self, ctx: &Context, edits: &Edits) {
        if let Some(original) = &self.original_after {
            self.warp = Some(edits.warp(original.clone()));
            self.upload_after(ctx, edits);
        }
    }

    fn upload_after(&mut self, ctx: &Context, edits: &Edits) {
        if let Some(warp) = &self.warp {
            let pixels = edits.heal.apply(warp.render());
            let image = color_image(&pixels);
            self.preview = Some(pixels);
            if let Some(texture) = &mut self.after {
                texture.set(image, TextureOptions::LINEAR);
            } else {
                self.after =
                    Some(ctx.load_texture("adjusted after", image, TextureOptions::LINEAR));
            }
        }
    }

    fn push(&mut self, ctx: &Context, push: Push, edits: &Edits) {
        if let (Some(warp), Some(pixels), Some(texture)) =
            (&mut self.warp, &mut self.preview, &mut self.after)
        {
            if edits.heal.is_identity() {
                let (pos, patch) = warp.push(push);
                imageops::replace(pixels, &patch, pos[0] as i64, pos[1] as i64);
                texture.set_partial(pos, color_image(&patch), TextureOptions::LINEAR);
            } else {
                // A push can change a donor far outside the warped rectangle.
                warp.append(push);
                self.upload_after(ctx, edits);
            }
        }
    }

    fn heal(&mut self, stroke: &Stroke, drag: &mut BrushDrag) {
        if let (Some(pixels), Some(texture)) = (&mut self.preview, &mut self.after) {
            // Extending a stroke can change its donor or leave none. Restore
            // the previous footprint before redoing just this growing stroke.
            if let Some((area, original)) = drag.unhealed.take() {
                imageops::replace(pixels, &original, area.x.into(), area.y.into());
            }
            let area = stroke.bounds(pixels);
            let crop = |pixels: &RgbImage| {
                imageops::crop_imm(pixels, area.x, area.y, area.width, area.height).to_image()
            };
            drag.unhealed = Some((area, crop(pixels)));
            stroke.apply(pixels);
            let pos = [area.x as usize, area.y as usize];
            texture.set_partial(pos, color_image(&crop(pixels)), TextureOptions::LINEAR);
        }
    }
}

fn color_image(rgb: &RgbImage) -> ColorImage {
    ColorImage::from_rgb([rgb.width() as usize, rgb.height() as usize], rgb.as_raw())
}

fn decode_thumbnail(run_dir: &Path, relative: &str, max_side: u32) -> Option<RgbImage> {
    let path = safe_thumbnail_path(run_dir, relative)?;
    let file = fs::File::open(path).ok()?;
    if max_side == 0 || file.metadata().ok()?.len() > MAX_THUMB_BYTES {
        return None;
    }
    // Also bound reads if the file grows after stat. Inspect the header before
    // allocating pixels, allowing very wide but small panoramas.
    let mut bytes = Vec::new();
    file.take(MAX_THUMB_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_THUMB_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_THUMB_SIDE);
    limits.max_image_height = Some(MAX_THUMB_SIDE);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_THUMB_PIXELS {
        return None;
    }
    let image = image::DynamicImage::from_decoder(decoder).ok()?;
    let image = if w.max(h) > max_side {
        image.thumbnail(max_side, max_side)
    } else {
        image
    };
    Some(image.into_rgb8())
}

fn safe_thumbnail_path(run_dir: &Path, relative: &str) -> Option<PathBuf> {
    let relative = Path::new(relative);
    if relative.is_absolute() {
        return None;
    }
    if relative.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    let run_root = fs::canonicalize(run_dir).ok()?;
    let path = fs::canonicalize(run_dir.join(relative)).ok()?;
    if !path.starts_with(&run_root) || !path.is_file() {
        return None;
    }
    Some(path)
}

fn fit_size(natural: Vec2, max: Vec2) -> Vec2 {
    if natural.x <= 0.0 || natural.y <= 0.0 {
        return Vec2::new(max.x.max(1.0), max.y.max(1.0));
    }
    let scale = (max.x / natural.x).min(max.y / natural.y);
    let scale = if scale.is_nan() {
        1.0
    } else {
        scale.clamp(0.01, 1.0)
    };
    Vec2::new(natural.x * scale, natural.y * scale)
}

pub struct ReviewApp {
    lang: Lang,
    font_warning: bool,
    state: ReviewState,
    textures: Option<(usize, ThumbPair)>,
    message: Option<UiMessage>,
    view: ZoomPan,
    mode: Mode,
    brush: Brush,
    dest: String,
    worker: Option<Worker>,
    closing: Arc<AtomicBool>,
    busy: Option<Busy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    Scoring,
    Exporting,
    Closing,
}

#[derive(Debug, Clone)]
enum SubmitError {
    Detail(String),
    WorkerStopped,
}

#[derive(Debug, Clone)]
enum UiMessage {
    Raw(String),
    RefreshFailed(String),
    WorkerStopped,
    WorkerStoppedUnexpectedly,
    Completion(CompletionNotice),
}

impl UiMessage {
    fn render(&self, i18n: I18n) -> String {
        match self {
            Self::Raw(message) => message.clone(),
            Self::RefreshFailed(detail) => i18n.refresh_failed(detail),
            Self::WorkerStopped => i18n.text(Key::WorkerStopped).to_owned(),
            Self::WorkerStoppedUnexpectedly => i18n.text(Key::WorkerStoppedUnexpected).to_owned(),
            Self::Completion(notice) => {
                let detail = match &notice.detail {
                    CompletionDetail::Score(raw) => i18n.completion_score(*raw),
                    CompletionDetail::Export { path, outcome } => {
                        i18n.completion_export(*outcome, &path.display().to_string())
                    }
                };
                i18n.previous_version(&notice.id, detail)
            }
        }
    }
}

impl ReviewApp {
    pub fn new(cc: &CreationContext<'_>, state: ReviewState) -> Self {
        Self::with_dest(cc, state, "rundata/favorites".into())
    }

    pub fn with_dest(cc: &CreationContext<'_>, state: ReviewState, dest: String) -> Self {
        Self {
            lang: Lang::default(),
            font_warning: i18n::install_cjk_font(&cc.egui_ctx).is_none(),
            state,
            dest,
            worker: None,
            closing: Arc::default(),
            busy: None,
            textures: None,
            message: None,
            view: ZoomPan::default(),
            mode: Mode::default(),
            brush: Brush::default(),
        }
    }

    // Only launcher children receive a dedicated stdin pipe. EOF requests
    // shutdown even if the launcher exits without sending a signal.
    pub(crate) fn watch_launcher(
        &self,
        ctx: Context,
        mut pipe: impl Read + Send + 'static,
    ) -> std::io::Result<()> {
        let closing = self.closing.clone();
        std::thread::Builder::new()
            .name("review-launcher".into())
            .spawn(move || {
                let _ = pipe.read(&mut [0]);
                closing.store(true, Ordering::Relaxed);
                ctx.request_repaint();
            })?;
        Ok(())
    }

    fn ensure_textures(&mut self, ctx: &Context) {
        let Some(item) = self.state.current_item() else {
            self.textures = None;
            return;
        };
        let index = self.state.current_index();
        if self.state.sessions[index].needs_reload {
            self.textures = None;
            return;
        }
        if self.textures.as_ref().map(|(current, _)| *current) == Some(index) {
            return;
        }
        self.textures = Some((
            index,
            ThumbPair::load(
                ctx,
                self.state.run_dir(),
                item,
                &self.state.sessions[index].edits,
            ),
        ));
    }

    fn apply(&mut self, ctx: &Context, action: Action) {
        if self.busy.is_some() {
            return;
        }
        if matches!(
            action,
            Action::Score | Action::Export | Action::Prev | Action::Next | Action::Refresh
        ) {
            self.brush.drag = None;
            ctx.stop_dragging();
            ctx.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
        }
        match action {
            Action::None => {}
            Action::Score | Action::Export => {
                let task = if action == Action::Score {
                    Task::Score
                } else {
                    Task::Export(self.dest.clone().into())
                };
                self.message = self.submit(task).err().map(|error| match error {
                    SubmitError::Detail(detail) => UiMessage::Raw(detail),
                    SubmitError::WorkerStopped => UiMessage::WorkerStopped,
                });
            }
            Action::Reject => {
                self.state.reject_current();
                self.message = None;
            }
            Action::Prev => {
                self.state.prev();
                self.message = None;
                self.view = ZoomPan::default();
            }
            Action::Next => {
                self.state.next();
                self.message = None;
                self.view = ZoomPan::default();
            }
            Action::Refresh => match self.state.refresh() {
                Ok(()) => {
                    self.textures = None;
                    self.view = ZoomPan::default();
                    self.message = None;
                }
                Err(error) => self.message = Some(UiMessage::RefreshFailed(format!("{error:#}"))),
            },
        }
    }

    fn submit(&mut self, task: Task) -> Result<(), SubmitError> {
        let busy = match &task {
            Task::Score => Busy::Scoring,
            Task::Export(_) => Busy::Exporting,
        };
        let job = self
            .state
            .job(task)
            .map_err(|error| SubmitError::Detail(format!("{error:#}")))?;
        if self.worker.is_none() {
            self.worker = Some(
                Worker::start(self.closing.clone())
                    .map_err(|error| SubmitError::Detail(format!("{error:#}")))?,
            );
        }
        if let Some(worker) = &self.worker {
            worker
                .requests
                .send(job)
                .map_err(|_| SubmitError::WorkerStopped)?;
            self.busy = Some(busy);
        }
        Ok(())
    }

    fn poll(&mut self, ctx: &Context) {
        if self.busy.is_some()
            && let Some(worker) = &self.worker
        {
            match worker.results.try_recv() {
                Ok((job, result)) => {
                    self.busy = None;
                    self.message = match self.state.finish(job, result) {
                        Ok(notice) => notice.map(UiMessage::Completion),
                        Err(error) => Some(UiMessage::Raw(format!("{error:#}"))),
                    };
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(50)),
                Err(TryRecvError::Disconnected) => {
                    self.busy = None;
                    self.message = Some(UiMessage::WorkerStoppedUnexpectedly);
                    self.worker = None;
                }
            }
        }
    }

    fn edit(&mut self, ctx: &Context, edits: ManualAdjustments) {
        if self.busy.is_none() && edits != self.state.adjustments() {
            self.state.set_adjustments(edits);
            if let Some((index, pair)) = &mut self.textures
                && let (Some(original), Some(warp)) = (&pair.original_after, &mut pair.warp)
            {
                let edits = &self.state.sessions[*index].edits;
                warp.replace_base(edits.adjustments.apply(original.clone()));
                pair.upload_after(ctx, edits);
            }
            self.message = None;
        }
    }

    fn rebuild_after(&mut self, ctx: &Context) {
        if let Some((index, pair)) = &mut self.textures {
            pair.update_after(ctx, &self.state.sessions[*index].edits);
        }
        self.message = None;
    }

    fn show_adjustments(&mut self, ui: &mut egui::Ui, i18n: I18n) -> bool {
        let mut a = self.state.adjustments();
        let mut editing = false;
        let mut slider = |ui: &mut egui::Ui, label, widget: egui::Slider<'_>| {
            let label = ui.label(label);
            let response = ui.add(widget).labelled_by(label.id);
            editing |=
                response.has_focus() || response.changed() || response.is_pointer_button_down_on();
        };
        slider(
            ui,
            i18n.text(Key::Exposure),
            egui::Slider::new(&mut a.exposure, -2.0..=2.0).fixed_decimals(2),
        );
        for (key, value, min) in [
            (Key::Contrast, &mut a.contrast, -100.0),
            (Key::Saturation, &mut a.saturation, -100.0),
            (Key::Temperature, &mut a.temperature, -100.0),
            (Key::Tint, &mut a.tint, -100.0),
            (Key::Sharpness, &mut a.sharpness, 0.0),
        ] {
            ui.add_space(5.0);
            slider(
                ui,
                i18n.text(key),
                egui::Slider::new(value, min..=100.0).integer(),
            );
        }
        let reset = ui.add_enabled(!a.is_identity(), egui::Button::new(i18n.text(Key::Reset)));
        editing |= reset.has_focus();
        if reset.clicked() {
            a = ManualAdjustments::default();
        }
        if ui.is_enabled() {
            self.edit(ui.ctx(), a);
        }
        editing
    }

    fn show_brush(&mut self, ui: &mut egui::Ui, i18n: I18n) -> bool {
        let healing = self.mode == Mode::Heal;
        let (settings, can_undo, reset_key, hint) = if healing {
            (
                &mut self.brush.heal,
                self.state.has_heal(),
                Key::ResetHeal,
                Key::HealHint,
            )
        } else {
            (
                &mut self.brush.liquify,
                self.state.has_liquify(),
                Key::ResetLiquify,
                Key::BrushHint,
            )
        };
        let available = self
            .textures
            .as_ref()
            .is_some_and(|(_, pair)| pair.after.is_some());
        let mut editing = false;
        ui.add_enabled_ui(available, |ui| {
            for (key, value, range) in [
                (
                    Key::BrushRadius,
                    &mut settings.radius_percent,
                    MIN_RADIUS * 100.0..=MAX_RADIUS * 100.0,
                ),
                (
                    Key::BrushStrength,
                    &mut settings.strength_percent,
                    1.0..=100.0,
                ),
            ] {
                let label = ui.label(i18n.text(key));
                let response = ui
                    .add(egui::Slider::new(value, range).integer().suffix("%"))
                    .labelled_by(label.id);
                editing |= response.has_focus()
                    || response.changed()
                    || response.is_pointer_button_down_on();
                ui.add_space(5.0);
            }
        });
        ui.horizontal_wrapped(|ui| {
            let undo = ui.add_enabled(can_undo, egui::Button::new(i18n.text(Key::UndoStroke)));
            let reset = ui.add_enabled(can_undo, egui::Button::new(i18n.text(reset_key)));
            editing |= undo.has_focus() || reset.has_focus();
            if undo.clicked() || reset.clicked() {
                match (healing, undo.clicked()) {
                    (true, true) => self.state.undo_heal(),
                    (true, false) => self.state.reset_heal(),
                    (false, true) => self.state.undo_liquify(),
                    (false, false) => self.state.reset_liquify(),
                }
                self.rebuild_after(ui.ctx());
            }
        });
        ui.label(i18n.text(if available { hint } else { Key::NoBrushPreview }));
        editing
    }

    fn show_edits(&mut self, ui: &mut egui::Ui, action: &mut Action, i18n: I18n) -> bool {
        ui.heading(i18n.text(Key::AdjustAfter));
        let mut editing = false;
        ui.horizontal(|ui| {
            for (mode, key) in [
                (Mode::Adjust, Key::Adjust),
                (Mode::Liquify, Key::Liquify),
                (Mode::Heal, Key::Heal),
            ] {
                let tab = ui.selectable_value(&mut self.mode, mode, i18n.text(key));
                if tab.changed() {
                    self.brush.drag = None;
                }
                editing |= tab.has_focus() || tab.changed();
            }
        });
        ui.add_space(6.0);
        ui.spacing_mut().slider_width = (ui.available_width() - 60.0).max(60.0);
        editing |= ui
            .push_id(self.mode, |ui| match self.mode {
                Mode::Adjust => self.show_adjustments(ui, i18n),
                Mode::Liquify | Mode::Heal => self.show_brush(ui, i18n),
            })
            .inner;
        ui.separator();
        let score = ui.button(i18n.text(Key::ScoreAfter));
        editing |= score.has_focus();
        if score.clicked() {
            *action = Action::Score;
        }
        if let Some(raw) = self
            .state
            .sessions
            .get(self.state.current)
            .and_then(|s| s.score)
        {
            ui.strong(i18n.adjusted_nima(raw));
            ui.label(i18n.photo_rate_score(photo_rate::spread_score(raw)));
        } else {
            ui.weak(i18n.text(Key::NoCurrentScore));
        }
        editing
    }

    /// Capture only presses that began on after. The final release position
    /// can carry movement too. Never bridge a gap outside the visible image.
    fn brush_input(&mut self, ui: &mut egui::Ui, response: &egui::Response) -> bool {
        // egui clears press_origin on release. Read both endpoints from the
        // events so a quick stroke and subsequent hover can share one frame.
        let (origin, down, pos) = ui.input(|i| {
            let mut origin = None;
            let mut end = i.pointer.interact_pos();
            for event in &i.events {
                if let egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } = event
                {
                    if !pressed {
                        end = Some(*pos);
                        break;
                    }
                    origin = Some(*pos);
                }
            }
            (origin, i.pointer.primary_down(), end)
        });
        let rect = response.rect;
        let to_uv = egui::emath::RectTransform::from_to(rect, self.view.uv());
        let settings = match self.mode {
            Mode::Adjust => return false,
            Mode::Liquify => self.brush.liquify,
            Mode::Heal => self.brush.heal,
        };
        let radius = settings.radius_percent / 100.0;
        let strength = settings.strength_percent / 100.0;
        if (response.is_pointer_button_down_on() || (!down && response.contains_pointer()))
            && let Some(origin) = origin.filter(|p| response.interact_rect.contains(*p))
        {
            self.brush.drag = Some(BrushDrag {
                last: Some(origin),
                started: false,
                unhealed: None,
            });
        }
        let pos = pos.filter(|p| response.interact_rect.contains(*p));
        if let Some(center) = pos
            && (response.hovered() || self.brush.drag.is_some())
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            let painter = ui.painter().with_clip_rect(rect);
            let r = radius * rect.size().max_elem() * self.view.zoom;
            painter.circle_stroke(center, r, (3.0, Color32::BLACK));
            painter.circle_stroke(center, r, (1.0, Color32::WHITE));
        }
        let Some(drag) = &mut self.brush.drag else {
            return false;
        };
        ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
        if let Some(to) = pos
            && (!drag.started || drag.last != pos)
            && let Some((index, pair)) = &mut self.textures
        {
            let from = to_uv * drag.last.unwrap_or(to);
            let to = to_uv * to;
            if self.mode == Mode::Heal {
                if drag.started {
                    self.state.extend_heal(from, to);
                } else if let Some(stroke) = Stroke::new(from, to, radius, strength) {
                    self.state.push_heal(stroke);
                    drag.started = true;
                }
                if drag.started
                    && let Some(stroke) = self.state.sessions[*index].edits.heal.strokes.last()
                {
                    pair.heal(stroke, drag);
                }
            } else if let Some(push) = Push::new(from, to, radius, strength) {
                self.state.push_liquify(push, !drag.started);
                drag.started = true;
                pair.push(ui.ctx(), push, &self.state.sessions[*index].edits);
            }
            if drag.started {
                self.message = None;
                ui.ctx().request_repaint();
            }
        }
        drag.last = pos;
        if !down || !response.is_pointer_button_down_on() {
            self.brush.drag = None;
        }
        true
    }

    fn show_current(&mut self, ui: &mut egui::Ui, i18n: I18n) -> bool {
        let Some(review_item) = self.state.current_item().cloned() else {
            ui.label(i18n.text(Key::NoItemsManifest));
            return false;
        };
        let item = &review_item.item;
        let decision = self.state.current_decision();

        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.item(self.state.current_index() + 1, self.state.len(), &item.id));
            ui.separator();
            ui.label(i18n.counts(
                self.state.accepted_count(),
                self.state.rejected_count(),
                self.state.undecided_count(),
            ));
            if let Some(decision) = decision {
                ui.separator();
                ui.label(match decision {
                    Decision::Accept
                        if self.state.sessions[self.state.current].export.is_none() =>
                    {
                        i18n.text(Key::AcceptedEarlier)
                    }
                    Decision::Accept => i18n.text(Key::CurrentAccepted),
                    Decision::Reject => i18n.text(Key::CurrentRejected),
                });
            }
        });
        ui.separator();

        ui.label(format!("{}: {}", i18n.text(Key::Source), item.source));
        ui.label(format!(
            "{}: {}",
            i18n.text(Key::Target),
            item.target.as_deref().unwrap_or(i18n.text(Key::NullValue))
        ));
        ui.label(format!("{}: {}", i18n.text(Key::Status), item.status));
        if let Some(error) = &item.error {
            ui.colored_label(
                Color32::LIGHT_RED,
                format!("{}: {error}", i18n.text(Key::Error)),
            );
        }
        if let Some(error) = &review_item.target_error {
            ui.colored_label(
                Color32::LIGHT_RED,
                format!("{}: {error}", i18n.text(Key::TargetError)),
            );
        }
        ui.label(i18n.manifest_scores(
            &fmt_score(item.nima_before, 3),
            &fmt_score(item.nima_after, 3),
            &fmt_score(item.photo_rate_before, 2),
            &fmt_score(item.photo_rate_after, 2),
        ));
        ui.label(format!(
            "{}: {}",
            i18n.text(Key::Recipe),
            i18n.recipe_summary(
                &fmt_opt(item.alpha),
                &fmt_opt(item.beauty),
                &fmt_opt(item.eyes),
                &fmt_opt(item.background),
                &item
                    .faces
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "—".to_owned()),
                &item
                    .auto
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "—".to_owned()),
            )
        ));
        if let Some(recipe) = &item.recipe {
            ui.label(format!("{}: {recipe}", i18n.text(Key::RecipeFile)));
        }
        ui.separator();

        let max_width = (ui.available_width() * 0.5 - 16.0).clamp(120.0, THUMB_BOX);
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.zoom(self.view.zoom));
            if ui
                .add_enabled(self.view.zoom > MIN_ZOOM, egui::Button::new("-"))
                .clicked()
            {
                self.view.set_zoom(self.view.zoom / ZOOM_STEP);
            }
            if ui
                .add_enabled(self.view.zoom < MAX_ZOOM, egui::Button::new("+"))
                .clicked()
            {
                self.view.set_zoom(self.view.zoom * ZOOM_STEP);
            }
            if ui.button(i18n.text(Key::Fit)).clicked() {
                self.view = ZoomPan::default();
            }
            ui.label(i18n.text(if self.mode != Mode::Adjust {
                Key::LiquifyViewHint
            } else {
                Key::WheelZoomPan
            }));
        });
        ui.add_space(4.0);
        let uv = self.view.uv();
        let (before_response, after_response) = {
            let empty = ThumbPair::default();
            let textures = self
                .textures
                .as_ref()
                .map(|(_, textures)| textures)
                .unwrap_or(&empty);
            ui.columns(2, |columns| {
                let before = show_thumbnail(
                    &mut columns[0],
                    i18n.text(Key::Before),
                    i18n.text(Key::NoImage),
                    &textures.before,
                    max_width,
                    uv,
                );
                let after = show_thumbnail(
                    &mut columns[1],
                    i18n.text(Key::AfterThumbnail),
                    i18n.text(Key::NoImage),
                    &textures.after,
                    max_width,
                    uv,
                );
                (before, after)
            })
        };
        if self.mode != Mode::Adjust
            && self.busy.is_none()
            && review_item.can_accept()
            && let Some(response) = &after_response
            && self.brush_input(ui, response)
        {
            return true;
        }
        self.brush.drag = None;
        if let Some(response) = &before_response {
            self.view.handle_input(ui, response, true);
        }
        if let Some(response) = &after_response {
            self.view
                .handle_input(ui, response, self.mode == Mode::Adjust);
        }
        false
    }
}

fn fmt_score(value: Option<f32>, digits: usize) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{value:.digits$}"),
        _ => "—".to_string(),
    }
}

fn fmt_opt(value: Option<f32>) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{value:.2}"),
        _ => "—".to_owned(),
    }
}

fn show_thumbnail(
    ui: &mut egui::Ui,
    label: &str,
    no_image: &str,
    texture: &Option<TextureHandle>,
    max_width: f32,
    uv: egui::Rect,
) -> Option<egui::Response> {
    let mut response = None;
    ui.vertical(|ui| {
        ui.label(label);
        match texture {
            Some(texture) => {
                let size = fit_size(texture.resolution_vec2(), Vec2::new(max_width, THUMB_BOX));
                let sized = egui::load::SizedTexture::new(texture.id(), size);
                response = Some(
                    ui.add(
                        egui::Image::new(sized)
                            .alt_text(label)
                            .uv(uv)
                            .sense(egui::Sense::click_and_drag()),
                    ),
                );
            }
            None => {
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(max_width, PLACEHOLDER_HEIGHT),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(rect, 4.0, Color32::from_gray(45));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    no_image,
                    egui::TextStyle::Body.resolve(ui.style()),
                    Color32::LIGHT_GRAY,
                );
            }
        }
    });
    response
}

fn language_selector(ui: &mut egui::Ui, lang: &mut Lang) {
    let i18n = I18n::new(*lang);
    ui.horizontal(|ui| {
        ui.label(i18n.text(Key::LanguageLabel));
        egui::ComboBox::from_id_salt("photo_review_language")
            .selected_text(lang.label())
            .show_ui(ui, |ui| {
                for candidate in Lang::ALL {
                    ui.selectable_value(lang, candidate, candidate.label());
                }
            });
    });
}

impl Drop for ReviewApp {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.shutdown();
        }
    }
}

impl App for ReviewApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        if ctx.input(|input| input.viewport().close_requested())
            || self.closing.load(Ordering::Relaxed)
        {
            self.closing.store(true, Ordering::Relaxed);
            if self.busy.is_none() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.busy = Some(Busy::Closing);
        }
        let idle = self.busy.is_none();
        let ready = idle
            && self
                .state
                .current_item()
                .is_some_and(ReviewItem::can_accept);
        let mut shortcut = Action::None;
        if idle && !ctx.text_edit_focused() {
            ctx.input(|input| {
                for event in &input.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } = event
                        && !modifiers.command
                        && !modifiers.alt
                        && !modifiers.ctrl
                    {
                        shortcut = match key {
                            egui::Key::A if ready && !repeat => Action::Export,
                            egui::Key::R if !repeat => Action::Reject,
                            egui::Key::ArrowLeft | egui::Key::ArrowUp => Action::Prev,
                            egui::Key::ArrowRight | egui::Key::ArrowDown => Action::Next,
                            egui::Key::F5 => Action::Refresh,
                            _ => continue,
                        };
                        break;
                    }
                }
            });
        }

        let mut action = Action::None;
        self.ensure_textures(&ctx);
        egui::Panel::top("photo_review_top").show(ui, |ui| {
            language_selector(ui, &mut self.lang);
            let i18n = I18n::new(self.lang);
            if self.font_warning {
                ui.colored_label(Color32::LIGHT_RED, i18n.text(Key::CjkFontWarning));
            }
            ui.horizontal_wrapped(|ui| {
                ui.heading(i18n.text(Key::AppTitle));
                if self.state.is_empty() {
                    ui.label(i18n.text(Key::EmptyManifestCount));
                }
                if ui
                    .add_enabled(idle, egui::Button::new(i18n.text(Key::Refresh)))
                    .clicked()
                {
                    action = Action::Refresh;
                }
                if let Some(busy) = self.busy {
                    ui.spinner();
                    let label = match busy {
                        Busy::Scoring => i18n.text(Key::ScoreAfter),
                        Busy::Exporting => i18n.text(Key::Export),
                        Busy::Closing => i18n.text(Key::CancellingClosing),
                    };
                    ui.label(i18n.busy(label));
                }
            });
        });

        egui::Panel::bottom("photo_review_controls").show(ui, |ui| {
            let i18n = I18n::new(self.lang);
            ui.horizontal(|ui| {
                let label = ui.label(i18n.text(Key::OutputDirectory));
                ui.add_enabled(
                    idle,
                    egui::TextEdit::singleline(&mut self.dest)
                        .id(egui::Id::unique("output_directory"))
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(label.id);
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        idle && self.state.current_index() > 0,
                        egui::Button::new(i18n.text(Key::Prev)),
                    )
                    .clicked()
                {
                    action = Action::Prev;
                }
                if ui
                    .add_enabled(
                        idle && self.state.current_index() + 1 < self.state.len(),
                        egui::Button::new(i18n.text(Key::Next)),
                    )
                    .clicked()
                {
                    action = Action::Next;
                }
                if ui
                    .add_enabled(ready, egui::Button::new(i18n.text(Key::Export)))
                    .clicked()
                {
                    action = Action::Export;
                }
                if ui
                    .add_enabled(
                        idle && !self.state.is_empty(),
                        egui::Button::new(i18n.text(Key::Reject)),
                    )
                    .clicked()
                {
                    action = Action::Reject;
                }
            });
            if let Some(message) = &self.message {
                ui.colored_label(Color32::LIGHT_RED, message.render(i18n));
            } else if let Some((path, outcome)) = self
                .state
                .sessions
                .get(self.state.current)
                .and_then(|s| s.export.as_ref())
            {
                ui.label(format!(
                    "{}: {}  {}",
                    i18n.text(Key::LastExport),
                    i18n.copy_outcome(*outcome),
                    path.display()
                ));
            }
        });

        let mut editing = false;
        egui::Panel::right("adjustments")
            .default_size(240.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let item_id = self.state.current_item().map(|item| item.item.id.clone());
                    ui.push_id(item_id, |ui| {
                        editing = ui
                            .add_enabled_ui(ready, |ui| {
                                self.show_edits(ui, &mut action, I18n::new(self.lang))
                            })
                            .inner;
                    });
                });
            });

        let mut brushing = false;
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                brushing = self.show_current(ui, I18n::new(self.lang));
            });
        });

        // Also check focus after layout: a click and text input can share one frame.
        let navigating = matches!(shortcut, Action::Prev | Action::Next);
        let brush_export = self.mode != Mode::Adjust && shortcut == Action::Export;
        if action == Action::None
            && !brushing
            && !ctx.text_edit_focused()
            && !((navigating || brush_export) && (editing || ctx.dragged_id().is_some()))
        {
            action = shortcut;
        }
        if action != Action::None {
            self.apply(&ctx, action);
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage};
    use tempfile::TempDir;

    fn write_jpeg(path: &Path) {
        let image = RgbImage::from_pixel(8, 4, Rgb([200, 30, 30]));
        let mut bytes = Vec::new();
        JpegEncoder::new(&mut bytes)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        fs::write(path, bytes).unwrap();
    }

    use egui::accesskit::{self, NodeId, TreeUpdate};

    fn interactive_review() -> (TempDir, Context, ReviewApp) {
        let temp = TempDir::new().unwrap();
        let run = temp.path().join("run");
        fs::create_dir(&run).unwrap();
        write_jpeg(&run.join("full.jpg"));
        write_jpeg(&run.join("other.jpg"));
        fs::write(
            run.join(crate::MANIFEST_FILE),
            br#"{"version":1,"items":[
            {"id":"a","source":"a","status":"ok","target":"full.jpg","after_thumb":"full.jpg"},
            {"id":"b","source":"b","status":"ok","target":"other.jpg"}
        ]}"#,
        )
        .unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let state = ReviewState::new(run.clone(), crate::load_manifest(&run).unwrap());
        let mut app = ReviewApp::with_dest(
            &CreationContext::_new_kittest(ctx.clone()),
            state,
            temp.path().join("out").display().to_string(),
        );
        review_frame(&ctx, &mut app, vec![]);
        (temp, ctx, app)
    }

    fn review_output(
        ctx: &Context,
        app: &mut ReviewApp,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280., 900.),
            )),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.ui(ui, &mut Frame::_new_kittest()))
    }

    fn review_frame(ctx: &Context, app: &mut ReviewApp, events: Vec<egui::Event>) -> TreeUpdate {
        let mut output = review_output(ctx, app, events);
        output.textures_delta.clear();
        output.platform_output.accesskit_update.unwrap()
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn control(tree: &TreeUpdate, label: &str, role: egui::Role) -> (NodeId, accesskit::Rect) {
        let (id, node) = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == role
                    && tree.nodes.iter().any(|(id, name)| {
                        node.labelled_by().contains(id) && name.value() == Some(label)
                    })
            })
            .unwrap_or_else(|| panic!("missing {role:?} labelled {label}"));
        (*id, node.bounds().unwrap())
    }

    fn text(key: Key) -> &'static str {
        I18n::default().text(key)
    }

    fn message_text(app: &ReviewApp) -> String {
        app.message
            .as_ref()
            .map(|message| message.render(I18n::new(Lang::English)))
            .unwrap()
    }

    fn center(tree: &TreeUpdate, key: Key) -> egui::Pos2 {
        let rect = tree
            .nodes
            .iter()
            .find_map(|(_, n)| (n.label() == Some(text(key))).then(|| n.bounds().unwrap()))
            .unwrap_or_else(|| panic!("missing {key:?}"));
        egui::pos2(
            (rect.x0 + rect.x1) as f32 / 2.0,
            (rect.y0 + rect.y1) as f32 / 2.0,
        )
    }

    fn pointer(pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click(ctx: &Context, app: &mut ReviewApp, key: Key) {
        let pos = center(&review_frame(ctx, app, vec![]), key);
        review_frame(
            ctx,
            app,
            vec![
                egui::Event::PointerMoved(pos),
                pointer(pos, egui::PointerButton::Primary, true),
            ],
        );
        review_frame(
            ctx,
            app,
            vec![pointer(pos, egui::PointerButton::Primary, false)],
        );
    }

    fn brush_review() -> (TempDir, Context, ReviewApp) {
        let image = RgbImage::from_fn(240, 160, |x, y| Rgb([x as u8, y as u8, 50]));
        brush_review_with(&image, Key::Liquify)
    }

    fn brush_review_with(image: &RgbImage, mode: Key) -> (TempDir, Context, ReviewApp) {
        let (temp, ctx, mut app) = interactive_review();
        let run = app.state.run_dir();
        image.save(run.join("full.jpg")).unwrap();
        app.apply(&ctx, Action::Refresh);
        app.state.items[0].item.before_thumb = Some("full.jpg".into());
        click(&ctx, &mut app, mode);
        (temp, ctx, app)
    }

    fn preview(app: &ReviewApp) -> RgbImage {
        let pair = &app.textures.as_ref().unwrap().1;
        pair.preview.clone().unwrap()
    }

    fn wheel() -> egui::Event {
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 4.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn heal_drag_and_click_in_zoomed_after_match_replay_through_navigation_undo_and_reset() {
        use egui::{Event::PointerMoved, PointerButton::Primary};
        let mut image = RgbImage::from_pixel(240, 160, Rgb([170; 3]));
        for (x, y) in [(84, 96), (104, 96), (124, 96), (84, 118)] {
            for j in y - 2..=y + 2 {
                for i in x - 2..=x + 2 {
                    image[(i, j)] = Rgb([10; 3]);
                }
            }
        }
        let (_temp, ctx, mut app) = brush_review_with(&image, Key::Heal);
        assert_eq!(app.mode, Mode::Heal);
        app.view.set_zoom(2.0);
        app.view.center = egui::pos2(0.35, 0.6);
        let uv = app.view.uv();
        let start = center(&review_frame(&ctx, &mut app, vec![]), Key::AfterThumbnail);
        let pair = &app.textures.as_ref().unwrap().1;
        let before = pair.before.as_ref().unwrap().id();
        let after = pair.after.as_ref().unwrap().id();
        let original = preview(&app);
        let replay = |app: &ReviewApp| app.state.sessions[0].edits.render(original.clone());
        app.state.sessions[0].score = Some(4.6);
        app.state.sessions[0].export = Some(("old.jpg".into(), cp_dedup::CopyOutcome::Copied));
        review_frame(
            &ctx,
            &mut app,
            vec![PointerMoved(start), pointer(start, Primary, true)],
        );
        assert!(app.state.sessions[0].score.is_none() && app.state.sessions[0].export.is_none());
        assert!(preview(&app)[(84, 96)][0] > 140);
        let mid = start + egui::vec2(40., 0.);
        let mut output = review_output(
            &ctx,
            &mut app,
            vec![PointerMoved(mid), wheel(), key(egui::Key::A)],
        );
        assert!(!output.textures_delta.set.contains_key(&before));
        let delta = &output.textures_delta.set[&after][0];
        let [x, y] = delta.pos.unwrap();
        let egui::ImageData::Color(patch) = &delta.image;
        assert!(patch.width() < 100 && patch.height() < 50);
        assert!(patch[(104 - x, 96 - y)].r() > 140);
        output.textures_delta.clear();
        assert_eq!(
            output.platform_output.cursor_icon,
            egui::CursorIcon::Crosshair
        );
        assert_eq!(preview(&app), replay(&app));
        assert!(preview(&app)[(124, 96)][0] < 40);
        let end = start + egui::vec2(80., 0.);
        review_frame(&ctx, &mut app, vec![pointer(end, Primary, false)]);
        assert!(app.brush.drag.is_none() && app.worker.is_none());
        assert_eq!(app.view.uv(), uv);
        assert!(!app.state.has_liquify());
        assert_eq!(app.state.sessions[0].edits.heal.strokes.len(), 1);
        let first = preview(&app);
        assert_eq!(first, replay(&app));
        assert!(first[(124, 96)][0] > 140);
        assert!(first[(84, 118)][0] < 40);

        let point = start + egui::vec2(0., 44.);
        review_frame(
            &ctx,
            &mut app,
            vec![
                PointerMoved(point),
                pointer(point, Primary, true),
                pointer(point, Primary, false),
            ],
        );
        let both = preview(&app);
        assert_eq!(both, replay(&app));
        assert!(both[(84, 118)][0] > 140);
        click(&ctx, &mut app, Key::Next);
        assert!(!app.state.has_heal());
        click(&ctx, &mut app, Key::Prev);
        review_frame(&ctx, &mut app, vec![]);
        assert_eq!(preview(&app), both);
        click(&ctx, &mut app, Key::UndoStroke);
        assert_eq!(preview(&app), first);
        click(&ctx, &mut app, Key::ResetHeal);
        assert!(!app.state.has_heal());
        assert_eq!(preview(&app), original);
    }

    #[test]
    fn extending_heal_until_no_donor_fits_restores_the_whole_drag() {
        use egui::{Event::PointerMoved, PointerButton::Primary};
        let mut image = RgbImage::from_pixel(240, 160, Rgb([170; 3]));
        for x in 8..12 {
            for y in 8..12 {
                image[(x, y)] = Rgb([5; 3]);
            }
        }
        let (_temp, ctx, mut app) = brush_review_with(&image, Key::Heal);
        let original = preview(&app);
        let center = center(&review_frame(&ctx, &mut app, vec![]), Key::AfterThumbnail);
        let start = center - egui::vec2(110., 70.);
        let end = center + egui::vec2(110., 70.);
        review_frame(
            &ctx,
            &mut app,
            vec![PointerMoved(start), pointer(start, Primary, true)],
        );
        assert!(preview(&app)[(10, 10)][0] > 140);
        review_frame(&ctx, &mut app, vec![pointer(end, Primary, false)]);
        assert_eq!(preview(&app), original);
        assert_eq!(
            app.state.sessions[0].edits.render(original.clone()),
            original
        );
    }

    #[test]
    fn heal_has_labelled_controls_in_both_languages_and_blocks_export_on_slider_drag() {
        let (_temp, ctx, mut app) = brush_review();
        click(&ctx, &mut app, Key::Heal);
        assert_eq!(app.lang, Lang::ZhCn);
        for lang in [Lang::English, Lang::ZhCn] {
            app.lang = lang;
            let tree = review_frame(&ctx, &mut app, vec![]);
            let t = I18n::new(lang);
            for key in [Key::Heal, Key::UndoStroke, Key::ResetHeal, Key::HealHint] {
                let label = Some(t.text(key));
                assert!(
                    tree.nodes
                        .iter()
                        .any(|(_, n)| n.label() == label || n.value() == label),
                    "{key:?}"
                );
            }
            for key in [Key::BrushRadius, Key::BrushStrength] {
                control(&tree, t.text(key), egui::Role::Slider);
            }
        }
        let tree = review_frame(&ctx, &mut app, vec![]);
        let (_, rect) = control(&tree, text(Key::BrushStrength), egui::Role::Slider);
        let point = egui::pos2(rect.x0 as f32 + 30., ((rect.y0 + rect.y1) / 2.) as f32);
        review_frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(point),
                pointer(point, egui::PointerButton::Primary, true),
            ],
        );
        review_frame(&ctx, &mut app, vec![key(egui::Key::A)]);
        assert!(app.worker.is_none() && !app.state.has_heal());
        assert!(app.brush.heal.strength_percent < 100.0);
        assert_eq!(app.brush.liquify.strength_percent, 55.0);
    }

    #[test]
    fn changing_geometry_and_sliders_after_healing_replays_heal_last() {
        use egui::{Event::PointerMoved, PointerButton::Primary};
        let (_temp, ctx, mut app) = brush_review();
        let original = preview(&app);
        click(&ctx, &mut app, Key::Heal);
        click(&ctx, &mut app, Key::AfterThumbnail);
        assert!(app.state.has_heal());
        click(&ctx, &mut app, Key::Liquify);
        let start = center(&review_frame(&ctx, &mut app, vec![]), Key::AfterThumbnail);
        let end = start + egui::vec2(12., 0.);
        review_frame(
            &ctx,
            &mut app,
            vec![
                PointerMoved(start),
                pointer(start, Primary, true),
                PointerMoved(end),
                pointer(end, Primary, false),
            ],
        );
        assert!(app.state.has_liquify());
        let replay = |app: &ReviewApp| app.state.sessions[0].edits.render(original.clone());
        assert_eq!(preview(&app), replay(&app));
        click(&ctx, &mut app, Key::Adjust);
        app.edit(
            &ctx,
            ManualAdjustments {
                exposure: 0.6,
                sharpness: 70.0,
                ..Default::default()
            },
        );
        assert_eq!(preview(&app), replay(&app));
        click(&ctx, &mut app, Key::Liquify);
        click(&ctx, &mut app, Key::ResetLiquify);
        assert!(app.state.has_heal() && !app.state.has_liquify());
        assert_eq!(preview(&app), replay(&app));
    }

    #[test]
    fn quick_drag_within_one_frame_uses_the_release_position_and_blocks_export() {
        use egui::{Event::PointerMoved, PointerButton::Primary};
        let (_temp, ctx, mut app) = brush_review();
        let start = center(&review_frame(&ctx, &mut app, vec![]), Key::AfterThumbnail);
        let end = start + egui::vec2(15., 0.);
        review_frame(
            &ctx,
            &mut app,
            vec![
                PointerMoved(start),
                pointer(start, Primary, true),
                PointerMoved(end),
                pointer(end, Primary, false),
                PointerMoved(start),
                key(egui::Key::A),
            ],
        );
        assert!(app.worker.is_none());
        assert!(app.state.has_liquify());
        assert!(app.brush.drag.is_none());
        assert!(preview(&app)[(126, 80)][0] < 123);
    }

    #[test]
    fn brush_drag_updates_only_after_in_zoomed_uv_and_undo_covers_release() {
        use egui::{Event::PointerMoved, PointerButton::Primary};
        let (temp, ctx, mut app) = brush_review();
        app.view.set_zoom(2.0);
        app.view.center = egui::pos2(0.36, 0.6);
        let uv = app.view.uv();
        let tree = review_frame(&ctx, &mut app, vec![]);
        control(&tree, text(Key::BrushRadius), egui::Role::Slider);
        control(&tree, text(Key::BrushStrength), egui::Role::Slider);
        let start = center(&tree, Key::AfterThumbnail);
        let pair = &app.textures.as_ref().unwrap().1;
        let before = pair.before.as_ref().unwrap().id();
        let after = pair.after.as_ref().unwrap().id();
        let original = pair.original_after.clone().unwrap();
        app.state.sessions[0].score = Some(4.6);
        app.state.sessions[0].export = Some(("old.jpg".into(), cp_dedup::CopyOutcome::Copied));
        review_frame(
            &ctx,
            &mut app,
            vec![PointerMoved(start), pointer(start, Primary, true)],
        );
        assert!(!app.state.has_liquify());
        let mid = start + egui::vec2(24., 0.);
        let mut output = review_output(
            &ctx,
            &mut app,
            vec![PointerMoved(mid), wheel(), key(egui::Key::A)],
        );
        let frozen = !output.textures_delta.set.contains_key(&before);
        let patch = output.textures_delta.set.remove(&after);
        output.textures_delta.clear();
        assert!(frozen);
        assert_eq!(
            output.platform_output.cursor_icon,
            egui::CursorIcon::Crosshair
        );
        assert!(patch.unwrap()[0].pos.is_some());
        assert!(app.worker.is_none() && !temp.path().join("out").exists());
        assert!(app.state.sessions[0].score.is_none() && app.state.sessions[0].export.is_none());
        let live = preview(&app);
        assert!(live[(93, 96)][0] < original[(93, 96)][0] - 3);
        let end = mid + egui::vec2(12., 10.);
        review_frame(&ctx, &mut app, vec![pointer(end, Primary, false)]);
        assert!(app.brush.drag.is_none());
        assert_eq!(app.view.uv(), uv);
        assert_ne!(preview(&app), live);
        let final_image = preview(&app);
        app.apply(&ctx, Action::Next);
        review_frame(&ctx, &mut app, vec![]);
        assert!(!app.state.has_liquify());
        app.apply(&ctx, Action::Prev);
        review_frame(&ctx, &mut app, vec![]);
        assert_eq!(preview(&app), final_image);
        click(&ctx, &mut app, Key::UndoStroke);
        assert!(!app.state.has_liquify());
        assert_eq!(preview(&app), original);
        click(&ctx, &mut app, Key::Adjust);
        assert_eq!(app.mode, Mode::Adjust);
    }

    #[test]
    fn changing_sliders_with_strokes_matches_replay_and_liquify_reset_keeps_sliders() {
        let (_temp, ctx, mut app) = brush_review();
        let original = app
            .textures
            .as_ref()
            .unwrap()
            .1
            .original_after
            .clone()
            .unwrap();
        let push = Push::new(egui::pos2(0.5, 0.5), egui::pos2(0.6, 0.5), 0.1, 0.8).unwrap();
        app.state.push_liquify(push, true);
        app.rebuild_after(&ctx);
        click(&ctx, &mut app, Key::Adjust);
        let settings = ManualAdjustments {
            exposure: 0.8,
            sharpness: 75.0,
            ..Default::default()
        };
        app.edit(&ctx, settings);
        let replayed = app.state.sessions[0].edits.render(original.clone());
        assert_eq!(preview(&app), replayed);
        click(&ctx, &mut app, Key::Liquify);
        click(&ctx, &mut app, Key::ResetLiquify);
        assert!(!app.state.has_liquify());
        assert_eq!(app.state.adjustments(), settings);
        assert_eq!(preview(&app), settings.apply(original));
    }

    #[test]
    fn brushes_preserve_pan_on_before_and_secondary_after_and_lock_busy_edits() {
        check_pan_and_busy(Key::Liquify);
        check_pan_and_busy(Key::Heal);
    }

    fn check_pan_and_busy(mode: Key) {
        use egui::{
            Event::PointerMoved,
            PointerButton::{Middle, Primary, Secondary},
        };
        let (_temp, ctx, mut app) = brush_review();
        click(&ctx, &mut app, mode);
        let pos = center(&review_frame(&ctx, &mut app, vec![]), Key::AfterThumbnail);
        review_frame(&ctx, &mut app, vec![PointerMoved(pos), wheel()]);
        assert!(app.view.zoom > MIN_ZOOM);
        app.view.set_zoom(2.0);
        for (image, button) in [
            (Key::Before, Primary),
            (Key::AfterThumbnail, Secondary),
            (Key::AfterThumbnail, Middle),
        ] {
            let start = center(&review_frame(&ctx, &mut app, vec![]), image);
            let old = app.view.center;
            let end = start + egui::vec2(12., 0.);
            review_frame(
                &ctx,
                &mut app,
                vec![PointerMoved(start), pointer(start, button, true)],
            );
            review_frame(&ctx, &mut app, vec![PointerMoved(end)]);
            review_frame(&ctx, &mut app, vec![pointer(end, button, false)]);
            assert!(app.view.center.x < old.x);
            assert!(!app.state.has_liquify() && !app.state.has_heal());
        }
        app.busy = Some(Busy::Scoring);
        let start = center(&review_frame(&ctx, &mut app, vec![]), Key::AfterThumbnail);
        let end = start + egui::vec2(14., 0.);
        review_frame(
            &ctx,
            &mut app,
            vec![PointerMoved(start), pointer(start, Primary, true)],
        );
        review_frame(&ctx, &mut app, vec![PointerMoved(end)]);
        review_frame(&ctx, &mut app, vec![pointer(end, Primary, false)]);
        assert!(!app.state.has_liquify() && !app.state.has_heal());
    }

    #[test]
    fn labelled_controls_and_focused_slider_arrows_stay_on_one_item() {
        let (_temp, ctx, mut app) = interactive_review();
        let tree = review_frame(&ctx, &mut app, vec![]);
        control(&tree, text(Key::OutputDirectory), egui::Role::TextInput);
        for translation_key in [
            Key::Exposure,
            Key::Contrast,
            Key::Saturation,
            Key::Temperature,
            Key::Tint,
            Key::Sharpness,
        ] {
            let label = text(translation_key);
            let (id, _) = control(&tree, label, egui::Role::Slider);
            let focus = egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Focus,
                target_tree: accesskit::TreeId::ROOT,
                target_node: id,
                data: None,
            });
            assert_eq!(review_frame(&ctx, &mut app, vec![focus]).focus, id);
            let before = app.state.adjustments();
            review_frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight)]);
            assert_eq!(app.state.current_index(), 0, "{label}");
            assert_ne!(app.state.adjustments(), before, "{label}");
            review_frame(&ctx, &mut app, vec![key(egui::Key::ArrowLeft)]);
            assert_eq!(app.state.current_index(), 0, "{label}");
            review_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown)]);
            assert_eq!(app.state.current_index(), 0, "{label}");
            assert!(app.state.sessions[1].edits.is_identity());
        }
    }

    fn drag_exposure(ctx: &Context, app: &mut ReviewApp) -> (NodeId, egui::Pos2) {
        let tree = review_frame(ctx, app, vec![]);
        let (id, rect) = control(&tree, text(Key::Exposure), egui::Role::Slider);
        let y = ((rect.y0 + rect.y1) * 0.5) as f32;
        let pos = egui::pos2(rect.x1 as f32 - 18., y);
        review_frame(
            ctx,
            app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(ctx.dragged_id().unwrap().accesskit_id(), id);
        assert!(app.state.adjustments().exposure > 1.);
        (id, egui::pos2(rect.x0 as f32 + 18., y))
    }

    #[test]
    fn export_shortcut_ends_drag_and_accepts_the_submitted_settings() {
        let (temp, ctx, mut app) = interactive_review();
        let (_, left) = drag_exposure(&ctx, &mut app);
        let submitted = app.state.adjustments();
        review_frame(&ctx, &mut app, vec![key(egui::Key::A)]);
        assert!(app.busy.is_some());
        assert!(ctx.dragged_id().is_none());
        assert!(ctx.memory(|m| m.focused()).is_none());
        app.edit(&ctx, ManualAdjustments::default());
        assert_eq!(app.state.adjustments(), submitted);
        let start = std::time::Instant::now();
        loop {
            let tree = review_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(left)]);
            assert_eq!(app.state.adjustments(), submitted);
            if app.busy.is_none() {
                assert!(tree.nodes.iter().any(|(_, n)| {
                    n.value().is_some_and(|v| {
                        v.contains(&format!(
                            "{}: {}",
                            text(Key::LastExport),
                            I18n::default().copy_outcome(cp_dedup::CopyOutcome::Copied)
                        ))
                    })
                }));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.state.current_decision(), Some(Decision::Accept));
        let exported = image::open(temp.path().join("out/full.jpg"))
            .unwrap()
            .into_rgb8();
        assert!(exported[(0, 0)][0] > 240);
    }

    #[test]
    fn dragging_blocks_navigation_and_cannot_follow_a_switch_or_refresh() {
        for action in [Action::Next, Action::Refresh] {
            let (_temp, ctx, mut app) = interactive_review();
            let (id, left) = drag_exposure(&ctx, &mut app);
            review_frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight)]);
            assert_eq!(app.state.current_index(), 0);
            assert!(ctx.dragged_id().is_some());
            app.apply(&ctx, action);
            assert!(ctx.dragged_id().is_none());
            let expected = app.state.adjustments();
            let tree = review_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(left)]);
            if action == Action::Next {
                assert_ne!(
                    id,
                    control(&tree, text(Key::Exposure), egui::Role::Slider).0
                );
                assert_eq!(app.state.current_index(), 1);
            }
            assert_eq!(app.state.adjustments(), expected);
            assert!(app.state.sessions[1].edits.is_identity());
        }
    }

    #[test]
    fn replaced_target_clears_preview_score_and_export_until_f5() {
        let (temp, ctx, mut app) = interactive_review();
        let job = app.state.job(Task::Score).unwrap();
        app.state
            .finish(job, Ok(crate::jobs::Output::Score(4.5)))
            .unwrap();
        let job = app
            .state
            .job(Task::Export(temp.path().join("out")))
            .unwrap();
        let result = job.execute(&mut None, || false);
        app.state.finish(job, result).unwrap();
        review_frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight)]);
        assert_eq!(app.state.current_index(), 1);
        review_frame(&ctx, &mut app, vec![key(egui::Key::ArrowLeft)]);
        review_frame(&ctx, &mut app, vec![]);
        assert_eq!(app.state.current_index(), 0);
        assert!(app.textures.as_ref().unwrap().1.after.is_some());
        RgbImage::new(12, 6)
            .save(app.state.run_dir().join("full.jpg"))
            .unwrap();
        app.apply(&ctx, Action::Export);
        let start = std::time::Instant::now();
        while app.busy.is_some() {
            assert!(start.elapsed() < Duration::from_secs(10));
            review_frame(&ctx, &mut app, vec![]);
        }
        assert!(message_text(&app).contains("F5"));
        assert!(app.textures.is_none());
        assert!(app.state.sessions[0].score.is_none());
        assert!(app.state.sessions[0].export.is_none());
        assert!(!app.state.current_item().unwrap().can_accept());
        assert_eq!(fs::read_dir(temp.path().join("out")).unwrap().count(), 1);
        review_frame(&ctx, &mut app, vec![key(egui::Key::F5)]);
        review_frame(&ctx, &mut app, vec![]);
        assert!(app.state.current_item().unwrap().can_accept());
        assert_eq!(
            app.textures
                .as_ref()
                .unwrap()
                .1
                .after
                .as_ref()
                .unwrap()
                .resolution(),
            [12, 6]
        );
    }

    #[test]
    fn launcher_eof_requests_review_shutdown() {
        let (_temp, ctx, mut app) = interactive_review();
        let (reader, writer) = std::io::pipe().unwrap();
        app.watch_launcher(ctx.clone(), reader).unwrap();
        assert!(!app.closing.load(Ordering::Relaxed));
        drop(writer);
        let start = std::time::Instant::now();
        while !app.closing.load(Ordering::Relaxed) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut output = ctx.run_ui(Default::default(), |ui| {
            app.ui(ui, &mut Frame::_new_kittest())
        });
        output.textures_delta.clear();
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::Close))
        );
    }

    #[test]
    fn f5_refresh_preserves_view_on_error_then_reloads_same_index() {
        let temp = TempDir::new().unwrap();
        let run = temp.path();
        let manifest = run.join(crate::MANIFEST_FILE);
        write_jpeg(&run.join("thumb.jpg"));
        fs::write(
            &manifest,
            br#"{"version":1,"items":[
                {"id":"a","source":"a","status":"ok","target":"thumb.jpg","before_thumb":"thumb.jpg"}
            ]}"#,
        )
        .unwrap();
        let mut state = ReviewState::new(run.to_path_buf(), crate::load_manifest(run).unwrap());
        let dest = TempDir::new().unwrap();
        let job = state.job(Task::Export(dest.path().to_owned())).unwrap();
        let result = job.execute(&mut None, || false);
        state.finish(job, result).unwrap();
        let ctx = Context::default();
        let mut app = ReviewApp::new(&CreationContext::_new_kittest(ctx.clone()), state);
        app.view.set_zoom(2.0);
        app.view.center = egui::pos2(0.3, 0.6);
        let frame = |app: &mut ReviewApp, pressed| {
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::F5,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            ctx.run_ui(input, |ui| app.ui(ui, &mut Frame::_new_kittest()))
                .textures_delta
                .clear();
        };

        fs::write(&manifest, b"{").unwrap();
        frame(&mut app, true);
        frame(&mut app, false);
        assert!(message_text(&app).contains("failed to parse manifest"));
        assert_eq!(app.state.len(), 1);
        assert_eq!(app.view.zoom, 2.0);
        assert_eq!(app.view.center, egui::pos2(0.3, 0.6));
        assert!(app.textures.as_ref().unwrap().1.before.is_some());

        fs::write(
            &manifest,
            br#"{"version":1,"items":[
                {"id":"a","source":"a","status":"ok","target":"thumb.jpg","after_thumb":"thumb.jpg"},
                {"id":"b","source":"b","status":"failed"}
            ]}"#,
        )
        .unwrap();
        frame(&mut app, true);
        frame(&mut app, false);
        assert!(app.message.is_none());
        assert_eq!(app.state.len(), 2);
        assert_eq!(app.state.current_decision(), Some(Decision::Accept));
        assert_eq!(app.view.uv(), ZoomPan::default().uv());
        let (_, pair) = app.textures.as_ref().unwrap();
        assert!(pair.before.is_none());
        assert!(pair.after.is_some());
    }

    #[test]
    fn a_exports_only_outside_text_input_and_jobs_cannot_overlap() {
        let temp = TempDir::new().unwrap();
        let run = temp.path().join("run");
        fs::create_dir(&run).unwrap();
        write_jpeg(&run.join("full.jpg"));
        fs::write(
            run.join(crate::MANIFEST_FILE),
            br#"{"version":1,"items":[
            {"id":"a","source":"a","status":"ok","target":"full.jpg"},
            {"id":"b","source":"b","status":"failed"}
        ]}"#,
        )
        .unwrap();
        let state = ReviewState::new(run.clone(), crate::load_manifest(&run).unwrap());
        let ctx = Context::default();
        let dest = temp.path().join("out");
        let mut app = ReviewApp::with_dest(
            &CreationContext::_new_kittest(ctx.clone()),
            state,
            dest.display().to_string(),
        );
        let frame = |app: &mut ReviewApp, pressed| {
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            ctx.run_ui(input, |ui| app.ui(ui, &mut Frame::_new_kittest()))
                .textures_delta
                .clear();
        };
        frame(&mut app, false);
        let field = egui::Id::unique("output_directory");
        ctx.memory_mut(|m| m.request_focus(field));
        frame(&mut app, true);
        assert!(app.worker.is_none());
        assert!(!dest.exists());
        frame(&mut app, false);
        ctx.memory_mut(|m| m.surrender_focus(field));
        frame(&mut app, true);
        assert!(app.busy.is_some());
        app.apply(&ctx, Action::Next);
        app.apply(&ctx, Action::Reject);
        app.apply(&ctx, Action::Export);
        assert_eq!(app.state.current_index(), 0);
        assert_eq!(app.state.current_decision(), None);
        let start = std::time::Instant::now();
        while app.busy.is_some() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
            app.poll(&ctx);
        }
        assert_eq!(app.state.current_decision(), Some(Decision::Accept));
        assert!(dest.join("full.jpg").exists());
        assert_eq!(app.state.current_index(), 0);
    }

    #[test]
    fn editing_updates_only_after_texture_and_keeps_shared_view() {
        let temp = TempDir::new().unwrap();
        let run = temp.path();
        write_jpeg(&run.join("thumb.jpg"));
        fs::write(
            run.join(crate::MANIFEST_FILE),
            br#"{"version":1,"items":[
            {"id":"a","source":"a","status":"ok","target":"thumb.jpg",
             "before_thumb":"thumb.jpg","after_thumb":"thumb.jpg"}
        ]}"#,
        )
        .unwrap();
        let state = ReviewState::new(run.to_owned(), crate::load_manifest(run).unwrap());
        let ctx = Context::default();
        let mut app = ReviewApp::new(&CreationContext::_new_kittest(ctx.clone()), state);
        app.ensure_textures(&ctx);
        app.view.set_zoom(3.0);
        app.view.center = egui::pos2(0.4, 0.6);
        let uv = app.view.uv();
        let pair = &app.textures.as_ref().unwrap().1;
        let before = pair.before.as_ref().unwrap().id();
        let after = pair.after.as_ref().unwrap().id();
        let original = color_image(pair.original_after.as_ref().unwrap());
        ctx.tex_manager().write().take_delta().clear();
        for a in [
            ManualAdjustments {
                exposure: -1.0,
                ..Default::default()
            },
            ManualAdjustments::default(),
        ] {
            app.edit(&ctx, a);
            let mut delta = ctx.tex_manager().write().take_delta();
            assert!(delta.free.is_empty());
            assert_eq!(delta.set.len(), 1);
            assert!(delta.set.contains_key(&after));
            assert_ne!(after, before);
            let egui::ImageData::Color(pixels) = &delta.set[&after][0].image;
            assert_eq!(pixels.as_ref() == &original, a.is_identity());
            delta.clear();
            assert_eq!(app.view.uv(), uv);
        }
    }

    #[test]
    fn decodes_valid_thumbnail_and_preserves_aspect_ratio() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("thumb.jpg");
        write_jpeg(&path);
        let image = decode_thumbnail(temp.path(), "thumb.jpg", 480).unwrap();
        assert_eq!(image.dimensions(), (8, 4));
        let fitted = fit_size(Vec2::new(8.0, 4.0), Vec2::new(480.0, 480.0));
        assert_eq!(fitted, Vec2::new(8.0, 4.0));
    }

    #[test]
    fn wide_thumbnail_is_resized_before_texture_upload_and_editing() {
        let (_temp, ctx, mut app) = interactive_review();
        RgbImage::new(17_000, 4)
            .save(app.state.run_dir().join("full.jpg"))
            .unwrap();
        app.apply(&ctx, Action::Refresh);
        review_frame(&ctx, &mut app, vec![]);
        app.edit(
            &ctx,
            ManualAdjustments {
                exposure: 1.,
                ..Default::default()
            },
        );
        let pair = &app.textures.as_ref().unwrap().1;
        assert_eq!(pair.original_after.as_ref().unwrap().dimensions(), (480, 1));
        assert_eq!(pair.after.as_ref().unwrap().resolution(), [480, 1]);
    }

    #[test]
    fn thumbnail_limits_reject_large_headers_and_files() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("thumb.jpg");
        write_jpeg(&path);
        let mut bytes = fs::read(&path).unwrap();
        let sof = bytes.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
        for (h, w) in [(1_u16, 33_000_u16), (4096, 4096)] {
            bytes[sof + 5..sof + 7].copy_from_slice(&h.to_be_bytes());
            bytes[sof + 7..sof + 9].copy_from_slice(&w.to_be_bytes());
            fs::write(&path, &bytes).unwrap();
            assert!(decode_thumbnail(temp.path(), "thumb.jpg", 480).is_none());
        }
        write_jpeg(&path);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_THUMB_BYTES + 1)
            .unwrap();
        assert!(decode_thumbnail(temp.path(), "thumb.jpg", 480).is_none());
    }

    #[test]
    fn missing_or_corrupt_thumbnail_returns_none() {
        let temp = TempDir::new().unwrap();
        assert!(decode_thumbnail(temp.path(), "missing.jpg", 480).is_none());
        fs::write(temp.path().join("bad.jpg"), b"not a jpeg").unwrap();
        assert!(decode_thumbnail(temp.path(), "bad.jpg", 480).is_none());
    }

    #[test]
    fn thumbnail_path_rejects_absolute_and_parent_escape() {
        let temp = TempDir::new().unwrap();
        assert!(safe_thumbnail_path(temp.path(), "/etc/passwd").is_none());
        assert!(safe_thumbnail_path(temp.path(), "../outside.jpg").is_none());
    }

    #[test]
    fn zoom_pan_view_zooms_pans_and_clamps() {
        let mut view = ZoomPan::default();
        assert!((view.uv().width() - 1.0).abs() < 1e-6);
        assert!((view.uv().height() - 1.0).abs() < 1e-6);

        view.set_zoom(2.0);
        assert!((view.uv().width() - 0.5).abs() < 1e-6);
        assert_eq!(view.center, egui::pos2(0.5, 0.5));
        view.center = egui::pos2(0.0, 1.0);
        view.clamp_center();
        assert_eq!(view.center, egui::pos2(0.25, 0.75));

        view.center = egui::pos2(0.5, 0.5);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(100.0, 100.0));
        view.pan_by(Vec2::new(10.0, 0.0), rect);
        assert!((view.center.x - 0.45).abs() < 1e-6);
        assert!((view.center.y - 0.5).abs() < 1e-6);

        view.set_zoom(100.0);
        assert_eq!(view.zoom, MAX_ZOOM);
        view.set_zoom(0.1);
        assert_eq!(view.zoom, MIN_ZOOM);
    }

    #[test]
    fn zoom_at_keeps_the_anchor_under_the_pointer() {
        let mut view = ZoomPan::default();
        let relative = Vec2::new(0.25, 0.75);
        let old_uv = view.uv();
        let anchor = egui::pos2(
            old_uv.min.x + relative.x * old_uv.width(),
            old_uv.min.y + relative.y * old_uv.height(),
        );
        view.zoom_at(anchor, relative, 2.0);
        let new_uv = view.uv();
        let new_anchor = egui::pos2(
            new_uv.min.x + relative.x * new_uv.width(),
            new_uv.min.y + relative.y * new_uv.height(),
        );
        assert!((new_anchor.x - anchor.x).abs() < 1e-6);
        assert!((new_anchor.y - anchor.y).abs() < 1e-6);
        assert!((new_uv.width() - 0.5).abs() < 1e-6);
    }
}
