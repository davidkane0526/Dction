//! Din 风格动作编辑器：触发器卡片 + 生效条件 + 左侧类型导航 + 右侧参数卡片。
//!
//! 审计修复要点：
//! - 类型切换保留各类型草稿，误点不丢参数；文件夹改普通动作时子项移到上一级
//!   （由 mod.rs 落盘时处理），编辑器内明确提示，不静默删子树。
//! - 全动作校验：触发键必填（菜单内子项/分隔符除外）、空文本/URL/邮件/截图
//!   目标、重复触发键冲突提示（可确认后保存）、全局左键重映射警告。
//! - 捕获/录制状态在任何关闭路径（确定/取消/X/Esc）都清理，含残留步骤。
//! - TypeText 预览剪贴板只在打开时读一次 + 手动刷新，不每帧读。
//! - 宏录制选项变更实时同步引擎；停止热键显示真实配置值。

use super::controls::*;
use super::icons::{paint_icon, Icon};
use super::theme::{Palette, DANGER, WARNING};
use crate::keys::{all_selectable_keys, egui_key_to_vk, vk_name, InputKey, ModifierFlags};
use crate::model::{
    ActionKind, ActionNode, ActiveWindowOp, AppConfig, CornerAnchor, CursorMoveMode,
    ExceptionScope, ExtClipboardOp, ImageFormatKind, KmControlKind, MenuPosition, MonitorOp,
    PasteFormat, PowerOp, ScreenModeCondition, ScreenshotSource, SequenceStep, SoundOp,
    SysCommandKind, TriState, WindowShowMode, EXTENDED_CLIPBOARD_SLOTS,
};
use crate::templates::{expand_templates, preset_templates};
use crate::win_engine::{get_clipboard_text, KeyManagerEngine};
use egui::{Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    TriggerPrimary,
    TriggerSecond,
    ComboTarget,
}

pub struct ActionEditorState {
    pub is_new: bool,
    pub parent_folder_id: Option<u64>,
    /// 是否位于弹出菜单/文件夹内（此时触发键可选，靠菜单点击触发）。
    pub in_menu: bool,
    pub node: ActionNode,
    /// 打开时的原始类型与子项数（文件夹转换提示用）。
    original_was_folder: bool,
    original_children: usize,
    /// 各动作类型的草稿（类型切换时保留）。
    drafts: HashMap<usize, ActionKind>,
    pub capture_target: Option<CaptureTarget>,
    pub error_banner: Option<String>,
    /// 待确认警告（冲突/全局左键/文件夹转换），确认后才保存。
    confirm_message: Option<String>,
    confirmed_warnings: bool,

    // KeySequence 编辑辅助
    pub seq_selected_step: Option<usize>,
    pub seq_add_key: InputKey,
    pub seq_add_pressed: bool,
    pub seq_add_released: bool,
    pub seq_add_extended: bool,
    pub seq_add_delay_ms: u32,
    pub seq_cursor_mode: CursorMoveMode,
    pub seq_cursor_anchor: CornerAnchor,
    pub seq_cursor_x: i32,
    pub seq_cursor_y: i32,
    pub rec_pass_through: bool,
    pub rec_delays: bool,
    pub rec_mouse: bool,
    pub rec_cursor_mode: Option<CursorMoveMode>,

    /// 打开时读一次的剪贴板预览（TypeText/PasteText 预览用）。
    clipboard_preview: String,

    pub request_add_exception: bool,
    pub request_edit_exception: Option<u64>,
    pub request_delete_exception: Option<u64>,
}

impl ActionEditorState {
    pub fn new_action(id: u64, parent_folder_id: Option<u64>, kind: ActionKind) -> Self {
        let is_folder = kind.is_folder();
        Self::from_node(
            ActionNode {
                id,
                enabled: true,
                name: String::new(),
                auto_name: !is_folder,
                trigger: Default::default(),
                condition: Default::default(),
                kind,
                children: Vec::new(),
                expanded: true,
            },
            true,
            parent_folder_id,
            parent_folder_id.is_some(),
        )
    }

    pub fn edit_node(node: ActionNode, in_menu: bool) -> Self {
        Self::from_node(node, false, None, in_menu)
    }

    fn from_node(
        node: ActionNode,
        is_new: bool,
        parent_folder_id: Option<u64>,
        in_menu: bool,
    ) -> Self {
        let original_was_folder = node.kind.is_folder();
        let original_children = node.children.len();
        Self {
            is_new,
            parent_folder_id,
            in_menu,
            node,
            original_was_folder,
            original_children,
            drafts: HashMap::new(),
            capture_target: None,
            error_banner: None,
            confirm_message: None,
            confirmed_warnings: false,
            seq_selected_step: None,
            seq_add_key: InputKey::VirtualKey(0x41),
            seq_add_pressed: true,
            seq_add_released: true,
            seq_add_extended: false,
            seq_add_delay_ms: 100,
            seq_cursor_mode: CursorMoveMode::Screen,
            seq_cursor_anchor: CornerAnchor::UpperLeft,
            seq_cursor_x: 0,
            seq_cursor_y: 0,
            rec_pass_through: false,
            rec_delays: true,
            rec_mouse: true,
            rec_cursor_mode: None,
            clipboard_preview: get_clipboard_text().unwrap_or_default(),
            request_add_exception: false,
            request_edit_exception: None,
            request_delete_exception: None,
        }
    }

    /// 清理捕获/录制状态与残留数据（所有关闭路径调用）。
    pub fn cleanup(&mut self, engine: &KeyManagerEngine) {
        self.capture_target = None;
        if let Ok(mut est) = engine.state.lock() {
            est.capture_mode = false;
            est.captured_input = None;
            est.record_settings.active = false;
            est.recorded_steps.clear();
            est.last_record_time = None;
            est.last_record_cursor = None;
        }
    }

    fn switch_kind(&mut self, idx: usize) {
        let cur = self.node.kind.type_index();
        if cur == idx {
            return;
        }
        let current = std::mem::replace(&mut self.node.kind, ActionKind::default_for_index(idx));
        self.drafts.insert(cur, current);
        if let Some(draft) = self.drafts.remove(&idx) {
            self.node.kind = draft;
        }
        if idx == 0 {
            self.node.auto_name = false;
            if self.node.name.trim().is_empty() {
                self.node.name = String::new();
            }
        }
        self.error_banner = None;
        self.confirm_message = None;
        self.confirmed_warnings = false;
    }
}

/// 渲染动作编辑器模态。返回 Some(Some(node))=保存 Some(None)=取消。
pub fn show_action_editor(
    ctx: &egui::Context,
    st: &mut ActionEditorState,
    cfg: &AppConfig,
    engine: &KeyManagerEngine,
    pal: &Palette,
    zh: bool,
) -> Option<Option<ActionNode>> {
    poll_engine_capture_and_recording(ctx, st, engine);

    // Esc：捕获中先取消捕获，否则关闭编辑器
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        if st.capture_target.is_some() {
            st.capture_target = None;
            if let Ok(mut est) = engine.state.lock() {
                est.capture_mode = false;
                est.captured_input = None;
            }
        } else {
            st.cleanup(engine);
            return Some(None);
        }
    }

    let user_mod_names = cfg.user_mod_names();
    if st.node.auto_name {
        st.node.name = st.node.kind.auto_name(&user_mod_names, zh);
    }

    let title = if st.is_new {
        if zh {
            "添加新动作"
        } else {
            "Add a new action"
        }
    } else if zh {
        "修改动作"
    } else {
        "Modify action"
    };
    let subtitle = if st.in_menu {
        if zh {
            "菜单内子项：触发键可选，点击菜单项触发"
        } else {
            "Menu item: trigger is optional, click in menu to run"
        }
    } else if zh {
        "根级动作：必须定义触发键"
    } else {
        "Root action: a trigger key is required"
    };

    let screen_h = ctx.screen_rect().height();
    let (result, _backdrop) = modal(ctx, pal, "action_editor", 920.0, |ui| {
        let mut result: Option<Option<ActionNode>> = None;
        let close = modal_header(ui, pal, title, Some(subtitle));
        if close {
            st.cleanup(engine);
            return Some(None);
        }

        render_trigger_card(ui, st, &user_mod_names, engine, pal, zh);
        ui.add_space(8.0);
        render_condition_card(ui, st, cfg, pal, zh);
        ui.add_space(8.0);

        let show_folder_warn =
            st.original_was_folder && !st.node.kind.is_folder() && st.original_children > 0;
        let extra_h = (if show_folder_warn { 50.0 } else { 0.0 })
            + (if st.error_banner.is_some() { 48.0 } else { 0.0 })
            + (if st.confirm_message.is_some() {
                92.0
            } else {
                0.0
            });

        // 文件夹转换提示
        if show_folder_warn {
            banner(
                ui,
                pal,
                BannerKind::Warn,
                &if zh {
                    format!(
                        "该文件夹有 {} 个子项。改成普通动作保存后，子项将移到上一级，不会被删除。",
                        st.original_children
                    )
                } else {
                    format!(
                        "This folder has {} item(s). Saving as a plain action moves them to the parent level instead of deleting them.",
                        st.original_children
                    )
                },
            );
            ui.add_space(8.0);
        }

        // 主体：左类型导航 + 右参数（外框等高，且在 820x580 下保留完整页眉与页脚）
        let split_outer_h = (screen_h - 90.0 - 313.0 - extra_h).clamp(150.0, 380.0);
        let split_inner_h = (split_outer_h - 34.0).max(116.0);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(196.0);
                card(ui, pal, |ui| {
                    section_title(ui, pal, if zh { "动作类型" } else { "Action type" });
                    egui::ScrollArea::vertical()
                        .id_salt("action_types_scroll")
                        .max_height((split_inner_h - 24.0).max(92.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            padded_scroll_content(ui, 6.0, |ui| {
                                let cur_idx = st.node.kind.type_index();
                                for idx in 0..13 {
                                    let selected = cur_idx == idx;
                                    let width = ui.available_width();
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(width, 34.0),
                                        Sense::click(),
                                    );
                                    if ui.is_rect_visible(rect) {
                                        if selected {
                                            ui.painter().rect_filled(rect, 8.0, pal.active_bg);
                                        } else if resp.hovered() {
                                            ui.painter().rect_filled(rect, 8.0, pal.hover);
                                        }
                                        let kind = ActionKind::default_for_index(idx);
                                        paint_icon(
                                            ui.painter(),
                                            Rect::from_center_size(
                                                Pos2::new(rect.left() + 17.0, rect.center().y),
                                                Vec2::splat(18.0),
                                            ),
                                            Icon::for_action(&kind),
                                            if selected { pal.accent } else { pal.text_muted },
                                        );
                                        ui.painter().text(
                                            Pos2::new(rect.left() + 34.0, rect.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            ActionKind::type_name_by_index(idx, zh),
                                            FontId::proportional(12.5),
                                            if selected { pal.text } else { pal.text_muted },
                                        );
                                        if st.drafts.contains_key(&idx) {
                                            ui.painter().circle_filled(
                                                Pos2::new(rect.right() - 10.0, rect.center().y),
                                                3.0,
                                                pal.accent,
                                            );
                                        }
                                    }
                                    if resp.clicked() {
                                        st.switch_kind(idx);
                                    }
                                }
                            });
                        });
                });
            });
            ui.add_space(10.0);
            ui.vertical(|ui| {
                let width = ui.available_width();
                ui.set_width(width);
                card(ui, pal, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("action_detail_scroll")
                        .max_height(split_inner_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            padded_scroll_content(ui, 12.0, |ui| {
                                render_action_kind_editor(
                                    ui,
                                    st,
                                    cfg,
                                    &user_mod_names,
                                    engine,
                                    pal,
                                    zh,
                                );
                            });
                        });
                });
            });
        });

        if let Some(err) = st.error_banner.clone() {
            ui.add_space(8.0);
            banner(ui, pal, BannerKind::Error, &err);
        }
        if let Some(msg) = st.confirm_message.clone() {
            ui.add_space(8.0);
            let target_w = ui.available_width();
            egui::Frame::none()
                .fill(pal.warning_soft)
                .rounding(10.0)
                .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                .show(ui, |ui| {
                    if target_w.is_finite() {
                        ui.set_min_width((target_w - 28.0).max(0.0));
                    }
                    ui.add(egui::Label::new(RichText::new(msg).size(12.5).color(WARNING)).wrap());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if button(
                            ui,
                            pal,
                            if zh { "仍要保存" } else { "Save anyway" },
                            BtnKind::Primary,
                        )
                        .clicked()
                        {
                            st.confirmed_warnings = true;
                            st.confirm_message = None;
                            result = attempt_save(st, cfg, engine, &user_mod_names, zh);
                        }
                        if button(
                            ui,
                            pal,
                            if zh { "返回修改" } else { "Go back" },
                            BtnKind::Secondary,
                        )
                        .clicked()
                        {
                            st.confirm_message = None;
                        }
                    });
                });
        }

        ui.add_space(10.0);
        divider(ui, pal);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let mut enabled = st.node.enabled;
            if checkbox(
                ui,
                pal,
                &mut enabled,
                if zh { "启用此动作" } else { "Enabled" },
            ) {
                st.node.enabled = enabled;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, pal, if zh { "保存" } else { "Save" }, BtnKind::Primary).clicked() {
                    result = attempt_save(st, cfg, engine, &user_mod_names, zh);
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
                    st.cleanup(engine);
                    result = Some(None);
                }
            });
        });
        result
    });
    // 点遮罩不关闭编辑器（防误丢编辑内容），仅 Esc/X/取消关闭。
    result
}

fn attempt_save(
    st: &mut ActionEditorState,
    cfg: &AppConfig,
    engine: &KeyManagerEngine,
    user_mod_names: &[String],
    zh: bool,
) -> Option<Option<ActionNode>> {
    match validate_action(&st.node, cfg, st.in_menu, zh) {
        Ok(warnings) => {
            if !warnings.is_empty() && !st.confirmed_warnings {
                st.confirm_message = Some(warnings.join("\n"));
                st.error_banner = None;
                return None;
            }
            st.cleanup(engine);
            if st.node.name.trim().is_empty() {
                st.node.name = st.node.kind.auto_name(user_mod_names, zh);
            }
            st.node.trigger.long_press_tacts = st.node.trigger.long_press_tacts.clamp(1, 50);
            Some(Some(st.node.clone()))
        }
        Err(msg) => {
            st.error_banner = Some(msg);
            st.confirm_message = None;
            None
        }
    }
}

fn poll_engine_capture_and_recording(
    ctx: &egui::Context,
    st: &mut ActionEditorState,
    engine: &KeyManagerEngine,
) {
    if let Some(target) = st.capture_target {
        // 捕获期间按需重绘（钩子线程写入后由主窗口轮询线程唤醒，这里兜底）
        ctx.request_repaint_after(std::time::Duration::from_millis(120));
        let mut got = None;
        if let Ok(mut est) = engine.state.lock() {
            if let Some(cap) = est.captured_input.take() {
                got = Some(cap);
                est.capture_mode = false;
            }
        }
        if got.is_none() {
            let egui_cap = ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = ev
                    {
                        if *key == egui::Key::Escape {
                            continue;
                        }
                        if let Some(vk) = egui_key_to_vk(*key) {
                            let mut mf = ModifierFlags::default();
                            mf.l_ctrl = modifiers.ctrl;
                            mf.l_alt = modifiers.alt;
                            mf.l_shift = modifiers.shift;
                            mf.l_win = modifiers.command;
                            return Some(crate::win_engine::CapturedInput {
                                key: InputKey::VirtualKey(vk),
                                modifiers: mf,
                                extended: false,
                            });
                        }
                    }
                }
                None
            });
            if egui_cap.is_some() {
                got = egui_cap;
                if let Ok(mut est) = engine.state.lock() {
                    est.capture_mode = false;
                }
            }
        }
        if let Some(cap) = got {
            match target {
                CaptureTarget::TriggerPrimary => {
                    st.node.trigger.key = Some(cap.key);
                    st.node.trigger.modifiers = cap.modifiers;
                    st.node.trigger.extended = cap.extended;
                }
                CaptureTarget::TriggerSecond => {
                    st.node.trigger.second_press = Some(cap.key);
                }
                CaptureTarget::ComboTarget => {
                    if let ActionKind::KeyCombination {
                        key,
                        modifiers,
                        extended,
                        ..
                    } = &mut st.node.kind
                    {
                        *key = Some(cap.key);
                        *modifiers = cap.modifiers;
                        *extended = cap.extended;
                    }
                }
            }
            st.capture_target = None;
            st.error_banner = None;
            st.confirmed_warnings = false;
        }
    }

    // 宏录制步骤流入 KeySequence；录制中保持低频重绘同步计数
    let recording = engine
        .state
        .lock()
        .map(|s| s.record_settings.active)
        .unwrap_or(false);
    if recording {
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }
    if let ActionKind::KeySequence { steps, .. } = &mut st.node.kind {
        if let Ok(mut est) = engine.state.lock() {
            if !est.recorded_steps.is_empty() {
                steps.append(&mut est.recorded_steps);
            }
        }
    }
}

// ================================================================ 校验

/// 校验动作；Ok(warnings) 中 warnings 非空时需用户确认后保存。
pub fn validate_action(
    node: &ActionNode,
    cfg: &AppConfig,
    in_menu: bool,
    zh: bool,
) -> Result<Vec<String>, String> {
    let err = |zh_msg: &str, en_msg: &str| -> String {
        if zh {
            zh_msg.into()
        } else {
            en_msg.into()
        }
    };
    let mut warnings: Vec<String> = Vec::new();

    // 触发键必填规则：根级动作必填；菜单内子项可选；分隔符不进编辑器。
    if !in_menu && node.trigger.key.is_none() {
        return Err(err(
            "请先定义触发按键或鼠标按钮（根级动作必须有触发键；菜单内子项可不填）。",
            "Define a trigger key or mouse button (required for root actions).",
        ));
    }
    if node.trigger.second_press.is_some() && node.trigger.key.is_none() {
        return Err(err(
            "已设置二次按键，但主触发键为空。",
            "Second press is set but the primary trigger is empty.",
        ));
    }
    if node.trigger.long_press {
        if let Some(k) = node.trigger.key {
            if k.is_mouse_wheel() {
                return Err(err(
                    "不能为鼠标滚轮旋转分配长按动作。",
                    "You cannot assign a long press to mouse wheel rotation.",
                ));
            }
            if k.is_standard_modifier() {
                return Err(err(
                    "不能为修饰键 (Alt, Ctrl, Shift, Win) 分配长按动作。",
                    "It is not allowed to assign a long press to modifier keys.",
                ));
            }
        }
        if !(1..=50).contains(&node.trigger.long_press_tacts) {
            return Err(err(
                "长按拍数须在 1~50 之间。",
                "Long press tacts must be within 1..=50.",
            ));
        }
    }
    if node.trigger.second_press.is_some() {
        if let Some(k) = node.trigger.key {
            if k.is_standard_modifier() {
                return Err(err(
                    "不能在修饰键 (Alt, Ctrl, Shift, Win) 之后使用二次按键。",
                    "You cannot use second press after modifier keys.",
                ));
            }
        }
    }

    match &node.kind {
        ActionKind::KeyBlocking { .. } => {
            if node.trigger.second_press.is_some() {
                return Err(err(
                    "不能屏蔽二次按键序列。",
                    "Cannot block a sequence of presses.",
                ));
            }
            if node.trigger.key.is_none() {
                return Err(err(
                    "请先定义需要屏蔽的按键或鼠标按钮。",
                    "The key to be blocked is not defined.",
                ));
            }
        }
        ActionKind::KeyCombination {
            key,
            modifiers,
            direct_global_remap,
            ..
        } => {
            let Some(target) = key else {
                return Err(err(
                    "请定义要模拟按下的目标按键或组合键。",
                    "Define the target key, mouse button or combination.",
                ));
            };
            if *direct_global_remap && node.trigger.key.map_or(false, |k| k.is_mouse_wheel()) {
                return Err(err(
                    "不能为鼠标滚轮旋转设置直接全局替换。",
                    "Cannot define a direct replacement for mouse wheel rotation.",
                ));
            }
            if node.trigger.key == Some(*target) && node.trigger.modifiers == *modifiers {
                warnings.push(err(
                    "目标组合键与触发键完全相同，可能造成按键循环。",
                    "Target combination equals the trigger; this may loop.",
                ));
            }
        }
        ActionKind::KeySequence { steps, .. } => {
            if steps.is_empty() {
                return Err(err(
                    "按键序列为空，请至少添加一个步骤或录制按键。",
                    "Key sequence has not been defined.",
                ));
            }
        }
        ActionKind::TypeText { text } | ActionKind::PasteText { text, .. } => {
            if text.trim().is_empty() {
                return Err(err("文本内容不能为空。", "Text cannot be empty."));
            }
        }
        ActionKind::LaunchProgram { path, .. } => {
            if path.trim().is_empty() {
                return Err(err(
                    "请指定要打开的程序、文件或文件夹路径。",
                    "Please specify the application, file, or folder to launch.",
                ));
            }
        }
        ActionKind::OpenWebPage { url, .. } => {
            let u = url.trim();
            let bare = u
                .strip_prefix("https://")
                .or_else(|| u.strip_prefix("http://"))
                .unwrap_or(u);
            if u.is_empty() || bare.trim().is_empty() {
                return Err(err("请填写要打开的网址。", "Please enter a URL."));
            }
            if !bare.contains('.') && !bare.contains("%km_") && !bare.starts_with("localhost") {
                warnings.push(err(
                    "网址似乎不完整（缺少域名后缀），确认保存吗？",
                    "The URL looks incomplete (no domain suffix). Save anyway?",
                ));
            }
        }
        ActionKind::CreateEmail { to, cc, bcc, .. } => {
            if to.trim().is_empty() {
                return Err(err("请填写收件人邮箱。", "Please enter a recipient."));
            }
            for (label, field) in [("To", to), ("Cc", cc), ("Bcc", bcc)] {
                for addr in field.split([',', ';']) {
                    let addr = addr.trim();
                    if addr.is_empty() || addr.contains("%km_") {
                        continue;
                    }
                    let valid = match addr.split_once('@') {
                        Some((local, domain)) => {
                            !local.is_empty() && domain.contains('.') && !domain.starts_with('.')
                        }
                        None => false,
                    };
                    if !valid {
                        return Err(if zh {
                            format!("{label} 中的邮箱地址“{addr}”格式不正确。")
                        } else {
                            format!("Invalid email address \"{addr}\" in {label}.")
                        });
                    }
                }
            }
        }
        ActionKind::MakeScreenshot {
            save_to_clipboard,
            save_to_file,
            ask_path,
            folder,
            resize_enabled,
            resize_w,
            resize_h,
            ..
        } => {
            if !save_to_clipboard && !save_to_file {
                return Err(err(
                    "截图至少需要一个保存目标（剪贴板或文件）。",
                    "Choose at least one screenshot destination (clipboard or file).",
                ));
            }
            if *save_to_file && !ask_path && folder.trim().is_empty() {
                return Err(err(
                    "已选择保存到文件，请填写保存目录，或开启“执行时询问路径”。",
                    "Enter a folder for screenshot files, or enable ask-path.",
                ));
            }
            if *resize_enabled && (*resize_w < 16 || *resize_h < 16) {
                return Err(err(
                    "缩放尺寸不能小于 16 像素。",
                    "Resize dimensions must be at least 16 px.",
                ));
            }
        }
        ActionKind::ExtendedClipboard { slot, .. } => {
            if *slot >= EXTENDED_CLIPBOARD_SLOTS {
                return Err(err(
                    "扩展剪贴板槽位超出范围。",
                    "Clipboard slot out of range.",
                ));
            }
        }
        ActionKind::KeyManagerControl { control } => {
            if let KmControlKind::SelectProfile(name) = control {
                if name.trim().is_empty() || !cfg.profiles.iter().any(|p| p.name == *name) {
                    return Err(err(
                        "请选择一个存在的配置文件。",
                        "Select an existing profile.",
                    ));
                }
            }
        }
        _ => {}
    }

    // 全局左键重映射警告
    if node.trigger.key == Some(InputKey::MouseLeft)
        && node.trigger.modifiers.is_empty()
        && node.trigger.second_press.is_none()
        && !node.trigger.long_press
        && node.condition.scope == ExceptionScope::Everywhere
        && matches!(
            node.kind,
            ActionKind::KeyCombination { .. } | ActionKind::KeyBlocking { .. }
        )
    {
        warnings.push(err(
            "警告：正在全局重映射鼠标左键，可能失去鼠标点击控制！建议在“生效范围”中指定例外程序。",
            "Warning: remapping the left mouse button globally risks losing pointer control.",
        ));
    }

    // 重复触发键冲突（同配置内、启用中、范围重叠）
    if node.enabled && node.trigger.key.is_some() {
        let mut stack: Vec<&ActionNode> = cfg.active_profile().items.iter().collect();
        while let Some(other) = stack.pop() {
            for c in &other.children {
                stack.push(c);
            }
            if other.id == node.id || !other.enabled || other.kind.is_separator() {
                continue;
            }
            let same_trigger = other.trigger.key == node.trigger.key
                && other.trigger.modifiers == node.trigger.modifiers
                && other.trigger.second_press == node.trigger.second_press
                && other.trigger.long_press == node.trigger.long_press;
            if !same_trigger {
                continue;
            }
            let scope_overlap = other.condition.scope == ExceptionScope::Everywhere
                || node.condition.scope == ExceptionScope::Everywhere
                || other.condition.scope == node.condition.scope;
            if scope_overlap {
                warnings.push(if zh {
                    format!(
                        "触发键与已有动作“{}”冲突，两者范围重叠，可能只有一个会生效。",
                        other.name
                    )
                } else {
                    format!(
                        "Trigger conflicts with existing action \"{}\" (overlapping scope).",
                        other.name
                    )
                });
                break;
            }
        }
    }

    Ok(warnings)
}

// ================================================================ 触发器卡片

fn chip_toggle(ui: &mut Ui, pal: &Palette, label: &str, on: bool) -> bool {
    let font = FontId::proportional(12.0);
    let w = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), pal.text)
        .size()
        .x
        + 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if on {
            ui.painter().rect_filled(rect, 13.0, pal.active_bg);
            ui.painter()
                .rect_stroke(rect, 13.0, Stroke::new(1.0_f32, pal.accent));
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 13.0, pal.hover);
        } else {
            ui.painter()
                .rect_stroke(rect, 13.0, Stroke::new(1.0_f32, pal.control_border));
        }
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font,
            if on { pal.accent } else { pal.text_muted },
        );
    }
    resp.clicked()
}

fn modifier_chips(
    ui: &mut Ui,
    pal: &Palette,
    mods: &mut ModifierFlags,
    user_mod_names: &[String],
    zh: bool,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(if zh { "修饰键" } else { "Modifiers" })
                .size(12.5)
                .color(pal.text_muted),
        );
        let toggle = |ui: &mut Ui, label: &str, field: &mut bool| {
            if chip_toggle(ui, pal, label, *field) {
                *field = !*field;
            }
        };
        toggle(ui, "LCtrl", &mut mods.l_ctrl);
        toggle(ui, "RCtrl", &mut mods.r_ctrl);
        toggle(ui, "LAlt", &mut mods.l_alt);
        toggle(ui, "RAlt", &mut mods.r_alt);
        toggle(ui, "LShift", &mut mods.l_shift);
        toggle(ui, "RShift", &mut mods.r_shift);
        toggle(ui, "LWin", &mut mods.l_win);
        toggle(ui, "RWin", &mut mods.r_win);
        for (i, uname) in user_mod_names.iter().enumerate() {
            let defined = !uname.starts_with("Mod") || (mods.user_mods & (1 << i)) != 0;
            if defined {
                let on = (mods.user_mods & (1 << i)) != 0;
                if chip_toggle(ui, pal, uname, on) {
                    if on {
                        mods.user_mods &= !(1 << i);
                    } else {
                        mods.user_mods |= 1 << i;
                    }
                }
            }
        }
    });
}

fn capture_button(ui: &mut Ui, pal: &Palette, label: String, capturing: bool, width: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, CTRL_HEIGHT), Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, border, fg) = if capturing {
            (pal.accent, pal.accent, Color32::WHITE)
        } else if resp.hovered() {
            (pal.hover, pal.control_border, pal.text)
        } else {
            (pal.input, pal.control_border, pal.text)
        };
        ui.painter()
            .rect(rect, CTRL_RADIUS, fill, Stroke::new(1.0_f32, border));
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            &label,
            FontId::proportional(13.0),
            fg,
        );
    }
    resp.clicked()
}

fn start_capture(st: &mut ActionEditorState, engine: &KeyManagerEngine, target: CaptureTarget) {
    if st.capture_target == Some(target) {
        st.capture_target = None;
        if let Ok(mut est) = engine.state.lock() {
            est.capture_mode = false;
            est.captured_input = None;
        }
        return;
    }
    st.capture_target = Some(target);
    if let Ok(mut est) = engine.state.lock() {
        est.captured_input = None;
        est.capture_mode = true;
    }
}

fn key_pick_dropdown(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    current: &mut Option<InputKey>,
    zh: bool,
) {
    egui::ComboBox::from_id_salt(id_salt)
        .width(78.0)
        .selected_text(
            RichText::new(if zh { "选键" } else { "Pick" })
                .size(12.5)
                .color(pal.text_muted),
        )
        .show_ui(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(280.0)
                .show(ui, |ui| {
                    for k in all_selectable_keys() {
                        if ui
                            .selectable_label(*current == Some(k), k.display_name())
                            .clicked()
                        {
                            *current = Some(k);
                        }
                    }
                });
        });
}

fn render_trigger_card(
    ui: &mut Ui,
    st: &mut ActionEditorState,
    user_mod_names: &[String],
    engine: &KeyManagerEngine,
    pal: &Palette,
    zh: bool,
) {
    card_compact(ui, pal, |ui| {
        let primary_w = (ui.available_width() * 0.30).clamp(185.0, 248.0);
        ui.horizontal_top(|ui| {
            // 主触发键
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(if zh {
                        "触发按键 / 鼠标按钮 / 组合键"
                    } else {
                        "Trigger key, mouse button or combination"
                    })
                    .size(12.5)
                    .strong()
                    .color(pal.text_muted),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let capturing = st.capture_target == Some(CaptureTarget::TriggerPrimary);
                    let text = if capturing {
                        if zh {
                            "请按下按键或鼠标按钮…".into()
                        } else {
                            "Press a key or mouse button…".into()
                        }
                    } else if st.node.trigger.key.is_some() {
                        st.node.trigger.display_summary(user_mod_names)
                    } else if zh {
                        "点击录入触发键".into()
                    } else {
                        "Click to define".into()
                    };
                    if capture_button(ui, pal, text, capturing, primary_w) {
                        start_capture(st, engine, CaptureTarget::TriggerPrimary);
                    }
                    let mut key = st.node.trigger.key;
                    key_pick_dropdown(ui, pal, "trig_pick_combo", &mut key, zh);
                    if key != st.node.trigger.key {
                        st.node.trigger.key = key;
                        st.confirmed_warnings = false;
                    }
                    if icon_button(
                        ui,
                        pal,
                        Icon::Close,
                        st.node.trigger.key.is_some(),
                        false,
                        if zh {
                            "清除触发键"
                        } else {
                            "Clear trigger"
                        },
                    )
                    .clicked()
                    {
                        st.node.trigger.key = None;
                        st.node.trigger.modifiers = ModifierFlags::default();
                        st.node.trigger.second_press = None;
                        st.node.trigger.long_press = false;
                    }
                });
            });
            ui.add_space(14.0);
            // 二次按键
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(if zh { "二次按键" } else { "Second press" })
                        .size(12.5)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let capturing = st.capture_target == Some(CaptureTarget::TriggerSecond);
                    let text = if capturing {
                        if zh {
                            "请按键…".into()
                        } else {
                            "Press…".into()
                        }
                    } else if let Some(k) = st.node.trigger.second_press {
                        k.display_name()
                    } else if zh {
                        "无".into()
                    } else {
                        "None".into()
                    };
                    if capture_button(ui, pal, text, capturing, 104.0) {
                        start_capture(st, engine, CaptureTarget::TriggerSecond);
                    }
                    if icon_button(
                        ui,
                        pal,
                        Icon::Close,
                        st.node.trigger.second_press.is_some(),
                        false,
                        if zh {
                            "清除二次按键"
                        } else {
                            "Clear second press"
                        },
                    )
                    .clicked()
                    {
                        st.node.trigger.second_press = None;
                    }
                });
            });
            ui.add_space(14.0);
            // 长按
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(if zh { "长按触发" } else { "Long press" })
                        .size(12.5)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let mut lp = st.node.trigger.long_press;
                    if switch(ui, pal, &mut lp).changed() {
                        st.node.trigger.long_press = lp;
                    }
                    if lp {
                        let mut tacts = st.node.trigger.long_press_tacts;
                        number_input(
                            ui,
                            pal,
                            &mut tacts,
                            1..=50,
                            if zh { " 拍" } else { " tacts" },
                        );
                        st.node.trigger.long_press_tacts = tacts.clamp(1, 50);
                    }
                });
            });
        });
        ui.add_space(8.0);
        let mut mods = st.node.trigger.modifiers;
        modifier_chips(ui, pal, &mut mods, user_mod_names, zh);
        if mods != st.node.trigger.modifiers {
            st.node.trigger.modifiers = mods;
            st.confirmed_warnings = false;
        }
    });
}

// ================================================================ 生效条件卡片

fn tristate_chip(ui: &mut Ui, pal: &Palette, label: &str, state: &mut TriState, zh: bool) {
    let (badge, color) = match (*state, zh) {
        (TriState::Ignore, true) => ("忽略", pal.text_hint),
        (TriState::On, true) => ("开", pal.success_text),
        (TriState::Off, true) => ("关", DANGER),
        (TriState::Ignore, false) => ("Any", pal.text_hint),
        (TriState::On, false) => ("On", pal.success_text),
        (TriState::Off, false) => ("Off", DANGER),
    };
    if chip_toggle(
        ui,
        pal,
        &format!("{label}: {badge}"),
        *state != TriState::Ignore,
    ) {
        *state = match *state {
            TriState::Ignore => TriState::On,
            TriState::On => TriState::Off,
            TriState::Off => TriState::Ignore,
        };
    }
    let _ = color;
}

fn render_condition_card(
    ui: &mut Ui,
    st: &mut ActionEditorState,
    cfg: &AppConfig,
    pal: &Palette,
    zh: bool,
) {
    card_compact(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if zh { "生效范围" } else { "Applies" })
                    .size(12.5)
                    .strong()
                    .color(pal.text_muted),
            );
            let scope_label = cfg.exception_name(&st.node.condition.scope, zh);
            let dangling = matches!(st.node.condition.scope, ExceptionScope::Exception(id)
                if !cfg.exceptions.iter().any(|e| e.id == id));
            egui::ComboBox::from_id_salt("cond_scope_combo")
                .width(190.0)
                .selected_text(RichText::new(scope_label).size(12.5).color(if dangling {
                    DANGER
                } else {
                    pal.text
                }))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut st.node.condition.scope,
                        ExceptionScope::Everywhere,
                        if zh { "所有程序" } else { "Everywhere" },
                    );
                    for ex in &cfg.exceptions {
                        ui.selectable_value(
                            &mut st.node.condition.scope,
                            ExceptionScope::Exception(ex.id),
                            &ex.name,
                        );
                    }
                });
            if icon_button(
                ui,
                pal,
                Icon::Plus,
                true,
                false,
                if zh {
                    "新建例外规则"
                } else {
                    "New exception"
                },
            )
            .clicked()
            {
                st.request_add_exception = true;
            }
            let sel_ex_id = match st.node.condition.scope {
                ExceptionScope::Exception(id) => Some(id),
                ExceptionScope::Everywhere => None,
            };
            if icon_button(
                ui,
                pal,
                Icon::Pencil,
                sel_ex_id.is_some() && !dangling,
                false,
                if zh {
                    "编辑例外规则"
                } else {
                    "Edit exception"
                },
            )
            .clicked()
            {
                st.request_edit_exception = sel_ex_id;
            }
            if icon_button(
                ui,
                pal,
                Icon::Trash,
                sel_ex_id.is_some() && !dangling,
                false,
                if zh {
                    "删除例外规则"
                } else {
                    "Delete exception"
                },
            )
            .clicked()
            {
                st.request_delete_exception = sel_ex_id;
            }

            ui.add_space(14.0);
            ui.label(
                RichText::new(if zh { "键盘布局" } else { "Layout" })
                    .size(12.5)
                    .color(pal.text_muted),
            );
            let layouts: Vec<(String, String)> = vec![
                (
                    String::new(),
                    if zh {
                        "任意布局".into()
                    } else {
                        "Any layout".into()
                    },
                ),
                ("0409".into(), "EN-US (0409)".into()),
                ("0804".into(), "ZH-CN (0804)".into()),
                ("0419".into(), "RU (0419)".into()),
                ("0407".into(), "DE (0407)".into()),
                ("0411".into(), "JA (0411)".into()),
            ];
            let mut layout = st.node.condition.keyboard_layout.clone();
            if dropdown(ui, pal, "cond_layout_combo", &mut layout, &layouts, 136.0) {
                st.node.condition.keyboard_layout = layout;
            }
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(if zh { "状态条件" } else { "State" })
                    .size(12.5)
                    .color(pal.text_muted),
            );
            let mut caps = st.node.condition.caps_lock;
            tristate_chip(ui, pal, "Caps", &mut caps, zh);
            st.node.condition.caps_lock = caps;
            let mut num = st.node.condition.num_lock;
            tristate_chip(ui, pal, "Num", &mut num, zh);
            st.node.condition.num_lock = num;
            let mut scroll = st.node.condition.scroll_lock;
            tristate_chip(ui, pal, "Scroll", &mut scroll, zh);
            st.node.condition.scroll_lock = scroll;

            let (txt, on) = match (st.node.condition.fullscreen, zh) {
                (ScreenModeCondition::Ignore, true) => ("全屏: 忽略", false),
                (ScreenModeCondition::Fullscreen, true) => ("仅全屏", true),
                (ScreenModeCondition::Windowed, true) => ("仅窗口", true),
                (ScreenModeCondition::Ignore, false) => ("Screen: Any", false),
                (ScreenModeCondition::Fullscreen, false) => ("Fullscreen only", true),
                (ScreenModeCondition::Windowed, false) => ("Windowed only", true),
            };
            if chip_toggle(ui, pal, txt, on) {
                st.node.condition.fullscreen = match st.node.condition.fullscreen {
                    ScreenModeCondition::Ignore => ScreenModeCondition::Fullscreen,
                    ScreenModeCondition::Fullscreen => ScreenModeCondition::Windowed,
                    ScreenModeCondition::Windowed => ScreenModeCondition::Ignore,
                };
            }
        });
        if matches!(st.node.condition.scope, ExceptionScope::Exception(id)
            if !cfg.exceptions.iter().any(|e| e.id == id))
        {
            ui.add_space(8.0);
            ui.label(
                RichText::new(if zh {
                    "引用的例外规则已被删除，该动作当前不会生效。请选择其它范围或新建规则。"
                } else {
                    "The referenced exception was deleted; this action will not fire. Pick another scope."
                })
                .size(12.0)
                .color(DANGER),
            );
        }
    });
}

// ================================================================ 名称行

fn render_name_row(ui: &mut Ui, st: &mut ActionEditorState, pal: &Palette, zh: bool) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh { "名称" } else { "Name" })
                .size(12.5)
                .strong()
                .color(pal.text_muted),
        );
        let auto_label = if zh { "自动命名" } else { "Autoname" };
        let auto_w = if zh { 92.0 } else { 98.0 };
        let mut name = st.node.name.clone();
        let width = (ui.available_width() - auto_w - 8.0).max(160.0);
        let resp = text_input_enabled(ui, pal, &mut name, "", width, !st.node.auto_name);
        if resp.changed() {
            st.node.name = name;
        }
        ui.add_space(8.0);
        let mut auto = st.node.auto_name;
        if checkbox(ui, pal, &mut auto, auto_label) {
            st.node.auto_name = auto;
        }
    });
    ui.add_space(12.0);
}

// ================================================================ 13 类参数编辑

fn render_action_kind_editor(
    ui: &mut Ui,
    st: &mut ActionEditorState,
    cfg: &AppConfig,
    user_mod_names: &[String],
    engine: &KeyManagerEngine,
    pal: &Palette,
    zh: bool,
) {
    let kind_idx = st.node.kind.type_index();
    ui.horizontal(|ui| {
        super::icons::icon(ui, Icon::for_action(&st.node.kind), 20.0, pal.accent);
        ui.add_space(6.0);
        ui.label(
            RichText::new(ActionKind::type_name_by_index(kind_idx, zh))
                .size(15.0)
                .strong()
                .color(pal.text),
        );
    });
    ui.add_space(12.0);

    if !matches!(st.node.kind, ActionKind::KeyBlocking { .. }) {
        render_name_row(ui, st, pal, zh);
    }

    // 先把 kind 取出，避免参数编辑时与 st 的其它字段借用冲突
    let mut kind = std::mem::replace(&mut st.node.kind, ActionKind::MenuSeparator);
    match &mut kind {
        ActionKind::PopupMenu {
            focus_menu,
            position,
        } => {
            let mut focus = *focus_menu;
            switch_row(
                ui,
                pal,
                if zh {
                    "将键盘焦点移至弹出菜单"
                } else {
                    "Move keyboard focus to the menu"
                },
                Some(if zh {
                    "开启后可用方向键与助记键操作菜单"
                } else {
                    "Enables arrow-key and mnemonic navigation"
                }),
                &mut focus,
            );
            *focus_menu = focus;
            divider(ui, pal);
            ui.add_space(10.0);
            section_title(
                ui,
                pal,
                if zh {
                    "菜单显示位置"
                } else {
                    "Menu position"
                },
            );
            let mut mode = match position {
                MenuPosition::AtCaret { .. } => 0usize,
                MenuPosition::AtMouse { .. } => 1,
                MenuPosition::Exact { .. } => 2,
            };
            let prev = mode;
            radio_row(
                ui,
                pal,
                &mut mode,
                0,
                if zh {
                    "文本光标处"
                } else {
                    "At text caret"
                },
                Some(if zh {
                    "无光标时回退到鼠标位置"
                } else {
                    "Falls back to mouse position"
                }),
            );
            radio_row(
                ui,
                pal,
                &mut mode,
                1,
                if zh {
                    "鼠标光标附近"
                } else {
                    "At mouse cursor"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut mode,
                2,
                if zh {
                    "精确屏幕坐标"
                } else {
                    "Exact screen coordinates"
                },
                None,
            );
            if mode != prev {
                *position = match mode {
                    0 => MenuPosition::AtCaret { dx: 0, dy: 0 },
                    2 => MenuPosition::Exact { x: 400, y: 300 },
                    _ => MenuPosition::AtMouse { dx: 0, dy: 0 },
                };
            }
            ui.add_space(8.0);
            match position {
                MenuPosition::AtCaret { dx, dy } | MenuPosition::AtMouse { dx, dy } => {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if zh { "左右偏移" } else { "Shift X" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        number_input(ui, pal, dx, -32000..=32000, " px");
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(if zh { "上下偏移" } else { "Shift Y" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        number_input(ui, pal, dy, -32000..=32000, " px");
                    });
                }
                MenuPosition::Exact { x, y } => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("X").size(12.5).color(pal.text_muted));
                        number_input(ui, pal, x, -32000..=32000, " px");
                        ui.add_space(12.0);
                        ui.label(RichText::new("Y").size(12.5).color(pal.text_muted));
                        number_input(ui, pal, y, -32000..=32000, " px");
                    });
                }
            }
            ui.add_space(10.0);
            ui.label(
                RichText::new(if zh {
                    "提示：在子项名称的字符前加 & 可设定助记键，例如“粘贴日期 (&D)”在菜单打开时按 D 触发。"
                } else {
                    "Tip: put & before a character in item names for a mnemonic, e.g. Paste &date."
                })
                .size(12.0)
                .color(pal.text_hint),
            );
        }

        ActionKind::KeyCombination {
            key,
            modifiers,
            extended,
            direct_global_remap,
        } => {
            ui.label(
                RichText::new(if zh {
                    "要发送的目标按键、鼠标按钮或组合键"
                } else {
                    "Target key, mouse button or combination to send"
                })
                .size(12.5)
                .strong()
                .color(pal.text_muted),
            );
            ui.add_space(6.0);
            let capturing = st.capture_target == Some(CaptureTarget::ComboTarget);
            let txt = if capturing {
                if zh {
                    "请按下按键或鼠标按钮…".into()
                } else {
                    "Press a key or mouse button…".into()
                }
            } else if let Some(k) = key {
                let m = modifiers.format_with_user_names(user_mod_names);
                if m.is_empty() {
                    k.display_name()
                } else {
                    format!("{m} + {}", k.display_name())
                }
            } else if zh {
                "点击录入目标按键".into()
            } else {
                "Click to define".into()
            };
            let width = ui.available_width();
            if capture_button(ui, pal, txt, capturing, width) {
                start_capture(st, engine, CaptureTarget::ComboTarget);
            }
            ui.add_space(12.0);
            section_title(
                ui,
                pal,
                if zh {
                    "手动指定（物理键盘缺失该键时）"
                } else {
                    "Define manually (physically missing key)"
                },
            );
            ui.horizontal(|ui| {
                let mut k = *key;
                key_pick_dropdown(ui, pal, "combo_missing_key", &mut k, zh);
                if k != *key {
                    *key = k;
                }
                if let Some(k) = key {
                    badge(ui, pal, &k.display_name(), pal.text_muted, pal.key_bg);
                }
                let mut ext = *extended;
                if checkbox(
                    ui,
                    pal,
                    &mut ext,
                    if zh { "扩展键" } else { "Extended key" },
                ) {
                    *extended = ext;
                }
            });
            ui.add_space(8.0);
            let mut mods = *modifiers;
            modifier_chips(ui, pal, &mut mods, user_mod_names, zh);
            *modifiers = mods;
            ui.add_space(10.0);
            divider(ui, pal);
            ui.add_space(8.0);
            let mut direct = *direct_global_remap;
            switch_row(
                ui,
                pal,
                if zh {
                    "直接全局替换"
                } else {
                    "Direct global replacement"
                },
                Some(if zh {
                    "忽略当前修饰键状态，按下原键始终视作新按键"
                } else {
                    "Remap regardless of modifier state"
                }),
                &mut direct,
            );
            *direct_global_remap = direct;
        }

        ActionKind::KeyBlocking { full_block } => {
            let mut full = *full_block;
            radio_row(
                ui,
                pal,
                &mut full,
                false,
                if zh {
                    "仅屏蔽所选组合"
                } else {
                    "Block only the selected combination"
                },
                Some(if zh {
                    "只屏蔽触发器中定义的原始按键、鼠标按钮或精确组合键"
                } else {
                    "Blocks only the exact key/button/combination from the trigger"
                }),
            );
            radio_row(
                ui,
                pal,
                &mut full,
                true,
                if zh { "完全屏蔽" } else { "Full blocking" },
                Some(if zh {
                    "即使配合任意修饰键按下也一并屏蔽"
                } else {
                    "Blocked even when pressed with any modifiers"
                }),
            );
            *full_block = full;
        }

        ActionKind::KeySequence {
            steps,
            return_cursor,
        } => {
            render_sequence_editor(ui, st, cfg, engine, pal, zh, steps, return_cursor);
        }

        ActionKind::TypeText { text } => {
            render_text_editor(ui, st, pal, zh, text, true);
        }

        ActionKind::PasteText { format, text } => {
            let mut fmt = *format;
            setting_row(
                ui,
                pal,
                if zh { "文本格式" } else { "Text format" },
                None,
                |ui| {
                    segmented(
                        ui,
                        pal,
                        &mut fmt,
                        &[
                            (
                                PasteFormat::PlainText,
                                if zh { "纯文本" } else { "Plain text" },
                            ),
                            (
                                PasteFormat::RtfText,
                                if zh { "富文本 RTF" } else { "RTF text" },
                            ),
                        ],
                    );
                },
            );
            *format = fmt;
            ui.add_space(8.0);
            render_text_editor(ui, st, pal, zh, text, false);
        }

        ActionKind::LaunchProgram {
            path,
            params,
            show_mode,
        } => {
            ui.label(
                RichText::new(if zh {
                    "程序、文件或文件夹路径"
                } else {
                    "Path to program, file or folder"
                })
                .size(12.5)
                .strong()
                .color(pal.text_muted),
            );
            ui.add_space(6.0);
            let mut p = path.clone();
            let width = ui.available_width();
            let resp = text_input(
                ui,
                pal,
                &mut p,
                if zh {
                    "例如 C:\\Windows\\notepad.exe"
                } else {
                    "e.g. C:\\Windows\\notepad.exe"
                },
                width,
            );
            if resp.changed() {
                *path = p;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if button(
                    ui,
                    pal,
                    if zh { "选择文件…" } else { "File…" },
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    if let Some(f) = rfd::FileDialog::new().pick_file() {
                        *path = f.display().to_string();
                    }
                }
                if button(
                    ui,
                    pal,
                    if zh {
                        "选择文件夹…"
                    } else {
                        "Folder…"
                    },
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                        *path = d.display().to_string();
                    }
                }
            });
            ui.add_space(12.0);
            ui.label(
                RichText::new(if zh { "命令行参数" } else { "Parameters" })
                    .size(12.5)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(6.0);
            let mut pa = params.clone();
            let width = ui.available_width();
            let resp = text_input(ui, pal, &mut pa, "", width);
            if resp.changed() {
                *params = pa;
            }
            ui.add_space(12.0);
            show_mode_row(ui, pal, show_mode, "launch_sw_combo", zh);
        }

        ActionKind::OpenWebPage { url, show_mode } => {
            ui.label(
                RichText::new(if zh { "网站地址" } else { "Site address" })
                    .size(12.5)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(6.0);
            let mut u = url.clone();
            let width = ui.available_width();
            let resp = text_input(ui, pal, &mut u, "https://", width);
            if resp.changed() {
                *url = u;
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(if zh {
                    "支持 %km_seltext / %km_cbtext 模板，把选中文本或剪贴板拼进网址。"
                } else {
                    "Supports %km_seltext / %km_cbtext templates."
                })
                .size(12.0)
                .color(pal.text_hint),
            );
            ui.add_space(12.0);
            show_mode_row(ui, pal, show_mode, "web_sw_combo", zh);
        }

        ActionKind::CreateEmail {
            to,
            cc,
            bcc,
            subject,
            body,
        } => {
            for (label, field) in [
                (if zh { "收件人" } else { "To" }, to),
                (if zh { "抄送" } else { "Cc" }, cc),
                (if zh { "密送" } else { "Bcc" }, bcc),
                (if zh { "主题" } else { "Subject" }, subject),
            ] {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [52.0, CTRL_HEIGHT],
                        egui::Label::new(RichText::new(label).size(12.5).color(pal.text_muted)),
                    );
                    ui.add_space(8.0);
                    let mut v = field.clone();
                    let width = ui.available_width();
                    let resp = text_input(ui, pal, &mut v, "", width);
                    if resp.changed() {
                        *field = v;
                    }
                });
                ui.add_space(6.0);
            }
            ui.label(
                RichText::new(if zh { "正文" } else { "Body" })
                    .size(12.5)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(6.0);
            let mut b = body.clone();
            let resp = text_area(ui, pal, &mut b, "", 6, true);
            if resp.changed() {
                *body = b;
            }
        }

        ActionKind::MakeScreenshot {
            source,
            include_frame,
            resize_enabled,
            resize_w,
            resize_h,
            keep_aspect,
            save_to_clipboard,
            save_to_file,
            format,
            quality,
            ask_path,
            folder,
            prefix,
            include_date,
            include_counter,
            counter,
            suffix,
        } => {
            section_title(ui, pal, if zh { "截图区域" } else { "Capture source" });
            let mut src = *source;
            radio_row(
                ui,
                pal,
                &mut src,
                ScreenshotSource::FullScreen,
                if zh { "整个屏幕" } else { "Full screen" },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut src,
                ScreenshotSource::ActiveWindow,
                if zh {
                    "当前活动窗口"
                } else {
                    "Active window"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut src,
                ScreenshotSource::SelectedRegion,
                if zh {
                    "自定义区域"
                } else {
                    "Selected region"
                },
                Some(if zh {
                    "执行时拖拽框选区域"
                } else {
                    "Drag to select at run time"
                }),
            );
            *source = src;
            ui.add_space(6.0);
            let mut frame = *include_frame;
            switch_row(
                ui,
                pal,
                if zh {
                    "包含窗口边框"
                } else {
                    "Include window frame"
                },
                None,
                &mut frame,
            );
            *include_frame = frame;
            divider(ui, pal);
            ui.add_space(10.0);

            section_title(ui, pal, if zh { "缩放" } else { "Resize" });
            let mut resize = *resize_enabled;
            switch_row(
                ui,
                pal,
                if zh { "启用缩放" } else { "Enable resize" },
                None,
                &mut resize,
            );
            *resize_enabled = resize;
            if resize {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if zh { "宽" } else { "Width" })
                            .size(12.5)
                            .color(pal.text_muted),
                    );
                    number_input(ui, pal, resize_w, 16..=16000, " px");
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(if zh { "高" } else { "Height" })
                            .size(12.5)
                            .color(pal.text_muted),
                    );
                    number_input(ui, pal, resize_h, 16..=16000, " px");
                });
                ui.add_space(6.0);
                let mut keep = *keep_aspect;
                if checkbox(
                    ui,
                    pal,
                    &mut keep,
                    if zh {
                        "保持宽高比"
                    } else {
                        "Keep aspect ratio"
                    },
                ) {
                    *keep_aspect = keep;
                }
            }
            divider(ui, pal);
            ui.add_space(10.0);

            section_title(ui, pal, if zh { "保存目标" } else { "Destination" });
            let mut clip = *save_to_clipboard;
            switch_row(
                ui,
                pal,
                if zh {
                    "保存到剪贴板"
                } else {
                    "Save to clipboard"
                },
                None,
                &mut clip,
            );
            *save_to_clipboard = clip;
            divider(ui, pal);
            ui.add_space(6.0);
            let mut file = *save_to_file;
            switch_row(
                ui,
                pal,
                if zh {
                    "保存到文件"
                } else {
                    "Save to file"
                },
                None,
                &mut file,
            );
            *save_to_file = file;
            if file {
                ui.add_space(8.0);
                let mut fmt = *format;
                setting_row(ui, pal, if zh { "格式" } else { "Format" }, None, |ui| {
                    segmented(
                        ui,
                        pal,
                        &mut fmt,
                        &[
                            (ImageFormatKind::Png, "PNG"),
                            (ImageFormatKind::Jpeg, "JPEG"),
                            (ImageFormatKind::Bmp, "BMP"),
                        ],
                    );
                });
                *format = fmt;
                if fmt == ImageFormatKind::Jpeg {
                    let mut q = *quality as u32;
                    setting_row(
                        ui,
                        pal,
                        if zh { "JPEG 质量" } else { "JPEG quality" },
                        None,
                        |ui| {
                            number_input(ui, pal, &mut q, 0..=100, " %");
                            ui.add_space(8.0);
                            slider_u32(ui, pal, &mut q, 0..=100, 140.0);
                        },
                    );
                    *quality = q.min(100) as u8;
                }
                let mut ask = *ask_path;
                switch_row(
                    ui,
                    pal,
                    if zh {
                        "执行时询问保存路径"
                    } else {
                        "Ask for path at run time"
                    },
                    None,
                    &mut ask,
                );
                *ask_path = ask;
                if !ask {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if zh { "保存目录" } else { "Folder" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        let mut f = folder.clone();
                        let width = (ui.available_width() - 110.0).max(160.0);
                        let resp = text_input(ui, pal, &mut f, "", width);
                        if resp.changed() {
                            *folder = f;
                        }
                        if button(
                            ui,
                            pal,
                            if zh { "浏览…" } else { "Browse…" },
                            BtnKind::Secondary,
                        )
                        .clicked()
                        {
                            if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                *folder = d.display().to_string();
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(if zh { "文件名前缀" } else { "Prefix" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        let mut p = prefix.clone();
                        let resp = text_input(ui, pal, &mut p, "", 130.0);
                        if resp.changed() {
                            *prefix = p;
                        }
                        let mut date = *include_date;
                        if checkbox(ui, pal, &mut date, if zh { "含日期" } else { "Date" }) {
                            *include_date = date;
                        }
                        let mut cnt = *include_counter;
                        if checkbox(ui, pal, &mut cnt, if zh { "含编号" } else { "Counter" }) {
                            *include_counter = cnt;
                        }
                        if cnt {
                            number_input(ui, pal, counter, 0..=999999, "");
                        }
                        ui.label(
                            RichText::new(if zh { "后缀" } else { "Suffix" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        let mut s = suffix.clone();
                        let resp = text_input(ui, pal, &mut s, "", 90.0);
                        if resp.changed() {
                            *suffix = s;
                        }
                    });
                }
            }
        }

        ActionKind::SystemCommand { command } => {
            render_system_command_editor(ui, pal, zh, command);
        }

        ActionKind::KeyManagerControl { control } => {
            let mut mode = match control {
                KmControlKind::PauseToggle => 0usize,
                KmControlKind::Pause => 1,
                KmControlKind::Unpause => 2,
                KmControlKind::StopAction => 3,
                KmControlKind::PreviousProfile => 4,
                KmControlKind::NextProfile => 5,
                KmControlKind::SelectProfile(_) => 6,
            };
            let prev = mode;
            radio_row(
                ui,
                pal,
                &mut mode,
                0,
                if zh {
                    "暂停 / 恢复 Dction"
                } else {
                    "Pause / resume Dction"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut mode,
                1,
                if zh {
                    "暂停 Dction"
                } else {
                    "Pause Dction"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut mode,
                2,
                if zh {
                    "恢复 Dction"
                } else {
                    "Resume Dction"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut mode,
                3,
                if zh {
                    "中止当前正在执行的动作"
                } else {
                    "Stop the current action"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut mode,
                4,
                if zh {
                    "切换到上一个配置文件"
                } else {
                    "Previous profile"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut mode,
                5,
                if zh {
                    "切换到下一个配置文件"
                } else {
                    "Next profile"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut mode,
                6,
                if zh {
                    "切换到指定配置文件"
                } else {
                    "Select a specific profile"
                },
                None,
            );
            if mode != prev {
                *control = match mode {
                    0 => KmControlKind::PauseToggle,
                    1 => KmControlKind::Pause,
                    2 => KmControlKind::Unpause,
                    3 => KmControlKind::StopAction,
                    4 => KmControlKind::PreviousProfile,
                    5 => KmControlKind::NextProfile,
                    _ => KmControlKind::SelectProfile(
                        cfg.profiles
                            .first()
                            .map(|p| p.name.clone())
                            .unwrap_or_default(),
                    ),
                };
            }
            if let KmControlKind::SelectProfile(pname) = control {
                ui.add_space(8.0);
                let options: Vec<(String, String)> = cfg
                    .profiles
                    .iter()
                    .map(|p| (p.name.clone(), p.name.clone()))
                    .collect();
                let mut sel = pname.clone();
                if dropdown(ui, pal, "kmctrl_profile_combo", &mut sel, &options, 260.0) {
                    *pname = sel;
                }
            }
        }

        ActionKind::ExtendedClipboard { op, slot } => {
            let mut operation = *op;
            radio_row(
                ui,
                pal,
                &mut operation,
                ExtClipboardOp::CopyTo,
                if zh {
                    "复制到槽位"
                } else {
                    "Copy to slot"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut operation,
                ExtClipboardOp::CutTo,
                if zh { "剪切到槽位" } else { "Cut to slot" },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut operation,
                ExtClipboardOp::PasteFrom,
                if zh {
                    "从槽位粘贴"
                } else {
                    "Paste from slot"
                },
                None,
            );
            *op = operation;
            ui.add_space(10.0);
            section_title(
                ui,
                pal,
                if zh {
                    "剪贴板槽位"
                } else {
                    "Clipboard slot"
                },
            );
            ui.horizontal_wrapped(|ui| {
                for i in 0..EXTENDED_CLIPBOARD_SLOTS {
                    if chip_toggle(ui, pal, &format!("#{}", i + 1), *slot == i) {
                        *slot = i;
                    }
                }
            });
            ui.add_space(12.0);
            ui.label(
                RichText::new(if zh {
                    "当前槽位内容预览"
                } else {
                    "Current slot contents"
                })
                .size(12.5)
                .strong()
                .color(pal.text_muted),
            );
            ui.add_space(6.0);
            let mut preview = cfg
                .extended_clipboard
                .get(*slot)
                .cloned()
                .unwrap_or_default();
            if preview.is_empty() {
                preview = if zh {
                    "（空）".into()
                } else {
                    "(empty)".into()
                };
            }
            text_area(ui, pal, &mut preview, "", 5, false);
        }

        ActionKind::MenuSeparator => {
            ui.label(
                RichText::new(if zh {
                    "菜单分隔线"
                } else {
                    "Menu separator"
                })
                .size(13.0)
                .color(pal.text_muted),
            );
        }
    }
    st.node.kind = kind;
}

fn show_mode_row(ui: &mut Ui, pal: &Palette, show_mode: &mut WindowShowMode, id: &str, zh: bool) {
    let options: Vec<(WindowShowMode, String)> = WindowShowMode::ALL
        .iter()
        .map(|m| (*m, m.label(zh).to_string()))
        .collect();
    let mut mode = *show_mode;
    setting_row(
        ui,
        pal,
        if zh {
            "窗口显示方式"
        } else {
            "Show window"
        },
        None,
        |ui| {
            dropdown(ui, pal, id, &mut mode, &options, 240.0);
        },
    );
    *show_mode = mode;
}

fn render_text_editor(
    ui: &mut Ui,
    st: &mut ActionEditorState,
    pal: &Palette,
    zh: bool,
    text: &mut String,
    allow_key_tokens: bool,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh { "文本内容" } else { "Text" })
                .size(12.5)
                .strong()
                .color(pal.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button(
                if zh {
                    "+ 插入模板"
                } else {
                    "+ Insert template"
                },
                |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(280.0)
                        .show(ui, |ui| {
                            for (label, tok) in preset_templates(zh) {
                                if !allow_key_tokens && tok.starts_with("%km_vk_") {
                                    continue;
                                }
                                if ui.button(format!("{label}  ({tok})")).clicked() {
                                    text.push_str(tok);
                                    ui.close_menu();
                                }
                            }
                        });
                },
            );
        });
    });
    ui.add_space(6.0);
    let mut t = text.clone();
    let resp = text_area(
        ui,
        pal,
        &mut t,
        if zh {
            "输入文本，可混用 %km_ 模板"
        } else {
            "Enter text; %km_ templates supported"
        },
        6,
        true,
    );
    if resp.changed() {
        *text = t;
    }
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh { "展开预览" } else { "Preview" })
                .size(12.5)
                .strong()
                .color(pal.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if button(
                ui,
                pal,
                if zh {
                    "刷新剪贴板"
                } else {
                    "Refresh clipboard"
                },
                BtnKind::Ghost,
            )
            .clicked()
            {
                st.clipboard_preview = get_clipboard_text().unwrap_or_default();
            }
        });
    });
    ui.add_space(6.0);
    // 预览用打开时读到的剪贴板快照，不每帧读系统剪贴板。
    let mut preview = expand_templates(text, &st.clipboard_preview, "<selected text>");
    text_area(ui, pal, &mut preview, "", 4, false);
    ui.add_space(6.0);
    ui.label(
        RichText::new(if zh {
            "预览中的剪贴板内容为打开编辑器时的快照，点“刷新剪贴板”更新；选中文本以占位符显示。"
        } else {
            "Clipboard in preview is a snapshot from when the editor opened; refresh to update."
        })
        .size(11.5)
        .color(pal.text_hint),
    );
}

fn sync_recording_options(st: &ActionEditorState, engine: &KeyManagerEngine) {
    if let Ok(mut est) = engine.state.lock() {
        if est.record_settings.active {
            est.record_settings.pass_through = st.rec_pass_through;
            est.record_settings.record_delays = st.rec_delays;
            est.record_settings.record_mouse = st.rec_mouse;
            est.record_settings.record_cursor_mode = st.rec_cursor_mode;
        }
    }
}

fn render_sequence_editor(
    ui: &mut Ui,
    st: &mut ActionEditorState,
    cfg: &AppConfig,
    engine: &KeyManagerEngine,
    pal: &Palette,
    zh: bool,
    steps: &mut Vec<SequenceStep>,
    return_cursor: &mut bool,
) {
    let is_recording = engine
        .state
        .lock()
        .map(|s| s.record_settings.active)
        .unwrap_or(false);
    let stop_key = vk_name(cfg.options.record_stop_vk);
    let start_key = vk_name(cfg.options.record_start_vk);

    ui.horizontal_wrapped(|ui| {
        let label = if is_recording {
            if zh {
                format!("停止录制（{stop_key}）")
            } else {
                format!("Stop recording ({stop_key})")
            }
        } else if zh {
            format!("开始录制（{start_key}）")
        } else {
            format!("Start recording ({start_key})")
        };
        let kind = if is_recording {
            BtnKind::Danger
        } else {
            BtnKind::Primary
        };
        if button(ui, pal, &label, kind).clicked() {
            if let Ok(mut est) = engine.state.lock() {
                if is_recording {
                    est.record_settings.active = false;
                } else {
                    // 新录制前清残留，避免旧步骤串入
                    est.recorded_steps.clear();
                    est.record_settings.active = true;
                    est.record_settings.pass_through = st.rec_pass_through;
                    est.record_settings.record_delays = st.rec_delays;
                    est.record_settings.record_mouse = st.rec_mouse;
                    est.record_settings.record_cursor_mode = st.rec_cursor_mode;
                    est.last_record_time = None;
                    est.last_record_cursor = None;
                }
            }
        }
        if is_recording {
            let label = if zh {
                format!("录制中 · {} 步", steps.len())
            } else {
                format!("Recording · {} steps", steps.len())
            };
            badge(ui, pal, &label, DANGER, pal.danger_soft);
        }
    });
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        let mut v = st.rec_pass_through;
        if checkbox(
            ui,
            pal,
            &mut v,
            if zh {
                "录制时透传按键"
            } else {
                "Pass through"
            },
        ) {
            st.rec_pass_through = v;
            sync_recording_options(st, engine);
        }
        let mut v = st.rec_delays;
        if checkbox(
            ui,
            pal,
            &mut v,
            if zh { "记录延时" } else { "Record delays" },
        ) {
            st.rec_delays = v;
            sync_recording_options(st, engine);
        }
        let mut v = st.rec_mouse;
        if checkbox(
            ui,
            pal,
            &mut v,
            if zh { "记录鼠标" } else { "Record mouse" },
        ) {
            st.rec_mouse = v;
            sync_recording_options(st, engine);
        }
        let mut rc = *return_cursor;
        if checkbox(
            ui,
            pal,
            &mut rc,
            if zh {
                "执行后归位光标"
            } else {
                "Return cursor after action"
            },
        ) {
            *return_cursor = rc;
        }
    });
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh {
                "记录光标位置"
            } else {
                "Record cursor"
            })
            .size(12.5)
            .color(pal.text_muted),
        );
        let options: Vec<(Option<CursorMoveMode>, String)> = vec![
            (None, if zh { "不记录".into() } else { "Off".into() }),
            (
                Some(CursorMoveMode::Screen),
                if zh {
                    "相对屏幕".into()
                } else {
                    "Screen".into()
                },
            ),
            (
                Some(CursorMoveMode::ActiveWindow),
                if zh {
                    "相对活动窗口".into()
                } else {
                    "Active window".into()
                },
            ),
            (
                Some(CursorMoveMode::RelativeShift),
                if zh {
                    "相对位移".into()
                } else {
                    "Relative shift".into()
                },
            ),
        ];
        let mut mode = st.rec_cursor_mode;
        if dropdown(ui, pal, "rec_cursor_mode", &mut mode, &options, 150.0) {
            st.rec_cursor_mode = mode;
            sync_recording_options(st, engine);
        }
    });

    ui.add_space(12.0);
    section_title(
        ui,
        pal,
        if zh {
            "手动添加步骤"
        } else {
            "Add steps manually"
        },
    );
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(if zh { "按键" } else { "Key" })
                .size(12.5)
                .color(pal.text_muted),
        );
        let mut k = Some(st.seq_add_key);
        key_pick_dropdown(ui, pal, "seq_key_combo", &mut k, zh);
        if let Some(k) = k {
            st.seq_add_key = k;
        }
        badge(
            ui,
            pal,
            &st.seq_add_key.display_name(),
            pal.text_muted,
            pal.key_bg,
        );
        let mut v = st.seq_add_pressed;
        if checkbox(ui, pal, &mut v, if zh { "按下" } else { "Down" }) {
            st.seq_add_pressed = v;
        }
        let mut v = st.seq_add_released;
        if checkbox(ui, pal, &mut v, if zh { "松开" } else { "Up" }) {
            st.seq_add_released = v;
        }
        let mut v = st.seq_add_extended;
        if checkbox(ui, pal, &mut v, if zh { "扩展键" } else { "Extended" }) {
            st.seq_add_extended = v;
        }
        let can_add = st.seq_add_pressed || st.seq_add_released;
        if button_enabled(
            ui,
            pal,
            if zh { "添加按键" } else { "Add key" },
            BtnKind::Secondary,
            can_add,
        )
        .clicked()
        {
            if st.seq_add_pressed {
                steps.push(SequenceStep::KeyEvent {
                    key: st.seq_add_key,
                    pressed: true,
                    extended: st.seq_add_extended,
                });
            }
            if st.seq_add_released {
                steps.push(SequenceStep::KeyEvent {
                    key: st.seq_add_key,
                    pressed: false,
                    extended: st.seq_add_extended,
                });
            }
        }
    });
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(if zh { "光标" } else { "Cursor" })
                .size(12.5)
                .color(pal.text_muted),
        );
        let mode_options: Vec<(CursorMoveMode, String)> = vec![
            (
                CursorMoveMode::Screen,
                if zh {
                    "相对屏幕".into()
                } else {
                    "Screen".into()
                },
            ),
            (
                CursorMoveMode::ActiveWindow,
                if zh {
                    "相对活动窗口".into()
                } else {
                    "Active window".into()
                },
            ),
            (
                CursorMoveMode::RelativeShift,
                if zh {
                    "相对位移".into()
                } else {
                    "Relative shift".into()
                },
            ),
        ];
        let mut mode = st.seq_cursor_mode;
        if dropdown(ui, pal, "seq_cur_mode", &mut mode, &mode_options, 130.0) {
            st.seq_cursor_mode = mode;
        }
        if st.seq_cursor_mode != CursorMoveMode::RelativeShift {
            let anchor_options: Vec<(CornerAnchor, String)> = vec![
                (
                    CornerAnchor::UpperLeft,
                    if zh {
                        "左上".into()
                    } else {
                        "Top-left".into()
                    },
                ),
                (
                    CornerAnchor::UpperRight,
                    if zh {
                        "右上".into()
                    } else {
                        "Top-right".into()
                    },
                ),
                (
                    CornerAnchor::LowerLeft,
                    if zh {
                        "左下".into()
                    } else {
                        "Bottom-left".into()
                    },
                ),
                (
                    CornerAnchor::LowerRight,
                    if zh {
                        "右下".into()
                    } else {
                        "Bottom-right".into()
                    },
                ),
            ];
            let mut anchor = st.seq_cursor_anchor;
            if dropdown(
                ui,
                pal,
                "seq_cur_anchor",
                &mut anchor,
                &anchor_options,
                100.0,
            ) {
                st.seq_cursor_anchor = anchor;
            }
        }
        ui.label("X");
        number_input(ui, pal, &mut st.seq_cursor_x, -16000..=16000, "");
        ui.label("Y");
        number_input(ui, pal, &mut st.seq_cursor_y, -16000..=16000, "");
        if button(
            ui,
            pal,
            if zh { "添加光标" } else { "Add cursor" },
            BtnKind::Secondary,
        )
        .clicked()
        {
            steps.push(SequenceStep::CursorMove {
                mode: st.seq_cursor_mode,
                anchor: st.seq_cursor_anchor,
                x: st.seq_cursor_x,
                y: st.seq_cursor_y,
            });
        }
    });
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(if zh { "延时" } else { "Delay" })
                .size(12.5)
                .color(pal.text_muted),
        );
        number_input(ui, pal, &mut st.seq_add_delay_ms, 0..=600_000, " ms");
        if button(
            ui,
            pal,
            if zh { "添加延时" } else { "Add delay" },
            BtnKind::Secondary,
        )
        .clicked()
        {
            steps.push(SequenceStep::Delay {
                ms: st.seq_add_delay_ms,
            });
        }
        ui.add_space(12.0);
        let sel = st.seq_selected_step;
        if button_enabled(
            ui,
            pal,
            if zh { "上移" } else { "Up" },
            BtnKind::Ghost,
            sel.map_or(false, |i| i > 0),
        )
        .clicked()
        {
            if let Some(i) = sel {
                steps.swap(i, i - 1);
                st.seq_selected_step = Some(i - 1);
            }
        }
        if button_enabled(
            ui,
            pal,
            if zh { "下移" } else { "Down" },
            BtnKind::Ghost,
            sel.map_or(false, |i| i + 1 < steps.len()),
        )
        .clicked()
        {
            if let Some(i) = sel {
                steps.swap(i, i + 1);
                st.seq_selected_step = Some(i + 1);
            }
        }
        if button_enabled(
            ui,
            pal,
            if zh { "删除步骤" } else { "Remove" },
            BtnKind::Ghost,
            sel.is_some(),
        )
        .clicked()
        {
            if let Some(i) = st.seq_selected_step.take() {
                if i < steps.len() {
                    steps.remove(i);
                }
            }
        }
        if button_enabled(
            ui,
            pal,
            if zh { "清空" } else { "Clear" },
            BtnKind::Ghost,
            !steps.is_empty(),
        )
        .clicked()
        {
            steps.clear();
            st.seq_selected_step = None;
        }
    });

    ui.add_space(10.0);
    egui::Frame::none()
        .fill(pal.input)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(10.0)
        .inner_margin(egui::Margin::same(6.0))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("seq_steps")
                .max_height(170.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if steps.is_empty() {
                        ui.label(
                            RichText::new(if zh {
                                "暂无步骤。点击“开始录制”或用上方按钮手动添加。"
                            } else {
                                "No steps yet. Start recording or add steps above."
                            })
                            .size(12.5)
                            .color(pal.text_hint),
                        );
                    }
                    for (idx, step) in steps.iter().enumerate() {
                        let desc = match step {
                            SequenceStep::KeyEvent {
                                key,
                                pressed,
                                extended,
                            } => format!(
                                "{:02}  {}  {}{}",
                                idx + 1,
                                if *pressed {
                                    if zh {
                                        "按下"
                                    } else {
                                        "Down"
                                    }
                                } else if zh {
                                    "松开"
                                } else {
                                    "Up"
                                },
                                key.display_name(),
                                if *extended { " (ext)" } else { "" }
                            ),
                            SequenceStep::Delay { ms } => {
                                format!(
                                    "{:02}  {}  {} ms",
                                    idx + 1,
                                    if zh { "延时" } else { "Delay" },
                                    ms
                                )
                            }
                            SequenceStep::CursorMove { mode, anchor, x, y } => {
                                format!(
                                    "{:02}  {}  {:?} {:?} ({}, {})",
                                    idx + 1,
                                    if zh { "光标" } else { "Cursor" },
                                    mode,
                                    anchor,
                                    x,
                                    y
                                )
                            }
                        };
                        let selected = st.seq_selected_step == Some(idx);
                        let width = ui.available_width();
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
                        if ui.is_rect_visible(rect) {
                            if selected {
                                ui.painter().rect_filled(rect, 7.0, pal.active_bg);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(rect, 7.0, pal.hover);
                            }
                            ui.painter().text(
                                Pos2::new(rect.left() + 10.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                &desc,
                                FontId::proportional(12.5),
                                pal.text,
                            );
                        }
                        if resp.clicked() {
                            st.seq_selected_step = Some(idx);
                        }
                    }
                });
        });
}

fn render_system_command_editor(
    ui: &mut Ui,
    pal: &Palette,
    zh: bool,
    command: &mut SysCommandKind,
) {
    let mut cat = match command {
        SysCommandKind::ActiveWindow { .. } => 0usize,
        SysCommandKind::MinimizeAllWindows => 1,
        SysCommandKind::MinimizeOrRestoreAllWindows => 2,
        SysCommandKind::StartScreensaver => 3,
        SysCommandKind::Power { .. } => 4,
        SysCommandKind::Monitor { .. } => 5,
        SysCommandKind::Sound { .. } => 6,
    };
    let options: Vec<(usize, String)> = [
        if zh { "活动窗口" } else { "Active window" },
        if zh {
            "最小化所有窗口"
        } else {
            "Minimize all windows"
        },
        if zh {
            "最小化 / 还原所有窗口"
        } else {
            "Minimize / restore all windows"
        },
        if zh {
            "启动屏幕保护程序"
        } else {
            "Start screensaver"
        },
        if zh {
            "计算机电源管理"
        } else {
            "Computer power"
        },
        if zh {
            "显示器电源"
        } else {
            "Monitor power"
        },
        if zh { "音量与声音" } else { "Sound" },
    ]
    .iter()
    .enumerate()
    .map(|(i, s)| (i, s.to_string()))
    .collect();
    setting_row(
        ui,
        pal,
        if zh { "命令类别" } else { "Command" },
        None,
        |ui| {
            dropdown(ui, pal, "syscmd_cat", &mut cat, &options, 260.0);
        },
    );
    let cur_cat = match command {
        SysCommandKind::ActiveWindow { .. } => 0,
        SysCommandKind::MinimizeAllWindows => 1,
        SysCommandKind::MinimizeOrRestoreAllWindows => 2,
        SysCommandKind::StartScreensaver => 3,
        SysCommandKind::Power { .. } => 4,
        SysCommandKind::Monitor { .. } => 5,
        SysCommandKind::Sound { .. } => 6,
    };
    if cat != cur_cat {
        *command = match cat {
            0 => SysCommandKind::default(),
            1 => SysCommandKind::MinimizeAllWindows,
            2 => SysCommandKind::MinimizeOrRestoreAllWindows,
            3 => SysCommandKind::StartScreensaver,
            4 => SysCommandKind::Power {
                op: PowerOp::Sleep,
                force: false,
            },
            5 => SysCommandKind::Monitor {
                op: MonitorOp::TurnOff,
            },
            _ => SysCommandKind::Sound {
                op: SoundOp::ToggleMute,
                volume_percent: 50,
            },
        };
    }
    ui.add_space(10.0);

    match command {
        SysCommandKind::ActiveWindow {
            op,
            move_enabled,
            left,
            top,
            resize_enabled,
            width,
            height,
            redraw,
        } => {
            let op_label = |o: ActiveWindowOp| -> String {
                match (o, zh) {
                    (ActiveWindowOp::Close, true) => "关闭".into(),
                    (ActiveWindowOp::Minimize, true) => "最小化".into(),
                    (ActiveWindowOp::Maximize, true) => "最大化".into(),
                    (ActiveWindowOp::MinimizeRestore, true) => "最小化 / 还原".into(),
                    (ActiveWindowOp::MinimizeMaximize, true) => "最小化 / 最大化".into(),
                    (ActiveWindowOp::Hide, true) => "隐藏".into(),
                    (ActiveWindowOp::HideShow, true) => "隐藏 / 显示".into(),
                    (ActiveWindowOp::Redraw, true) => "重绘".into(),
                    (ActiveWindowOp::Move, true) => "移动".into(),
                    (ActiveWindowOp::Resize, true) => "调整大小".into(),
                    (ActiveWindowOp::MoveAndResize, true) => "移动并调整大小".into(),
                    (o, false) => format!("{:?}", o),
                }
            };
            let options: Vec<(ActiveWindowOp, String)> = [
                ActiveWindowOp::Close,
                ActiveWindowOp::Minimize,
                ActiveWindowOp::Maximize,
                ActiveWindowOp::MinimizeRestore,
                ActiveWindowOp::MinimizeMaximize,
                ActiveWindowOp::Hide,
                ActiveWindowOp::HideShow,
                ActiveWindowOp::Redraw,
                ActiveWindowOp::Move,
                ActiveWindowOp::Resize,
                ActiveWindowOp::MoveAndResize,
            ]
            .iter()
            .map(|o| (*o, op_label(*o)))
            .collect();
            let mut operation = *op;
            setting_row(
                ui,
                pal,
                if zh { "窗口操作" } else { "Window action" },
                None,
                |ui| {
                    dropdown(ui, pal, "syscmd_win_op", &mut operation, &options, 240.0);
                },
            );
            *op = operation;
            if matches!(
                op,
                ActiveWindowOp::Move | ActiveWindowOp::Resize | ActiveWindowOp::MoveAndResize
            ) {
                ui.add_space(8.0);
                let mut mv = *move_enabled;
                switch_row(
                    ui,
                    pal,
                    if zh {
                        "移动到精确坐标"
                    } else {
                        "Move to exact coordinates"
                    },
                    None,
                    &mut mv,
                );
                *move_enabled = mv;
                if mv {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if zh { "左" } else { "Left" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        number_input(ui, pal, left, -32000..=32000, " px");
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(if zh { "上" } else { "Top" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        number_input(ui, pal, top, -32000..=32000, " px");
                    });
                }
                divider(ui, pal);
                ui.add_space(6.0);
                let mut rs = *resize_enabled;
                switch_row(
                    ui,
                    pal,
                    if zh {
                        "设置精确窗口尺寸"
                    } else {
                        "Set exact size"
                    },
                    None,
                    &mut rs,
                );
                *resize_enabled = rs;
                if rs {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if zh { "宽" } else { "Width" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        number_input(ui, pal, width, 0..=32000, " px");
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(if zh { "高" } else { "Height" })
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                        number_input(ui, pal, height, 0..=32000, " px");
                    });
                }
                divider(ui, pal);
                ui.add_space(6.0);
                let mut rd = *redraw;
                switch_row(
                    ui,
                    pal,
                    if zh {
                        "重绘窗口（推荐）"
                    } else {
                        "Redraw window (recommended)"
                    },
                    None,
                    &mut rd,
                );
                *redraw = rd;
            }
        }
        SysCommandKind::Power { op, force } => {
            let options: Vec<(PowerOp, String)> = [
                (PowerOp::Sleep, if zh { "睡眠" } else { "Sleep" }),
                (
                    PowerOp::LightSleep,
                    if zh { "轻度睡眠" } else { "Light sleep" },
                ),
                (PowerOp::Hibernate, if zh { "休眠" } else { "Hibernate" }),
                (PowerOp::LogOut, if zh { "注销" } else { "Log out" }),
                (PowerOp::Restart, if zh { "重启" } else { "Restart" }),
                (PowerOp::ShutDown, if zh { "关机" } else { "Shut down" }),
            ]
            .iter()
            .map(|(o, s)| (*o, s.to_string()))
            .collect();
            let mut operation = *op;
            setting_row(
                ui,
                pal,
                if zh { "电源操作" } else { "Power action" },
                None,
                |ui| {
                    dropdown(ui, pal, "syscmd_pwr_op", &mut operation, &options, 200.0);
                },
            );
            *op = operation;
            ui.add_space(8.0);
            let mut f = *force;
            switch_row(
                ui,
                pal,
                if zh { "强制执行" } else { "Force" },
                Some(if zh {
                    "不等待程序关闭"
                } else {
                    "Do not wait for programs to close"
                }),
                &mut f,
            );
            *force = f;
        }
        SysCommandKind::Monitor { op } => {
            let mut operation = *op;
            radio_row(
                ui,
                pal,
                &mut operation,
                MonitorOp::TurnOff,
                if zh {
                    "关闭显示器"
                } else {
                    "Turn off monitor"
                },
                None,
            );
            radio_row(
                ui,
                pal,
                &mut operation,
                MonitorOp::TurnOn,
                if zh {
                    "打开显示器"
                } else {
                    "Turn on monitor"
                },
                None,
            );
            *op = operation;
        }
        SysCommandKind::Sound { op, volume_percent } => {
            let options: Vec<(SoundOp, String)> = [
                (
                    SoundOp::ToggleMute,
                    if zh { "静音切换" } else { "Toggle mute" },
                ),
                (SoundOp::Mute, if zh { "静音" } else { "Mute" }),
                (SoundOp::Unmute, if zh { "取消静音" } else { "Unmute" }),
                (
                    SoundOp::SetVolume,
                    if zh { "设置音量" } else { "Set volume" },
                ),
                (
                    SoundOp::VolumeDown,
                    if zh { "音量减小" } else { "Volume down" },
                ),
                (SoundOp::VolumeUp, if zh { "音量增大" } else { "Volume up" }),
            ]
            .iter()
            .map(|(o, s)| (*o, s.to_string()))
            .collect();
            let mut operation = *op;
            setting_row(
                ui,
                pal,
                if zh { "声音操作" } else { "Sound action" },
                None,
                |ui| {
                    dropdown(ui, pal, "syscmd_snd_op", &mut operation, &options, 200.0);
                },
            );
            *op = operation;
            if operation == SoundOp::SetVolume {
                ui.add_space(8.0);
                let mut vol = *volume_percent as u32;
                setting_row(
                    ui,
                    pal,
                    if zh { "目标音量" } else { "Target volume" },
                    None,
                    |ui| {
                        number_input(ui, pal, &mut vol, 0..=100, " %");
                        ui.add_space(8.0);
                        slider_u32(ui, pal, &mut vol, 0..=100, 160.0);
                    },
                );
                *volume_percent = vol.min(100) as u8;
            }
        }
        _ => {
            ui.label(
                RichText::new(if zh {
                    "该命令无额外参数。"
                } else {
                    "This command has no extra parameters."
                })
                .size(12.5)
                .color(pal.text_hint),
            );
        }
    }
}
