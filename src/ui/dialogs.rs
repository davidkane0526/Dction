//! 对话框与页面编辑器：例外规则、自定义修饰键、选项、配置文件、
//! 导入导出（后台线程）、弹出菜单（独立 viewport 真实屏幕位置）、关于与确认框。
//!
//! 例外 / 修饰键 / 选项同时提供「页面内容」渲染函数，供主窗口侧边栏页面复用；
//! 从动作编辑器打开时走模态版本。所有关闭路径（确定/取消/X/Esc/点遮罩）
//! 都会清理捕获状态。

use super::controls::*;
use super::first_frame;
use super::icons::{paint_icon, Icon};
use super::material::{MaterialKind, MaterialPrefs, MaterialSession, SurfaceRole};
use super::theme::{font, font_semibold, Palette, ThemeMode};
use crate::keys::{egui_key_to_vk, vk_name, InputKey};
use crate::model::{
    ActionNode, AppConfig, AppOptions, ExceptionEntry, ExceptionMode, ExceptionRule, UserModifier,
    USER_MODIFIER_SLOTS,
};
use crate::storage;
use crate::win_engine::{
    apply_startup_registry, enumerate_running_windows, KeyManagerEngine, PendingPopupMenu,
    RunningWindowInfo,
};
use egui::{pos2, vec2, Align2, Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};

/// 双语取词。
pub fn tr<'a>(zh: bool, cn: &'a str, en: &'a str) -> &'a str {
    if zh {
        cn
    } else {
        en
    }
}

/// UI 偏好（存 ui_state.json，不进 model）：外观、材质、更新与窗口行为。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiPrefs {
    pub theme_mode: ThemeMode,
    /// DKMaterial 材质与参数。
    pub material: crate::ui::material::MaterialPrefs,
    /// 关闭窗口隐藏到托盘（false = 关闭即退出）。
    pub close_to_tray: bool,
    /// 在通知区域显示托盘图标。
    pub show_tray_icon: bool,
    /// 启动时自动检查 GitHub Releases 更新。
    pub auto_check_updates: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            material: crate::ui::material::MaterialPrefs::default(),
            close_to_tray: true,
            show_tray_icon: true,
            auto_check_updates: true,
        }
    }
}

/// Esc 是否应关闭当前对话框：下拉/菜单打开时只关闭弹层。
pub fn esc_pressed(ctx: &egui::Context) -> bool {
    !popup_active(ctx) && ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

/// 对话框内可滚动正文的最大高度（扣除边距、标题与底部按钮）。
fn modal_scroll_height(ctx: &egui::Context) -> f32 {
    (ctx.screen_rect().height() - 48.0 - 50.0 - 48.0 - 72.0).max(180.0)
}

/// 高度随内容收缩的滚动区。
fn modal_scroll<R>(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let max_h = modal_scroll_height(ui.ctx());
    scroll_area(ui, id, max_h, true, add)
}

/// 右对齐按钮行：主操作在最右。返回 Some(true)=确定 Some(false)=取消。
fn modal_footer(
    ui: &mut Ui,
    pal: &Palette,
    zh: bool,
    ok_label: &str,
    danger: bool,
) -> Option<bool> {
    let mut result = None;
    ui.add_space(16.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CTRL_HEIGHT),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            let kind = if danger {
                BtnKind::Danger
            } else {
                BtnKind::Primary
            };
            if button(ui, pal, ok_label, kind).clicked() {
                result = Some(true);
            }
            if button(ui, pal, tr(zh, "取消", "Cancel"), BtnKind::Secondary).clicked() {
                result = Some(false);
            }
        },
    );
    result
}

fn error_banner(ui: &mut Ui, pal: &Palette, msg: &str) {
    banner(ui, pal, BannerKind::Error, msg);
}

/// 通用确认框。返回 Some(true)=确认 Some(false)=取消/Esc/遮罩。
#[allow(clippy::too_many_arguments)]
pub fn show_confirm(
    ctx: &egui::Context,
    pal: &Palette,
    id: &str,
    title: &str,
    body: &str,
    confirm_label: &str,
    danger: bool,
    zh: bool,
) -> Option<bool> {
    if esc_pressed(ctx) {
        return Some(false);
    }
    let (result, backdrop) = modal(ctx, pal, id, 432.0, |ui| {
        let close = modal_header(ui, pal, title, None, tr(zh, "关闭", "Close"));
        label(ui, body, 14.0, pal.text_muted);
        let footer = modal_footer(ui, pal, zh, confirm_label, danger);
        if close {
            Some(false)
        } else {
            footer
        }
    });
    if backdrop {
        Some(false)
    } else {
        result
    }
}

// ================================================================ 例外规则

#[derive(Debug, Clone)]
pub struct ExceptionDialogState {
    pub editing_id: Option<u64>,
    pub rule: ExceptionRule,
    pub window_title_input: String,
    pub selected_entry_idx: Option<usize>,
    pub running_windows: Vec<RunningWindowInfo>,
    pub show_running_picker: bool,
    pub status_msg: Option<String>,
}

impl ExceptionDialogState {
    pub fn new_rule(id: u64) -> Self {
        Self {
            editing_id: None,
            rule: ExceptionRule {
                id,
                name: String::new(),
                auto_name: true,
                mode: ExceptionMode::OnlyIn,
                entries: Vec::new(),
            },
            window_title_input: String::new(),
            selected_entry_idx: None,
            running_windows: Vec::new(),
            show_running_picker: false,
            status_msg: None,
        }
    }

    pub fn edit_rule(rule: ExceptionRule) -> Self {
        Self {
            editing_id: Some(rule.id),
            rule,
            window_title_input: String::new(),
            selected_entry_idx: None,
            running_windows: Vec::new(),
            show_running_picker: false,
            status_msg: None,
        }
    }
}

/// 例外规则校验：条目非空、名称非空且不与其它规则重名、条目不重复。
pub fn validate_exception(
    st: &ExceptionDialogState,
    cfg: &AppConfig,
    zh: bool,
) -> Result<(), String> {
    if st.rule.entries.is_empty() {
        return Err(if zh {
            "例外规则至少需要一个条目（程序、文件夹或窗口标题），空规则不能保存。".into()
        } else {
            "An exception needs at least one entry; empty rules cannot be saved.".into()
        });
    }
    let name = st.rule.name.trim();
    if name.is_empty() {
        return Err(if zh {
            "例外规则名称不能为空。".into()
        } else {
            "Exception name cannot be empty.".into()
        });
    }
    if cfg
        .exceptions
        .iter()
        .any(|e| e.id != st.rule.id && e.name.trim().eq_ignore_ascii_case(name))
    {
        return Err(if zh {
            format!("已有同名例外规则“{name}”，请改名。")
        } else {
            format!("An exception named \"{name}\" already exists.")
        });
    }
    for i in 0..st.rule.entries.len() {
        for j in (i + 1)..st.rule.entries.len() {
            if entry_eq(&st.rule.entries[i], &st.rule.entries[j]) {
                return Err(if zh {
                    "规则中存在重复条目，请删除重复项。".into()
                } else {
                    "The rule contains duplicate entries.".into()
                });
            }
        }
    }
    Ok(())
}

fn entry_eq(a: &ExceptionEntry, b: &ExceptionEntry) -> bool {
    match (a, b) {
        (ExceptionEntry::ExePath(x), ExceptionEntry::ExePath(y))
        | (ExceptionEntry::AppFolder(x), ExceptionEntry::AppFolder(y)) => x.eq_ignore_ascii_case(y),
        (ExceptionEntry::WindowTitle(x), ExceptionEntry::WindowTitle(y)) => x == y,
        _ => false,
    }
}

fn add_entry(st: &mut ExceptionDialogState, entry: ExceptionEntry, zh: bool) {
    if st.rule.entries.iter().any(|e| entry_eq(e, &entry)) {
        st.status_msg = Some(if zh {
            "该条目已在列表中，未重复添加。".into()
        } else {
            "That entry is already in the list.".into()
        });
        return;
    }
    st.status_msg = None;
    st.rule.entries.push(entry);
}

/// 例外规则编辑器内容（页面与模态共用）。
pub fn render_exception_editor(
    ui: &mut Ui,
    st: &mut ExceptionDialogState,
    pal: &Palette,
    zh: bool,
) {
    if st.rule.auto_name {
        // 还没有条目时留空，由占位文字说明
        st.rule.name = if st.rule.entries.is_empty() {
            String::new()
        } else {
            st.rule.compute_auto_name()
        };
    }
    if let Some(msg) = st.status_msg.clone() {
        banner(ui, pal, BannerKind::Warn, &msg);
        ui.add_space(8.0);
    }

    field_label(ui, pal, tr(zh, "名称", "Name"));
    ui.horizontal(|ui| {
        let auto_label = tr(zh, "按条目自动命名", "Name from entries");
        let auto_w = text_width(ui, auto_label, font(14.0)) + 28.0;
        let input_w = (ui.available_width() - auto_w - 16.0).max(160.0);
        let enabled = !st.rule.auto_name;
        text_input_enabled(
            ui,
            pal,
            &mut st.rule.name,
            tr(zh, "添加条目后自动生成", "Generated from entries"),
            input_w,
            enabled,
        );
        ui.add_space(8.0);
        checkbox(ui, pal, &mut st.rule.auto_name, auto_label);
    });
    ui.add_space(12.0);

    field_label(ui, pal, tr(zh, "动作在哪里生效", "Where actions work"));
    segmented(
        ui,
        pal,
        &mut st.rule.mode,
        &[
            (
                ExceptionMode::OnlyIn,
                tr(zh, "仅在列表中", "Only in the list"),
            ),
            (
                ExceptionMode::ExceptIn,
                tr(zh, "列表之外", "Everywhere else"),
            ),
        ],
    );
    ui.add_space(12.0);

    field_label(
        ui,
        pal,
        tr(
            zh,
            "程序、文件夹和窗口标题",
            "Applications, folders and window titles",
        ),
    );
    let mut delete_idx: Option<usize> = None;
    card_with_margin(ui, pal, egui::Margin::same(4.0), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if st.rule.entries.is_empty() {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 56.0),
                egui::Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    hint(
                        ui,
                        pal,
                        tr(
                            zh,
                            "还没有条目，用下面的按钮添加",
                            "No entries yet. Add one with the buttons below",
                        ),
                    );
                },
            );
        }
        egui::ScrollArea::vertical()
            .id_salt("exception_entries")
            .max_height(200.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (idx, entry) in st.rule.entries.iter().enumerate() {
                    let selected = st.selected_entry_idx == Some(idx);
                    let (resp, removed) = entry_row(ui, pal, zh, idx, entry, selected);
                    if resp.clicked() {
                        st.selected_entry_idx = Some(idx);
                    }
                    if removed
                        || (resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Delete)))
                    {
                        delete_idx = Some(idx);
                    }
                }
            });
    });
    if let Some(idx) = delete_idx {
        st.rule.entries.remove(idx);
        st.selected_entry_idx = None;
    }

    ui.horizontal_wrapped(|ui| {
        if button_icon(
            ui,
            pal,
            Icon::Launch,
            tr(zh, "添加程序", "Add application"),
            BtnKind::Secondary,
        )
        .clicked()
        {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Executable", &["exe"])
                .pick_file()
            {
                add_entry(st, ExceptionEntry::ExePath(path.display().to_string()), zh);
            }
        }
        if button_icon(
            ui,
            pal,
            Icon::Folder,
            tr(zh, "添加文件夹", "Add folder"),
            BtnKind::Secondary,
        )
        .clicked()
        {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                add_entry(st, ExceptionEntry::AppFolder(dir.display().to_string()), zh);
            }
        }
        if button_icon(
            ui,
            pal,
            Icon::Cursor,
            tr(zh, "从运行窗口选择", "Pick running window"),
            BtnKind::Secondary,
        )
        .clicked()
        {
            st.running_windows = enumerate_running_windows();
            st.show_running_picker = !st.show_running_picker;
            if st.running_windows.is_empty() {
                st.status_msg = Some(
                    tr(
                        zh,
                        "没有找到可见窗口。打开目标程序后再试一次。",
                        "No visible windows found. Open the target app and try again.",
                    )
                    .into(),
                );
            }
        }
    });

    if st.show_running_picker && !st.running_windows.is_empty() {
        card_with_margin(ui, pal, egui::Margin::same(4.0), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .id_salt("running_windows")
                .max_height(184.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let wins = st.running_windows.clone();
                    for w in wins {
                        match running_window_row(ui, pal, zh, &w) {
                            Some(true) => {
                                add_entry(st, ExceptionEntry::ExePath(w.exe_path.clone()), zh)
                            }
                            Some(false) => {
                                add_entry(st, ExceptionEntry::WindowTitle(w.title.clone()), zh)
                            }
                            None => {}
                        }
                    }
                });
        });
    }

    ui.horizontal(|ui| {
        let add = Btn::new(tr(zh, "添加标题", "Add title"), BtnKind::Secondary);
        let input_w = (ui.available_width() - add.measure(ui) - 8.0).max(160.0);
        let resp = text_input(
            ui,
            pal,
            &mut st.window_title_input,
            tr(zh, "窗口标题，区分大小写", "Window title, case-sensitive"),
            input_w,
        );
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let clicked = add.show(ui, pal).clicked();
        let t = st.window_title_input.trim().to_string();
        if (enter || clicked) && !t.is_empty() {
            add_entry(st, ExceptionEntry::WindowTitle(t), zh);
            st.window_title_input.clear();
        } else if clicked {
            resp.request_focus();
        }
    });
}

/// 条目行：类型图标 + 路径/标题 + 移除。返回 (行响应, 是否移除)。
fn entry_row(
    ui: &mut Ui,
    pal: &Palette,
    zh: bool,
    idx: usize,
    entry: &ExceptionEntry,
    selected: bool,
) -> (egui::Response, bool) {
    let (icon, text, kind) = match entry {
        ExceptionEntry::ExePath(p) => (Icon::Launch, p, tr(zh, "程序", "Application")),
        ExceptionEntry::AppFolder(f) => (Icon::Folder, f, tr(zh, "文件夹", "Folder")),
        ExceptionEntry::WindowTitle(t) => (Icon::TypeText, t, tr(zh, "窗口标题", "Window title")),
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
    let body = rect.with_max_x(rect.right() - 36.0);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("entry", idx))
            .max_rect(body)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let resp = list_row(&mut child, pal, Some(icon), text, None, selected)
        .on_hover_text(format!("{kind}\n{text}"));
    let mut side = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("entry_del", idx))
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let removed = icon_button(
        &mut side,
        pal,
        Icon::Close,
        true,
        false,
        tr(zh, "移除", "Remove"),
    )
    .clicked();
    (resp, removed)
}

/// 运行窗口行。Some(true)=按程序添加 Some(false)=按标题添加。
fn running_window_row(ui: &mut Ui, pal: &Palette, zh: bool, w: &RunningWindowInfo) -> Option<bool> {
    let mut out = None;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
    let mut side = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(&w.title)
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    side.spacing_mut().item_spacing.x = 0.0;
    if button(&mut side, pal, tr(zh, "按标题", "By title"), BtnKind::Ghost).clicked() {
        out = Some(false);
    }
    if button(&mut side, pal, tr(zh, "按程序", "By app"), BtnKind::Ghost).clicked() {
        out = Some(true);
    }
    let right = side.min_rect().left() - 8.0;
    let width = right - rect.left() - 12.0;
    for (text, size, color, dy) in [
        (&w.title, 13.0, pal.text, -9.0),
        (&w.exe_path, 11.0, pal.text_hint, 9.0),
    ] {
        let g = fit_text(ui.painter(), text, font(size), color, width);
        let y = rect.center().y + dy - g.size().y / 2.0;
        ui.painter().galley(pos2(rect.left() + 12.0, y), g, color);
    }
    out
}

/// 例外规则模态。返回 Some(Some(rule))=保存 Some(None)=取消。
pub fn show_exception_dialog(
    ctx: &egui::Context,
    st: &mut ExceptionDialogState,
    cfg: &AppConfig,
    pal: &Palette,
    zh: bool,
) -> Option<Option<ExceptionRule>> {
    if esc_pressed(ctx) {
        return Some(None);
    }
    let title = if st.editing_id.is_some() {
        tr(zh, "编辑例外规则", "Edit exception")
    } else {
        tr(zh, "新建例外规则", "New exception")
    };
    let pal = &pal.on_elevated();
    let (result, backdrop) = modal(ctx, pal, "exception_dialog", 640.0, |ui| {
        let close = modal_header(ui, pal, title, None, tr(zh, "关闭", "Close"));
        modal_scroll(ui, "exception_dialog_scroll", |ui| {
            render_exception_editor(ui, st, pal, zh);
        });
        let footer = modal_footer(ui, pal, zh, tr(zh, "保存规则", "Save exception"), false);
        if close {
            return Some(None);
        }
        match footer {
            Some(true) => match validate_exception(st, cfg, zh) {
                Ok(()) => Some(Some(st.rule.clone())),
                Err(e) => {
                    st.status_msg = Some(e);
                    None
                }
            },
            Some(false) => Some(None),
            None => None,
        }
    });
    if backdrop {
        Some(None)
    } else {
        result
    }
}

// ================================================================ 自定义修饰键

#[derive(Debug, Clone)]
pub struct UserModifiersDialogState {
    pub slots: Vec<UserModifier>,
    pub auto_name: bool,
    pub capturing_slot: Option<usize>,
    pub status_msg: Option<String>,
}

impl UserModifiersDialogState {
    pub fn from_config(cfg: &AppConfig) -> Self {
        let mut slots = cfg.user_modifiers.clone();
        slots.resize_with(USER_MODIFIER_SLOTS, Default::default);
        Self {
            slots,
            auto_name: cfg.user_modifiers_auto_name,
            capturing_slot: None,
            status_msg: None,
        }
    }
}

/// 清理捕获状态（所有关闭路径必须调用）。
pub fn stop_modifier_capture(st: &mut UserModifiersDialogState, engine: &KeyManagerEngine) {
    st.capturing_slot = None;
    if let Ok(mut est) = engine.state.lock() {
        est.capture_mode = false;
        est.captured_input = None;
    }
}

/// 修饰键校验：重复绑定、重名（忽略空槽）。
pub fn validate_modifiers(slots: &[UserModifier], zh: bool) -> Result<(), String> {
    for i in 0..slots.len() {
        for j in (i + 1)..slots.len() {
            if let (Some(a), Some(b)) = (slots[i].key, slots[j].key) {
                if a == b && slots[i].extended == slots[j].extended {
                    return Err(if zh {
                        format!(
                            "槽位 {} 与 {} 绑定了同一个按键（{}），请改掉其一。",
                            i + 1,
                            j + 1,
                            a.display_name()
                        )
                    } else {
                        format!(
                            "Slots {} and {} are both bound to {}.",
                            i + 1,
                            j + 1,
                            a.display_name()
                        )
                    });
                }
            }
            let (na, nb) = (slots[i].name.trim(), slots[j].name.trim());
            if !na.is_empty() && na.eq_ignore_ascii_case(nb) {
                return Err(if zh {
                    format!("槽位 {} 与 {} 名称重复（“{na}”）。", i + 1, j + 1)
                } else {
                    format!("Slots {} and {} share the name \"{na}\".", i + 1, j + 1)
                });
            }
        }
    }
    Ok(())
}

fn poll_modifier_capture(
    ctx: &egui::Context,
    st: &mut UserModifiersDialogState,
    engine: &KeyManagerEngine,
) {
    let Some(slot_idx) = st.capturing_slot else {
        return;
    };
    // Esc 取消捕获
    if esc_pressed(ctx) {
        stop_modifier_capture(st, engine);
        return;
    }
    let mut captured: Option<(InputKey, bool)> = None;
    if let Ok(mut est) = engine.state.lock() {
        if let Some(cap) = est.captured_input.take() {
            captured = Some((cap.key, cap.extended));
            est.capture_mode = false;
        }
    }
    if captured.is_none() {
        // egui 内键盘回退（全局钩子未开启时）
        let vk = ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key {
                    key, pressed: true, ..
                } = ev
                {
                    if let Some(vk) = egui_key_to_vk(*key) {
                        return Some(vk);
                    }
                }
            }
            None
        });
        if let Some(vk) = vk {
            captured = Some((InputKey::VirtualKey(vk), false));
            if let Ok(mut est) = engine.state.lock() {
                est.capture_mode = false;
            }
        }
    }
    if let Some((key, extended)) = captured {
        st.slots[slot_idx].key = Some(key);
        st.slots[slot_idx].extended = extended;
        if st.auto_name {
            st.slots[slot_idx].name = key.display_name();
        }
        st.capturing_slot = None;
        st.status_msg = None;
    }
}

/// 自定义修饰键编辑器内容（页面与模态共用）。
pub fn render_modifiers_editor(
    ui: &mut Ui,
    st: &mut UserModifiersDialogState,
    engine: &KeyManagerEngine,
    pal: &Palette,
    zh: bool,
) {
    poll_modifier_capture(ui.ctx(), st, engine);
    if st.auto_name {
        for slot in st.slots.iter_mut() {
            slot.name = slot.key.map(|k| k.display_name()).unwrap_or_default();
        }
    }
    if let Some(msg) = st.status_msg.clone() {
        error_banner(ui, pal, &msg);
        ui.add_space(8.0);
    }
    card_with_margin(ui, pal, egui::Margin::symmetric(16.0, 8.0), |ui| {
        let two = ui.available_width() >= 560.0;
        let gutter = 32.0;
        let cols = if two { 2 } else { 1 };
        let rows = USER_MODIFIER_SLOTS.div_ceil(cols);
        let col_w = if two {
            (ui.available_width() - gutter) / 2.0
        } else {
            ui.available_width()
        };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for col in 0..cols {
                if col > 0 {
                    ui.add_space(gutter);
                }
                ui.vertical(|ui| {
                    ui.set_width(col_w);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for row in 0..rows {
                        let idx = col * rows + row;
                        if idx < st.slots.len() {
                            modifier_slot_row(ui, st, engine, pal, zh, idx, col_w);
                        }
                    }
                });
            }
        });
    });
    checkbox(
        ui,
        pal,
        &mut st.auto_name,
        tr(zh, "用按键名自动命名", "Name after the key"),
    );
}

fn modifier_slot_row(
    ui: &mut Ui,
    st: &mut UserModifiersDialogState,
    engine: &KeyManagerEngine,
    pal: &Palette,
    zh: bool,
    idx: usize,
    col_w: f32,
) {
    ui.allocate_ui_with_layout(
        vec2(col_w, 44.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(24.0, CTRL_HEIGHT), Sense::hover());
            ui.painter().text(
                r.left_center(),
                Align2::LEFT_CENTER,
                format!("{:02}", idx + 1),
                font(12.0),
                pal.text_hint,
            );
            ui.add_space(4.0);
            let key_w = ((col_w - 24.0 - 32.0 - 20.0) * 0.52).max(112.0);
            let name_w = (col_w - 24.0 - 32.0 - 20.0 - key_w).max(72.0);
            let capturing = st.capturing_slot == Some(idx);
            let summary = st.slots[idx]
                .key
                .map(|k| k.display_name())
                .unwrap_or_default();
            let listening = capturing.then(|| tr(zh, "按下按键…", "Press a key…"));
            if key_field(
                ui,
                pal,
                &format!("mod_slot_{idx}"),
                &summary,
                tr(zh, "点击绑定", "Click to bind"),
                listening,
                vec2(key_w, CTRL_HEIGHT),
            )
            .clicked()
            {
                if capturing {
                    stop_modifier_capture(st, engine);
                } else {
                    st.capturing_slot = Some(idx);
                    if let Ok(mut est) = engine.state.lock() {
                        est.captured_input = None;
                        est.capture_mode = true;
                    }
                }
            }
            ui.add_space(8.0);
            let enabled = !st.auto_name;
            text_input_enabled(
                ui,
                pal,
                &mut st.slots[idx].name,
                tr(zh, "名称", "Name"),
                name_w,
                enabled,
            );
            ui.add_space(4.0);
            if st.slots[idx].key.is_some()
                && icon_button(
                    ui,
                    pal,
                    Icon::Close,
                    true,
                    false,
                    tr(zh, "清除绑定", "Clear binding"),
                )
                .clicked()
            {
                st.slots[idx].key = None;
                st.slots[idx].extended = false;
                if st.auto_name {
                    st.slots[idx].name.clear();
                }
            }
        },
    );
}

pub fn modifiers_intro(zh: bool) -> &'static str {
    tr(
        zh,
        "把任意按键或鼠标键变成修饰键，再与其他按键组合成热键。Esc 取消绑定。",
        "Turn any key or mouse button into a modifier for your hotkeys. Esc cancels binding.",
    )
}

/// 自定义修饰键模态。返回 (close, apply)。
pub fn show_user_modifiers_dialog(
    ctx: &egui::Context,
    st: &mut UserModifiersDialogState,
    engine: &KeyManagerEngine,
    pal: &Palette,
    zh: bool,
) -> (bool, bool) {
    // Esc：捕获中先取消捕获（render 内处理），否则关闭
    if esc_pressed(ctx) && st.capturing_slot.is_none() {
        stop_modifier_capture(st, engine);
        return (true, false);
    }
    let pal = &pal.on_elevated();
    let (result, backdrop) = modal(ctx, pal, "modifiers_dialog", 760.0, |ui| {
        let close = modal_header(
            ui,
            pal,
            tr(zh, "自定义修饰键", "Custom modifiers"),
            Some(modifiers_intro(zh)),
            tr(zh, "关闭", "Close"),
        );
        modal_scroll(ui, "modifiers_dialog_scroll", |ui| {
            render_modifiers_editor(ui, st, engine, pal, zh);
        });
        let footer = modal_footer(ui, pal, zh, tr(zh, "保存", "Save"), false);
        if close {
            return (true, false);
        }
        match footer {
            Some(true) => match validate_modifiers(&st.slots, zh) {
                Ok(()) => (true, true),
                Err(e) => {
                    st.status_msg = Some(e);
                    (false, false)
                }
            },
            Some(false) => (true, false),
            None => (false, false),
        }
    });
    let result = if backdrop { (true, false) } else { result };
    if result.0 {
        stop_modifier_capture(st, engine);
    }
    result
}

// ================================================================ 选项

#[derive(Debug, Clone)]
pub struct OptionsDialogState {
    pub opts: AppOptions,
    pub capturing_start: bool,
    pub capturing_stop: bool,
    pub status_msg: Option<String>,
}

impl OptionsDialogState {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            opts: cfg.options.clone(),
            capturing_start: false,
            capturing_stop: false,
            status_msg: None,
        }
    }
}

fn poll_options_capture(ctx: &egui::Context, st: &mut OptionsDialogState) {
    if !st.capturing_start && !st.capturing_stop {
        return;
    }
    if esc_pressed(ctx) {
        st.capturing_start = false;
        st.capturing_stop = false;
        return;
    }
    let vk = ctx.input(|i| {
        for ev in &i.events {
            if let egui::Event::Key {
                key, pressed: true, ..
            } = ev
            {
                if let Some(vk) = egui_key_to_vk(*key) {
                    return Some(vk);
                }
            }
        }
        None
    });
    if let Some(vk) = vk {
        if st.capturing_start {
            st.opts.record_start_vk = vk;
            st.capturing_start = false;
        } else {
            st.opts.record_stop_vk = vk;
            st.capturing_stop = false;
        }
    }
}

/// 外观分组（即时生效）。`status` 为 DKMaterial 实时后端说明。
pub fn render_appearance_section(
    ui: &mut Ui,
    prefs: &mut UiPrefs,
    pal: &Palette,
    zh: bool,
    status: Option<&str>,
) {
    let glass_style = cfg!(all(windows, has_dkmaterial_static));
    group(ui, pal, tr(zh, "外观", "Appearance"), |ui| {
        let themes = [
            (ThemeMode::Light, tr(zh, "浅色", "Light")),
            (ThemeMode::Dark, tr(zh, "深色", "Dark")),
            (ThemeMode::System, tr(zh, "跟随系统", "System")),
        ];
        setting_row(ui, pal, tr(zh, "主题", "Theme"), None, 232.0, |ui| {
            segmented(ui, pal, &mut prefs.theme_mode, &themes);
        });
        divider(ui, pal);
        let kinds: Vec<(MaterialKind, String)> = MaterialKind::ALL
            .iter()
            .map(|k| (*k, k.display_name(zh).to_owned()))
            .collect();
        let status = status.map(str::to_owned).unwrap_or_else(|| {
            tr(
                zh,
                "由 DKMaterial 绘制，系统不支持时回退为纯色",
                "Drawn by DKMaterial, falls back to solid when unsupported",
            )
            .to_owned()
        });
        setting_row(
            ui,
            pal,
            tr(zh, "窗口材质", "Window material"),
            Some(&status),
            200.0,
            |ui| {
                dropdown(
                    ui,
                    pal,
                    "material_kind",
                    &mut prefs.material.kind,
                    &kinds,
                    192.0,
                );
            },
        );
        let m = &mut prefs.material;
        if m.kind.is_translucent() {
            divider(ui, pal);
            let mut opacity = m.opacity as f32;
            slider_row(
                ui,
                pal,
                tr(zh, "表面不透明度", "Surface opacity"),
                Some(tr(
                    zh,
                    "数值越低，窗口透出的材质越多",
                    "Lower values let more of the material through",
                )),
                &mut opacity,
                30.0..=100.0,
                |v| format!("{v:.0}%"),
            );
            m.opacity = opacity.round().clamp(30.0, 100.0) as u8;
        }
        if m.kind.supports_glass_style_and_tone() {
            divider(ui, pal);
            switch_row(
                ui,
                pal,
                tr(zh, "折射玻璃着色", "Refractive glass shading"),
                Some(if glass_style {
                    tr(
                        zh,
                        "关闭后改用模糊强度和防发灰参数",
                        "Turn off to tune blur and tone instead",
                    )
                } else {
                    tr(
                        zh,
                        "需要内置静态 DKMaterial 的 Windows 构建",
                        "Requires a Windows build with static DKMaterial",
                    )
                }),
                &mut m.style_new,
            );
            divider(ui, pal);
            if m.style_new && glass_style {
                slider_row(
                    ui,
                    pal,
                    tr(zh, "玻璃厚度", "Glass thickness"),
                    None,
                    &mut m.thickness,
                    0.0..=1.0,
                    |v| format!("{:.0}%", v * 100.0),
                );
            } else {
                slider_row(
                    ui,
                    pal,
                    tr(zh, "模糊强度", "Blur"),
                    None,
                    &mut m.blur,
                    0.0..=64.0,
                    |v| format!("{v:.0}"),
                );
                divider(ui, pal);
                slider_row(
                    ui,
                    pal,
                    tr(zh, "防发灰", "Tone contrast"),
                    Some(tr(
                        zh,
                        "压低浅色和深色背景下的灰蒙感",
                        "Reduces grey washout on light and dark backdrops",
                    )),
                    &mut m.tone,
                    0.0..=1.0,
                    |v| format!("{:.0}%", v * 100.0),
                );
            }
        }
        if m.kind.supports_glass_edge() {
            divider(ui, pal);
            slider_row(
                ui,
                pal,
                tr(zh, "边缘高光", "Edge highlight"),
                Some(tr(
                    zh,
                    "玻璃内缘的高光强度，0% 为关闭",
                    "Inner rim highlight, 0% turns it off",
                )),
                &mut m.edge,
                0.0..=200.0,
                |v| format!("{v:.0}%"),
            );
        }
    });
}

fn slider_row(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    desc: Option<&str>,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    readout: impl Fn(f32) -> String,
) {
    setting_row(ui, pal, title, desc, 232.0, |ui| {
        slider_with_value(ui, pal, value, range, 176.0, readout);
    });
}

/// 窗口与启动行为 + 录制热键。
pub fn render_general_and_recording_section(
    ui: &mut Ui,
    st: &mut OptionsDialogState,
    prefs: &mut UiPrefs,
    pal: &Palette,
    zh: bool,
) {
    poll_options_capture(ui.ctx(), st);
    group(
        ui,
        pal,
        tr(zh, "启动与窗口", "Startup and window"),
        |ui| {
            switch_row(
                ui,
                pal,
                tr(zh, "随 Windows 启动", "Launch when Windows starts"),
                None,
                &mut st.opts.launch_on_startup,
            );
            divider(ui, pal);
            switch_row(
                ui,
                pal,
                tr(zh, "在任务栏显示图标", "Show in the taskbar"),
                Some(tr(
                    zh,
                    "重启 Dction 后生效；关闭后从托盘图标或再次运行 Dction 打开窗口",
                    "Applies after a restart; when off, use the tray icon or run Dction again",
                )),
                &mut st.opts.show_in_taskbar,
            );
            divider(ui, pal);
            switch_row(
                ui,
                pal,
                tr(zh, "关闭窗口后继续在后台运行", "Keep running when closed"),
                Some(tr(
                    zh,
                    "映射不会中断；关闭此项后，关窗即退出",
                    "Remapping stays on; when off, closing the window quits",
                )),
                &mut prefs.close_to_tray,
            );
            divider(ui, pal);
            switch_row(
                ui,
                pal,
                tr(zh, "显示托盘图标", "Show the tray icon"),
                Some(tr(
                    zh,
                    "关闭后，再次运行 Dction 即可打开窗口",
                    "When off, run Dction again to open the window",
                )),
                &mut prefs.show_tray_icon,
            );
        },
    );

    group(ui, pal, tr(zh, "录制热键", "Recording hotkeys"), |ui| {
        for (is_start, title, desc) in [
            (true, tr(zh, "开始录制", "Start recording"), None),
            (
                false,
                tr(zh, "停止录制", "Stop recording"),
                Some(tr(
                    zh,
                    "可与开始键相同，按一次开始、再按一次停止",
                    "May match the start key to toggle recording",
                )),
            ),
        ] {
            if !is_start {
                divider(ui, pal);
            }
            let (capturing, vk) = if is_start {
                (st.capturing_start, st.opts.record_start_vk)
            } else {
                (st.capturing_stop, st.opts.record_stop_vk)
            };
            setting_row(ui, pal, title, desc, 176.0, |ui| {
                let listening = capturing.then(|| tr(zh, "按下按键…", "Press a key…"));
                if key_field(
                    ui,
                    pal,
                    if is_start { "rec_start" } else { "rec_stop" },
                    &vk_name(vk),
                    "",
                    listening,
                    vec2(168.0, CTRL_HEIGHT),
                )
                .clicked()
                {
                    st.capturing_start = is_start && !capturing;
                    st.capturing_stop = !is_start && !capturing;
                }
            });
        }
    });
}

/// 动作延时与重映射行为。
pub fn render_delays_and_remapping_section(
    ui: &mut Ui,
    st: &mut OptionsDialogState,
    pal: &Palette,
    zh: bool,
) {
    let o = &mut st.opts;
    group(ui, pal, tr(zh, "动作延时", "Action delays"), |ui| {
        delay_row(
            ui,
            pal,
            tr(zh, "按键序列每步间隔", "Key sequence step"),
            None,
            &mut o.key_sequence_delay_ms,
            3000,
        );
        divider(ui, pal);
        delay_row(
            ui,
            pal,
            tr(zh, "模拟输入每字间隔", "Typed character"),
            None,
            &mut o.type_text_delay_ms,
            3000,
        );
        divider(ui, pal);
        delay_row(
            ui,
            pal,
            tr(zh, "粘贴与获取文本", "Paste and read text"),
            Some(tr(
                zh,
                "粘贴出旧内容时，调到 100 至 1000 ms",
                "Raise to 100–1000 ms if old contents get pasted",
            )),
            &mut o.paste_delay_ms,
            10000,
        );
    });
    group(ui, pal, tr(zh, "重映射", "Remapping"), |ui| {
        switch_row(
            ui,
            pal,
            tr(
                zh,
                "执行后恢复修饰键状态",
                "Restore modifiers after an action",
            ),
            Some("Alt / Ctrl / Shift / Win"),
            &mut o.restore_modifiers,
        );
        divider(ui, pal);
        switch_row(
            ui,
            pal,
            tr(
                zh,
                "处理其他程序模拟的键盘按键",
                "Remap keys sent by other programs",
            ),
            None,
            &mut o.remap_programmatic_keys,
        );
        divider(ui, pal);
        switch_row(
            ui,
            pal,
            tr(
                zh,
                "处理其他程序模拟的鼠标按键",
                "Remap mouse buttons sent by other programs",
            ),
            Some(tr(
                zh,
                "可能与部分自动文本替换工具互相触发",
                "May loop with some text-expansion tools",
            )),
            &mut o.remap_programmatic_mouse,
        );
        divider(ui, pal);
        switch_row(
            ui,
            pal,
            tr(
                zh,
                "粘贴后恢复原剪贴板",
                "Restore the clipboard after pasting",
            ),
            Some(tr(
                zh,
                "个别特殊格式可能无法完整恢复",
                "Some custom formats may not be fully restored",
            )),
            &mut o.restore_clipboard,
        );
    });
}

fn delay_row(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    desc: Option<&str>,
    value: &mut u32,
    max: u32,
) {
    setting_row(ui, pal, title, desc, 296.0, |ui| {
        number_input(ui, pal, value, 0..=max, " ms");
        ui.add_space(4.0);
        slider_u32(ui, pal, value, 0..=max, 160.0);
    });
    *value = (*value).min(max);
}

/// 尝试保存选项：先写自启动注册表，失败如实报错并返回 false（不关闭对话框）。
pub fn try_apply_options(st: &mut OptionsDialogState, zh: bool) -> bool {
    match apply_startup_registry(st.opts.launch_on_startup) {
        Ok(()) => {
            st.status_msg = None;
            true
        }
        Err(e) => {
            st.status_msg = Some(if zh {
                format!("自启动设置失败，选项未保存：{e}")
            } else {
                format!("Failed to update startup entry; options not saved: {e}")
            });
            false
        }
    }
}

/// 选项模态。返回 Some(Some(opts))=确定 Some(None)=取消。
/// 外观偏好即时生效；AppOptions 保存时落盘，自启动写入失败则报错且不关闭。
pub fn show_options_dialog(
    ctx: &egui::Context,
    st: &mut OptionsDialogState,
    prefs: &mut UiPrefs,
    pal: &Palette,
    zh: bool,
) -> Option<Option<AppOptions>> {
    if esc_pressed(ctx) && !st.capturing_start && !st.capturing_stop {
        return Some(None);
    }
    let pal = &pal.on_elevated();
    let (result, backdrop) = modal(ctx, pal, "options_dialog", 720.0, |ui| {
        let close = modal_header(
            ui,
            pal,
            tr(zh, "选项", "Options"),
            None,
            tr(zh, "关闭", "Close"),
        );
        if let Some(msg) = st.status_msg.clone() {
            error_banner(ui, pal, &msg);
        }
        modal_scroll(ui, "options_dialog_scroll", |ui| {
            render_appearance_section(ui, prefs, pal, zh, None);
            render_general_and_recording_section(ui, st, prefs, pal, zh);
            render_delays_and_remapping_section(ui, st, pal, zh);
        });
        let footer = modal_footer(ui, pal, zh, tr(zh, "保存", "Save"), false);
        if close {
            return Some(None);
        }
        match footer {
            Some(true) => try_apply_options(st, zh).then(|| Some(st.opts.clone())),
            Some(false) => Some(None),
            None => None,
        }
    });
    if backdrop {
        Some(None)
    } else {
        result
    }
}

// ================================================================ 配置文件

#[derive(Debug, Clone)]
pub struct ProfileDialogState {
    pub is_rename: bool,
    pub name: String,
    pub copy_current: bool,
    pub status_msg: Option<String>,
}

pub fn show_profile_dialog(
    ctx: &egui::Context,
    st: &mut ProfileDialogState,
    existing_names: &[String],
    pal: &Palette,
    zh: bool,
) -> Option<Option<(String, bool)>> {
    if esc_pressed(ctx) {
        return Some(None);
    }
    let (title, ok) = if st.is_rename {
        (
            tr(zh, "重命名配置", "Rename profile"),
            tr(zh, "重命名", "Rename"),
        )
    } else {
        (
            tr(zh, "新建配置", "New profile"),
            tr(zh, "创建配置", "Create profile"),
        )
    };
    let (result, backdrop) = modal(ctx, pal, "profile_dialog", 416.0, |ui| {
        let close = modal_header(ui, pal, title, None, tr(zh, "关闭", "Close"));
        field_label(ui, pal, tr(zh, "名称", "Name"));
        let width = ui.available_width();
        let resp = text_input(
            ui,
            pal,
            &mut st.name,
            tr(zh, "例如：办公、游戏", "e.g. Work, Gaming"),
            width,
        );
        // 打开时直接可输入
        let opened = egui::Id::new("profile_dialog_focus");
        let pass = ui.ctx().cumulative_pass_nr();
        let last = ui.ctx().data(|d| d.get_temp::<u64>(opened));
        if last.map_or(true, |p| pass.saturating_sub(p) > 1) {
            resp.request_focus();
        }
        ui.ctx().data_mut(|d| d.insert_temp(opened, pass));
        if resp.changed() {
            st.status_msg = None;
        }
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if let Some(msg) = st.status_msg.clone() {
            label(ui, &msg, 12.0, pal.danger);
        }
        if !st.is_rename {
            checkbox(
                ui,
                pal,
                &mut st.copy_current,
                tr(zh, "复制当前配置的动作", "Copy actions from this profile"),
            );
        }
        let footer = modal_footer(ui, pal, zh, ok, false);
        if close {
            return Some(None);
        }
        match footer.or(enter.then_some(true)) {
            Some(true) => {
                let name = st.name.trim().to_string();
                if name.is_empty() {
                    st.status_msg = Some(tr(zh, "请输入名称", "Enter a name").into());
                    resp.request_focus();
                    None
                } else if existing_names
                    .iter()
                    .any(|n| n.trim().eq_ignore_ascii_case(&name))
                {
                    // 重命名时允许与自身同名（existing_names 由调用方剔除当前名）
                    st.status_msg = Some(if zh {
                        format!("已有名为“{name}”的配置，请换一个名称")
                    } else {
                        format!("A profile named \"{name}\" already exists")
                    });
                    None
                } else {
                    Some(Some((name, st.copy_current)))
                }
            }
            Some(false) => Some(None),
            None => None,
        }
    });
    if backdrop {
        Some(None)
    } else {
        result
    }
}

// ================================================================ 导入 / 导出

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    AppBackup,
    LegacyMigration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Success,
    Warning,
    Info,
    Error,
}

pub struct ImportOutcome {
    pub config: AppConfig,
    pub status_kind: StatusKind,
    pub toast_summary: String,
}

struct IoDone {
    result: Result<String, String>,
    status_kind: StatusKind,
    toast_summary: Option<String>,
    imported_cfg: Option<AppConfig>,
}

pub struct ImportExportDialogState {
    pub is_export: bool,
    pub mode: ImportMode,
    pub folder_path: String,
    pub include_settings: bool,
    pub include_clipboard: bool,
    pub status: Option<(StatusKind, String)>,
    rx: Option<Receiver<IoDone>>,
}

impl ImportExportDialogState {
    pub fn new(is_export: bool, include_clipboard_default: bool) -> Self {
        Self {
            is_export,
            mode: ImportMode::AppBackup,
            folder_path: String::new(),
            include_settings: true,
            include_clipboard: include_clipboard_default,
            status: None,
            rx: None,
        }
    }
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }
}

/// 导入导出模态：后台线程执行，UI 不冻结；忙碌指示为真实状态（无伪造进度）。
/// 返回 (close, Option<ImportOutcome>)；非空时调用方替换配置并落盘。
pub fn show_import_export_dialog(
    ctx: &egui::Context,
    st: &mut ImportExportDialogState,
    cfg: &AppConfig,
    pal: &Palette,
    zh: bool,
) -> (bool, Option<ImportOutcome>) {
    // 收取后台结果
    let mut imported = None;
    if let Some(rx) = &st.rx {
        match rx.try_recv() {
            Ok(done) => {
                st.rx = None;
                match done.result {
                    Ok(msg) => {
                        let kind = done.status_kind;
                        let summary = done.toast_summary.unwrap_or_else(|| msg.clone());
                        st.status = Some((kind, msg));
                        if let Some(cfg_out) = done.imported_cfg {
                            imported = Some(ImportOutcome {
                                config: cfg_out,
                                status_kind: kind,
                                toast_summary: summary,
                            });
                        }
                    }
                    Err(e) => {
                        st.status = Some((
                            StatusKind::Error,
                            if zh {
                                format!("失败：{e}")
                            } else {
                                format!("Failed: {e}")
                            },
                        ));
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                st.rx = None;
                st.status = Some((
                    StatusKind::Error,
                    if zh {
                        "后台任务异常结束，未完成。".into()
                    } else {
                        "Background task ended unexpectedly.".into()
                    },
                ));
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    if esc_pressed(ctx) && !st.busy() {
        return (true, imported);
    }
    let title = if st.is_export {
        tr(zh, "导出配置", "Export configuration")
    } else {
        tr(zh, "导入配置", "Import configuration")
    };
    let busy = st.busy();
    let max_report_h = (ctx.screen_rect().height() - 440.0).clamp(96.0, 240.0);
    let (close, backdrop) = modal(ctx, pal, "import_export_dialog", 560.0, |ui| {
        let mut close = modal_header(ui, pal, title, None, tr(zh, "关闭", "Close"));

        if !st.is_export {
            let mut mode = st.mode;
            segmented(
                ui,
                pal,
                &mut mode,
                &[
                    (
                        ImportMode::AppBackup,
                        tr(zh, "Dction 备份", "Dction backup"),
                    ),
                    (
                        ImportMode::LegacyMigration,
                        tr(zh, "从 Key Manager 迁移", "Migrate from Key Manager"),
                    ),
                ],
            );
            if mode != st.mode && !busy {
                st.mode = mode;
                st.status = None;
            }
            ui.add_space(8.0);
        }

        let is_legacy = !st.is_export && st.mode == ImportMode::LegacyMigration;
        field_label(
            ui,
            pal,
            if st.is_export {
                tr(zh, "保存到文件夹", "Save to folder")
            } else if is_legacy {
                tr(
                    zh,
                    "profiles.kps、settings.dat 或它们所在的文件夹",
                    "profiles.kps, settings.dat, or their folder",
                )
            } else {
                tr(zh, "备份所在文件夹", "Backup folder")
            },
        );
        ui.horizontal(|ui| {
            let browse =
                Btn::new(tr(zh, "选择文件夹", "Choose folder"), BtnKind::Secondary).enabled(!busy);
            let file =
                Btn::new(tr(zh, "选择文件", "Choose file"), BtnKind::Secondary).enabled(!busy);
            let mut side = browse.measure(ui) + 8.0;
            if is_legacy {
                side += file.measure(ui) + 8.0;
            }
            let input_w = (ui.available_width() - side).max(160.0);
            text_input_enabled(
                ui,
                pal,
                &mut st.folder_path,
                tr(zh, "输入路径或点击选择", "Type a path or choose one"),
                input_w,
                !busy,
            );
            if is_legacy && file.show(ui, pal).clicked() {
                if let Some(file) = rfd::FileDialog::new()
                    .add_filter("ATNSOFT Key Manager", &["kps", "dat"])
                    .pick_file()
                {
                    st.folder_path = file.display().to_string();
                    start_io(ctx, st, cfg);
                }
            }
            if browse.show(ui, pal).clicked() {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    st.folder_path = dir.display().to_string();
                }
            }
        });

        if st.is_export {
            checkbox(
                ui,
                pal,
                &mut st.include_settings,
                tr(zh, "包含全局选项", "Include options"),
            );
            checkbox(
                ui,
                pal,
                &mut st.include_clipboard,
                tr(
                    zh,
                    "包含扩展剪贴板内容",
                    "Include extended clipboard contents",
                ),
            );
            if st.include_clipboard {
                banner(
                    ui,
                    pal,
                    BannerKind::Warn,
                    tr(
                        zh,
                        "剪贴板内容会以明文写入备份文件，其中可能有密码等敏感信息。",
                        "Clipboard contents are saved as plain text and may include passwords.",
                    ),
                );
            }
        } else if is_legacy {
            hint(
                ui,
                pal,
                tr(
                    zh,
                    "profiles.kps 会追加为新的配置，不覆盖现有内容；settings.dat 只更新全局选项、暂停状态和录制热键。完成后显示迁移报告。",
                    "profiles.kps is added as new profiles without overwriting yours; settings.dat only updates options, pause state and recording hotkeys. A report follows.",
                ),
            );
        } else {
            checkbox(
                ui,
                pal,
                &mut st.include_settings,
                tr(zh, "包含全局选项", "Include options"),
            );
            banner(
                ui,
                pal,
                BannerKind::Warn,
                tr(
                    zh,
                    "导入会替换现有的全部配置；备份含扩展剪贴板时，剪贴板也会被替换。可用 Ctrl+Z 撤销。",
                    "Importing replaces all current profiles, and the extended clipboard if the backup has one. Ctrl+Z undoes it.",
                ),
            );
        }

        if let Some((kind, msg)) = &st.status {
            let kind = match kind {
                StatusKind::Success => BannerKind::Success,
                StatusKind::Warning => BannerKind::Warn,
                StatusKind::Info => BannerKind::Info,
                StatusKind::Error => BannerKind::Error,
            };
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("import_export_report")
                .max_height(max_report_h)
                .auto_shrink([false, true])
                .show(ui, |ui| banner(ui, pal, kind, msg));
        }

        ui.add_space(16.0);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), CTRL_HEIGHT),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let label_ok = if st.is_export {
                    tr(zh, "导出", "Export")
                } else {
                    tr(zh, "导入", "Import")
                };
                if button_enabled(ui, pal, label_ok, BtnKind::Primary, !busy).clicked() {
                    if st.folder_path.trim().is_empty() {
                        st.status = Some((
                            StatusKind::Error,
                            tr(zh, "请先选择文件夹", "Choose a folder first").into(),
                        ));
                    } else {
                        start_io(ctx, st, cfg);
                    }
                }
                if button_enabled(ui, pal, tr(zh, "关闭", "Close"), BtnKind::Secondary, !busy)
                    .clicked()
                {
                    close = true;
                }
                if busy {
                    ui.add_space(8.0);
                    label(ui, tr(zh, "处理中…", "Working…"), 14.0, pal.text_muted);
                    ui.add(egui::Spinner::new().size(16.0).color(pal.accent));
                }
            },
        );
        close && !busy
    });
    (close || (backdrop && !busy), imported)
}

fn legacy_severity_to_status(sev: crate::legacy_import::LegacyImportSeverity) -> StatusKind {
    match sev {
        crate::legacy_import::LegacyImportSeverity::Success => StatusKind::Success,
        crate::legacy_import::LegacyImportSeverity::Partial => StatusKind::Warning,
        crate::legacy_import::LegacyImportSeverity::NoChange => StatusKind::Info,
    }
}

fn start_io(ctx: &egui::Context, st: &mut ImportExportDialogState, cfg: &AppConfig) {
    let path = PathBuf::from(st.folder_path.trim());
    let include_settings = st.include_settings;
    let include_clipboard = st.include_clipboard;
    let is_export = st.is_export;
    let mode = st.mode;
    let mut work_cfg = cfg.clone();
    let (tx, rx): (Sender<IoDone>, Receiver<IoDone>) = std::sync::mpsc::channel();
    st.rx = Some(rx);
    st.status = None;
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let done = if is_export {
            match storage::export_to_folder(&work_cfg, &path, include_settings, include_clipboard) {
                Ok(msg) => IoDone {
                    toast_summary: Some(msg.clone()),
                    result: Ok(msg),
                    status_kind: StatusKind::Success,
                    imported_cfg: None,
                },
                Err(e) => IoDone {
                    result: Err(e),
                    status_kind: StatusKind::Error,
                    toast_summary: None,
                    imported_cfg: None,
                },
            }
        } else if path.is_file() {
            match crate::legacy_import::import_legacy_file(&mut work_cfg, &path) {
                Ok(outcome) => IoDone {
                    status_kind: legacy_severity_to_status(outcome.severity),
                    toast_summary: Some(outcome.summary),
                    result: Ok(outcome.report),
                    imported_cfg: Some(work_cfg),
                },
                Err(e) => IoDone {
                    result: Err(e),
                    status_kind: StatusKind::Error,
                    toast_summary: None,
                    imported_cfg: None,
                },
            }
        } else {
            let has_backup = path.join("profiles_backup.json").exists();
            let has_legacy = crate::legacy_import::find_legacy_file_in_dir(&path, "profiles.kps")
                .is_some()
                || crate::legacy_import::find_legacy_file_in_dir(&path, "settings.dat").is_some();
            if mode == ImportMode::LegacyMigration || (!has_backup && has_legacy) {
                match crate::legacy_import::import_legacy_folder(&mut work_cfg, &path) {
                    Ok(outcome) => IoDone {
                        status_kind: legacy_severity_to_status(outcome.severity),
                        toast_summary: Some(outcome.summary),
                        result: Ok(outcome.report),
                        imported_cfg: Some(work_cfg),
                    },
                    Err(e) => IoDone {
                        result: Err(e),
                        status_kind: StatusKind::Error,
                        toast_summary: None,
                        imported_cfg: None,
                    },
                }
            } else {
                match storage::import_from_folder(&mut work_cfg, &path, include_settings) {
                    Ok(msg) => IoDone {
                        status_kind: StatusKind::Success,
                        toast_summary: Some(msg.clone()),
                        result: Ok(msg),
                        imported_cfg: Some(work_cfg),
                    },
                    Err(e) => IoDone {
                        result: Err(e),
                        status_kind: StatusKind::Error,
                        toast_summary: None,
                        imported_cfg: None,
                    },
                }
            }
        };
        let _ = tx.send(done);
        ctx.request_repaint();
    });
}

// ================================================================ 弹出菜单

/// 弹出菜单状态：独立 viewport 显示在真实屏幕坐标，支持嵌套子菜单展开、
/// 禁用项灰显、键盘导航（↑↓←→/Enter/Esc/助记键）、点击外部（失焦）关闭。
pub struct PopupMenuState {
    pub menu: PendingPopupMenu,
    expanded: HashSet<u64>,
    selected: Option<u64>,
    frames: u32,
    gained_focus: bool,
    last_height: f32,
    finished: Option<Option<ActionNode>>,
    /// 菜单窗口自己的 DKMaterial 会话，关闭时随状态一起释放。
    material: MaterialSession,
    glass: bool,
    hwnd: usize,
}

impl PopupMenuState {
    pub fn new(menu: PendingPopupMenu) -> Self {
        let selected = if menu.focus_menu {
            first_enabled(&menu.items)
        } else {
            None
        };
        Self {
            menu,
            expanded: HashSet::new(),
            selected,
            frames: 0,
            gained_focus: false,
            last_height: 0.0,
            finished: None,
            material: MaterialSession::with_role(SurfaceRole::Menu),
            glass: false,
            hwnd: 0,
        }
    }
}

fn first_enabled(items: &[ActionNode]) -> Option<u64> {
    items
        .iter()
        .find(|n| n.enabled && !n.kind.is_separator())
        .map(|n| n.id)
}

/// 展平可见菜单行（迭代，深度上限防栈溢出）：(节点引用, 深度, 父 id)
fn flatten_menu<'a>(
    items: &'a [ActionNode],
    expanded: &HashSet<u64>,
) -> Vec<(&'a ActionNode, usize, Option<u64>)> {
    const MAX_DEPTH: usize = 24;
    let mut rows = Vec::new();
    let mut stack: Vec<(&ActionNode, usize, Option<u64>)> =
        items.iter().rev().map(|n| (n, 0, None)).collect();
    while let Some((node, depth, parent)) = stack.pop() {
        rows.push((node, depth, parent));
        if node.kind.is_folder() && expanded.contains(&node.id) && depth < MAX_DEPTH {
            for child in node.children.iter().rev() {
                stack.push((child, depth + 1, Some(node.id)));
            }
        }
    }
    rows
}

fn clean_menu_name(name: &str) -> String {
    name.replace("&&", "\u{1}")
        .replace('&', "")
        .replace('\u{1}', "&")
}

fn extract_mnemonic(name: &str) -> Option<char> {
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                continue;
            }
            if let Some(next) = chars.next() {
                return Some(next.to_ascii_lowercase());
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 弹出菜单多 DPI 定位：按目标点所在显示器的缩放换算，并钳制在该显示器工作区
// ---------------------------------------------------------------------------

/// 物理像素 → egui 逻辑点（ppp = 目标显示器缩放）。
fn physical_to_logical(pos: (i32, i32), ppp: f32) -> (f32, f32) {
    let ppp = ppp.max(0.5);
    (pos.0 as f32 / ppp, pos.1 as f32 / ppp)
}

/// egui 逻辑点 → 物理像素（与 [`physical_to_logical`] 互逆，测试用）。
#[cfg(test)]
fn logical_to_physical(pos: (f32, f32), ppp: f32) -> (f32, f32) {
    let ppp = ppp.max(0.5);
    (pos.0 * ppp, pos.1 * ppp)
}

/// 把菜单左上角（逻辑点）钳制进工作区（逻辑点 (left, top, right, bottom)），
/// 四边留 margin；菜单比工作区还大时贴齐工作区左/上边。
fn clamp_menu_pos(
    pos: (f32, f32),
    size: (f32, f32),
    work: (f32, f32, f32, f32),
    margin: f32,
) -> (f32, f32) {
    let max_x = (work.2 - size.0 - margin).max(work.0 + margin);
    let max_y = (work.3 - size.1 - margin).max(work.1 + margin);
    (
        pos.0.clamp(work.0 + margin, max_x),
        pos.1.clamp(work.1 + margin, max_y),
    )
}

/// 目标点所在显示器的 (缩放 ppp, 工作区物理像素 (l, t, r, b))。
/// Windows: MonitorFromPoint + GetDpiForMonitor + GetMonitorInfoW；
/// 非 Windows 或任一步失败返回 None，调用方回退主窗口缩放逻辑。
pub(super) fn target_monitor(screen_pos: (i32, i32)) -> Option<(f32, (i32, i32, i32, i32))> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;

        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Point {
            x: i32,
            y: i32,
        }
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Rect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        #[repr(C)]
        struct MonitorInfo {
            cb_size: u32,
            rc_monitor: Rect,
            rc_work: Rect,
            dw_flags: u32,
        }

        extern "system" {
            fn MonitorFromPoint(pt: Point, dw_flags: u32) -> *mut c_void;
            fn GetMonitorInfoW(h_monitor: *mut c_void, lpmi: *mut MonitorInfo) -> i32;
        }
        #[link(name = "shcore")]
        extern "system" {
            fn GetDpiForMonitor(
                h_monitor: *mut c_void,
                dpi_type: u32,
                dpi_x: *mut u32,
                dpi_y: *mut u32,
            ) -> i32;
        }

        const MONITOR_DEFAULTTONEAREST: u32 = 2;
        const MDT_EFFECTIVE_DPI: u32 = 0;
        unsafe {
            let hmon = MonitorFromPoint(
                Point {
                    x: screen_pos.0,
                    y: screen_pos.1,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            if hmon.is_null() {
                return None;
            }
            let mut info = MonitorInfo {
                cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                rc_monitor: Rect::default(),
                rc_work: Rect::default(),
                dw_flags: 0,
            };
            if GetMonitorInfoW(hmon, &mut info) == 0 {
                return None;
            }
            let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
            // GetDpiForMonitor 失败（如旧系统）时退回 96 DPI；
            // 工作区钳制仍按目标显示器生效。
            let ppp = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0
                && dpi_x > 0
            {
                dpi_x as f32 / 96.0
            } else {
                1.0
            };
            let w = info.rc_work;
            Some((ppp.max(0.5), (w.left, w.top, w.right, w.bottom)))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = screen_pos;
        None
    }
}

const MENU_WINDOW_TITLE: &str = "Dction Menu";
const MENU_WIDTH: f32 = 304.0;
const MENU_ROW: f32 = 32.0;
const MENU_SEPARATOR: f32 = 9.0;

/// 在独立 viewport 中渲染弹出菜单。返回 Some(Some(node))=选中执行，
/// Some(None)=关闭，None=继续显示。`material` 为主窗口的材质偏好。
pub fn show_popup_menu(
    ctx: &egui::Context,
    st: &mut PopupMenuState,
    pal: &Palette,
    material: &MaterialPrefs,
    zh: bool,
) -> Option<Option<ActionNode>> {
    if let Some(done) = st.finished.take() {
        return Some(done);
    }
    // 渲染闭包要改 st 的其余字段，这里借用一份独立快照
    let (items, expanded) = (st.menu.items.clone(), st.expanded.clone());
    let rows = flatten_menu(&items, &expanded);
    let header_h = if st.menu.title.trim().is_empty() {
        0.0
    } else {
        32.0
    };
    let body_h: f32 = rows
        .iter()
        .map(|(n, _, _)| {
            if n.kind.is_separator() {
                MENU_SEPARATOR
            } else {
                MENU_ROW
            }
        })
        .sum::<f32>()
        .max(MENU_ROW);
    let height = (header_h + body_h + 12.0).min(560.0);
    let width = MENU_WIDTH;

    // screen_pos 为真实屏幕物理像素；egui viewport 位置为逻辑点。
    // 按目标点所在显示器的 DPI 换算并钳制进该显示器工作区，
    // 多显示器不同缩放时不再偏移/越界；取不到时回退主窗口缩放。
    let pos = match target_monitor(st.menu.screen_pos) {
        Some((ppp, work_px)) => {
            // 显示器 DPI 之外还要计入界面整体缩放，否则菜单会偏离光标
            let ppp = ppp * ctx.zoom_factor();
            let logical = physical_to_logical(st.menu.screen_pos, ppp);
            let work = (
                work_px.0 as f32 / ppp,
                work_px.1 as f32 / ppp,
                work_px.2 as f32 / ppp,
                work_px.3 as f32 / ppp,
            );
            let clamped = clamp_menu_pos(logical, (width, height), work, 8.0);
            Pos2::new(clamped.0, clamped.1)
        }
        None => {
            let ppp = ctx.pixels_per_point().max(0.5);
            let logical = physical_to_logical(st.menu.screen_pos, ppp);
            let clamped = match ctx.input(|i| i.viewport().monitor_size) {
                Some(monitor) => clamp_menu_pos(
                    logical,
                    (width, height),
                    (0.0, 0.0, monitor.x, monitor.y),
                    8.0,
                ),
                None => logical,
            };
            Pos2::new(clamped.0, clamped.1)
        }
    };

    let builder = egui::ViewportBuilder::default()
        .with_title(MENU_WINDOW_TITLE)
        .with_inner_size([width, height])
        .with_position(pos)
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(true)
        .with_transparent(cfg!(windows));
    let pal = *pal;
    let prefs = *material;
    let viewport_id = egui::ViewportId::from_hash_of("km_popup_menu");
    ctx.show_viewport_immediate(viewport_id, builder, |vctx, _class| {
        st.frames += 1;
        if st.frames == 1 {
            // focus_menu：请求键盘焦点；非 focus 模式窗口仍激活以便失焦关闭，
            // 但不预选菜单项（见报告说明）。
            vctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if (height - st.last_height).abs() > 1.0 {
            st.last_height = height;
            vctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(width, height)));
            st.material.sync();
        }
        if st.hwnd == 0 && st.frames <= 3 {
            st.hwnd = super::platform::find_own_window(MENU_WINDOW_TITLE);
            if st.hwnd != 0 {
                super::platform::round_window_corners(st.hwnd, true);
                if prefs.kind.is_translucent() {
                    // 菜单和材质一起出现
                    first_frame::watch(st.hwnd, true);
                    first_frame::hide_until_ready(st.hwnd);
                }
            }
        }
        if st.hwnd != 0 && !st.glass {
            st.glass = st.material.apply(st.hwnd, &prefs, pal.dark, false);
            if st.glass {
                first_frame::attached(st.hwnd);
            } else if !st.material.wants_retry() {
                first_frame::detached(st.hwnd);
            }
        }
        first_frame::frame(st.hwnd);
        let waiting = first_frame::is_waiting(st.hwnd);
        if st.frames <= 3 || waiting || (st.glass && !st.material.is_ready()) {
            vctx.request_repaint();
        }
        let focused = vctx.input(|i| i.viewport().focused);
        if focused == Some(true) {
            st.gained_focus = true;
        } else if focused == Some(false) && st.gained_focus && st.frames > 3 {
            // 点击外部导致失焦 → 关闭
            st.finished = Some(None);
            return;
        }
        if vctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            st.finished = Some(None);
            return;
        }

        // 键盘导航
        let (up, down, left, right, enter) = vctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::Enter),
            )
        });
        let selectable: Vec<u64> = rows
            .iter()
            .filter(|(n, _, _)| n.enabled && !n.kind.is_separator())
            .map(|(n, _, _)| n.id)
            .collect();
        if (up || down) && !selectable.is_empty() {
            let cur = st
                .selected
                .and_then(|id| selectable.iter().position(|&x| x == id));
            let next = match (cur, down) {
                (None, true) => 0,
                (None, false) => selectable.len() - 1,
                (Some(i), true) => (i + 1) % selectable.len(),
                (Some(i), false) => (i + selectable.len() - 1) % selectable.len(),
            };
            st.selected = Some(selectable[next]);
        }
        if let Some(sel_id) = st.selected {
            if let Some((node, _, parent)) = rows.iter().find(|(n, _, _)| n.id == sel_id) {
                if right && node.kind.is_folder() {
                    st.expanded.insert(sel_id);
                } else if left {
                    if node.kind.is_folder() && st.expanded.contains(&sel_id) {
                        st.expanded.remove(&sel_id);
                    } else if let Some(pid) = parent {
                        st.expanded.remove(pid);
                        st.selected = Some(*pid);
                    }
                } else if enter {
                    if node.kind.is_folder() {
                        if st.expanded.contains(&sel_id) {
                            st.expanded.remove(&sel_id);
                        } else {
                            st.expanded.insert(sel_id);
                        }
                    } else if node.enabled {
                        st.finished = Some(Some((*node).clone()));
                        return;
                    }
                }
            }
        }
        // 助记键（&X）
        let pressed_char: Option<char> = vctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Text(t) = ev {
                    if let Some(ch) = t.chars().next() {
                        return Some(ch.to_ascii_lowercase());
                    }
                }
            }
            None
        });
        if let Some(ch) = pressed_char {
            for (node, _, _) in &rows {
                if node.enabled
                    && !node.kind.is_separator()
                    && extract_mnemonic(&node.name) == Some(ch)
                {
                    if node.kind.is_folder() {
                        st.expanded.insert(node.id);
                        st.selected = Some(node.id);
                    } else {
                        st.finished = Some(Some((*node).clone()));
                        return;
                    }
                    break;
                }
            }
        }

        let glass = st.glass && (waiting || st.material.is_ready());
        let fill = if glass {
            pal.elevated.gamma_multiply(0.72)
        } else {
            pal.elevated
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(fill)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .rounding(8.0)
                    .inner_margin(egui::Margin::same(5.0)),
            )
            .show(vctx, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if header_h > 0.0 {
                    let (r, _) = ui
                        .allocate_exact_size(vec2(ui.available_width(), header_h), Sense::hover());
                    let g = fit_text(
                        ui.painter(),
                        &clean_menu_name(&st.menu.title),
                        font_semibold(12.0),
                        pal.text_muted,
                        r.width() - 24.0,
                    );
                    let y = r.center().y - g.size().y / 2.0;
                    ui.painter()
                        .galley(pos2(r.left() + 12.0, y), g, pal.text_muted);
                }
                egui::ScrollArea::vertical()
                    .id_salt("popup_menu_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (node, depth, _) in &rows {
                            menu_row(ui, &pal, st, node, *depth);
                        }
                        if rows.is_empty() {
                            let (r, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), MENU_ROW),
                                Sense::hover(),
                            );
                            ui.painter().text(
                                pos2(r.left() + 12.0, r.center().y),
                                Align2::LEFT_CENTER,
                                tr(zh, "这个菜单还没有动作", "This menu has no actions yet"),
                                font(14.0),
                                pal.text_hint,
                            );
                        }
                    });
            });
    });
    st.finished.take()
}

fn menu_row(ui: &mut Ui, pal: &Palette, st: &mut PopupMenuState, node: &ActionNode, depth: usize) {
    let indent = depth as f32 * 16.0;
    if node.kind.is_separator() {
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), MENU_SEPARATOR), Sense::hover());
        ui.painter().hline(
            rect.left() + 12.0 + indent..=rect.right() - 12.0,
            rect.center().y,
            Stroke::new(1.0_f32, pal.border),
        );
        return;
    }
    let is_folder = node.kind.is_folder();
    let is_expanded = st.expanded.contains(&node.id);
    let sense = if node.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), MENU_ROW), sense);
    let selected = node.enabled && st.selected == Some(node.id);
    if selected {
        resp.scroll_to_me(None);
    }
    if ui.is_rect_visible(rect) {
        if selected {
            ui.painter()
                .rect_filled(rect, SMALL_RADIUS, pal.accent_fill);
        }
        let (fg, icon_fg, hint_fg) = if selected {
            (Color32::WHITE, Color32::WHITE, Color32::WHITE)
        } else if node.enabled {
            (pal.text, pal.text_muted, pal.text_hint)
        } else {
            (pal.disabled, pal.disabled, pal.disabled)
        };
        let x = rect.left() + 10.0 + indent;
        paint_icon(
            ui.painter(),
            Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(16.0)),
            Icon::for_action(&node.kind),
            icon_fg,
        );
        let g = fit_text(
            ui.painter(),
            &clean_menu_name(&node.name),
            font(14.0),
            fg,
            rect.right() - 36.0 - (x + 28.0),
        );
        let y = rect.center().y - g.size().y / 2.0;
        ui.painter().galley(pos2(x + 28.0, y), g, fg);
        if is_folder {
            paint_icon(
                ui.painter(),
                Rect::from_center_size(
                    pos2(rect.right() - 18.0, rect.center().y),
                    Vec2::splat(14.0),
                ),
                if is_expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                hint_fg,
            );
        } else if let Some(m) = extract_mnemonic(&node.name) {
            ui.painter().text(
                pos2(rect.right() - 12.0, rect.center().y),
                Align2::RIGHT_CENTER,
                m.to_uppercase().to_string(),
                font(12.0),
                hint_fg,
            );
        }
    }
    if !node.enabled {
        return;
    }
    // 只有指针真的移动时才改选中项，避免与键盘导航互相抢夺
    if resp.hovered() && ui.input(|i| i.pointer.delta() != Vec2::ZERO) {
        st.selected = Some(node.id);
        if is_folder {
            st.expanded.insert(node.id);
        }
    }
    if resp.clicked() {
        if !is_folder {
            st.finished = Some(Some(node.clone()));
        } else if is_expanded {
            st.expanded.remove(&node.id);
        } else {
            st.expanded.insert(node.id);
        }
    }
}

// ================================================================ 关于

#[derive(Debug, Clone, Copy, Default)]
pub struct AboutOutcome {
    pub close: bool,
    pub check_updates: bool,
    pub install_update: bool,
    pub open_release: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct AboutUpdateView<'a> {
    pub status: &'a str,
    pub checking: bool,
    pub downloading: bool,
    pub has_update: bool,
    pub has_release_url: bool,
    pub progress: Option<f32>,
}

/// 应用标识：一枚强调色键帽。
pub fn paint_app_mark(painter: &egui::Painter, pal: &Palette, rect: Rect) {
    let r = rect.width() * 0.24;
    let depth = (rect.height() * 0.09).max(1.5);
    painter.rect_filled(
        rect,
        r,
        super::theme::mix(pal.accent_fill, Color32::BLACK, 0.38),
    );
    let face = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - depth));
    painter.rect_filled(face, r, pal.accent_fill);
    paint_icon(
        painter,
        Rect::from_center_size(face.center(), Vec2::splat(rect.width() * 0.62)),
        Icon::Keyboard,
        Color32::WHITE,
    );
}

pub fn show_about_dialog(
    ctx: &egui::Context,
    pal: &Palette,
    zh: bool,
    update: AboutUpdateView<'_>,
) -> AboutOutcome {
    let mut out = AboutOutcome::default();
    if esc_pressed(ctx) {
        out.close = true;
        return out;
    }
    let (close, backdrop) = modal(ctx, pal, "about_dialog", 416.0, |ui| {
        let close = modal_header(
            ui,
            pal,
            tr(zh, "关于", "About"),
            None,
            tr(zh, "关闭", "Close"),
        );
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
            paint_app_mark(ui.painter(), pal, rect);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                label_strong(ui, "Dction", 16.0, pal.text);
                label(
                    ui,
                    &format!(
                        "{} · DKMaterial {}",
                        env!("CARGO_PKG_VERSION"),
                        super::material::DKMATERIAL_VERSION
                    ),
                    12.0,
                    pal.text_hint,
                );
            });
        });
        ui.add_space(4.0);
        label(
            ui,
            tr(
                zh,
                "键盘和鼠标重映射、按键宏、文本模板、弹出菜单与扩展剪贴板。",
                "Key and mouse remapping, macros, text templates, popup menus and an extended clipboard.",
            ),
            13.0,
            pal.text_muted,
        );
        ui.add_space(4.0);
        label(
            ui,
            update.status,
            12.0,
            if update.has_update {
                pal.accent
            } else {
                pal.text_hint
            },
        );
        if update.downloading {
            progress_bar(ui, pal, update.progress);
        }
        ui.add_space(16.0);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), CTRL_HEIGHT),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                if update.has_update && !update.downloading {
                    let t = tr(zh, "下载并安装", "Download and install");
                    if button(ui, pal, t, BtnKind::Primary).clicked() {
                        out.install_update = true;
                    }
                } else if !update.downloading {
                    let t = if update.checking {
                        tr(zh, "正在检查…", "Checking…")
                    } else {
                        tr(zh, "检查更新", "Check for updates")
                    };
                    if button_enabled(ui, pal, t, BtnKind::Secondary, !update.checking).clicked() {
                        out.check_updates = true;
                    }
                }
                if update.has_release_url {
                    let t = tr(zh, "查看发布说明", "Release notes");
                    if button(ui, pal, t, BtnKind::Ghost).clicked() {
                        out.open_release = true;
                    }
                }
            },
        );
        close
    });
    out.close = close || backdrop;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_logical_roundtrip_across_dpi() {
        // 100% / 125% / 150% / 200% 缩放，含负坐标（副屏在左侧/上方）
        for ppp in [1.0f32, 1.25, 1.5, 2.0] {
            for pos in [
                (0, 0),
                (1920, 1080),
                (-2560, 300),
                (3840, -200),
                (123, 4567),
            ] {
                let logical = physical_to_logical(pos, ppp);
                let back = logical_to_physical(logical, ppp);
                assert!(
                    (back.0 - pos.0 as f32).abs() < 0.01 && (back.1 - pos.1 as f32).abs() < 0.01,
                    "ppp={ppp} pos={pos:?} logical={logical:?} back={back:?}"
                );
            }
        }
        // 同一物理点在不同显示器缩放下逻辑坐标不同（旧逻辑用主窗口 ppp 即错位来源）
        assert_eq!(physical_to_logical((3000, 1500), 1.5), (2000.0, 1000.0));
        assert_eq!(physical_to_logical((3000, 1500), 1.0), (3000.0, 1500.0));
        // ppp 异常值下限保护
        assert_eq!(physical_to_logical((100, 100), 0.0), (200.0, 200.0));
    }

    #[test]
    fn clamp_menu_pos_into_target_work_area() {
        // 副屏工作区（逻辑点，含负坐标）：菜单不越出右/下边
        let work = (-1707.0, 0.0, 0.0, 1067.0);
        let pos = clamp_menu_pos((-100.0, 1000.0), (308.0, 400.0), work, 8.0);
        assert_eq!(pos, (-316.0, 659.0));
        // 左/上越界贴齐工作区内边距
        let pos = clamp_menu_pos((-9999.0, -50.0), (308.0, 400.0), work, 8.0);
        assert_eq!(pos, (-1699.0, 8.0));
        // 区内位置不变
        let pos = clamp_menu_pos((-1000.0, 500.0), (308.0, 400.0), work, 8.0);
        assert_eq!(pos, (-1000.0, 500.0));
        // 菜单比工作区大：贴齐左上
        let pos = clamp_menu_pos(
            (500.0, 500.0),
            (308.0, 400.0),
            (0.0, 0.0, 200.0, 300.0),
            8.0,
        );
        assert_eq!(pos, (8.0, 8.0));
    }
}
