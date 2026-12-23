//! Din 风格自建控件：开关、分段控件、滑杆、按钮、输入框、下拉、卡片、
//! 标题+描述行、侧边栏导航项、搜索框、徽章、工具栏图标按钮、复选/单选、
//! 模态外壳与 Toast。全部基于 egui 0.29 基础 API + Painter 绘制。

use super::icons::{paint_icon, Icon};
use super::theme::{Palette, ACCENT_HOVER, DANGER, WARNING};
use egui::{pos2, Color32, FontId, Rect, Response, RichText, Sense, Stroke, Ui, Vec2};

pub const CARD_RADIUS: f32 = 12.0;
pub const CTRL_RADIUS: f32 = 7.0;
pub const CTRL_HEIGHT: f32 = 32.0;
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;

// ---------------------------------------------------------------- 卡片与行

/// 分组卡片：卡片底 + 细边框 + 圆角 12，强制铺满可用宽度。
pub fn card<R>(ui: &mut Ui, pal: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    let target_w = ui.available_width();
    egui::Frame::none()
        .fill(pal.card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(CARD_RADIUS)
        .inner_margin(egui::Margin::symmetric(18.0, 16.0))
        .show(ui, |ui| {
            // Margin symmetric horizontal = 36
            let inner_w = (target_w - 38.0).max(0.0);
            if inner_w > 0.0 && target_w.is_finite() {
                ui.set_min_width(inner_w);
            }
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                add(ui)
            })
            .inner
        })
        .inner
}

/// 紧凑卡片：用于侧边栏状态块等小容器。
pub fn card_compact<R>(ui: &mut Ui, pal: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    let target_w = ui.available_width();
    egui::Frame::none()
        .fill(pal.card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(CARD_RADIUS)
        .inner_margin(egui::Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            let inner_w = (target_w - 30.0).max(0.0);
            if inner_w > 0.0 && target_w.is_finite() {
                ui.set_min_width(inner_w);
            }
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                add(ui)
            })
            .inner
        })
        .inner
}

/// 提示横幅种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerKind {
    Info,
    Warn,
    Error,
    Success,
}

/// 铺满可用宽度的提示横幅（自动换行）。
pub fn banner(ui: &mut Ui, pal: &Palette, kind: BannerKind, text: &str) {
    let (bg, fg, border) = match kind {
        BannerKind::Info => (pal.card, pal.text_muted, pal.border),
        BannerKind::Warn => (pal.warning_soft, WARNING, Color32::TRANSPARENT),
        BannerKind::Error => (pal.danger_soft, DANGER, Color32::TRANSPARENT),
        BannerKind::Success => (pal.success_soft, pal.success_text, Color32::TRANSPARENT),
    };
    let target_w = ui.available_width();
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .rounding(10.0)
        .inner_margin(egui::Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            let inner_w = (target_w - 30.0).max(0.0);
            if inner_w > 0.0 && target_w.is_finite() {
                ui.set_min_width(inner_w);
            }
            ui.add(egui::Label::new(RichText::new(text).size(12.5).color(fg)).wrap());
        });
}

/// 卡片内分组标题（小号灰字）。
pub fn section_title(ui: &mut Ui, pal: &Palette, title: &str) {
    ui.label(
        RichText::new(title)
            .size(12.0)
            .strong()
            .color(pal.text_muted),
    );
    ui.add_space(6.0);
}

/// 卡片内分隔线。
pub fn divider(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment(
        [rect.left_center(), rect.right_center()],
        Stroke::new(1.0_f32, pal.divider),
    );
}

/// 带可配置右侧预留宽度的标题+描述行。
pub fn setting_row_min_ctrl(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    desc: Option<&str>,
    reserve_right: f32,
    control: impl FnOnce(&mut Ui),
) {
    ui.add_space(SPACE_XS);
    ui.horizontal(|ui| {
        let max_left = (ui.available_width() - reserve_right - 16.0).max(120.0);
        ui.vertical(|ui| {
            ui.set_max_width(max_left);
            ui.add(egui::Label::new(RichText::new(title).size(13.5).color(pal.text)).wrap());
            if let Some(d) = desc {
                ui.add(egui::Label::new(RichText::new(d).size(12.0).color(pal.text_hint)).wrap());
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            control(ui);
        });
    });
    ui.add_space(SPACE_XS);
}

/// 标题+描述行：标题左、控件右（Din 布局语言，不用括号说明）。
/// `control` 在右对齐布局中绘制。
pub fn setting_row(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    desc: Option<&str>,
    control: impl FnOnce(&mut Ui),
) {
    setting_row_min_ctrl(ui, pal, title, desc, 220.0, control);
}

// ---------------------------------------------------------------- 开关

/// Din 胶囊开关：轨道 + 圆钮，开启强调色填充。返回是否变化。
pub fn switch(ui: &mut Ui, pal: &Palette, on: &mut bool) -> Response {
    let size = Vec2::new(42.0, 24.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let track = if *on {
            if resp.hovered() {
                ACCENT_HOVER
            } else {
                pal.accent
            }
        } else if pal.dark {
            Color32::from_rgb(0x3A, 0x42, 0x52)
        } else {
            Color32::from_rgb(0xC9, 0xD2, 0xDE)
        };
        painter.rect_filled(rect, 12.0, track);
        let knob_x = if *on {
            rect.right() - 12.0
        } else {
            rect.left() + 12.0
        };
        let knob = pos2(knob_x, rect.center().y);
        painter.circle_filled(knob, 9.5, Color32::WHITE);
        painter.circle_stroke(
            knob,
            9.5,
            Stroke::new(0.5_f32, Color32::from_black_alpha(28)),
        );
    }
    resp
}

/// 带标题+描述的开关行。
pub fn switch_row(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    desc: Option<&str>,
    on: &mut bool,
) -> bool {
    let mut changed = false;
    setting_row_min_ctrl(ui, pal, title, desc, 64.0, |ui| {
        changed = switch(ui, pal, on).changed();
    });
    changed
}

// ---------------------------------------------------------------- 分段控件

/// 胶囊轨道 + 选中块的分段控件。返回是否变化。
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    let seg_h = CTRL_HEIGHT;
    // 先量宽
    let font = FontId::proportional(12.5);
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap(label.to_string(), font.clone(), pal.text)
                .size()
                .x
                + 26.0
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 4.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, seg_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let track = if pal.dark {
            Color32::from_rgb(0x1D, 0x21, 0x2A)
        } else {
            Color32::from_rgba_unmultiplied(0x1F, 0x23, 0x29, 0x12)
        };
        ui.painter().rect_filled(rect, 8.0, track);
    }
    let mut x = rect.left() + 2.0;
    for (i, (val, label)) in options.iter().enumerate() {
        let seg = Rect::from_min_size(pos2(x, rect.top() + 2.0), Vec2::new(widths[i], seg_h - 4.0));
        let resp = ui.interact(seg, ui.id().with(("seg", i, *label)), Sense::click());
        let selected = *value == *val;
        if ui.is_rect_visible(seg) {
            if selected {
                let fill = if pal.dark {
                    Color32::from_rgb(0x35, 0x3D, 0x4E)
                } else {
                    Color32::WHITE
                };
                ui.painter().rect(
                    seg,
                    6.0,
                    fill,
                    Stroke::new(
                        0.5_f32,
                        Color32::from_black_alpha(if pal.dark { 60 } else { 18 }),
                    ),
                );
            } else if resp.hovered() {
                ui.painter().rect_filled(seg, 6.0, pal.hover);
            }
            ui.painter().text(
                seg.center(),
                egui::Align2::CENTER_CENTER,
                label,
                font.clone(),
                if selected { pal.text } else { pal.text_muted },
            );
        }
        if resp.clicked() && !selected {
            *value = *val;
            changed = true;
        }
        x += widths[i];
    }
    changed
}

// ---------------------------------------------------------------- 滑杆

/// Din 滑杆：细轨道 + 强调色填充 + 白色圆钮。返回是否变化。
pub fn slider_f32(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click_and_drag());
    let (min, max) = (*range.start(), *range.end());
    let mut changed = false;
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - rect.left() - 8.0) / (rect.width() - 16.0)).clamp(0.0, 1.0);
            let new = min + t * (max - min);
            if (new - *value).abs() > f32::EPSILON {
                *value = new;
                changed = true;
            }
        }
    }
    if ui.is_rect_visible(rect) {
        let cy = rect.center().y;
        let x0 = rect.left() + 8.0;
        let x1 = rect.right() - 8.0;
        let t = if max > min {
            ((*value - min) / (max - min)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let knob_x = x0 + t * (x1 - x0);
        let track_col = if pal.dark {
            Color32::from_rgb(0x35, 0x3C, 0x4B)
        } else {
            Color32::from_rgb(0xD8, 0xDE, 0xE8)
        };
        ui.painter().line_segment(
            [pos2(x0, cy), pos2(x1, cy)],
            Stroke::new(4.0_f32, track_col),
        );
        ui.painter().line_segment(
            [pos2(x0, cy), pos2(knob_x, cy)],
            Stroke::new(4.0_f32, pal.accent),
        );
        ui.painter()
            .circle_filled(pos2(knob_x, cy), 8.0, Color32::WHITE);
        ui.painter().circle_stroke(
            pos2(knob_x, cy),
            8.0,
            Stroke::new(0.8_f32, Color32::from_black_alpha(40)),
        );
    }
    changed
}

/// 整数滑杆（延时等），内部走 f32。
pub fn slider_u32(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    width: f32,
) -> bool {
    let mut f = *value as f32;
    let changed = slider_f32(
        ui,
        pal,
        &mut f,
        *range.start() as f32..=*range.end() as f32,
        width,
    );
    if changed {
        *value = f.round() as u32;
    }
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

/// Din 按钮：主按钮强调色填充、次按钮描边浅底、危险红、幽灵无底。
pub fn button(ui: &mut Ui, pal: &Palette, label: &str, kind: BtnKind) -> Response {
    button_enabled(ui, pal, label, kind, true)
}

pub fn measure_button_width(ui: &Ui, label: &str) -> f32 {
    let font = FontId::proportional(13.0);
    ui.painter()
        .layout_no_wrap(label.to_string(), font, Color32::WHITE)
        .size()
        .x
        + 28.0
}

pub fn button_enabled(
    ui: &mut Ui,
    pal: &Palette,
    label: &str,
    kind: BtnKind,
    enabled: bool,
) -> Response {
    let width = measure_button_width(ui, label);
    button_width(ui, pal, label, kind, enabled, width)
}

/// 固定宽度按钮（32px 高），文本过长时自动截断并提示全文。
pub fn button_width(
    ui: &mut Ui,
    pal: &Palette,
    label: &str,
    kind: BtnKind,
    enabled: bool,
    width: f32,
) -> Response {
    let font = FontId::proportional(13.0);
    let size = Vec2::new(width, CTRL_HEIGHT);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let mut clipped_overflow = false;
    if ui.is_rect_visible(rect) {
        let (fill, border, fg) = if !enabled {
            (pal.hover, Color32::TRANSPARENT, pal.icon_disabled)
        } else {
            match kind {
                BtnKind::Primary => (
                    if resp.hovered() {
                        ACCENT_HOVER
                    } else {
                        pal.accent
                    },
                    Color32::TRANSPARENT,
                    Color32::WHITE,
                ),
                BtnKind::Danger => (
                    if resp.hovered() {
                        Color32::from_rgb(0xC8, 0x2E, 0x2E)
                    } else {
                        DANGER
                    },
                    Color32::TRANSPARENT,
                    Color32::WHITE,
                ),
                BtnKind::Secondary => (
                    if resp.hovered() {
                        pal.hover
                    } else {
                        pal.card_elevated
                    },
                    pal.control_border,
                    pal.text,
                ),
                BtnKind::Ghost => (
                    if resp.hovered() {
                        pal.hover
                    } else {
                        Color32::TRANSPARENT
                    },
                    Color32::TRANSPARENT,
                    pal.text_muted,
                ),
            }
        };
        ui.painter()
            .rect(rect, CTRL_RADIUS, fill, Stroke::new(1.0_f32, border));
        let max_text_w = (width - 14.0).max(8.0);
        let mut job = egui::text::LayoutJob::single_section(
            label.to_string(),
            egui::TextFormat::simple(font, fg),
        );
        job.wrap = egui::text::TextWrapping {
            max_width: max_text_w,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = ui.painter().layout_job(job);
        clipped_overflow = galley.elided;
        let text_pos = pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(text_pos, galley, fg);
    }
    if clipped_overflow {
        resp.on_hover_text(label)
    } else {
        resp
    }
}

/// 工具栏图标按钮（32×32，悬停浅底、选中浅蓝底，无蓝色竖条）。
pub fn icon_button(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    enabled: bool,
    toggled: bool,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::splat(32.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if ui.is_rect_visible(rect) {
        if toggled {
            ui.painter().rect_filled(rect, CTRL_RADIUS, pal.active_bg);
        } else if enabled && resp.hovered() {
            ui.painter().rect_filled(rect, CTRL_RADIUS, pal.hover);
        }
        let color = if !enabled {
            pal.icon_disabled
        } else if toggled {
            pal.accent
        } else {
            pal.text_muted
        };
        paint_icon(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(19.0)),
            icon,
            color,
        );
    }
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

// ---------------------------------------------------------------- 输入

/// Din 输入框：圆角细边框、聚焦强调色边。返回 TextEdit 的 Response。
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
    let height = 32.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CTRL_RADIUS, pal.input);
    }
    let inner = rect.shrink2(Vec2::new(9.0, 0.0));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let resp = child.add_enabled(
        enabled,
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .frame(false)
            .desired_width(inner.width())
            .font(FontId::proportional(13.0))
            .text_color(if enabled { pal.text } else { pal.text_hint }),
    );
    if ui.is_rect_visible(rect) {
        let border = if resp.has_focus() {
            pal.accent
        } else {
            pal.control_border
        };
        ui.painter()
            .rect_stroke(rect, CTRL_RADIUS, Stroke::new(1.0_f32, border));
    }
    resp
}

/// 多行输入框（同风格）。
pub fn text_area(
    ui: &mut Ui,
    pal: &Palette,
    text: &mut String,
    hint: &str,
    rows: usize,
    enabled: bool,
) -> Response {
    let resp = ui.add_enabled(
        enabled,
        egui::TextEdit::multiline(text)
            .hint_text(hint)
            .desired_rows(rows)
            .desired_width(f32::INFINITY)
            .font(FontId::proportional(13.0))
            .text_color(pal.text),
    );
    let _ = pal;
    resp
}

/// 顶部搜索框：放大镜图标 + 输入 + 清除按钮。
pub fn search_box(
    ui: &mut Ui,
    pal: &Palette,
    query: &mut String,
    hint: &str,
    width: f32,
) -> Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, CTRL_HEIGHT), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            9.0,
            pal.input,
            Stroke::new(1.0_f32, pal.control_border),
        );
        paint_icon(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), Vec2::splat(16.0)),
            Icon::Search,
            pal.text_hint,
        );
    }
    let clear_w = if query.is_empty() { 0.0 } else { 26.0 };
    let inner = Rect::from_min_max(
        pos2(rect.left() + 30.0, rect.top()),
        pos2(rect.right() - clear_w - 4.0, rect.bottom()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let resp = child.add(
        egui::TextEdit::singleline(query)
            .hint_text(hint)
            .frame(false)
            .desired_width(inner.width())
            .font(FontId::proportional(13.0))
            .text_color(pal.text),
    );
    if resp.has_focus() && ui.is_rect_visible(rect) {
        ui.painter()
            .rect_stroke(rect, 9.0, Stroke::new(1.0_f32, pal.accent));
    }
    if !query.is_empty() {
        let clear_rect = Rect::from_center_size(
            pos2(rect.right() - 15.0, rect.center().y),
            Vec2::splat(20.0),
        );
        let cresp = ui.interact(clear_rect, ui.id().with("search_clear"), Sense::click());
        if ui.is_rect_visible(clear_rect) {
            paint_icon(
                ui.painter(),
                Rect::from_center_size(clear_rect.center(), Vec2::splat(12.0)),
                Icon::Close,
                pal.text_hint,
            );
        }
        if cresp.clicked() {
            query.clear();
        }
    }
    resp
}

/// 下拉选择（ComboBox 套 Din 视觉；菜单样式由全局 Style 提供）。
pub fn dropdown<T: PartialEq + Clone>(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    value: &mut T,
    options: &[(T, String)],
    width: f32,
) -> bool {
    let current = options
        .iter()
        .find(|(v, _)| v == value)
        .map(|(_, l)| l.clone())
        .unwrap_or_default();
    let mut changed = false;
    egui::ComboBox::from_id_salt(id_salt)
        .width(width)
        .selected_text(RichText::new(current).size(13.0).color(pal.text))
        .show_ui(ui, |ui| {
            for (v, label) in options {
                if ui.selectable_value(value, v.clone(), label).changed() {
                    changed = true;
                }
            }
        });
    changed
}

/// 数字步进输入（DragValue 套色）。
pub fn number_input<T: egui::emath::Numeric>(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    suffix: &str,
) -> Response {
    let _ = pal;
    ui.add(
        egui::DragValue::new(value)
            .range(range)
            .speed(1.0)
            .suffix(suffix),
    )
}

// ---------------------------------------------------------------- 复选 / 单选 / 徽章

/// Din 复选框：圆角方框 + 白色对勾。返回是否变化。
pub fn checkbox(ui: &mut Ui, pal: &Palette, checked: &mut bool, label: &str) -> bool {
    let font = FontId::proportional(13.0);
    let text_w = if label.is_empty() {
        0.0
    } else {
        ui.painter()
            .layout_no_wrap(label.to_string(), font.clone(), pal.text)
            .size()
            .x
            + 8.0
    };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(18.0 + text_w, 24.0), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let box_rect =
            Rect::from_center_size(pos2(rect.left() + 9.0, rect.center().y), Vec2::splat(17.0));
        if *checked {
            ui.painter().rect_filled(box_rect, 5.0, pal.accent);
            paint_icon(
                ui.painter(),
                Rect::from_center_size(box_rect.center(), Vec2::splat(13.0)),
                Icon::Check,
                Color32::WHITE,
            );
        } else {
            ui.painter().rect(
                box_rect,
                5.0,
                pal.input,
                Stroke::new(1.0_f32, pal.control_border),
            );
        }
        if !label.is_empty() {
            ui.painter().text(
                pos2(rect.left() + 26.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                font,
                pal.text,
            );
        }
    }
    resp.changed()
}

/// Din 单选行（整行可点）。
pub fn radio_row<T: PartialEq + Copy>(
    ui: &mut Ui,
    pal: &Palette,
    value: &mut T,
    option: T,
    label: &str,
    desc: Option<&str>,
) -> bool {
    let width = ui.available_width();
    let height = if desc.is_some() { 44.0 } else { 32.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let selected = *value == option;
    if ui.is_rect_visible(rect) {
        if selected {
            ui.painter().rect_filled(rect, CTRL_RADIUS, pal.active_bg);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, CTRL_RADIUS, pal.hover);
        }
        let c = pos2(rect.left() + 16.0, rect.center().y);
        ui.painter().circle_stroke(
            c,
            8.0,
            Stroke::new(
                1.2_f32,
                if selected {
                    pal.accent
                } else {
                    pal.control_border
                },
            ),
        );
        if selected {
            ui.painter().circle_filled(c, 4.2, pal.accent);
        }
        let label_y = if desc.is_some() {
            rect.center().y - 8.0
        } else {
            rect.center().y
        };
        ui.painter().text(
            pos2(rect.left() + 34.0, label_y),
            egui::Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            pal.text,
        );
        if let Some(d) = desc {
            ui.painter().text(
                pos2(rect.left() + 34.0, rect.center().y + 10.0),
                egui::Align2::LEFT_CENTER,
                d,
                FontId::proportional(11.5),
                pal.text_hint,
            );
        }
    }
    if resp.clicked() && !selected {
        *value = option;
        return true;
    }
    false
}

/// 小徽章/胶囊（如触发键 chip、状态 pill）。
pub fn badge(ui: &mut Ui, pal: &Palette, text: &str, fg: Color32, bg: Color32) {
    let font = FontId::proportional(11.5);
    let w = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), fg)
        .size()
        .x
        + 16.0;
    fixed_badge(ui, pal, text, fg, bg, w);
}

/// 固定宽度小徽章/胶囊（便于多行左对齐，如扩展剪贴板 `#01`..`#10`）。
pub fn fixed_badge(ui: &mut Ui, pal: &Palette, text: &str, fg: Color32, bg: Color32, width: f32) {
    let font = FontId::proportional(11.5);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, 11.0, bg);
        ui.painter()
            .text(rect.center(), egui::Align2::CENTER_CENTER, text, font, fg);
    }
    let _ = pal;
}

/// 触发键胶囊（等宽感、key_bg 底）。
pub fn key_chip(ui: &mut Ui, pal: &Palette, text: &str, enabled: bool) {
    let fg = if enabled {
        pal.text_muted
    } else {
        pal.icon_disabled
    };
    badge(ui, pal, text, fg, pal.key_bg);
}

// ---------------------------------------------------------------- 侧边栏导航

/// 侧边栏导航项：图标 + 文字，选中浅色圆角背景块（无蓝色竖条）。
pub fn nav_item(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    label: &str,
    selected: bool,
    badge_text: Option<&str>,
) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 38.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if selected {
            ui.painter().rect_filled(rect, 9.0, pal.active_bg);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 9.0, pal.hover);
        }
        let fg = if selected { pal.accent } else { pal.text_muted };
        paint_icon(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), Vec2::splat(19.0)),
            icon,
            fg,
        );
        ui.painter().text(
            pos2(rect.left() + 40.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            if selected { pal.text } else { pal.text_muted },
        );
        if let Some(b) = badge_text {
            let font = FontId::proportional(11.0);
            let w = ui
                .painter()
                .layout_no_wrap(b.to_string(), font.clone(), pal.text_hint)
                .size()
                .x
                + 12.0;
            let pill = Rect::from_center_size(
                pos2(rect.right() - w / 2.0 - 8.0, rect.center().y),
                Vec2::new(w, 19.0),
            );
            ui.painter().rect_filled(pill, 9.5, pal.key_bg);
            ui.painter().text(
                pill.center(),
                egui::Align2::CENTER_CENTER,
                b,
                font,
                pal.text_hint,
            );
        }
    }
    resp
}

// ---------------------------------------------------------------- 模态与 Toast

/// 模态外壳：半透明遮罩 + 居中卡片（card_elevated + 圆角 14 + 阴影）。
/// 使用 `Order::Middle`，确保 `ComboBox` / `menu_button`（`Order::Foreground`）
/// 与 Tooltip（`Order::Tooltip`）始终显示在模态之上；同层通过 `move_to_top` 保序。
/// 返回遮罩是否被点击（调用方决定是否关闭）。
pub fn modal<R>(
    ctx: &egui::Context,
    pal: &Palette,
    id: &str,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    let screen = ctx.screen_rect();
    let backdrop_id = egui::Id::new((id, "backdrop"));
    let card_id = egui::Id::new((id, "card"));
    let mut backdrop_clicked = false;
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, backdrop_id));
    egui::Area::new(backdrop_id)
        .order(egui::Order::Middle)
        .movable(false)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                rect,
                0.0,
                Color32::from_black_alpha(if pal.dark { 120 } else { 70 }),
            );
            if resp.clicked() {
                backdrop_clicked = true;
            }
        });
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, card_id));
    let card_w = width.min(screen.width() - 48.0).max(320.0);
    let max_h = (screen.height() - 48.0).max(300.0);
    let inner = egui::Area::new(card_id)
        .order(egui::Order::Middle)
        .movable(false)
        .interactable(true)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_width(card_w);
            ui.set_max_height(max_h);
            let frame_resp = egui::Frame::none()
                .fill(pal.card_elevated.opaque_fill(pal))
                .stroke(Stroke::new(1.0_f32, pal.border))
                .rounding(14.0)
                .inner_margin(egui::Margin::symmetric(24.0, 20.0))
                .shadow(ctx.style().visuals.window_shadow)
                .show(ui, |ui| {
                    ui.set_width((card_w - 50.0).max(200.0));
                    ui.set_max_height((max_h - 42.0).max(200.0));
                    ui.vertical(|ui| add(ui)).inner
                });
            frame_resp.inner
        })
        .inner;
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, card_id));
    (inner, backdrop_clicked)
}

/// 模态标题行（标题 + 可选关闭按钮）。返回关闭按钮是否点击。
pub fn modal_header(ui: &mut Ui, pal: &Palette, title: &str, subtitle: Option<&str>) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(16.0).strong().color(pal.text));
            if let Some(s) = subtitle {
                ui.label(RichText::new(s).size(12.0).color(pal.text_hint));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, pal, Icon::Close, true, false, "").clicked() {
                close = true;
            }
        });
    });
    ui.add_space(10.0);
    close
}

/// Toast 种类。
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

/// 渲染 Toast 栈。模态打开时停靠右上角，避免遮挡底部操作按钮。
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
        (egui::Align2::CENTER_TOP, egui::vec2(0.0, 10.0))
    } else {
        (egui::Align2::RIGHT_BOTTOM, egui::vec2(-20.0, -18.0))
    };
    egui::Area::new(egui::Id::new("km_toasts"))
        .order(egui::Order::Tooltip)
        .movable(false)
        .anchor(anchor, offset)
        .show(ctx, |ui| {
            ui.vertical(|ui| {
                for toast in toasts {
                    let (bg, fg) = match toast.kind {
                        ToastKind::Error => (pal.danger_soft, DANGER),
                        ToastKind::Warning => (pal.warning_soft, WARNING),
                        ToastKind::Success => (pal.success_soft, pal.success_text),
                        ToastKind::Info => (pal.card_elevated, pal.text),
                    };
                    egui::Frame::none()
                        .fill(bg.opaque_fill(pal))
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .rounding(10.0)
                        .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                        .shadow(ctx.style().visuals.window_shadow)
                        .show(ui, |ui| {
                            let reserve = 42.0 + if toast.undo { 62.0 } else { 0.0 };
                            ui.set_max_width(380.0);
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_max_width(380.0 - reserve);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&toast.text).size(13.0).color(fg),
                                        )
                                        .wrap(),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icon_button(ui, pal, Icon::Close, true, false, "")
                                            .clicked()
                                        {
                                            close_id = Some(toast.id);
                                        }
                                        if toast.undo
                                            && button(
                                                ui,
                                                pal,
                                                if zh { "撤销" } else { "Undo" },
                                                BtnKind::Ghost,
                                            )
                                            .clicked()
                                        {
                                            undo_id = Some(toast.id);
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(8.0);
                }
            });
        });
    (close_id, undo_id)
}

/// 在 `ScrollArea` 内容右侧留出滚动条安全边距，避免控件与滚动条重叠。
pub fn padded_scroll_content<R>(ui: &mut Ui, right_pad: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::none()
        .inner_margin(egui::Margin {
            right: right_pad,
            ..Default::default()
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Color32 辅助：半透明色在模态/Toast 上需要不透明底，避免透出遮罩。
trait OpaqueFill {
    fn opaque_fill(self, pal: &Palette) -> Color32;
}
impl OpaqueFill for Color32 {
    fn opaque_fill(self, pal: &Palette) -> Color32 {
        if self.a() == 255 {
            self
        } else {
            // 与不透明 card_elevated 近似同色：直接用不透明调色板的对应层级由调用方保证，
            // 这里把 alpha 抬满，色相不变。
            let _ = pal;
            Color32::from_rgb(self.r(), self.g(), self.b())
        }
    }
}
