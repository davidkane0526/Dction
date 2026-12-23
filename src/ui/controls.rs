//! 自绘控件库：按钮、开关、分段、滑杆、输入、下拉、复选/单选、键帽、
//! 菜单、分组与设置行、导航项、对话框外壳、Toast。
//!
//! 约定：
//! - 圆角阶梯：对话框 16 / 分组 12 / 控件 8 / 小件 6；间距取 4、8 的倍数。
//! - 每个可点击控件都有 悬停 / 按下 / 键盘焦点 / 禁用 四态，过渡时长取 `theme::motion()`。
//! - 对话框打开时，底层页面的控件自动退出焦点序列（见 `click_sense`）。

use super::icons::{paint_icon, Icon};
use super::theme::{dialog_shadow, font, font_semibold, mix, motion, popup_shadow, Palette};
use egui::{
    pos2, vec2, Align2, Color32, FontId, Id, Key, Painter, Pos2, Rect, Response, RichText, Sense,
    Stroke, Ui, Vec2,
};
use std::sync::Arc;

pub const DIALOG_RADIUS: f32 = 16.0;
pub const CARD_RADIUS: f32 = 12.0;
pub const CTRL_RADIUS: f32 = 8.0;
pub const SMALL_RADIUS: f32 = 6.0;
pub const CTRL_HEIGHT: f32 = 32.0;
/// 自绘标题栏高度（仅 Windows；其他平台用系统标题栏）。
pub const TITLEBAR_H: f32 = if cfg!(windows) { 40.0 } else { 0.0 };

// ---------------------------------------------------------------- 基础

const MODAL_MARK: &str = "km_modal_pass";
const POPUP_MARK: &str = "km_popup_pass";

fn marked_recently(ctx: &egui::Context, key: &'static str) -> bool {
    let now = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<u64>(Id::new(key)))
        .is_some_and(|n| now.saturating_sub(n) <= 1)
}
fn mark(ctx: &egui::Context, key: &'static str) {
    let now = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(Id::new(key), now));
}

/// 自绘下拉/菜单是否打开（打开时 Esc 只关闭它，不关闭所在对话框）。
pub fn popup_active(ctx: &egui::Context) -> bool {
    marked_recently(ctx, POPUP_MARK)
}

/// 对话框盖住页面时，底层控件不可获得焦点。
fn covered_by_modal(ui: &Ui) -> bool {
    ui.layer_id().order == egui::Order::Background && marked_recently(ui.ctx(), MODAL_MARK)
}

fn click_sense(ui: &Ui, enabled: bool) -> Sense {
    if !enabled {
        Sense::hover()
    } else if covered_by_modal(ui) {
        Sense {
            click: true,
            drag: false,
            focusable: false,
        }
    } else {
        Sense::click()
    }
}

/// 悬停进度 0..1（按下视为满值）。
fn hover_t(ui: &Ui, resp: &Response) -> f32 {
    ui.ctx()
        .animate_bool_with_time(resp.id.with("hover"), resp.hovered(), motion())
}

/// 键盘焦点环。
pub fn focus_ring(ui: &Ui, pal: &Palette, resp: &Response, rect: Rect, radius: f32) {
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            radius + 2.0,
            Stroke::new(2.0_f32, pal.accent),
        );
    }
}

/// 单行文本：超宽时省略号截断。返回 (galley, 是否截断)。
pub fn fit_text(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(font, color),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_w.max(8.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}

pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

fn paint_left(painter: &Painter, left: Pos2, galley: Arc<egui::Galley>) {
    let p = pos2(left.x, left.y - galley.size().y / 2.0);
    painter.galley(p, galley, Color32::PLACEHOLDER);
}

/// 凸起面：贴地阴影 + 面 + 发丝边。按下时阴影消失。
fn paint_raised(
    painter: &Painter,
    pal: &Palette,
    rect: Rect,
    radius: f32,
    fill: Color32,
    pressed: bool,
) {
    if !pressed {
        painter.rect_filled(
            rect.translate(vec2(0.0, 1.0)),
            radius,
            Color32::from_black_alpha(if pal.dark { 70 } else { 26 }),
        );
    }
    painter.rect(rect, radius, fill, Stroke::new(1.0_f32, pal.border));
}

pub fn label(ui: &mut Ui, text: &str, size: f32, color: Color32) -> Response {
    ui.add(egui::Label::new(RichText::new(text).font(font(size)).color(color)).wrap())
}

pub fn label_strong(ui: &mut Ui, text: &str, size: f32, color: Color32) -> Response {
    ui.add(egui::Label::new(RichText::new(text).font(font_semibold(size)).color(color)).wrap())
}

// ---------------------------------------------------------------- 分组与行

pub fn card_with_margin<R>(
    ui: &mut Ui,
    pal: &Palette,
    margin: egui::Margin,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let w = ui.available_width();
    egui::Frame::none()
        .fill(pal.card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(CARD_RADIUS)
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width((w - margin.sum().x - 2.0).max(0.0));
            add(ui)
        })
        .inner
}

/// 设置分组：标题在底板之外，行与行之间用发丝线分隔。
pub fn group<R>(ui: &mut Ui, pal: &Palette, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    if !title.is_empty() {
        label(ui, title, 13.0, pal.text_muted);
        ui.add_space(4.0);
    }
    let r = card_with_margin(ui, pal, egui::Margin::symmetric(18.0, 4.0), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        add(ui)
    });
    ui.add_space(24.0);
    r
}

/// 表单字段标签。
pub fn field_label(ui: &mut Ui, pal: &Palette, text: &str) {
    label(ui, text, 12.0, pal.text_muted);
}

pub fn hint(ui: &mut Ui, pal: &Palette, text: &str) {
    label(ui, text, 12.0, pal.text_hint);
}

pub fn divider(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0_f32, pal.divider),
    );
}

/// 标题 + 说明在左、控件在右的设置行。`reserve_right` 是控件所需宽度。
pub fn setting_row(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    desc: Option<&str>,
    reserve_right: f32,
    control: impl FnOnce(&mut Ui),
) {
    let w = ui.available_width();
    let text_w = (w - reserve_right - 16.0).max(96.0);
    let t = ui
        .painter()
        .layout(title.to_owned(), font(14.0), pal.text, text_w);
    let d = desc.filter(|d| !d.is_empty()).map(|d| {
        ui.painter()
            .layout(d.to_owned(), font(12.0), pal.text_hint, text_w)
    });
    let text_h = t.size().y + d.as_ref().map_or(0.0, |d| d.size().y + 3.0);
    let h = (text_h + 24.0).max(52.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let mut y = rect.center().y - text_h / 2.0;
        let th = t.size().y;
        ui.painter().galley(pos2(rect.left(), y), t, pal.text);
        y += th + 3.0;
        if let Some(d) = d {
            ui.painter().galley(pos2(rect.left(), y), d, pal.text_hint);
        }
    }
    let ctrl = Rect::from_min_max(pos2(rect.right() - reserve_right, rect.top()), rect.max);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(ctrl)
            .id_salt(title)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    control(&mut child);
}

pub fn switch_row(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    desc: Option<&str>,
    on: &mut bool,
) -> bool {
    let mut changed = false;
    setting_row(ui, pal, title, desc, 48.0, |ui| {
        changed = switch(ui, pal, on).changed();
    });
    changed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerKind {
    Info,
    Warn,
    Error,
    Success,
}

/// 行内提示：图标 + 文本，浅色底。
pub fn banner(ui: &mut Ui, pal: &Palette, kind: BannerKind, text: &str) {
    let (bg, fg, icon) = match kind {
        BannerKind::Info => (pal.field, pal.text_muted, Icon::Info),
        BannerKind::Warn => (pal.warning_soft, pal.warning, Icon::Warning),
        BannerKind::Error => (pal.danger_soft, pal.danger, Icon::Error),
        BannerKind::Success => (pal.field, pal.success, Icon::Success),
    };
    let w = ui.available_width();
    let galley = ui
        .painter()
        .layout(text.to_owned(), font(12.0), fg, (w - 48.0).max(80.0));
    let h = galley.size().y + 16.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CTRL_RADIUS, bg);
        paint_icon(
            ui.painter(),
            Rect::from_center_size(
                pos2(rect.left() + 20.0, rect.top() + 16.0),
                Vec2::splat(16.0),
            ),
            icon,
            fg,
        );
        ui.painter()
            .galley(pos2(rect.left() + 36.0, rect.top() + 8.0), galley, fg);
    }
}

/// 空状态：图标 + 标题 + 说明 + 可选操作。返回操作是否点击。
pub fn empty_state(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    title: &str,
    body: &str,
    action: Option<&str>,
) -> bool {
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.28).clamp(24.0, 160.0));
        let (r, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
        paint_icon(ui.painter(), r, icon, pal.text_hint);
        ui.add_space(8.0);
        label_strong(ui, title, 15.0, pal.text);
        ui.scope(|ui| {
            ui.set_max_width(360.0);
            label(ui, body, 14.0, pal.text_muted);
        });
        if let Some(a) = action {
            ui.add_space(8.0);
            clicked = button(ui, pal, a, BtnKind::Secondary).clicked();
        }
    });
    clicked
}

// ---------------------------------------------------------------- 开关 / 分段 / 滑杆

pub fn switch(ui: &mut Ui, pal: &Palette, on: &mut bool) -> Response {
    let sense = click_sense(ui, true);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(42.0, 24.0), sense);
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, ""));
    if ui.is_rect_visible(rect) {
        let t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("on"), *on, motion());
        let h = hover_t(ui, &resp);
        let track = Rect::from_center_size(rect.center(), vec2(42.0, 24.0));
        let off_fill = mix(pal.field, pal.field_hover, h);
        let on_fill = mix(pal.accent_fill, pal.accent_fill_hover, h);
        ui.painter().rect(
            track,
            12.0,
            mix(off_fill, on_fill, t),
            Stroke::new(1.0_f32, mix(pal.control_border, on_fill, t)),
        );
        let r = 7.0 + 0.5 * h + 1.0 * t;
        let x = egui::lerp(track.left() + 12.0..=track.right() - 12.0, t);
        let knob = mix(pal.text_muted, Color32::WHITE, t);
        ui.painter()
            .circle_filled(pos2(x, track.center().y), r, knob);
        focus_ring(ui, pal, &resp, track, 12.0);
    }
    resp
}

/// 分段控件：滑块在选项间平移。左右方向键切换。
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, l)| (text_width(ui, l, font_semibold(13.0)) + 24.0).ceil())
        .collect();
    let total = widths.iter().sum::<f32>() + 4.0;
    let (rect, group) = ui.allocate_exact_size(vec2(total, CTRL_HEIGHT), Sense::hover());
    let mut segs = Vec::with_capacity(options.len());
    let mut x = rect.left() + 2.0;
    for w in &widths {
        segs.push(Rect::from_min_size(
            pos2(x, rect.top() + 2.0),
            vec2(*w, CTRL_HEIGHT - 4.0),
        ));
        x += w;
    }
    let mut changed = false;
    let sense = click_sense(ui, true);
    let resps: Vec<Response> = segs
        .iter()
        .enumerate()
        .map(|(i, r)| ui.interact(*r, group.id.with(i), sense))
        .collect();
    for (i, r) in resps.iter().enumerate() {
        if r.clicked() && *value != options[i].0 {
            *value = options[i].0;
            changed = true;
        }
    }
    let sel = options.iter().position(|(v, _)| v == value);
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CTRL_RADIUS, pal.field);
        if let Some(i) = sel {
            let ctx = ui.ctx();
            let l = ctx.animate_value_with_time(
                group.id.with("l"),
                segs[i].left() - rect.left(),
                motion(),
            );
            let w = ctx.animate_value_with_time(group.id.with("w"), segs[i].width(), motion());
            let thumb = Rect::from_min_size(
                pos2(rect.left() + l, segs[i].top()),
                vec2(w, segs[i].height()),
            );
            paint_raised(ui.painter(), pal, thumb, SMALL_RADIUS, pal.raised, false);
        }
        for (i, r) in resps.iter().enumerate() {
            let selected = sel == Some(i);
            let fg = if selected {
                pal.text
            } else {
                mix(pal.text_muted, pal.text, hover_t(ui, r))
            };
            ui.painter().text(
                segs[i].center(),
                Align2::CENTER_CENTER,
                options[i].1,
                if selected {
                    font_semibold(13.0)
                } else {
                    font(13.0)
                },
                fg,
            );
            focus_ring(ui, pal, r, segs[i], SMALL_RADIUS);
        }
    }
    changed
}

pub fn slider_f32(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click_and_drag());
    let (min, max) = (*range.start(), *range.end());
    let (x0, x1) = (rect.left() + 8.0, rect.right() - 8.0);
    let mut new = *value;
    if resp.dragged() || resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            new = min + ((p.x - x0) / (x1 - x0)).clamp(0.0, 1.0) * (max - min);
        }
    }
    if resp.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                resp.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    ..Default::default()
                },
            )
        });
        let step = (max - min) / 100.0;
        let (l, r) = ui.input(|i| {
            (
                i.num_presses(Key::ArrowLeft) as f32,
                i.num_presses(Key::ArrowRight) as f32,
            )
        });
        new = (new + (r - l) * step).clamp(min, max);
    }
    let changed = (new - *value).abs() > f32::EPSILON;
    if changed {
        *value = new;
    }
    if ui.is_rect_visible(rect) {
        let cy = rect.center().y;
        let t = if max > min {
            ((*value - min) / (max - min)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let kx = egui::lerp(x0..=x1, t);
        let track = Rect::from_min_max(pos2(x0, cy - 2.0), pos2(x1, cy + 2.0));
        ui.painter().rect_filled(track, 2.0, pal.selected);
        ui.painter().rect_filled(
            Rect::from_min_max(track.min, pos2(kx, track.max.y)),
            2.0,
            pal.accent_fill,
        );
        let k = pos2(kx, cy);
        let h = hover_t(ui, &resp);
        ui.painter().circle_filled(
            k + vec2(0.0, 1.0),
            8.0,
            Color32::from_black_alpha(if pal.dark { 90 } else { 36 }),
        );
        ui.painter()
            .circle(k, 8.0, pal.raised, Stroke::new(1.0_f32, pal.border));
        ui.painter().circle_filled(k, 4.0 + h, pal.accent_fill);
        if resp.has_focus() {
            ui.painter()
                .circle_stroke(k, 10.0, Stroke::new(2.0_f32, pal.accent));
        }
    }
    changed
}

pub fn slider_u32(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    width: f32,
) -> bool {
    let (lo, hi) = (*range.start(), *range.end());
    let mut f = *value as f32;
    if !slider_f32(ui, pal, &mut f, lo as f32..=hi as f32, width) {
        return false;
    }
    // 方向键步进可能不足 1，至少走一格
    let mut n = f.round() as u32;
    if n == *value {
        n = if f > *value as f32 {
            n + 1
        } else {
            n.saturating_sub(1)
        };
    }
    let n = n.clamp(lo, hi);
    let changed = n != *value;
    *value = n;
    changed
}

/// 右侧带等宽读数的滑杆。
pub fn slider_with_value(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
    readout: impl Fn(f32) -> String,
) -> bool {
    // 所在布局为右对齐：先读数，后滑杆
    let (rect, _) = ui.allocate_exact_size(vec2(48.0, 24.0), Sense::hover());
    let changed = slider_f32(ui, pal, value, range, width);
    ui.painter().text(
        rect.right_center(),
        Align2::RIGHT_CENTER,
        readout(*value),
        font(12.0),
        pal.text_muted,
    );
    changed
}

// ---------------------------------------------------------------- 按钮

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    Secondary,
    Danger,
    Ghost,
}

/// 按钮规格；常用情形走 `button` / `button_icon` 等便捷函数。
pub struct Btn<'a> {
    pub label: &'a str,
    pub kind: BtnKind,
    pub icon: Option<Icon>,
    pub chevron: bool,
    pub enabled: bool,
    pub width: Option<f32>,
}

impl<'a> Btn<'a> {
    pub fn new(label: &'a str, kind: BtnKind) -> Self {
        Self {
            label,
            kind,
            icon: None,
            chevron: false,
            enabled: true,
            width: None,
        }
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn chevron(mut self) -> Self {
        self.chevron = true;
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
    fn extras(&self) -> f32 {
        self.icon.map_or(0.0, |_| 22.0) + if self.chevron { 20.0 } else { 0.0 }
    }

    pub fn measure(&self, ui: &Ui) -> f32 {
        self.width.unwrap_or_else(|| {
            (text_width(ui, self.label, font_semibold(14.0)) + 28.0 + self.extras())
                .max(64.0)
                .ceil()
        })
    }

    pub fn show(self, ui: &mut Ui, pal: &Palette) -> Response {
        let width = self.measure(ui);
        let sense = click_sense(ui, self.enabled);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, CTRL_HEIGHT), sense);
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, self.enabled, self.label)
        });
        let mut elided = false;
        if ui.is_rect_visible(rect) {
            let h = hover_t(ui, &resp);
            let down = resp.is_pointer_button_down_on();
            let painter = ui.painter();
            let fg = match (self.enabled, self.kind) {
                (false, _) => pal.disabled,
                (_, BtnKind::Primary | BtnKind::Danger) => Color32::WHITE,
                (_, BtnKind::Secondary) => pal.text,
                (_, BtnKind::Ghost) => mix(pal.text_muted, pal.text, h),
            };
            if !self.enabled {
                if self.kind != BtnKind::Ghost {
                    painter.rect_filled(rect, CTRL_RADIUS, pal.field);
                }
            } else {
                match self.kind {
                    BtnKind::Primary | BtnKind::Danger => {
                        let (a, b) = if self.kind == BtnKind::Primary {
                            (pal.accent_fill, pal.accent_fill_hover)
                        } else {
                            (pal.danger_fill, pal.danger_fill_hover)
                        };
                        paint_raised(painter, pal, rect, CTRL_RADIUS, mix(a, b, h), down);
                    }
                    BtnKind::Secondary => {
                        let over = if pal.dark {
                            mix(pal.raised, Color32::WHITE, 0.07)
                        } else {
                            mix(pal.raised, Color32::BLACK, 0.035)
                        };
                        paint_raised(
                            painter,
                            pal,
                            rect,
                            CTRL_RADIUS,
                            mix(pal.raised, over, if down { 1.0 } else { h }),
                            down,
                        );
                    }
                    BtnKind::Ghost => {
                        let fill = if down {
                            pal.press
                        } else {
                            mix(Color32::TRANSPARENT, pal.hover, h)
                        };
                        painter.rect_filled(rect, CTRL_RADIUS, fill);
                    }
                }
            }
            let f = if matches!(self.kind, BtnKind::Primary | BtnKind::Danger) {
                font_semibold(14.0)
            } else {
                font(14.0)
            };
            let g = fit_text(painter, self.label, f, fg, width - 16.0 - self.extras());
            elided = g.elided;
            let content = g.size().x + self.extras();
            let mut x = rect.center().x - content / 2.0;
            let cy = rect.center().y;
            if let Some(ic) = self.icon {
                paint_icon(
                    painter,
                    Rect::from_center_size(pos2(x + 8.0, cy), Vec2::splat(16.0)),
                    ic,
                    fg,
                );
                x += 22.0;
            }
            let tw = g.size().x;
            paint_left(painter, pos2(x, cy), g);
            if self.chevron {
                paint_icon(
                    painter,
                    Rect::from_center_size(pos2(x + tw + 13.0, cy), Vec2::splat(14.0)),
                    Icon::ChevronDown,
                    fg,
                );
            }
            focus_ring(ui, pal, &resp, rect, CTRL_RADIUS);
        }
        if elided {
            resp.on_hover_text(self.label)
        } else {
            resp
        }
    }
}

pub fn button(ui: &mut Ui, pal: &Palette, label: &str, kind: BtnKind) -> Response {
    Btn::new(label, kind).show(ui, pal)
}

pub fn button_icon(ui: &mut Ui, pal: &Palette, icon: Icon, label: &str, kind: BtnKind) -> Response {
    Btn::new(label, kind).icon(icon).show(ui, pal)
}

pub fn button_enabled(
    ui: &mut Ui,
    pal: &Palette,
    label: &str,
    kind: BtnKind,
    enabled: bool,
) -> Response {
    Btn::new(label, kind).enabled(enabled).show(ui, pal)
}

/// 32×32 图标按钮；`tooltip` 必填，同时作为无障碍名称。
pub fn icon_button(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    enabled: bool,
    toggled: bool,
    tooltip: &str,
) -> Response {
    let sense = click_sense(ui, enabled);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(CTRL_HEIGHT), sense);
    paint_icon_button(ui, pal, rect, &resp, icon, enabled, toggled);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tooltip));
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

pub fn paint_icon_button(
    ui: &Ui,
    pal: &Palette,
    rect: Rect,
    resp: &Response,
    icon: Icon,
    enabled: bool,
    toggled: bool,
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let h = if enabled { hover_t(ui, resp) } else { 0.0 };
    let fill = if enabled && resp.is_pointer_button_down_on() {
        pal.press
    } else if toggled {
        pal.selected
    } else {
        mix(Color32::TRANSPARENT, pal.hover, h)
    };
    ui.painter().rect_filled(rect, CTRL_RADIUS, fill);
    let fg = if !enabled {
        pal.disabled
    } else if toggled {
        pal.text
    } else {
        mix(pal.text_muted, pal.text, h)
    };
    paint_icon(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(16.0)),
        icon,
        fg,
    );
    focus_ring(ui, pal, resp, rect, CTRL_RADIUS);
}

// ---------------------------------------------------------------- 输入

fn paint_field(ui: &Ui, pal: &Palette, rect: Rect, hovered: bool, focused: bool, id: Id) {
    let h = ui
        .ctx()
        .animate_bool_with_time(id.with("fh"), hovered || focused, motion());
    ui.painter()
        .rect_filled(rect, CTRL_RADIUS, mix(pal.field, pal.field_hover, h));
    if focused {
        ui.painter()
            .rect_stroke(rect, CTRL_RADIUS, Stroke::new(1.5_f32, pal.accent));
    }
}

fn hint_text(pal: &Palette, hint: &str) -> RichText {
    RichText::new(hint).font(font(14.0)).color(pal.text_hint)
}

pub fn text_input(
    ui: &mut Ui,
    pal: &Palette,
    text: &mut String,
    hint: &str,
    width: f32,
) -> Response {
    text_input_enabled(ui, pal, text, hint, width, true)
}

pub fn text_input_enabled(
    ui: &mut Ui,
    pal: &Palette,
    text: &mut String,
    hint: &str,
    width: f32,
    enabled: bool,
) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(width, CTRL_HEIGHT), Sense::hover());
    field_editor(ui, pal, rect, 12.0, 12.0, text, hint, enabled)
}

/// 在给定矩形内绘制填充式单行输入。先占位底色，再按编辑框状态补画。
#[allow(clippy::too_many_arguments)]
fn field_editor(
    ui: &mut Ui,
    pal: &Palette,
    rect: Rect,
    left: f32,
    right: f32,
    text: &mut String,
    hint: &str,
    enabled: bool,
) -> Response {
    let bg = ui.painter().add(egui::Shape::Noop);
    let inner = Rect::from_min_max(
        pos2(rect.left() + left, rect.top()),
        pos2(rect.right() - right, rect.bottom()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let interactive = enabled && !covered_by_modal(ui);
    let resp = child.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint_text(pal, hint))
            .frame(false)
            .margin(egui::Margin::ZERO)
            .interactive(interactive)
            .desired_width(inner.width())
            .font(font(14.0))
            .text_color(if enabled { pal.text } else { pal.disabled }),
    );
    let h = ui.ctx().animate_bool_with_time(
        resp.id.with("fh"),
        enabled && (ui.rect_contains_pointer(rect) || resp.has_focus()),
        motion(),
    );
    ui.painter().set(
        bg,
        egui::epaint::RectShape::filled(rect, CTRL_RADIUS, mix(pal.field, pal.field_hover, h)),
    );
    if resp.has_focus() {
        ui.painter()
            .rect_stroke(rect, CTRL_RADIUS, Stroke::new(1.5_f32, pal.accent));
    }
    // 点到内边距也聚焦
    if interactive && !resp.has_focus() {
        let pad = ui.interact(rect, resp.id.with("pad"), Sense::hover());
        if pad.hovered() && ui.input(|i| i.pointer.primary_clicked()) {
            resp.request_focus();
        }
    }
    resp
}

/// 多行输入，固定行高内滚动。
pub fn text_area(
    ui: &mut Ui,
    pal: &Palette,
    text: &mut String,
    hint: &str,
    rows: usize,
    enabled: bool,
) -> Response {
    text_area_with_font(ui, pal, text, hint, rows, enabled, font(14.0))
}

fn text_area_with_font(
    ui: &mut Ui,
    pal: &Palette,
    text: &mut String,
    hint: &str,
    rows: usize,
    enabled: bool,
    f: FontId,
) -> Response {
    let line_h = ui.fonts(|fs| fs.row_height(&f));
    let h = (rows as f32 * line_h + 18.0).ceil();
    let (rect, base) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let bg = ui.painter().add(egui::Shape::Noop);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(4.0, 1.0)))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let resp = egui::ScrollArea::vertical()
        .id_salt(base.id.with("area"))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.add(
                egui::TextEdit::multiline(text)
                    .hint_text(hint_text(pal, hint))
                    .frame(false)
                    .margin(egui::Margin::symmetric(8.0, 8.0))
                    .interactive(enabled)
                    .desired_rows(rows)
                    .desired_width(ui.available_width())
                    .font(f)
                    .text_color(if enabled { pal.text } else { pal.disabled }),
            )
        })
        .inner;
    ui.painter().set(
        bg,
        egui::epaint::RectShape::filled(
            rect,
            CTRL_RADIUS,
            if resp.hovered() || resp.has_focus() {
                pal.field_hover
            } else {
                pal.field
            },
        ),
    );
    if resp.has_focus() {
        ui.painter()
            .rect_stroke(rect, CTRL_RADIUS, Stroke::new(1.5_f32, pal.accent));
    }
    resp
}

/// 搜索框：空闲时右侧显示快捷键，有内容时显示清除。
pub fn search_box(
    ui: &mut Ui,
    pal: &Palette,
    query: &mut String,
    hint: &str,
    shortcut: &str,
    clear_tip: &str,
    width: f32,
) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(width, CTRL_HEIGHT), Sense::hover());
    let show_shortcut = query.is_empty() && !shortcut.is_empty();
    let right = if show_shortcut { 56.0 } else { 32.0 };
    let resp = field_editor(ui, pal, rect, 36.0, right, query, hint, true);
    paint_icon(
        ui.painter(),
        Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), Vec2::splat(16.0)),
        Icon::Search,
        pal.text_hint,
    );
    if show_shortcut {
        if !resp.has_focus() {
            ui.painter().text(
                pos2(rect.right() - 12.0, rect.center().y),
                Align2::RIGHT_CENTER,
                shortcut,
                font(11.0),
                pal.text_hint,
            );
        }
    } else if !query.is_empty() {
        let r = Rect::from_center_size(
            pos2(rect.right() - 16.0, rect.center().y),
            Vec2::splat(24.0),
        );
        let sense = click_sense(ui, true);
        let c = ui
            .interact(r, resp.id.with("clear"), sense)
            .on_hover_text(clear_tip);
        let h = hover_t(ui, &c);
        ui.painter()
            .rect_filled(r, SMALL_RADIUS, mix(Color32::TRANSPARENT, pal.press, h));
        paint_icon(
            ui.painter(),
            Rect::from_center_size(r.center(), Vec2::splat(12.0)),
            Icon::Close,
            pal.text_muted,
        );
        focus_ring(ui, pal, &c, r, SMALL_RADIUS);
        if c.clicked() {
            query.clear();
            resp.request_focus();
        }
    }
    resp
}

/// 下拉选择。获得焦点时上下方向键直接切换选项。
pub fn dropdown<T: PartialEq + Clone>(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    value: &mut T,
    options: &[(T, String)],
    width: f32,
) -> bool {
    let idx = options.iter().position(|(v, _)| v == value);
    let current = idx.map(|i| options[i].1.as_str()).unwrap_or_default();
    let mut picked = None;
    let resp = dropdown_field(ui, pal, id_salt, current, false, width);
    if resp.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                resp.id,
                egui::EventFilter {
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
        let (up, down) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
        let cur = idx.unwrap_or(0);
        if up && cur > 0 {
            picked = Some(cur - 1);
        } else if down && cur + 1 < options.len() {
            picked = Some(cur + 1);
        }
    }
    let menu_w = options
        .iter()
        .map(|(_, l)| text_width(ui, l, font(14.0)) + 56.0)
        .fold(width, f32::max)
        .min(420.0);
    popup(ui, pal, resp.id, resp.rect, false, menu_w, |ui| {
        for (i, (_, label)) in options.iter().enumerate() {
            let r = option_row(ui, pal, label, Some(i) == idx);
            if r.clicked() {
                picked = Some(i);
                close_popup(ui.ctx());
            }
        }
    });
    if let Some(i) = picked {
        if Some(i) != idx {
            *value = options[i].0.clone();
            return true;
        }
    }
    false
}

/// 下拉框本体（供自定义弹层的选择器复用）。点击时切换同 id 弹层。
pub fn dropdown_field(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    text: &str,
    placeholder: bool,
    width: f32,
) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(width, CTRL_HEIGHT), Sense::hover());
    let id = ui.make_persistent_id(id_salt);
    let sense = click_sense(ui, true);
    let resp = ui.interact(rect, id, sense);
    if resp.clicked() {
        toggle_popup(ui.ctx(), id);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, true, text));
    let open = ui.memory(|m| m.is_popup_open(id));
    let mut elided = false;
    if ui.is_rect_visible(rect) {
        paint_field(ui, pal, rect, resp.hovered() || open, false, id);
        let color = if placeholder { pal.text_hint } else { pal.text };
        let g = fit_text(ui.painter(), text, font(14.0), color, width - 44.0);
        elided = g.elided;
        paint_left(ui.painter(), pos2(rect.left() + 12.0, rect.center().y), g);
        paint_icon(
            ui.painter(),
            Rect::from_center_size(
                pos2(rect.right() - 16.0, rect.center().y),
                Vec2::splat(14.0),
            ),
            Icon::ChevronDown,
            pal.text_muted,
        );
        focus_ring(ui, pal, &resp, rect, CTRL_RADIUS);
    }
    if elided && !open {
        resp.on_hover_text(text)
    } else {
        resp
    }
}

pub fn option_row(ui: &mut Ui, pal: &Palette, label: &str, selected: bool) -> Response {
    let sense = click_sense(ui, true);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), sense);
    if selected
        && ui.memory(|m| {
            !m.data
                .get_temp::<bool>(resp.id.with("seen"))
                .unwrap_or(false)
        })
    {
        resp.scroll_to_me(None);
        ui.memory_mut(|m| m.data.insert_temp(resp.id.with("seen"), true));
    }
    if ui.is_rect_visible(rect) {
        let h = hover_t(ui, &resp);
        ui.painter()
            .rect_filled(rect, SMALL_RADIUS, mix(Color32::TRANSPARENT, pal.press, h));
        let g = fit_text(
            ui.painter(),
            label,
            font(14.0),
            pal.text,
            rect.width() - 44.0,
        );
        paint_left(ui.painter(), pos2(rect.left() + 12.0, rect.center().y), g);
        if selected {
            paint_icon(
                ui.painter(),
                Rect::from_center_size(
                    pos2(rect.right() - 16.0, rect.center().y),
                    Vec2::splat(14.0),
                ),
                Icon::Check,
                pal.accent,
            );
        }
        focus_ring(ui, pal, &resp, rect.shrink(2.0), SMALL_RADIUS);
    }
    resp
}

/// 数字输入：可键入、可拖动，右侧上下步进。
pub fn number_input<T: egui::emath::Numeric>(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    suffix: &str,
) -> bool {
    let (lo, hi) = (range.start().to_f64(), range.end().to_f64());
    let before = value.to_f64();
    let digits = format!("{}{}", hi.abs() as i64, suffix);
    let width = (text_width(ui, &digits, font(14.0)) + 56.0).max(88.0);
    let (rect, base) = ui.allocate_exact_size(vec2(width, CTRL_HEIGHT), Sense::hover());
    paint_field(
        ui,
        pal,
        rect,
        ui.rect_contains_pointer(rect),
        false,
        base.id,
    );
    let inner = Rect::from_min_max(
        pos2(rect.left() + 4.0, rect.top()),
        pos2(rect.right() - 26.0, rect.bottom()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    {
        let v = child.visuals_mut();
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
        ] {
            w.weak_bg_fill = Color32::TRANSPARENT;
            w.bg_fill = Color32::TRANSPARENT;
            w.bg_stroke = Stroke::NONE;
            w.fg_stroke.color = pal.text;
        }
        child.spacing_mut().button_padding = vec2(4.0, 4.0);
        child.spacing_mut().interact_size = vec2(inner.width(), 24.0);
    }
    let r = child.add(
        egui::DragValue::new(value)
            .range(range)
            .speed(1.0)
            .suffix(suffix.to_owned()),
    );
    if r.has_focus() {
        ui.painter()
            .rect_stroke(rect, CTRL_RADIUS, Stroke::new(1.5_f32, pal.accent));
    }
    for (i, (icon, delta)) in [(Icon::ChevronUp, 1.0), (Icon::ChevronDown, -1.0)]
        .into_iter()
        .enumerate()
    {
        let br = Rect::from_min_size(
            pos2(rect.right() - 26.0, rect.top() + 2.0 + 14.0 * i as f32),
            vec2(24.0, 14.0),
        );
        // 步进键不进入 Tab 序列：键盘用户直接键入数值
        let s = ui.interact(
            br,
            base.id.with(("step", i)),
            Sense {
                click: true,
                drag: false,
                focusable: false,
            },
        );
        let h = hover_t(ui, &s);
        ui.painter()
            .rect_filled(br, 4.0, mix(Color32::TRANSPARENT, pal.press, h));
        paint_icon(
            ui.painter(),
            Rect::from_center_size(br.center(), Vec2::splat(11.0)),
            icon,
            mix(pal.text_hint, pal.text, h),
        );
        if s.clicked() {
            *value = T::from_f64((value.to_f64() + delta).clamp(lo, hi));
        }
    }
    value.to_f64() != before
}

// ---------------------------------------------------------------- 选择

pub fn checkbox(ui: &mut Ui, pal: &Palette, checked: &mut bool, text: &str) -> bool {
    let tw = if text.is_empty() {
        0.0
    } else {
        text_width(ui, text, font(14.0)) + 10.0
    };
    let sense = click_sense(ui, true);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(18.0 + tw, CTRL_HEIGHT), sense);
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *checked, text)
    });
    if ui.is_rect_visible(rect) {
        let b = Rect::from_center_size(pos2(rect.left() + 9.0, rect.center().y), Vec2::splat(18.0));
        paint_check(ui, pal, b, &resp, *checked);
        if !text.is_empty() {
            let g = fit_text(ui.painter(), text, font(14.0), pal.text, tw);
            paint_left(ui.painter(), pos2(rect.left() + 28.0, rect.center().y), g);
        }
    }
    resp.changed()
}

fn paint_check(ui: &Ui, pal: &Palette, b: Rect, resp: &Response, on: bool) {
    let h = hover_t(ui, resp);
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("on"), on, motion());
    let on_fill = mix(pal.accent_fill, pal.accent_fill_hover, h);
    ui.painter().rect(
        b.shrink(0.5),
        5.0,
        mix(mix(pal.field, pal.field_hover, h), on_fill, t),
        Stroke::new(1.0_f32, mix(pal.control_border, on_fill, t)),
    );
    if t > 0.0 {
        paint_icon(
            ui.painter(),
            Rect::from_center_size(b.center(), Vec2::splat(12.0)),
            Icon::Check,
            Color32::WHITE.gamma_multiply(t),
        );
    }
    focus_ring(ui, pal, resp, b, 5.0);
}

/// 单选行（整行可点）。
pub fn radio_row<T: PartialEq + Copy>(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut T,
    option: T,
    text: &str,
    desc: Option<&str>,
) -> bool {
    let h = if desc.is_some() { 48.0 } else { 32.0 };
    let sense = click_sense(ui, true);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), sense);
    let selected = *value == option;
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, text)
    });
    if ui.is_rect_visible(rect) {
        let hv = hover_t(ui, &resp);
        ui.painter()
            .rect_filled(rect, CTRL_RADIUS, mix(Color32::TRANSPARENT, pal.hover, hv));
        let c = pos2(rect.left() + 17.0, rect.center().y);
        if selected {
            ui.painter().circle_filled(c, 9.0, pal.accent_fill);
            ui.painter().circle_filled(c, 3.5, Color32::WHITE);
        } else {
            ui.painter()
                .circle(c, 8.5, pal.field, Stroke::new(1.0_f32, pal.control_border));
        }
        let dy = if desc.is_some() { 9.0 } else { 0.0 };
        let x = rect.left() + 36.0;
        let w = rect.right() - x - 8.0;
        let g = fit_text(ui.painter(), text, font(14.0), pal.text, w);
        paint_left(ui.painter(), pos2(x, rect.center().y - dy), g);
        if let Some(d) = desc {
            let g = fit_text(ui.painter(), d, font(12.0), pal.text_hint, w);
            paint_left(ui.painter(), pos2(x, rect.center().y + 9.0), g);
        }
        focus_ring(ui, pal, &resp, rect.shrink(1.0), CTRL_RADIUS);
    }
    if resp.clicked() && !selected {
        *value = option;
        return true;
    }
    false
}

/// 可切换小片（修饰键、状态条件）。选中：强调色浅底 + 强调色字。
pub fn chip(ui: &mut Ui, pal: &Palette, text: &str, on: bool) -> Response {
    let f = font(12.0);
    let w = (text_width(ui, text, f.clone()) + 20.0).max(36.0).ceil();
    let sense = click_sense(ui, true);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), sense);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, on, text)
    });
    if ui.is_rect_visible(rect) {
        let h = hover_t(ui, &resp);
        let (fill, stroke, fg) = if on {
            (
                pal.accent_soft,
                Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.55)),
                pal.accent,
            )
        } else {
            (
                mix(pal.field, pal.field_hover, h),
                Stroke::NONE,
                mix(pal.text_muted, pal.text, h),
            )
        };
        ui.painter().rect(rect, SMALL_RADIUS, fill, stroke);
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, text, f, fg);
        focus_ring(ui, pal, &resp, rect, SMALL_RADIUS);
    }
    resp
}

// ---------------------------------------------------------------- 徽标与键帽

pub fn paint_badge(painter: &Painter, pal: &Palette, rect: Rect, text: &str) {
    painter.rect_filled(rect, SMALL_RADIUS, pal.field);
    let g = fit_text(
        painter,
        text,
        font(11.0),
        pal.text_muted,
        rect.width() - 12.0,
    );
    let x = rect.center().x - g.size().x / 2.0;
    paint_left(painter, pos2(x, rect.center().y), g);
}

/// 触发键摘要拆分后的片段。
#[derive(Debug, Clone, PartialEq, Eq)]
enum KeyPart {
    Cap(String),
    /// 二次按键的分隔
    Then,
    /// 长按等附注
    Note(String),
}

fn cap_name(raw: &str) -> String {
    raw.strip_suffix(" Button").unwrap_or(raw).to_owned()
}

/// 拆分 `TriggerSpec::display_summary`：`LCtrl + X -> Y [长按 2t]`。
fn split_keys(summary: &str) -> Vec<KeyPart> {
    let mut out = Vec::new();
    let (keys, note) = match summary.rfind(" [") {
        Some(i) if summary.ends_with(']') => {
            (&summary[..i], Some(&summary[i + 2..summary.len() - 1]))
        }
        _ => (summary, None),
    };
    for (i, stage) in keys.split(" -> ").enumerate() {
        if i > 0 {
            out.push(KeyPart::Then);
        }
        for k in stage.split(" + ").filter(|k| !k.is_empty()) {
            out.push(KeyPart::Cap(cap_name(k)));
        }
    }
    if let Some(n) = note.filter(|n| !n.is_empty()) {
        // 模型摘要里的 “长按 2t” 换成界面用语
        let text = match (n.strip_prefix("长按 "), n.strip_suffix('t')) {
            (Some(_), Some(n)) => format!("{n} 拍"),
            _ => n.to_owned(),
        };
        out.push(KeyPart::Note(text));
    }
    out
}

const CAP_H: f32 = 22.0;
const CAP_GAP: f32 = 4.0;

fn part_width(painter: &Painter, p: &KeyPart) -> f32 {
    let tw = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font(11.0), Color32::WHITE)
            .size()
            .x
    };
    match p {
        KeyPart::Cap(s) => (tw(s) + 14.0).max(CAP_H).ceil(),
        KeyPart::Then => 12.0,
        KeyPart::Note(s) => (tw(s) + 4.0).ceil(),
    }
}

pub fn keycaps_width(painter: &Painter, summary: &str) -> f32 {
    let parts = split_keys(summary);
    let n = parts.len().saturating_sub(1) as f32;
    parts.iter().map(|p| part_width(painter, p)).sum::<f32>() + n * CAP_GAP
}

/// 单个键帽：侧壁 + 顶面，像实体键一样有厚度。
fn paint_cap(painter: &Painter, pal: &Palette, rect: Rect, text: &str, enabled: bool) {
    let face = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - 2.0));
    let dim = if enabled { 1.0 } else { 0.55 };
    painter.rect(rect, 5.0, pal.key_side.gamma_multiply(dim), Stroke::NONE);
    let top = if enabled {
        pal.raised
    } else {
        pal.raised.gamma_multiply(if pal.dark { 0.6 } else { 1.0 })
    };
    painter.rect(face, 5.0, top, Stroke::new(1.0_f32, pal.border));
    let fg = if enabled { pal.text } else { pal.text_hint };
    painter.text(face.center(), Align2::CENTER_CENTER, text, font(11.0), fg);
}

/// 从 `left` 起、以 `cy` 为中线绘制整组键帽。
pub fn paint_keycaps(
    painter: &Painter,
    pal: &Palette,
    left: f32,
    cy: f32,
    summary: &str,
    enabled: bool,
) {
    let mut x = left;
    for p in split_keys(summary) {
        let w = part_width(painter, &p);
        let r = Rect::from_min_size(pos2(x, cy - CAP_H / 2.0), vec2(w, CAP_H));
        match &p {
            KeyPart::Cap(s) => paint_cap(painter, pal, r, s, enabled),
            KeyPart::Then => paint_icon(
                painter,
                Rect::from_center_size(r.center(), Vec2::splat(12.0)),
                Icon::ChevronRight,
                pal.text_hint,
            ),
            KeyPart::Note(s) => {
                painter.text(
                    pos2(r.left() + 2.0, cy),
                    Align2::LEFT_CENTER,
                    s,
                    font(11.0),
                    pal.text_hint,
                );
            }
        }
        x += w + CAP_GAP;
    }
}

/// 布局内的键帽组。
pub fn keycaps(ui: &mut Ui, pal: &Palette, summary: &str, enabled: bool) -> Response {
    let w = keycaps_width(ui.painter(), summary);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, CAP_H), Sense::hover());
    paint_keycaps(
        ui.painter(),
        pal,
        rect.left(),
        rect.center().y,
        summary,
        enabled,
    );
    resp
}

/// 按键捕获框：显示键帽，监听时显示提示并以强调色描边。
#[allow(clippy::too_many_arguments)]
pub fn key_field(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    summary: &str,
    placeholder: &str,
    listening: Option<&str>,
    size: Vec2,
) -> Response {
    let width = size.x;
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let id = ui.make_persistent_id(id_salt);
    let sense = click_sense(ui, true);
    let resp = ui.interact(rect, id, sense);
    if ui.is_rect_visible(rect) {
        let active = listening.is_some();
        paint_field(ui, pal, rect, resp.hovered(), active, id);
        let p = ui.painter().with_clip_rect(rect.shrink(2.0));
        let left = rect.left() + 12.0;
        if let Some(l) = listening {
            let g = fit_text(&p, l, font(14.0), pal.accent, width - 24.0);
            paint_left(&p, pos2(left, rect.center().y), g);
        } else if summary.is_empty() {
            let g = fit_text(&p, placeholder, font(14.0), pal.text_hint, width - 24.0);
            paint_left(&p, pos2(left, rect.center().y), g);
        } else {
            paint_keycaps(&p, pal, left, rect.center().y, summary, true);
        }
        focus_ring(ui, pal, &resp, rect, CTRL_RADIUS);
    }
    resp
}

// ---------------------------------------------------------------- 导航

pub fn nav_item(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    text: &str,
    selected: bool,
    count: Option<&str>,
) -> Response {
    let sense = click_sense(ui, true);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), sense);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, text)
    });
    if ui.is_rect_visible(rect) {
        let h = hover_t(ui, &resp);
        let t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("sel"), selected, motion());
        ui.painter().rect_filled(
            rect,
            CTRL_RADIUS,
            mix(mix(Color32::TRANSPARENT, pal.hover, h), pal.selected, t),
        );
        paint_icon(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), Vec2::splat(18.0)),
            icon,
            mix(pal.text_muted, pal.accent, t),
        );
        let f = if selected {
            font_semibold(14.0)
        } else {
            font(14.0)
        };
        let g = fit_text(
            ui.painter(),
            text,
            f,
            mix(pal.text_muted, pal.text, t.max(h)),
            rect.width() - 88.0,
        );
        paint_left(ui.painter(), pos2(rect.left() + 40.0, rect.center().y), g);
        if let Some(c) = count {
            ui.painter().text(
                pos2(rect.right() - 12.0, rect.center().y),
                Align2::RIGHT_CENTER,
                c,
                font(12.0),
                pal.text_hint,
            );
        }
        focus_ring(ui, pal, &resp, rect.shrink(1.0), CTRL_RADIUS);
    }
    resp
}

/// 列表行（例外规则列表、动作类型列表）：图标可选，标题 + 可选副文。
pub fn list_row(
    ui: &mut Ui,
    pal: &Palette,
    icon: Option<Icon>,
    title: &str,
    sub: Option<&str>,
    selected: bool,
) -> Response {
    let h = if sub.is_some() { 48.0 } else { 34.0 };
    let sense = click_sense(ui, true);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), sense);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, title)
    });
    if ui.is_rect_visible(rect) {
        let hv = hover_t(ui, &resp);
        let fill = if selected {
            pal.selected
        } else {
            mix(Color32::TRANSPARENT, pal.hover, hv)
        };
        ui.painter().rect_filled(rect, CTRL_RADIUS, fill);
        let mut x = rect.left() + 12.0;
        if let Some(ic) = icon {
            paint_icon(
                ui.painter(),
                Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(16.0)),
                ic,
                if selected { pal.accent } else { pal.text_muted },
            );
            x += 28.0;
        }
        let w = rect.right() - x - 8.0;
        let dy = if sub.is_some() { 9.0 } else { 0.0 };
        let f = if selected {
            font_semibold(14.0)
        } else {
            font(14.0)
        };
        let g = fit_text(ui.painter(), title, f, pal.text, w);
        paint_left(ui.painter(), pos2(x, rect.center().y - dy), g);
        if let Some(s) = sub {
            let g = fit_text(ui.painter(), s, font(12.0), pal.text_hint, w);
            paint_left(ui.painter(), pos2(x, rect.center().y + 9.0), g);
        }
        focus_ring(ui, pal, &resp, rect.shrink(1.0), CTRL_RADIUS);
    }
    resp
}

// ---------------------------------------------------------------- 弹层与菜单

pub fn toggle_popup(ctx: &egui::Context, id: Id) {
    ctx.memory_mut(|m| m.toggle_popup(id));
}

pub fn close_popup(ctx: &egui::Context) {
    ctx.memory_mut(|m| m.close_popup());
}

/// 锚定弹层：空间不足时向上翻，点击外部或 Esc 关闭，超高时内部滚动。
pub fn popup<R>(
    ui: &Ui,
    pal: &Palette,
    id: Id,
    anchor: Rect,
    align_end: bool,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    if !ui.memory(|m| m.is_popup_open(id)) {
        return None;
    }
    let ctx = ui.ctx().clone();
    mark(&ctx, POPUP_MARK);
    let screen = ctx.screen_rect().shrink(8.0);
    let below = screen.bottom() - anchor.bottom() - 4.0;
    let above = anchor.top() - screen.top() - 4.0;
    let key = id.with("popup_h");
    let last_h = ctx.data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0);
    let up = last_h > below && above > below;
    let max_h = if up { above } else { below }.clamp(80.0, 360.0);
    let x = if align_end {
        anchor.right()
    } else {
        anchor.left()
    };
    let (pos, pivot) = match (up, align_end) {
        (false, false) => (pos2(x, anchor.bottom() + 4.0), Align2::LEFT_TOP),
        (false, true) => (pos2(x, anchor.bottom() + 4.0), Align2::RIGHT_TOP),
        (true, false) => (pos2(x, anchor.top() - 4.0), Align2::LEFT_BOTTOM),
        (true, true) => (pos2(x, anchor.top() - 4.0), Align2::RIGHT_BOTTOM),
    };
    let out = egui::Area::new(id.with("popup"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .pivot(pivot)
        .constrain_to(screen)
        .show(&ctx, |ui| {
            egui::Frame::none()
                .fill(pal.elevated)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .rounding(10.0)
                .shadow(popup_shadow(pal))
                .inner_margin(4.0)
                .show(ui, |ui| {
                    ui.set_width(width - 10.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let s = egui::ScrollArea::vertical()
                        .max_height(max_h - 10.0)
                        .min_scrolled_height(max_h - 10.0)
                        .auto_shrink([false, true])
                        .show(ui, add);
                    ctx.data_mut(|d| d.insert_temp(key, s.content_size.y + 10.0));
                    s.inner
                })
                .inner
        });
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
    let outside = ctx.input(|i| {
        i.pointer.any_click()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !out.response.rect.contains(p) && !anchor.contains(p))
    });
    if esc || outside {
        close_popup(&ctx);
    }
    Some(out.inner)
}

/// 菜单项：图标 + 文本 + 右对齐快捷键。
pub fn menu_item(
    ui: &mut Ui,
    pal: &Palette,
    icon: Option<Icon>,
    text: &str,
    shortcut: &str,
    enabled: bool,
    danger: bool,
) -> bool {
    let sense = click_sense(ui, enabled);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), sense);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, text));
    if ui.is_rect_visible(rect) {
        let h = if enabled { hover_t(ui, &resp) } else { 0.0 };
        let bg = if danger { pal.danger_soft } else { pal.press };
        ui.painter()
            .rect_filled(rect, SMALL_RADIUS, mix(Color32::TRANSPARENT, bg, h));
        let fg = if !enabled {
            pal.disabled
        } else if danger {
            pal.danger
        } else {
            pal.text
        };
        if let Some(ic) = icon {
            paint_icon(
                ui.painter(),
                Rect::from_center_size(
                    pos2(rect.left() + 18.0, rect.center().y),
                    Vec2::splat(16.0),
                ),
                ic,
                if enabled && !danger {
                    pal.text_muted
                } else {
                    fg
                },
            );
        }
        let g = fit_text(ui.painter(), text, font(14.0), fg, rect.width() - 48.0);
        paint_left(ui.painter(), pos2(rect.left() + 36.0, rect.center().y), g);
        if !shortcut.is_empty() {
            ui.painter().text(
                pos2(rect.right() - 12.0, rect.center().y),
                Align2::RIGHT_CENTER,
                shortcut,
                font(11.0),
                if enabled { pal.text_hint } else { pal.disabled },
            );
        }
        focus_ring(ui, pal, &resp, rect.shrink(2.0), SMALL_RADIUS);
    }
    resp.clicked()
}

pub fn menu_separator(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(8.0),
        rect.center().y,
        Stroke::new(1.0_f32, pal.divider),
    );
}

// ---------------------------------------------------------------- 对话框

/// 对话框外壳：遮罩 + 居中浮层。层级为 `Order::Middle`，弹层与 Tooltip 总在其上。
/// 返回 (内容返回值, 遮罩是否被点击)。
pub fn modal<R>(
    ctx: &egui::Context,
    pal: &Palette,
    id: &str,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    mark(ctx, MODAL_MARK);
    let screen = ctx.screen_rect();
    let backdrop_id = Id::new((id, "backdrop"));
    let card_id = Id::new((id, "card"));
    let mut backdrop_clicked = false;
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, backdrop_id));
    egui::Area::new(backdrop_id)
        .order(egui::Order::Middle)
        .movable(false)
        .fixed_pos(screen.min + vec2(0.0, TITLEBAR_H))
        .show(ctx, |ui| {
            // 遮罩画满窗口，但不拦截标题栏：对话框打开时仍可移动、关闭窗口
            let (_, resp) = ui.allocate_exact_size(
                screen.size() - vec2(0.0, TITLEBAR_H),
                Sense {
                    click: true,
                    drag: true,
                    focusable: false,
                },
            );
            ui.painter().with_clip_rect(screen).rect_filled(
                screen,
                0.0,
                Color32::from_black_alpha(if pal.dark { 120 } else { 64 }),
            );
            backdrop_clicked = resp.clicked();
        });
    let w = width.min(screen.width() - 48.0).max(320.0);
    let max_h = (screen.height() - 48.0).max(300.0);
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, card_id));
    let inner = egui::Area::new(card_id)
        .order(egui::Order::Middle)
        .movable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(pal.elevated)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .rounding(DIALOG_RADIUS)
                .inner_margin(24.0)
                .shadow(dialog_shadow(pal))
                .show(ui, |ui| {
                    ui.set_width(w - 50.0);
                    ui.set_max_height(max_h - 50.0);
                    add(ui)
                })
                .inner
        })
        .inner;
    (inner, backdrop_clicked)
}

/// 对话框标题行。返回关闭按钮是否点击。
pub fn modal_header(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    subtitle: Option<&str>,
    close_tip: &str,
) -> bool {
    let w = ui.available_width();
    let t = fit_text(ui.painter(), title, font_semibold(16.0), pal.text, w - 48.0);
    let s = subtitle.map(|s| {
        ui.painter()
            .layout(s.to_owned(), font(12.0), pal.text_hint, w - 48.0)
    });
    let h = (t.size().y + s.as_ref().map_or(0.0, |s| s.size().y + 4.0)).max(32.0);
    let (rect, base) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let th = t.size().y;
    let y = if s.is_some() {
        rect.top()
    } else {
        rect.center().y - th / 2.0
    };
    ui.painter().galley(pos2(rect.left(), y), t, pal.text);
    if let Some(s) = s {
        ui.painter()
            .galley(pos2(rect.left(), y + th + 4.0), s, pal.text_hint);
    }
    let r = Rect::from_min_size(
        pos2(rect.right() - 28.0, rect.top() - 4.0),
        Vec2::splat(CTRL_HEIGHT),
    );
    let sense = click_sense(ui, true);
    let c = ui.interact(r, base.id.with("close"), sense);
    paint_icon_button(ui, pal, r, &c, Icon::Close, true, false);
    ui.add_space(8.0);
    c.on_hover_text(close_tip).clicked()
}

// ---------------------------------------------------------------- Toast

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub text: String,
    /// None = 常驻直到手动关闭（错误类）。
    pub expires: Option<std::time::Instant>,
    pub undo: bool,
}

/// Toast 栈。对话框打开时改停靠顶部，避免遮挡底部操作。
/// 返回 (关闭 id, 撤销 id)。
pub fn show_toasts(
    ctx: &egui::Context,
    pal: &Palette,
    toasts: &[Toast],
    zh: bool,
    modal_open: bool,
) -> (Option<u64>, Option<u64>) {
    let mut close_id = None;
    let mut undo_id = None;
    if toasts.is_empty() {
        return (None, None);
    }
    let (anchor, offset) = if modal_open {
        (Align2::CENTER_TOP, vec2(0.0, 8.0))
    } else {
        (Align2::RIGHT_BOTTOM, vec2(-24.0, -24.0))
    };
    const W: f32 = 360.0;
    egui::Area::new(Id::new("km_toasts"))
        .order(egui::Order::Tooltip)
        .movable(false)
        .anchor(anchor, offset)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            for toast in toasts {
                let (icon, color) = match toast.kind {
                    ToastKind::Error => (Icon::Error, pal.danger),
                    ToastKind::Warning => (Icon::Warning, pal.warning),
                    ToastKind::Success => (Icon::Success, pal.success),
                    ToastKind::Info => (Icon::Info, pal.text_muted),
                };
                let undo = Btn::new(if zh { "撤销" } else { "Undo" }, BtnKind::Ghost);
                let undo_w = if toast.undo { undo.measure(ui) } else { 0.0 };
                let galley = ui.painter().layout(
                    toast.text.clone(),
                    font(14.0),
                    pal.text,
                    W - 44.0 - 44.0 - undo_w,
                );
                let h = (galley.size().y + 24.0).max(48.0);
                let (rect, _) = ui.allocate_exact_size(vec2(W, h), Sense::hover());
                ui.painter().add(popup_shadow(pal).as_shape(rect, 10.0));
                ui.painter()
                    .rect(rect, 10.0, pal.elevated, Stroke::new(1.0_f32, pal.border));
                let ty = rect.center().y - galley.size().y / 2.0;
                paint_icon(
                    ui.painter(),
                    Rect::from_center_size(pos2(rect.left() + 22.0, ty + 8.5), Vec2::splat(18.0)),
                    icon,
                    color,
                );
                ui.painter()
                    .galley(pos2(rect.left() + 40.0, ty), galley, pal.text);
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(toast.id)
                        .max_rect(rect.shrink2(vec2(8.0, 0.0)))
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                );
                child.spacing_mut().item_spacing.x = 0.0;
                if icon_button(
                    &mut child,
                    pal,
                    Icon::Close,
                    true,
                    false,
                    if zh { "关闭" } else { "Dismiss" },
                )
                .clicked()
                {
                    close_id = Some(toast.id);
                }
                if toast.undo && undo.show(&mut child, pal).clicked() {
                    undo_id = Some(toast.id);
                }
            }
        });
    (close_id, undo_id)
}

pub fn progress_bar(ui: &mut Ui, pal: &Palette, fraction: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, pal.selected);
    let f = fraction.unwrap_or(0.0).clamp(0.0, 1.0);
    if f > 0.0 {
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, vec2(rect.width() * f, rect.height())),
            2.0,
            pal.accent_fill,
        );
    }
}

const SCROLL_GUTTER: f32 = 14.0;

/// 纵向滚动区，占满给定高度。
pub fn scroll<R>(ui: &mut Ui, id: &str, max_h: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    scroll_area(ui, id, max_h, false, add)
}

/// 滚动条占用容器右侧的外边距，内容右缘仍与容器里的其他元素对齐。
/// `shrink`：内容较短时高度随之收缩。
pub fn scroll_area<R>(
    ui: &mut Ui,
    id: &str,
    max_h: f32,
    shrink: bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let rect = ui.available_rect_before_wrap();
    let outer = Rect::from_min_size(rect.min, vec2(rect.width() + SCROLL_GUTTER, max_h));
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(outer));
    let out = egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(max_h)
        .min_scrolled_height(if shrink { max_h.min(420.0) } else { 64.0 })
        .auto_shrink([false, shrink])
        .show(&mut child, |ui| scroll_content(ui, add));
    let h = child.min_rect().height();
    ui.allocate_exact_size(vec2(rect.width(), h), Sense::hover());
    out.inner
}

fn scroll_content<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    // 裁剪区向左放宽，焦点环不被裁切，内容仍与页眉对齐
    let mut clip = ui.clip_rect();
    clip.min.x -= 4.0;
    ui.set_clip_rect(clip);
    egui::Frame::none()
        .inner_margin(egui::Margin {
            left: 0.0,
            right: SCROLL_GUTTER,
            top: 3.0,
            bottom: 8.0,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(s: &str) -> KeyPart {
        KeyPart::Cap(s.into())
    }

    #[test]
    fn splits_trigger_summary_into_caps() {
        assert_eq!(
            split_keys("LCtrl + Mouse Middle Button"),
            vec![cap("LCtrl"), cap("Mouse Middle")]
        );
        assert_eq!(
            split_keys("F9 [长按 2t]"),
            vec![cap("F9"), KeyPart::Note("长按 2 拍".into())]
        );
        assert_eq!(
            split_keys("LCtrl + K -> C"),
            vec![cap("LCtrl"), cap("K"), KeyPart::Then, cap("C")]
        );
        assert_eq!(split_keys("LCtrl + ["), vec![cap("LCtrl"), cap("[")]);
        assert!(split_keys("").is_empty());
    }
}
