//! Din 风格对话框与页面编辑器：例外规则、自定义修饰键、选项、配置文件、
//! 导入导出（后台线程）、弹出菜单（独立 viewport 真实屏幕位置）、关于与确认框。
//!
//! 例外/修饰键/选项同时提供「页面内容」渲染函数，供主窗口侧边栏页面复用；
//! 从动作编辑器打开时走模态版本。所有关闭路径（确定/取消/X/Esc/点遮罩）
//! 都会清理捕获状态。

use super::controls::*;
use super::icons::{paint_icon, Icon};
use super::theme::{Palette, ThemeMode, DANGER, WARNING};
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
use egui::{FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};

/// UI 偏好（存 ui_state.json，不进 model）：外观、材质、更新与窗口行为。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiPrefs {
    pub theme_mode: ThemeMode,
    /// DKMaterial v1.3.1 材质与参数。
    pub material: crate::ui::material::MaterialPrefs,
    /// 关闭窗口隐藏到托盘（false = 关闭即退出）。
    pub close_to_tray: bool,
    /// 启动时自动检查 GitHub Releases 更新。
    pub auto_check_updates: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            material: crate::ui::material::MaterialPrefs::default(),
            close_to_tray: true,
            auto_check_updates: true,
        }
    }
}

fn esc_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

/// 模态底部按钮行：取消（次）+ 确定（主）。返回 Some(true)=确定 Some(false)=取消。
fn modal_footer(
    ui: &mut Ui,
    pal: &Palette,
    zh: bool,
    ok_label: &str,
    ok_enabled: bool,
    danger: bool,
) -> Option<bool> {
    let mut result = None;
    ui.add_space(14.0);
    divider(ui, pal);
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let kind = if danger {
                BtnKind::Danger
            } else {
                BtnKind::Primary
            };
            if button_enabled(ui, pal, ok_label, kind, ok_enabled).clicked() {
                result = Some(true);
            }
            ui.add_space(8.0);
            if button(
                ui,
                pal,
                if zh { "取消" } else { "Cancel" },
                BtnKind::Secondary,
            )
            .clicked()
            {
                result = Some(false);
            }
        });
    });
    result
}

fn error_banner(ui: &mut Ui, pal: &Palette, msg: &str) {
    banner(ui, pal, BannerKind::Error, msg);
    ui.add_space(8.0);
}

fn warn_banner(ui: &mut Ui, pal: &Palette, msg: &str) {
    banner(ui, pal, BannerKind::Warn, msg);
    ui.add_space(8.0);
}

/// 通用确认框。返回 Some(true)=确认 Some(false)=取消/Esc/遮罩。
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
    let (result, backdrop) = modal(ctx, pal, id, 420.0, |ui| {
        let close = modal_header(ui, pal, title, None);
        ui.label(RichText::new(body).size(13.5).color(pal.text));
        let footer = modal_footer(ui, pal, zh, confirm_label, true, danger);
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
        st.rule.name = st.rule.compute_auto_name();
    }
    if let Some(msg) = st.status_msg.clone() {
        warn_banner(ui, pal, &msg);
    }

    // 堆叠布局：避免窄宽（如例外规则右侧栏）下输入框与标题文字重叠
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh { "规则名称" } else { "Rule name" })
                .size(13.5)
                .color(pal.text),
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(if zh {
                "自动命名会随条目变化更新"
            } else {
                "Auto-name follows the entries"
            })
            .size(12.0)
            .color(pal.text_hint),
        );
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let auto_label = if zh { "自动命名" } else { "Autoname" };
        let input_w = (ui.available_width() - 96.0).max(160.0);
        let mut name = st.rule.name.clone();
        let resp = text_input_enabled(
            ui,
            pal,
            &mut name,
            if zh { "规则名称" } else { "Name" },
            input_w,
            !st.rule.auto_name,
        );
        if resp.changed() {
            st.rule.name = name;
        }
        ui.add_space(8.0);
        let mut auto = st.rule.auto_name;
        if checkbox(ui, pal, &mut auto, auto_label) {
            st.rule.auto_name = auto;
        }
    });
    ui.add_space(10.0);
    divider(ui, pal);
    ui.add_space(8.0);

    let mut mode = st.rule.mode;
    setting_row(
        ui,
        pal,
        if zh { "生效范围" } else { "Applies" },
        None,
        |ui| {
            segmented(
                ui,
                pal,
                &mut mode,
                &[
                    (
                        ExceptionMode::OnlyIn,
                        if zh {
                            "仅在列表中"
                        } else {
                            "Only in list"
                        },
                    ),
                    (
                        ExceptionMode::ExceptIn,
                        if zh { "列表之外" } else { "Except list" },
                    ),
                ],
            );
        },
    );
    st.rule.mode = mode;
    ui.add(
        egui::Label::new(
            RichText::new(match (st.rule.mode, zh) {
                (ExceptionMode::OnlyIn, true) => "动作仅在下方列出的程序、文件夹和/或窗口中生效。",
                (ExceptionMode::ExceptIn, true) => "动作在除下方列表以外的所有位置生效。",
                (ExceptionMode::OnlyIn, false) => {
                    "The action works only in the applications, folders and/or windows below."
                }
                (ExceptionMode::ExceptIn, false) => {
                    "The action works everywhere except the applications, folders and/or windows below."
                }
            })
            .size(12.0)
            .color(pal.text_hint),
        )
        .wrap(),
    );
    ui.add_space(10.0);

    // 条目列表
    let target_w = ui.available_width();
    egui::Frame::none()
        .fill(pal.input)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(10.0)
        .inner_margin(egui::Margin::same(8.0))
        .show(ui, |ui| {
            if target_w.is_finite() {
                ui.set_min_width((target_w - 18.0).max(0.0));
            }
            egui::ScrollArea::vertical()
                .id_salt("exception_entries")
                .max_height(170.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if st.rule.entries.is_empty() {
                        ui.label(
                            RichText::new(if zh {
                                "暂无条目，请使用下方按钮添加应用程序、文件夹或窗口标题。"
                            } else {
                                "No entries yet. Add an application, folder or window title below."
                            })
                            .size(12.5)
                            .color(pal.text_hint),
                        );
                    }
                    let mut delete_idx: Option<usize> = None;
                    for (idx, entry) in st.rule.entries.iter().enumerate() {
                        let (tag, text) = match entry {
                            ExceptionEntry::ExePath(p) => ("EXE", p.clone()),
                            ExceptionEntry::AppFolder(f) => ("DIR", f.clone()),
                            ExceptionEntry::WindowTitle(t) => ("TITLE", t.clone()),
                        };
                        let selected = st.selected_entry_idx == Some(idx);
                        let width = ui.available_width();
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click());
                        if ui.is_rect_visible(rect) {
                            if selected {
                                ui.painter().rect_filled(rect, 7.0, pal.active_bg);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(rect, 7.0, pal.hover);
                            }
                            ui.painter().text(
                                Pos2::new(rect.left() + 10.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                tag,
                                FontId::proportional(10.5),
                                pal.accent,
                            );
                            ui.painter().text(
                                Pos2::new(rect.left() + 52.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                &text,
                                FontId::proportional(12.5),
                                pal.text,
                            );
                        }
                        if resp.clicked() {
                            st.selected_entry_idx = Some(idx);
                        }
                        // 行尾删除按钮
                        let del_rect = Rect::from_center_size(
                            Pos2::new(rect.right() - 16.0, rect.center().y),
                            Vec2::splat(24.0),
                        );
                        let dresp =
                            ui.interact(del_rect, ui.id().with(("exc_del", idx)), Sense::click());
                        if ui.is_rect_visible(del_rect) && (resp.hovered() || selected) {
                            paint_icon(
                                ui.painter(),
                                Rect::from_center_size(del_rect.center(), Vec2::splat(14.0)),
                                Icon::Close,
                                pal.text_hint,
                            );
                        }
                        if dresp.clicked() {
                            delete_idx = Some(idx);
                        }
                    }
                    if let Some(idx) = delete_idx {
                        st.rule.entries.remove(idx);
                        st.selected_entry_idx = None;
                    }
                });
        });
    ui.add_space(10.0);

    ui.horizontal_wrapped(|ui| {
        if button(
            ui,
            pal,
            if zh {
                "添加应用程序…"
            } else {
                "Add application…"
            },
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
        if button(
            ui,
            pal,
            if zh {
                "添加程序文件夹…"
            } else {
                "Add folder…"
            },
            BtnKind::Secondary,
        )
        .clicked()
        {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                add_entry(st, ExceptionEntry::AppFolder(dir.display().to_string()), zh);
            }
        }
        if button(
            ui,
            pal,
            if zh {
                "从运行窗口选择"
            } else {
                "Pick running window"
            },
            BtnKind::Secondary,
        )
        .clicked()
        {
            st.running_windows = enumerate_running_windows();
            st.show_running_picker = !st.show_running_picker;
            if st.running_windows.is_empty() {
                st.status_msg = Some(if zh {
                    "未枚举到可见窗口（非 Windows 平台或无可见窗口）。".into()
                } else {
                    "No visible windows found.".into()
                });
            }
        }
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let btn_label = if zh { "添加标题" } else { "Add title" };
        let btn_w = measure_button_width(ui, btn_label);
        let input_w = (ui.available_width() - btn_w - 8.0).max(160.0);
        let mut title = st.window_title_input.clone();
        let resp = text_input(
            ui,
            pal,
            &mut title,
            if zh {
                "窗口标题（区分大小写）"
            } else {
                "Window title (case-sensitive)"
            },
            input_w,
        );
        if resp.changed() {
            st.window_title_input = title;
        }
        let can_add = !st.window_title_input.trim().is_empty();
        if button_width(ui, pal, btn_label, BtnKind::Secondary, can_add, btn_w).clicked() {
            let t = st.window_title_input.trim().to_string();
            add_entry(st, ExceptionEntry::WindowTitle(t), zh);
            st.window_title_input.clear();
        }
    });

    if st.show_running_picker && !st.running_windows.is_empty() {
        ui.add_space(10.0);
        section_title(
            ui,
            pal,
            if zh {
                "运行中的可见窗口"
            } else {
                "Running visible windows"
            },
        );
        egui::ScrollArea::vertical()
            .id_salt("running_windows")
            .max_height(150.0)
            .show(ui, |ui| {
                padded_scroll_content(ui, 8.0, |ui| {
                    let wins = st.running_windows.clone();
                    for w in wins {
                        ui.horizontal(|ui| {
                            if button(ui, pal, "+EXE", BtnKind::Ghost).clicked() {
                                add_entry(st, ExceptionEntry::ExePath(w.exe_path.clone()), zh);
                            }
                            if button(ui, pal, if zh { "+标题" } else { "+Title" }, BtnKind::Ghost)
                                .clicked()
                            {
                                add_entry(st, ExceptionEntry::WindowTitle(w.title.clone()), zh);
                            }
                            ui.label(
                                RichText::new(format!("{}  ({})", w.title, w.exe_path))
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                        });
                    }
                });
            });
    }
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
        if zh {
            "编辑例外规则"
        } else {
            "Edit exception"
        }
    } else if zh {
        "新建例外规则"
    } else {
        "New exception"
    };
    let max_scroll_h = (ctx.screen_rect().height() - 220.0).clamp(200.0, 460.0);
    let (result, backdrop) = modal(ctx, pal, "exception_dialog", 660.0, |ui| {
        let close = modal_header(ui, pal, title, None);
        egui::ScrollArea::vertical()
            .id_salt("exception_dialog_scroll")
            .max_height(max_scroll_h)
            .show(ui, |ui| {
                padded_scroll_content(ui, 10.0, |ui| {
                    render_exception_editor(ui, st, pal, zh);
                });
            });
        let footer = modal_footer(ui, pal, zh, if zh { "保存" } else { "Save" }, true, false);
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
    }
    ui.label(
        RichText::new(if zh {
            "把任意键盘按键或鼠标按键定义为自定义修饰键（如 Caps Lock），再与其他按键组合成热键。点击按键格后按下目标键即可绑定，Esc 取消捕获。"
        } else {
            "Assign any key or mouse button as a custom modifier (e.g. Caps Lock). Click a key cell, then press the target key. Esc cancels capture."
        })
        .size(12.5)
        .color(pal.text_muted),
    );
    ui.add_space(10.0);

    let avail_w = ui.available_width();
    let gutter = 16.0;
    let col_w = ((avail_w - gutter) / 2.0).max(200.0);
    ui.horizontal_top(|ui| {
        for col_idx in 0..2 {
            if col_idx == 1 {
                ui.add_space(gutter);
            }
            ui.vertical(|ui| {
                ui.set_width(col_w);
                for row in 0..8 {
                    let idx = col_idx * 8 + row;
                    ui.horizontal(|ui| {
                        let (idx_rect, _) = ui.allocate_exact_size(Vec2::new(22.0, CTRL_HEIGHT), Sense::hover());
                        ui.painter().text(
                            idx_rect.left_center(),
                            egui::Align2::LEFT_CENTER,
                            format!("{:02}", idx + 1),
                            FontId::proportional(12.0),
                            pal.text_hint,
                        );
                        let key_btn_w = 126.0;
                        let name_w = (col_w - 22.0 - key_btn_w - 32.0 - 24.0).max(76.0);
                        let mut name = st.slots[idx].name.clone();
                        let resp = text_input_enabled(
                            ui,
                            pal,
                            &mut name,
                            if zh { "名称" } else { "Name" },
                            name_w,
                            !st.auto_name,
                        );
                        if resp.changed() {
                            st.slots[idx].name = name;
                        }
                        let is_cap = st.capturing_slot == Some(idx);
                        let btn_text = if is_cap {
                            if zh { "请按键…" } else { "Press key…" }.to_string()
                        } else if let Some(k) = st.slots[idx].key {
                            k.display_name()
                        } else if zh {
                            "点击定义".into()
                        } else {
                            "Click to define".into()
                        };
                        let kind = if is_cap {
                            BtnKind::Primary
                        } else {
                            BtnKind::Secondary
                        };
                        if button_width(ui, pal, &btn_text, kind, true, key_btn_w).clicked() {
                            if is_cap {
                                stop_modifier_capture(st, engine);
                            } else {
                                st.capturing_slot = Some(idx);
                                if let Ok(mut est) = engine.state.lock() {
                                    est.captured_input = None;
                                    est.capture_mode = true;
                                }
                            }
                        }
                        let has_key = st.slots[idx].key.is_some();
                        if icon_button(
                            ui,
                            pal,
                            Icon::Close,
                            has_key,
                            false,
                            if zh { "清除" } else { "Clear" },
                        )
                        .clicked()
                        {
                            st.slots[idx].key = None;
                            st.slots[idx].extended = false;
                            if st.auto_name {
                                st.slots[idx].name.clear();
                            }
                        }
                    });
                    ui.add_space(4.0);
                }
            });
        }
    });

    ui.add_space(8.0);
    let mut auto = st.auto_name;
    if checkbox(
        ui,
        pal,
        &mut auto,
        if zh { "自动命名" } else { "Auto-naming" },
    ) {
        st.auto_name = auto;
    }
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
    let max_scroll_h = (ctx.screen_rect().height() - 220.0).clamp(200.0, 460.0);
    let (result, backdrop) = modal(ctx, pal, "modifiers_dialog", 760.0, |ui| {
        let close = modal_header(
            ui,
            pal,
            if zh {
                "用户自定义修饰键"
            } else {
                "User-defined modifiers"
            },
            Some(if zh { "16 个槽位" } else { "16 slots" }),
        );
        egui::ScrollArea::vertical()
            .id_salt("modifiers_dialog_scroll")
            .max_height(max_scroll_h)
            .show(ui, |ui| {
                padded_scroll_content(ui, 10.0, |ui| {
                    render_modifiers_editor(ui, st, engine, pal, zh);
                });
            });
        ui.add_space(12.0);
        divider(ui, pal);
        ui.add_space(12.0);
        let mut out = (false, false);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, pal, if zh { "确定" } else { "OK" }, BtnKind::Primary).clicked() {
                    match validate_modifiers(&st.slots, zh) {
                        Ok(()) => out = (true, true),
                        Err(e) => st.status_msg = Some(e),
                    }
                }
                ui.add_space(8.0);
                if button(
                    ui,
                    pal,
                    if zh { "应用" } else { "Apply" },
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    match validate_modifiers(&st.slots, zh) {
                        Ok(()) => out = (false, true),
                        Err(e) => st.status_msg = Some(e),
                    }
                }
                ui.add_space(8.0);
                if button(ui, pal, if zh { "取消" } else { "Cancel" }, BtnKind::Ghost).clicked() {
                    out = (true, false);
                }
            });
        });
        if close {
            out = (true, false);
        }
        out
    });
    if backdrop {
        stop_modifier_capture(st, engine);
        return (true, false);
    }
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

/// 选项分组 1：外观偏好（即时生效）。
pub fn render_appearance_section(ui: &mut Ui, prefs: &mut UiPrefs, pal: &Palette, zh: bool) {
    let fallback_status = if cfg!(windows) {
        if zh {
            "DKMaterial v1.3.1"
        } else {
            "DKMaterial v1.3.1"
        }
    } else if zh {
        "非 Windows 平台 · 纯色背景"
    } else {
        "Non-Windows · Solid"
    };
    render_appearance_section_with_status(
        ui,
        prefs,
        pal,
        zh,
        fallback_status,
        cfg!(all(windows, has_dkmaterial_static)),
    );
}

fn slider_value_label(ui: &mut Ui, pal: &Palette, text: String) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(42.0, 20.0), Sense::hover());
    ui.painter().text(
        rect.right_center(),
        egui::Align2::RIGHT_CENTER,
        text,
        FontId::proportional(12.0),
        pal.text_muted,
    );
}

/// 选项分组 1：外观偏好（带实时 DKMaterial 后端状态）。
pub fn render_appearance_section_with_status(
    ui: &mut Ui,
    prefs: &mut UiPrefs,
    pal: &Palette,
    zh: bool,
    material_status: &str,
    supports_glass_style: bool,
) {
    use crate::ui::material::MaterialKind;

    section_title(ui, pal, if zh { "外观" } else { "Appearance" });
    let mut theme = prefs.theme_mode;
    setting_row_min_ctrl(
        ui,
        pal,
        if zh { "主题" } else { "Theme" },
        Some(if zh {
            "即时生效"
        } else {
            "Applies immediately"
        }),
        210.0,
        |ui| {
            segmented(
                ui,
                pal,
                &mut theme,
                &[
                    (ThemeMode::Light, if zh { "浅色" } else { "Light" }),
                    (ThemeMode::Dark, if zh { "深色" } else { "Dark" }),
                    (ThemeMode::System, if zh { "跟随系统" } else { "System" }),
                ],
            );
        },
    );
    prefs.theme_mode = theme;

    divider(ui, pal);
    setting_row_min_ctrl(
        ui,
        pal,
        if zh { "窗口材质" } else { "Window material" },
        Some(if zh {
            "基于 DKMaterial v1.3.1；不支持时自动回退 DWM 或纯色"
        } else {
            "Powered by DKMaterial v1.3.1 with automatic DWM/solid fallback"
        }),
        200.0,
        |ui| {
            egui::ComboBox::from_id_salt("material_kind_combo")
                .width(180.0)
                .selected_text(prefs.material.kind.display_name(zh))
                .show_ui(ui, |ui| {
                    for &kind in MaterialKind::ALL {
                        ui.selectable_value(
                            &mut prefs.material.kind,
                            kind,
                            kind.display_name(zh),
                        );
                    }
                });
        },
    );

    // 实时后端状态行
    setting_row_min_ctrl(
        ui,
        pal,
        if zh { "当前后端" } else { "Active backend" },
        None,
        320.0,
        |ui| {
            ui.label(
                RichText::new(material_status)
                    .size(12.0)
                    .color(pal.text_muted),
            );
        },
    );

    if prefs.material.kind.is_translucent() {
        divider(ui, pal);
        let mut opacity = prefs.material.opacity as u32;
        setting_row_min_ctrl(
            ui,
            pal,
            if zh {
                "表面不透明度"
            } else {
                "Surface opacity"
            },
            Some(if zh {
                "控制画布、侧边栏与卡片的遮罩浓度"
            } else {
                "Adjusts canvas, sidebar, and card tint opacity"
            }),
            230.0,
            |ui| {
                slider_value_label(ui, pal, format!("{opacity}%"));
                ui.add_space(6.0);
                slider_u32(ui, pal, &mut opacity, 30..=100, 150.0);
            },
        );
        prefs.material.opacity = opacity.clamp(30, 100) as u8;

        if prefs.material.kind.supports_glass_style_and_tone() {
            divider(ui, pal);
            let mut style_new = prefs.material.style_new;
            switch_row(
                ui,
                pal,
                if zh {
                    "DKMaterial 1.3 玻璃样式"
                } else {
                    "DKMaterial 1.3 glass style"
                },
                Some(if supports_glass_style {
                    if zh {
                        "启用新一代折射玻璃着色（仅桌面/常驻亚克力生效）"
                    } else {
                        "Enables refractive glass shader (Desktop/Persistent Acrylic)"
                    }
                } else if zh {
                    "Windows MSVC 构建（内置静态 DKMaterial v1.3.1）生效"
                } else {
                    "Active on Windows MSVC builds with static DKMaterial v1.3.1"
                }),
                &mut style_new,
            );
            prefs.material.style_new = style_new;

            if style_new && supports_glass_style {
                let mut thickness = prefs.material.thickness;
                setting_row_min_ctrl(
                    ui,
                    pal,
                    if zh { "玻璃厚度" } else { "Glass thickness" },
                    None,
                    230.0,
                    |ui| {
                        slider_value_label(ui, pal, format!("{:.0}%", thickness * 100.0));
                        ui.add_space(6.0);
                        slider_f32(ui, pal, &mut thickness, 0.0..=1.0, 150.0);
                    },
                );
                prefs.material.thickness = thickness;
            } else {
                let mut blur = prefs.material.blur;
                setting_row_min_ctrl(
                    ui,
                    pal,
                    if zh { "模糊强度" } else { "Blur radius" },
                    None,
                    230.0,
                    |ui| {
                        slider_value_label(ui, pal, format!("{blur:.0}"));
                        ui.add_space(6.0);
                        slider_f32(ui, pal, &mut blur, 0.0..=64.0, 150.0);
                    },
                );
                prefs.material.blur = blur;

                let mut tone = prefs.material.tone;
                setting_row_min_ctrl(
                    ui,
                    pal,
                    if zh { "防发灰强度" } else { "Tone contrast" },
                    Some(if zh {
                        "压制浅色/深色背景下的灰蒙感"
                    } else {
                        "Reduces grey washout in light and dark themes"
                    }),
                    230.0,
                    |ui| {
                        slider_value_label(ui, pal, format!("{:.0}%", tone * 100.0));
                        ui.add_space(6.0);
                        slider_f32(ui, pal, &mut tone, 0.0..=1.0, 150.0);
                    },
                );
                prefs.material.tone = tone;
            }
        }

        if prefs.material.kind.supports_glass_edge() {
            let mut edge = prefs.material.edge;
            setting_row_min_ctrl(
                ui,
                pal,
                if zh { "立体边缘" } else { "Rim highlight" },
                Some(if zh {
                    "调整玻璃内缘高光强度（0% 关闭）"
                } else {
                    "Inner rim bevel highlight intensity (0% off)"
                }),
                230.0,
                |ui| {
                    slider_value_label(ui, pal, format!("{edge:.0}%"));
                    ui.add_space(6.0);
                    slider_f32(ui, pal, &mut edge, 0.0..=200.0, 150.0);
                },
            );
            prefs.material.edge = edge;
        }
    }

    divider(ui, pal);
    let mut close_to_tray = prefs.close_to_tray;
    switch_row(
        ui,
        pal,
        if zh {
            "关闭窗口时隐藏到托盘"
        } else {
            "Hide to tray on close"
        },
        Some(if zh {
            "关闭后钩子继续运行；关闭此项则关窗即退出"
        } else {
            "Hooks keep running; off means close quits"
        }),
        &mut close_to_tray,
    );
    prefs.close_to_tray = close_to_tray;
}

/// 选项分组 2：常规与录制热键。
pub fn render_general_and_recording_section(
    ui: &mut Ui,
    st: &mut OptionsDialogState,
    pal: &Palette,
    zh: bool,
) {
    poll_options_capture(ui.ctx(), st);
    section_title(ui, pal, if zh { "常规" } else { "General" });
    let mut startup = st.opts.launch_on_startup;
    switch_row(
        ui,
        pal,
        if zh {
            "随 Windows 启动"
        } else {
            "Launch when Windows starts"
        },
        None,
        &mut startup,
    );
    st.opts.launch_on_startup = startup;
    divider(ui, pal);
    let mut taskbar = st.opts.show_in_taskbar;
    switch_row(
        ui,
        pal,
        if zh {
            "在任务栏显示图标"
        } else {
            "Show icon in the taskbar"
        },
        Some(if zh {
            "重启后生效；关闭后仅通过托盘图标打开窗口"
        } else {
            "Takes effect after restart; otherwise use the tray icon"
        }),
        &mut taskbar,
    );
    st.opts.show_in_taskbar = taskbar;

    ui.add_space(14.0);
    section_title(
        ui,
        pal,
        if zh {
            "按键序列录制热键"
        } else {
            "Key sequence recording hotkeys"
        },
    );
    for (is_start, label) in [
        (
            true,
            if zh {
                "开始录制"
            } else {
                "Start recording"
            },
        ),
        (false, if zh { "停止录制" } else { "Stop recording" }),
    ] {
        let capturing = if is_start {
            st.capturing_start
        } else {
            st.capturing_stop
        };
        let vk = if is_start {
            st.opts.record_start_vk
        } else {
            st.opts.record_stop_vk
        };
        setting_row_min_ctrl(ui, pal, label, None, 170.0, |ui| {
            let txt = if capturing {
                if zh {
                    "请按键…（Esc 取消）".into()
                } else {
                    "Press key… (Esc cancels)".into()
                }
            } else {
                vk_name(vk)
            };
            let kind = if capturing {
                BtnKind::Primary
            } else {
                BtnKind::Secondary
            };
            if button(ui, pal, &txt, kind).clicked() {
                if is_start {
                    st.capturing_start = !st.capturing_start;
                    st.capturing_stop = false;
                } else {
                    st.capturing_stop = !st.capturing_stop;
                    st.capturing_start = false;
                }
            }
        });
        divider(ui, pal);
    }
    ui.add_space(4.0);
    ui.label(
        RichText::new(if zh {
            "开始与停止可设为同一按键（如 F12）切换录制。"
        } else {
            "Start and stop may share one key (e.g. F12) to toggle recording."
        })
        .size(12.0)
        .color(pal.text_hint),
    );
}

/// 选项分组 3：动作延时与重映射行为。
pub fn render_delays_and_remapping_section(
    ui: &mut Ui,
    st: &mut OptionsDialogState,
    pal: &Palette,
    zh: bool,
) {
    section_title(ui, pal, if zh { "动作延时" } else { "Action delays" });
    delay_row(
        ui,
        pal,
        if zh {
            "按键序列步间延时"
        } else {
            "Key sequence step delay"
        },
        &mut st.opts.key_sequence_delay_ms,
        3000,
    );
    divider(ui, pal);
    delay_row(
        ui,
        pal,
        if zh {
            "模拟输入字间延时"
        } else {
            "Type text character delay"
        },
        &mut st.opts.type_text_delay_ms,
        3000,
    );
    divider(ui, pal);
    delay_row(
        ui,
        pal,
        if zh {
            "粘贴/获取文本延时"
        } else {
            "Paste / obtain text delay"
        },
        &mut st.opts.paste_delay_ms,
        10000,
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(if zh {
            "若粘贴时仍输出原剪贴板内容，可把粘贴延时调大到 100~1000 ms。"
        } else {
            "If old clipboard contents get pasted, raise the paste delay to 100-1000 ms."
        })
        .size(12.0)
        .color(pal.text_hint),
    );

    ui.add_space(14.0);
    section_title(ui, pal, if zh { "重映射" } else { "Remapping" });
    let mut v = st.opts.restore_modifiers;
    switch_row(
        ui,
        pal,
        if zh {
            "恢复修饰键原始状态"
        } else {
            "Restore original modifier state"
        },
        Some("Alt / Ctrl / Shift / Win"),
        &mut v,
    );
    st.opts.restore_modifiers = v;
    divider(ui, pal);
    let mut v = st.opts.remap_programmatic_keys;
    switch_row(
        ui,
        pal,
        if zh {
            "重映射程序模拟的键盘按键"
        } else {
            "Remap programmatic key presses"
        },
        None,
        &mut v,
    );
    st.opts.remap_programmatic_keys = v;
    divider(ui, pal);
    let mut v = st.opts.remap_programmatic_mouse;
    switch_row(
        ui,
        pal,
        if zh {
            "重映射程序模拟的鼠标按键"
        } else {
            "Remap programmatic mouse presses"
        },
        Some(if zh {
            "部分自动文本替换程序启用后可能引发循环"
        } else {
            "Some auto-text tools may loop when this is on"
        }),
        &mut v,
    );
    st.opts.remap_programmatic_mouse = v;
    divider(ui, pal);
    let mut v = st.opts.restore_clipboard;
    switch_row(
        ui,
        pal,
        if zh {
            "粘贴后恢复原剪贴板"
        } else {
            "Restore clipboard after paste"
        },
        Some(if zh {
            "无法保证所有特殊格式都能完美恢复"
        } else {
            "Not all custom formats can be restored perfectly"
        }),
        &mut v,
    );
    st.opts.restore_clipboard = v;
}

/// 选项内容（模态复用）。外观偏好即时生效；AppOptions 由调用方在
/// 「保存/确定」时落盘，自启动注册表失败时如实报错且不关闭。
pub fn render_options_editor(
    ui: &mut Ui,
    st: &mut OptionsDialogState,
    prefs: &mut UiPrefs,
    pal: &Palette,
    zh: bool,
) {
    if let Some(msg) = st.status_msg.clone() {
        error_banner(ui, pal, &msg);
    }
    render_appearance_section(ui, prefs, pal, zh);
    ui.add_space(16.0);
    render_general_and_recording_section(ui, st, pal, zh);
    ui.add_space(16.0);
    render_delays_and_remapping_section(ui, st, pal, zh);
}

fn delay_row(ui: &mut Ui, pal: &Palette, label: &str, value: &mut u32, max: u32) {
    let mut v = *value;
    setting_row_min_ctrl(ui, pal, label, None, 250.0, |ui| {
        slider_u32(ui, pal, &mut v, 0..=max, 150.0);
        ui.add_space(8.0);
        number_input(ui, pal, &mut v, 0..=max, " ms");
    });
    *value = v.min(max);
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
    let max_scroll_h = (ctx.screen_rect().height() - 220.0).clamp(200.0, 480.0);
    let (result, backdrop) = modal(ctx, pal, "options_dialog", 700.0, |ui| {
        let close = modal_header(ui, pal, if zh { "选项" } else { "Options" }, None);
        egui::ScrollArea::vertical()
            .id_salt("options_dialog_scroll")
            .max_height(max_scroll_h)
            .show(ui, |ui| {
                padded_scroll_content(ui, 12.0, |ui| {
                    render_options_editor(ui, st, prefs, pal, zh);
                });
            });
        let footer = modal_footer(ui, pal, zh, if zh { "保存" } else { "Save" }, true, false);
        if close {
            return Some(None);
        }
        match footer {
            Some(true) => {
                if try_apply_options(st, zh) {
                    Some(Some(st.opts.clone()))
                } else {
                    None // 失败不关闭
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
    let title = if st.is_rename {
        if zh {
            "重命名配置文件"
        } else {
            "Rename profile"
        }
    } else if zh {
        "新建配置文件"
    } else {
        "New profile"
    };
    let (result, backdrop) = modal(ctx, pal, "profile_dialog", 420.0, |ui| {
        let close = modal_header(ui, pal, title, None);
        if let Some(msg) = st.status_msg.clone() {
            error_banner(ui, pal, &msg);
        }
        ui.label(
            RichText::new(if zh { "名称" } else { "Name" })
                .size(12.5)
                .color(pal.text_muted),
        );
        ui.add_space(4.0);
        let mut name = st.name.clone();
        let width = ui.available_width();
        let resp = text_input(ui, pal, &mut name, "", width);
        if resp.changed() {
            st.name = name;
            st.status_msg = None;
        }
        if !st.is_rename {
            ui.add_space(10.0);
            let mut copy = st.copy_current;
            if checkbox(
                ui,
                pal,
                &mut copy,
                if zh {
                    "复制当前配置文件的动作"
                } else {
                    "Copy actions from current profile"
                },
            ) {
                st.copy_current = copy;
            }
        }
        let footer = modal_footer(
            ui,
            pal,
            zh,
            if zh { "确定" } else { "OK" },
            !st.name.trim().is_empty(),
            false,
        );
        if close {
            return Some(None);
        }
        match footer {
            Some(true) => {
                let name = st.name.trim().to_string();
                // 重命名时允许与自身同名（existing_names 由调用方剔除当前名）
                if existing_names
                    .iter()
                    .any(|n| n.trim().eq_ignore_ascii_case(&name))
                {
                    st.status_msg = Some(if zh {
                        format!("已有同名配置文件“{name}”。")
                    } else {
                        format!("A profile named \"{name}\" already exists.")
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
        if zh {
            "导出配置数据"
        } else {
            "Export profile data"
        }
    } else if zh {
        "导入配置数据"
    } else {
        "Import profile data"
    };
    let busy = st.busy();
    let max_report_h = (ctx.screen_rect().height() - 360.0).clamp(130.0, 260.0);
    let (close, backdrop) = modal(ctx, pal, "import_export_dialog", 580.0, |ui| {
        let mut close = modal_header(ui, pal, title, None);

        if !st.is_export {
            let mut mode = st.mode;
            segmented(
                ui,
                pal,
                &mut mode,
                &[
                    (
                        ImportMode::AppBackup,
                        if zh { "本程序备份" } else { "App backup" },
                    ),
                    (
                        ImportMode::LegacyMigration,
                        if zh {
                            "原版迁移"
                        } else {
                            "Legacy migration"
                        },
                    ),
                ],
            );
            if mode != st.mode && !busy {
                st.mode = mode;
                st.status = None;
            }
            ui.add_space(12.0);
        }

        let is_legacy = !st.is_export && st.mode == ImportMode::LegacyMigration;
        ui.label(
            RichText::new(if st.is_export {
                if zh {
                    "选择保存备份文件的文件夹："
                } else {
                    "Folder to save the backup files:"
                }
            } else if is_legacy {
                if zh {
                    "选择原版文件（profiles.kps / settings.dat）或所在文件夹："
                } else {
                    "Select a legacy file (profiles.kps / settings.dat) or folder:"
                }
            } else if zh {
                "选择备份文件所在的文件夹："
            } else {
                "Folder containing the backup files:"
            })
            .size(13.0)
            .color(pal.text_muted),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let browse_label = if zh { "浏览…" } else { "Browse…" };
            let browse_w = measure_button_width(ui, browse_label);
            let input_w = (ui.available_width() - browse_w - 8.0).max(200.0);
            let mut path = st.folder_path.clone();
            let resp = text_input_enabled(ui, pal, &mut path, "", input_w, !busy);
            if resp.changed() {
                st.folder_path = path;
            }
            if button_width(ui, pal, browse_label, BtnKind::Secondary, !busy, browse_w).clicked() {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    st.folder_path = dir.display().to_string();
                }
            }
        });

        if st.is_export {
            ui.add_space(10.0);
            let mut inc_settings = st.include_settings;
            if checkbox(
                ui,
                pal,
                &mut inc_settings,
                if zh {
                    "同时导出全局选项设置"
                } else {
                    "Export settings"
                },
            ) {
                st.include_settings = inc_settings;
            }
            ui.add_space(4.0);
            let mut inc_clip = st.include_clipboard;
            if checkbox(
                ui,
                pal,
                &mut inc_clip,
                if zh {
                    "同时导出扩展剪贴板内容"
                } else {
                    "Export extended clipboard contents"
                },
            ) {
                st.include_clipboard = inc_clip;
            }
            if st.include_clipboard {
                ui.add_space(8.0);
                warn_banner(
                    ui,
                    pal,
                    if zh {
                        "扩展剪贴板将以明文写入备份文件，可能包含敏感内容，请妥善保管备份。"
                    } else {
                        "Clipboard contents are written in plain text and may be sensitive."
                    },
                );
            }
        } else if is_legacy {
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    RichText::new(if zh {
                        "profiles.kps 将作为新配置文件追加（迁移配置文件、已支持动作与应用例外规则，不覆盖现有）；settings.dat 仅更新全局选项、暂停状态与录制热键（不含动作或配置文件）。导入后会生成详细迁移报告。"
                    } else {
                        "profiles.kps is appended as new profiles (migrating profiles, supported actions, and application exceptions; existing ones kept); settings.dat only updates options, pause state and record hotkeys (no actions or profiles). A detailed migration report is shown after import."
                    })
                    .size(12.0)
                    .color(pal.text_hint),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            if button_enabled(
                ui,
                pal,
                if zh {
                    "选择原版文件（profiles.kps / settings.dat）…"
                } else {
                    "Pick legacy file (profiles.kps / settings.dat)…"
                },
                BtnKind::Secondary,
                !busy,
            )
            .clicked()
            {
                if let Some(file) = rfd::FileDialog::new()
                    .add_filter("ATNSOFT Key Manager", &["kps", "dat"])
                    .pick_file()
                {
                    st.folder_path = file.display().to_string();
                    start_io(ctx, st, cfg);
                }
            }
        } else {
            ui.add_space(10.0);
            let mut inc_settings = st.include_settings;
            if checkbox(
                ui,
                pal,
                &mut inc_settings,
                if zh {
                    "同时导入全局选项设置"
                } else {
                    "Import settings"
                },
            ) {
                st.include_settings = inc_settings;
            }
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new(if zh {
                        "导入将替换当前全部配置文件；备份中若含扩展剪贴板内容也会一并导入。导入前建议先导出一份当前配置。"
                    } else {
                        "Import replaces all current profiles (and clipboard contents if present in the backup). Export first if unsure."
                    })
                    .size(12.0)
                    .color(pal.text_hint),
                )
                .wrap(),
            );
        }

        if let Some((kind, msg)) = &st.status {
            ui.add_space(12.0);
            let (bg, fg, border) = match kind {
                StatusKind::Success => (pal.success_soft, pal.success_text, egui::Color32::TRANSPARENT),
                StatusKind::Warning => (pal.warning_soft, WARNING, egui::Color32::TRANSPARENT),
                StatusKind::Info => (pal.card, pal.text_muted, pal.border),
                StatusKind::Error => (pal.danger_soft, DANGER, egui::Color32::TRANSPARENT),
            };
            let target_w = ui.available_width();
            egui::Frame::none()
                .fill(bg)
                .stroke(Stroke::new(1.0_f32, border))
                .rounding(8.0)
                .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                .show(ui, |ui| {
                    if target_w.is_finite() {
                        ui.set_min_width((target_w - 26.0).max(0.0));
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("import_export_report_scroll")
                        .max_height(max_report_h)
                        .show(ui, |ui| {
                            padded_scroll_content(ui, 10.0, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(msg).size(12.5).color(fg))
                                        .wrap(),
                                );
                            });
                        });
                });
        }

        ui.add_space(14.0);
        divider(ui, pal);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if busy {
                ui.add(egui::Spinner::new().size(16.0).color(pal.accent));
                ui.label(
                    RichText::new(if zh { "处理中…" } else { "Working…" })
                        .size(13.0)
                        .color(pal.text_muted),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // 主按钮在右、次按钮（关闭）在左，与其他模态保持一致
                let can_start = !busy && !st.folder_path.trim().is_empty();
                if button_enabled(
                    ui,
                    pal,
                    if st.is_export {
                        if zh {
                            "开始导出"
                        } else {
                            "Export"
                        }
                    } else if zh {
                        "开始导入"
                    } else {
                        "Import"
                    },
                    BtnKind::Primary,
                    can_start,
                )
                .clicked()
                {
                    start_io(ctx, st, cfg);
                }
                ui.add_space(8.0);
                if button_enabled(
                    ui,
                    pal,
                    if zh { "关闭" } else { "Close" },
                    BtnKind::Secondary,
                    !busy,
                )
                .clicked()
                {
                    close = true;
                }
            });
        });
        close
    });
    (close || backdrop, imported)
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
            match storage::export_to_folder(
                &work_cfg,
                &path,
                include_settings,
                include_clipboard,
            ) {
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
fn target_monitor(screen_pos: (i32, i32)) -> Option<(f32, (i32, i32, i32, i32))> {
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

/// 在独立 viewport 中渲染弹出菜单。返回 Some(Some(node))=选中执行，
/// Some(None)=关闭，None=继续显示。
pub fn show_popup_menu(
    ctx: &egui::Context,
    st: &mut PopupMenuState,
    pal: &Palette,
    zh: bool,
) -> Option<Option<ActionNode>> {
    if let Some(done) = st.finished.take() {
        return Some(done);
    }
    let rows = flatten_menu(&st.menu.items, &st.expanded);
    let row_h = 32.0;
    let header_h = if st.menu.title.trim().is_empty() {
        8.0
    } else {
        34.0
    };
    let height = (header_h + rows.len() as f32 * row_h + 12.0).clamp(80.0, 560.0);
    let width = 308.0;

    // screen_pos 为真实屏幕物理像素；egui viewport 位置为逻辑点。
    // 按目标点所在显示器的 DPI 换算并钳制进该显示器工作区，
    // 多显示器不同缩放时不再偏移/越界；取不到时回退主窗口缩放。
    let pos = match target_monitor(st.menu.screen_pos) {
        Some((ppp, work_px)) => {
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
        .with_title("Dction Menu")
        .with_inner_size([width, height])
        .with_position(pos)
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(true);
    let pal = *pal;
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

        let opaque = pal.opaque();
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(opaque.dropdown)
                    .stroke(Stroke::new(1.0_f32, opaque.border))
                    .rounding(12.0)
                    .inner_margin(egui::Margin::same(6.0)),
            )
            .show(vctx, |ui| {
                if !st.menu.title.trim().is_empty() {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(clean_menu_name(&st.menu.title))
                                .size(12.0)
                                .strong()
                                .color(opaque.text_muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new("Esc").size(11.0).color(opaque.text_hint));
                        });
                    });
                    ui.add_space(4.0);
                }
                egui::ScrollArea::vertical()
                    .id_salt("popup_menu_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (node, depth, _) in &rows {
                            if node.kind.is_separator() {
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 13.0),
                                    Sense::hover(),
                                );
                                let indent = 14.0 + *depth as f32 * 18.0;
                                ui.painter().line_segment(
                                    [
                                        Pos2::new(rect.left() + indent, rect.center().y),
                                        Pos2::new(rect.right() - 10.0, rect.center().y),
                                    ],
                                    Stroke::new(1.0_f32, opaque.divider),
                                );
                                continue;
                            }
                            let is_folder = node.kind.is_folder();
                            let is_expanded = st.expanded.contains(&node.id);
                            let selected = st.selected == Some(node.id);
                            let width = ui.available_width();
                            let sense = if node.enabled {
                                Sense::click()
                            } else {
                                Sense::hover()
                            };
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(width, row_h), sense);
                            if ui.is_rect_visible(rect) {
                                if selected && node.enabled {
                                    ui.painter().rect_filled(rect, 8.0, opaque.active_bg);
                                } else if resp.hovered() && node.enabled {
                                    ui.painter().rect_filled(rect, 8.0, opaque.hover);
                                }
                                let indent = rect.left() + 10.0 + *depth as f32 * 18.0;
                                let fg = if node.enabled {
                                    opaque.text
                                } else {
                                    opaque.icon_disabled
                                };
                                paint_icon(
                                    ui.painter(),
                                    Rect::from_center_size(
                                        Pos2::new(indent + 9.0, rect.center().y),
                                        Vec2::splat(17.0),
                                    ),
                                    Icon::for_action(&node.kind),
                                    if node.enabled {
                                        opaque.text_muted
                                    } else {
                                        opaque.icon_disabled
                                    },
                                );
                                ui.painter().text(
                                    Pos2::new(indent + 26.0, rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    clean_menu_name(&node.name),
                                    FontId::proportional(13.0),
                                    fg,
                                );
                                if is_folder {
                                    paint_icon(
                                        ui.painter(),
                                        Rect::from_center_size(
                                            Pos2::new(rect.right() - 16.0, rect.center().y),
                                            Vec2::splat(15.0),
                                        ),
                                        if is_expanded {
                                            Icon::ChevronDown
                                        } else {
                                            Icon::ChevronRight
                                        },
                                        opaque.text_hint,
                                    );
                                }
                            }
                            if resp.hovered() && node.enabled {
                                st.selected = Some(node.id);
                                if is_folder {
                                    st.expanded.insert(node.id);
                                }
                            }
                            if resp.clicked() && node.enabled {
                                if is_folder {
                                    if is_expanded {
                                        st.expanded.remove(&node.id);
                                    } else {
                                        st.expanded.insert(node.id);
                                    }
                                } else {
                                    st.finished = Some(Some((*node).clone()));
                                }
                            }
                        }
                        if rows.is_empty() {
                            ui.label(
                                RichText::new(if zh {
                                    "（菜单为空）"
                                } else {
                                    "(Empty menu)"
                                })
                                .size(12.5)
                                .color(opaque.text_hint),
                            );
                        }
                    });
            });
    });
    st.finished.take()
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
    let (close, backdrop) = modal(ctx, pal, "about_dialog", 440.0, |ui| {
        let close = modal_header(
            ui,
            pal,
            if zh { "关于 Dction" } else { "About Dction" },
            None,
        );
        let mut ok = false;
        ui.vertical_centered(|ui| {
            ui.add_space(4.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
            paint_icon(ui.painter(), rect, Icon::Keyboard, pal.accent);
            ui.add_space(8.0);
            ui.label(
                RichText::new("Dction")
                    .size(18.0)
                    .strong()
                    .color(pal.text),
            );
            ui.label(
                RichText::new(format!(
                    "v{} · Rust + egui · DKMaterial v1.3.1",
                    env!("CARGO_PKG_VERSION")
                ))
                .size(12.0)
                .color(pal.text_hint),
            );
            ui.add_space(10.0);
            ui.label(
                RichText::new(if zh {
                    "键盘与鼠标重映射、宏录制、文本模板、弹出菜单、系统控制与扩展剪贴板工具。"
                } else {
                    "Keyboard & mouse remapper, macro recorder, text templates, popup menus, system commands & extended clipboard."
                })
                .size(13.0)
                .color(pal.text_muted),
            );
            ui.add_space(12.0);
            divider(ui, pal);
            ui.add_space(10.0);
            ui.label(
                RichText::new(update.status)
                    .size(12.0)
                    .color(if update.has_update {
                        pal.accent
                    } else {
                        pal.text_muted
                    }),
            );
            if let Some(p) = update.progress {
                ui.add_space(6.0);
                ui.add(egui::ProgressBar::new(p.clamp(0.0, 1.0)).desired_width(320.0));
            }
            ui.add_space(10.0);
        });
        ui.horizontal(|ui| {
            if update.has_update && !update.downloading {
                if button(
                    ui,
                    pal,
                    if zh { "立即更新" } else { "Update now" },
                    BtnKind::Primary,
                )
                .clicked()
                {
                    out.install_update = true;
                }
            } else if !update.downloading {
                let check_label = if update.checking {
                    if zh { "正在检查…" } else { "Checking…" }
                } else if zh {
                    "检查更新"
                } else {
                    "Check updates"
                };
                if ui
                    .add_enabled_ui(!update.checking, |ui| {
                        button(ui, pal, check_label, BtnKind::Secondary)
                    })
                    .inner
                    .clicked()
                {
                    out.check_updates = true;
                }
            }
            if update.has_release_url {
                if button(
                    ui,
                    pal,
                    if zh { "发布页" } else { "Release page" },
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    out.open_release = true;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, pal, if zh { "确定" } else { "OK" }, BtnKind::Primary).clicked() {
                    ok = true;
                }
            });
        });
        close || ok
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
