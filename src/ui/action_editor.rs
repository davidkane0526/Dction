//! 动作编辑器：左侧动作类型，右侧自上而下为 名称 → 触发 → 参数 → 生效条件。
//!
//! - 类型切换保留各类型草稿，误点不丢参数；文件夹改普通动作时子项移到上一级
//!   （由 mod.rs 落盘时处理），编辑器内明确提示，不静默删子树。
//! - 全动作校验：触发键必填（菜单内子项/分隔符除外）、空文本/URL/邮件/截图
//!   目标、重复触发键冲突提示（可确认后保存）、全局左键重映射警告。
//! - 捕获/录制状态在任何关闭路径（确定/取消/X/Esc）都清理，含残留步骤。
//! - TypeText 预览剪贴板只在打开时读一次 + 手动刷新，不每帧读。
//! - 宏录制选项变更实时同步引擎；停止热键显示真实配置值。

use super::controls::*;
use super::dialogs::{esc_pressed, tr};
use super::icons::{paint_icon, Icon};
use super::theme::{font, Palette};
use crate::keys::{all_selectable_keys, egui_key_to_vk, vk_name, InputKey, ModifierFlags};
use crate::model::{
    ActionKind, ActionNode, ActiveWindowOp, AppConfig, CornerAnchor, CursorMoveMode,
    ExceptionScope, ExtClipboardOp, ImageFormatKind, KmControlKind, MenuPosition, MonitorOp,
    PasteFormat, PowerOp, ScreenModeCondition, ScreenshotSource, SequenceStep, SoundOp,
    SysCommandKind, TriState, WindowShowMode, EXTENDED_CLIPBOARD_SLOTS,
};
use crate::templates::{expand_templates, preset_templates};
use crate::win_engine::{get_clipboard_text, KeyManagerEngine};
use egui::{pos2, vec2, Align2, Rect, Sense, Ui, Vec2};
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
    /// 手动添加的步骤类别：0 按键 / 1 光标 / 2 延时。
    seq_add_kind: u8,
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
            seq_add_kind: 0,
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

/// 右侧各段之间的留白。
const SECTION_GAP: f32 = 20.0;
const TYPE_LIST_W: f32 = 184.0;

/// 渲染动作编辑器模态。返回 Some(Some(node))=保存 Some(None)=取消。
/// 点遮罩不关闭（防误丢编辑内容），仅 Esc / X / 取消关闭。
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
    if esc_pressed(ctx) {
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
        tr(zh, "新建动作", "New action")
    } else {
        tr(zh, "编辑动作", "Edit action")
    };
    let subtitle = if st.in_menu {
        tr(
            zh,
            "菜单内的动作可以不设触发键，从菜单里点击执行",
            "Actions inside a menu can skip the trigger and run from the menu",
        )
    } else {
        tr(
            zh,
            "选择动作类型，再设置触发它的按键",
            "Pick an action type, then set the keys that trigger it",
        )
    };

    let pal = &pal.on_elevated();
    let total_h = (ctx.screen_rect().height() - 98.0).clamp(280.0, 660.0);
    let (result, _backdrop) = modal(ctx, pal, "action_editor", 864.0, |ui| {
        let top = ui.cursor().top();
        let mut result: Option<Option<ActionNode>> = None;
        if modal_header(ui, pal, title, Some(subtitle), tr(zh, "关闭", "Close")) {
            st.cleanup(engine);
            return Some(None);
        }

        let folder_warn = (st.original_was_folder
            && !st.node.kind.is_folder()
            && st.original_children > 0)
            .then(|| {
                if zh {
                    format!(
                        "这个菜单里有 {} 个动作。改成普通动作后，它们会移到上一级，不会被删除。",
                        st.original_children
                    )
                } else {
                    format!(
                        "This menu holds {} action(s). They move up one level and are not deleted.",
                        st.original_children
                    )
                }
            });
        let mut notices: Vec<(BannerKind, String)> = Vec::new();
        notices.extend(folder_warn.map(|m| (BannerKind::Warn, m)));
        notices.extend(st.error_banner.clone().map(|m| (BannerKind::Error, m)));
        notices.extend(st.confirm_message.clone().map(|m| (BannerKind::Warn, m)));
        let notice_h: f32 = notices
            .iter()
            .map(|(_, m)| {
                let g = ui.painter().layout(
                    m.clone(),
                    font(12.0),
                    pal.text,
                    ui.available_width() - 48.0,
                );
                g.size().y + 16.0 + 8.0
            })
            .sum();

        let used = ui.cursor().top() - top;
        let body_h = (total_h - used - notice_h - CTRL_HEIGHT - 16.0).max(120.0);
        let (body, _) = ui.allocate_exact_size(vec2(ui.available_width(), body_h), Sense::hover());
        let left = body.with_max_x(body.left() + TYPE_LIST_W);
        let right = body.with_min_x(left.right() + 20.0);
        ui.painter().vline(
            left.right() + 8.0,
            body.y_range(),
            egui::Stroke::new(1.0_f32, pal.divider),
        );
        let mut lui = ui.new_child(egui::UiBuilder::new().id_salt("types").max_rect(left));
        egui::ScrollArea::vertical()
            .id_salt("action_types_scroll")
            .auto_shrink([false, false])
            .show(&mut lui, |ui| render_type_list(ui, st, pal, zh));
        let mut rui = ui.new_child(egui::UiBuilder::new().id_salt("detail").max_rect(right));
        scroll(&mut rui, "action_detail_scroll", body_h, |ui| {
            render_name_row(ui, st, pal, zh);
            ui.add_space(SECTION_GAP);
            render_trigger_section(ui, st, &user_mod_names, engine, pal, zh);
            ui.add_space(SECTION_GAP);
            render_action_kind_editor(ui, st, cfg, &user_mod_names, engine, pal, zh);
            ui.add_space(SECTION_GAP);
            render_condition_section(ui, st, cfg, pal, zh);
        });

        for (kind, msg) in &notices {
            banner(ui, pal, *kind, msg);
        }

        ui.add_space(8.0);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), CTRL_HEIGHT),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let confirming = st.confirm_message.is_some();
                let ok = if confirming {
                    tr(zh, "仍要保存", "Save anyway")
                } else {
                    tr(zh, "保存动作", "Save action")
                };
                if button(ui, pal, ok, BtnKind::Primary).clicked() {
                    if confirming {
                        st.confirmed_warnings = true;
                        st.confirm_message = None;
                    }
                    result = attempt_save(st, cfg, engine, &user_mod_names, zh);
                }
                if confirming {
                    let back = tr(zh, "返回修改", "Go back");
                    if button(ui, pal, back, BtnKind::Secondary).clicked() {
                        st.confirm_message = None;
                    }
                } else if button(ui, pal, tr(zh, "取消", "Cancel"), BtnKind::Secondary).clicked()
                {
                    st.cleanup(engine);
                    result = Some(None);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    checkbox(
                        ui,
                        pal,
                        &mut st.node.enabled,
                        tr(zh, "启用这个动作", "Enable this action"),
                    );
                });
            },
        );
        result
    });
    result
}

fn render_type_list(ui: &mut Ui, st: &mut ActionEditorState, pal: &Palette, zh: bool) {
    ui.spacing_mut().item_spacing.y = 2.0;
    let cur = st.node.kind.type_index();
    for idx in 0..13 {
        let kind = ActionKind::default_for_index(idx);
        let resp = list_row(
            ui,
            pal,
            Some(Icon::for_action(&kind)),
            ActionKind::type_name_by_index(idx, zh),
            None,
            cur == idx,
        );
        if st.drafts.contains_key(&idx) {
            // 切走后仍保留着参数的类型
            ui.painter().circle_filled(
                pos2(resp.rect.right() - 10.0, resp.rect.center().y),
                2.5,
                pal.accent,
            );
        }
        if resp.clicked() {
            st.switch_kind(idx);
        }
    }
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

// ================================================================ 名称与触发

fn render_name_row(ui: &mut Ui, st: &mut ActionEditorState, pal: &Palette, zh: bool) {
    field_label(ui, pal, tr(zh, "名称", "Name"));
    ui.horizontal(|ui| {
        let auto_label = tr(zh, "自动命名", "Auto name");
        let auto_w = text_width(ui, auto_label, font(14.0)) + 28.0;
        let width = (ui.available_width() - auto_w - 16.0).max(160.0);
        let enabled = !st.node.auto_name;
        text_input_enabled(
            ui,
            pal,
            &mut st.node.name,
            tr(zh, "动作名称", "Action name"),
            width,
            enabled,
        );
        ui.add_space(8.0);
        checkbox(ui, pal, &mut st.node.auto_name, auto_label);
    });
}

fn modifier_chips(ui: &mut Ui, pal: &Palette, mods: &mut ModifierFlags, user_mod_names: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (text, field) in [
            ("LCtrl", &mut mods.l_ctrl),
            ("RCtrl", &mut mods.r_ctrl),
            ("LAlt", &mut mods.l_alt),
            ("RAlt", &mut mods.r_alt),
            ("LShift", &mut mods.l_shift),
            ("RShift", &mut mods.r_shift),
            ("LWin", &mut mods.l_win),
            ("RWin", &mut mods.r_win),
        ] {
            if chip(ui, pal, text, *field).clicked() {
                *field = !*field;
            }
        }
        for (i, uname) in user_mod_names.iter().enumerate() {
            let on = (mods.user_mods & (1 << i)) != 0;
            // 未命名（ModN）且未使用的槽位不占位置
            if (on || !uname.starts_with("Mod")) && chip(ui, pal, uname, on).clicked() {
                mods.user_mods ^= 1 << i;
            }
        }
    });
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

/// 从完整按键表中选取（物理键盘没有该键时）。
fn key_pick_dropdown(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    current: &mut Option<InputKey>,
    text: &str,
    width: f32,
) {
    let resp = dropdown_field(ui, pal, id_salt, text, false, width);
    popup(ui, pal, resp.id, resp.rect, false, 224.0, |ui| {
        for k in all_selectable_keys() {
            if option_row(ui, pal, &k.display_name(), *current == Some(k)).clicked() {
                *current = Some(k);
                close_popup(ui.ctx());
            }
        }
    });
}

fn combo_summary(key: Option<InputKey>, mods: &ModifierFlags, names: &[String]) -> String {
    let Some(k) = key else {
        return String::new();
    };
    let m = mods.format_with_user_names(names);
    if m.is_empty() {
        k.display_name()
    } else {
        format!("{m} + {}", k.display_name())
    }
}

fn render_trigger_section(
    ui: &mut Ui,
    st: &mut ActionEditorState,
    user_mod_names: &[String],
    engine: &KeyManagerEngine,
    pal: &Palette,
    zh: bool,
) {
    label_strong(ui, tr(zh, "触发", "Trigger"), 14.0, pal.text);
    ui.horizontal(|ui| {
        let pick_w = 104.0;
        let w = (ui.available_width() - pick_w - 32.0 - 16.0).max(160.0);
        let capturing = st.capture_target == Some(CaptureTarget::TriggerPrimary);
        let t = &st.node.trigger;
        let summary = combo_summary(t.key, &t.modifiers, user_mod_names);
        let listening = capturing.then(|| {
            tr(
                zh,
                "按下按键、鼠标键或组合键，Esc 取消",
                "Press a key, mouse button or combination. Esc cancels",
            )
        });
        if key_field(
            ui,
            pal,
            "trigger_primary",
            &summary,
            tr(zh, "点击录入触发键", "Click to record a trigger"),
            listening,
            vec2(w, 40.0),
        )
        .clicked()
        {
            start_capture(st, engine, CaptureTarget::TriggerPrimary);
        }
        let mut key = st.node.trigger.key;
        let pick = tr(zh, "从列表选", "From list");
        key_pick_dropdown(ui, pal, "trig_pick", &mut key, pick, pick_w);
        if key != st.node.trigger.key {
            st.node.trigger.key = key;
            st.confirmed_warnings = false;
        }
        let clear = tr(zh, "清除触发键", "Clear trigger");
        if icon_button(
            ui,
            pal,
            Icon::Close,
            st.node.trigger.key.is_some(),
            false,
            clear,
        )
        .clicked()
        {
            st.node.trigger.key = None;
            st.node.trigger.modifiers = ModifierFlags::default();
            st.node.trigger.second_press = None;
            st.node.trigger.long_press = false;
        }
    });
    let mut mods = st.node.trigger.modifiers;
    modifier_chips(ui, pal, &mut mods, user_mod_names);
    if mods != st.node.trigger.modifiers {
        st.node.trigger.modifiers = mods;
        st.confirmed_warnings = false;
    }
    ui.add_space(4.0);
    setting_row(
        ui,
        pal,
        tr(zh, "随后再按一个键", "Then press another key"),
        Some(tr(
            zh,
            "先按触发键，再按这个键才执行",
            "Runs only when this key follows the trigger",
        )),
        208.0,
        |ui| {
            let clear = tr(zh, "清除", "Clear");
            let has = st.node.trigger.second_press.is_some();
            if icon_button(ui, pal, Icon::Close, has, false, clear).clicked() {
                st.node.trigger.second_press = None;
            }
            let capturing = st.capture_target == Some(CaptureTarget::TriggerSecond);
            let summary = st
                .node
                .trigger
                .second_press
                .map(|k| k.display_name())
                .unwrap_or_default();
            if key_field(
                ui,
                pal,
                "trigger_second",
                &summary,
                tr(zh, "无", "None"),
                capturing.then(|| tr(zh, "按下按键…", "Press a key…")),
                vec2(160.0, CTRL_HEIGHT),
            )
            .clicked()
            {
                start_capture(st, engine, CaptureTarget::TriggerSecond);
            }
        },
    );
    divider(ui, pal);
    setting_row(
        ui,
        pal,
        tr(zh, "长按触发", "Long press"),
        Some(tr(
            zh,
            "按住达到设定拍数后执行，一拍约等于一次键盘重复",
            "Runs after holding for the set number of key repeats",
        )),
        208.0,
        |ui| {
            let t = &mut st.node.trigger;
            switch(ui, pal, &mut t.long_press);
            if t.long_press {
                ui.add_space(8.0);
                number_input(
                    ui,
                    pal,
                    &mut t.long_press_tacts,
                    1..=50,
                    tr(zh, " 拍", " ticks"),
                );
                t.long_press_tacts = t.long_press_tacts.clamp(1, 50);
            }
        },
    );
}

// ================================================================ 生效条件

fn render_condition_section(
    ui: &mut Ui,
    st: &mut ActionEditorState,
    cfg: &AppConfig,
    pal: &Palette,
    zh: bool,
) {
    label_strong(ui, tr(zh, "生效条件", "Conditions"), 14.0, pal.text);
    let dangling = matches!(st.node.condition.scope, ExceptionScope::Exception(id)
        if !cfg.exceptions.iter().any(|e| e.id == id));
    let mut scopes = vec![(
        ExceptionScope::Everywhere,
        tr(zh, "所有程序", "All applications").to_owned(),
    )];
    scopes.extend(
        cfg.exceptions
            .iter()
            .map(|e| (ExceptionScope::Exception(e.id), e.name.clone())),
    );
    if dangling {
        let name = cfg.exception_name(&st.node.condition.scope, zh);
        scopes.push((st.node.condition.scope.clone(), name));
    }
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        field_label(ui, pal, tr(zh, "生效范围", "Applies to"));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let w = (ui.available_width() - 104.0).max(96.0);
            dropdown(
                ui,
                pal,
                "cond_scope",
                &mut st.node.condition.scope,
                &scopes,
                w,
            );
            ui.add_space(8.0);
            let sel = match st.node.condition.scope {
                ExceptionScope::Exception(id) if !dangling => Some(id),
                _ => None,
            };
            let t = tr(zh, "新建例外规则", "New exception");
            if icon_button(ui, pal, Icon::Plus, true, false, t).clicked() {
                st.request_add_exception = true;
            }
            let t = tr(zh, "编辑例外规则", "Edit exception");
            if icon_button(ui, pal, Icon::Pencil, sel.is_some(), false, t).clicked() {
                st.request_edit_exception = sel;
            }
            let t = tr(zh, "删除例外规则", "Delete exception");
            if icon_button(ui, pal, Icon::Trash, sel.is_some(), false, t).clicked() {
                st.request_delete_exception = sel;
            }
        });
        let ui = &mut cols[1];
        field_label(ui, pal, tr(zh, "键盘布局", "Keyboard layout"));
        let layouts: Vec<(String, String)> = [
            ("", tr(zh, "任意布局", "Any layout")),
            ("0409", "EN-US (0409)"),
            ("0804", "ZH-CN (0804)"),
            ("0419", "RU (0419)"),
            ("0407", "DE (0407)"),
            ("0411", "JA (0411)"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let w = ui.available_width();
        dropdown(
            ui,
            pal,
            "cond_layout",
            &mut st.node.condition.keyboard_layout,
            &layouts,
            w,
        );
    });
    if dangling {
        banner(
            ui,
            pal,
            BannerKind::Error,
            tr(
                zh,
                "所选的例外规则已被删除，这个动作目前不会执行。请换一个范围。",
                "The selected exception was deleted, so this action will not run. Pick another scope.",
            ),
        );
    }
    ui.add_space(4.0);
    let tri: Vec<(TriState, String)> = vec![
        (TriState::Ignore, tr(zh, "不限", "Any").into()),
        (TriState::On, tr(zh, "开启时", "On").into()),
        (TriState::Off, tr(zh, "关闭时", "Off").into()),
    ];
    let screen: Vec<(ScreenModeCondition, String)> = vec![
        (ScreenModeCondition::Ignore, tr(zh, "不限", "Any").into()),
        (
            ScreenModeCondition::Fullscreen,
            tr(zh, "全屏时", "Fullscreen").into(),
        ),
        (
            ScreenModeCondition::Windowed,
            tr(zh, "窗口时", "Windowed").into(),
        ),
    ];
    let c = &mut st.node.condition;
    ui.columns(4, |cols| {
        for (i, (name, v)) in [
            ("Caps Lock", &mut c.caps_lock),
            ("Num Lock", &mut c.num_lock),
            ("Scroll Lock", &mut c.scroll_lock),
        ]
        .into_iter()
        .enumerate()
        {
            let ui = &mut cols[i];
            field_label(ui, pal, name);
            let w = ui.available_width();
            dropdown(ui, pal, name, v, &tri, w);
        }
        let ui = &mut cols[3];
        field_label(ui, pal, tr(zh, "前台程序", "Foreground app"));
        let w = ui.available_width();
        dropdown(ui, pal, "cond_screen", &mut c.fullscreen, &screen, w);
    });
}

// ================================================================ 13 类参数编辑

/// 标签在上、输入在下的整行字段。
fn text_field(ui: &mut Ui, pal: &Palette, name: &str, value: &mut String, placeholder: &str) {
    field_label(ui, pal, name);
    let w = ui.available_width();
    text_input(ui, pal, value, placeholder, w);
    ui.add_space(4.0);
}

/// 两个并排数值：`左 [ ] 上 [ ]`。
fn pair_row(
    ui: &mut Ui,
    pal: &Palette,
    a: (&str, &mut i32),
    b: (&str, &mut i32),
    range: std::ops::RangeInclusive<i32>,
) {
    ui.horizontal(|ui| {
        label(ui, a.0, 12.0, pal.text_muted);
        number_input(ui, pal, a.1, range.clone(), " px");
        ui.add_space(8.0);
        label(ui, b.0, 12.0, pal.text_muted);
        number_input(ui, pal, b.1, range, " px");
    });
}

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
    label_strong(
        ui,
        ActionKind::type_name_by_index(kind_idx, zh),
        13.0,
        pal.text,
    );

    // 先把 kind 取出，避免参数编辑时与 st 的其它字段借用冲突
    let mut kind = std::mem::replace(&mut st.node.kind, ActionKind::MenuSeparator);
    match &mut kind {
        ActionKind::PopupMenu {
            focus_menu,
            position,
        } => {
            switch_row(
                ui,
                pal,
                tr(zh, "打开后接管键盘", "Take keyboard focus"),
                Some(tr(
                    zh,
                    "可用方向键和助记键选择菜单项",
                    "Navigate with arrow keys and mnemonics",
                )),
                focus_menu,
            );
            divider(ui, pal);
            let mode = match position {
                MenuPosition::AtCaret { .. } => 0usize,
                MenuPosition::AtMouse { .. } => 1,
                MenuPosition::Exact { .. } => 2,
            };
            let mut next = mode;
            setting_row(
                ui,
                pal,
                tr(zh, "显示位置", "Position"),
                (mode == 0).then(|| {
                    tr(
                        zh,
                        "找不到文本光标时显示在鼠标处",
                        "Falls back to the mouse when there is no caret",
                    )
                }),
                296.0,
                |ui| {
                    segmented(
                        ui,
                        pal,
                        &mut next,
                        &[
                            (0, tr(zh, "文本光标", "Caret")),
                            (1, tr(zh, "鼠标", "Mouse")),
                            (2, tr(zh, "固定坐标", "Fixed")),
                        ],
                    );
                },
            );
            if next != mode {
                *position = match next {
                    0 => MenuPosition::AtCaret { dx: 0, dy: 0 },
                    2 => MenuPosition::Exact { x: 400, y: 300 },
                    _ => MenuPosition::AtMouse { dx: 0, dy: 0 },
                };
            }
            match position {
                MenuPosition::AtCaret { dx, dy } | MenuPosition::AtMouse { dx, dy } => pair_row(
                    ui,
                    pal,
                    (tr(zh, "左右偏移", "Offset X"), dx),
                    (tr(zh, "上下偏移", "Offset Y"), dy),
                    -32000..=32000,
                ),
                MenuPosition::Exact { x, y } => {
                    pair_row(ui, pal, ("X", x), ("Y", y), -32000..=32000)
                }
            }
            ui.add_space(4.0);
            hint(
                ui,
                pal,
                tr(
                    zh,
                    "在动作名称的某个字符前加 & 可设助记键：“粘贴日期 (&D)”在菜单打开时按 D 执行。",
                    "Put & before a letter in an action name to give it a mnemonic: Paste &date runs with D.",
                ),
            );
        }

        ActionKind::KeyCombination {
            key,
            modifiers,
            extended,
            direct_global_remap,
        } => {
            field_label(ui, pal, tr(zh, "改为发送", "Send instead"));
            ui.horizontal(|ui| {
                let pick_w = 104.0;
                let w = (ui.available_width() - pick_w - 8.0).max(160.0);
                let capturing = st.capture_target == Some(CaptureTarget::ComboTarget);
                let summary = combo_summary(*key, modifiers, user_mod_names);
                if key_field(
                    ui,
                    pal,
                    "combo_target",
                    &summary,
                    tr(zh, "点击录入目标按键", "Click to record the target"),
                    capturing.then(|| {
                        tr(
                            zh,
                            "按下按键、鼠标键或组合键，Esc 取消",
                            "Press a key, mouse button or combination. Esc cancels",
                        )
                    }),
                    vec2(w, 40.0),
                )
                .clicked()
                {
                    start_capture(st, engine, CaptureTarget::ComboTarget);
                }
                let pick = tr(zh, "从列表选", "From list");
                key_pick_dropdown(ui, pal, "combo_pick", key, pick, pick_w);
            });
            modifier_chips(ui, pal, modifiers, user_mod_names);
            ui.add_space(4.0);
            switch_row(
                ui,
                pal,
                tr(zh, "扩展键", "Extended key"),
                Some(tr(
                    zh,
                    "区分主键区与小键盘上的同名键",
                    "Tells apart keys that also exist on the numpad",
                )),
                extended,
            );
            divider(ui, pal);
            switch_row(
                ui,
                pal,
                tr(zh, "直接全局替换", "Replace globally"),
                Some(tr(
                    zh,
                    "无论是否按着修饰键，原键都当作新按键",
                    "The original key always acts as the new one, with any modifiers",
                )),
                direct_global_remap,
            );
        }

        ActionKind::KeyBlocking { full_block } => {
            radio_row(
                ui,
                pal,
                full_block,
                false,
                tr(zh, "只屏蔽触发组合", "Only the exact trigger"),
                Some(tr(
                    zh,
                    "配合其他修饰键按下时仍然有效",
                    "Still works with other modifiers",
                )),
            );
            radio_row(
                ui,
                pal,
                full_block,
                true,
                tr(zh, "完全屏蔽", "Block completely"),
                Some(tr(
                    zh,
                    "配合任何修饰键都不再响应",
                    "Ignored with any modifiers",
                )),
            );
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
            setting_row(
                ui,
                pal,
                tr(zh, "粘贴格式", "Paste as"),
                None,
                240.0,
                |ui| {
                    segmented(
                        ui,
                        pal,
                        format,
                        &[
                            (PasteFormat::PlainText, tr(zh, "纯文本", "Plain text")),
                            (PasteFormat::RtfText, tr(zh, "富文本 RTF", "RTF")),
                        ],
                    );
                },
            );
            render_text_editor(ui, st, pal, zh, text, false);
        }

        ActionKind::LaunchProgram {
            path,
            params,
            show_mode,
        } => {
            text_field(
                ui,
                pal,
                tr(zh, "程序、文件或文件夹", "Program, file or folder"),
                path,
                tr(
                    zh,
                    r"例如 C:\Windows\notepad.exe",
                    r"e.g. C:\Windows\notepad.exe",
                ),
            );
            ui.horizontal(|ui| {
                if button(
                    ui,
                    pal,
                    tr(zh, "选择文件", "Choose file"),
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
                    tr(zh, "选择文件夹", "Choose folder"),
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                        *path = d.display().to_string();
                    }
                }
            });
            ui.add_space(4.0);
            text_field(
                ui,
                pal,
                tr(zh, "命令行参数", "Arguments"),
                params,
                tr(zh, "可选", "Optional"),
            );
            show_mode_row(ui, pal, show_mode, "launch_sw", zh);
        }

        ActionKind::OpenWebPage { url, show_mode } => {
            text_field(ui, pal, tr(zh, "网址", "Address"), url, "https://");
            hint(
                ui,
                pal,
                tr(
                    zh,
                    "%km_seltext 代表选中的文本，%km_cbtext 代表剪贴板内容。",
                    "%km_seltext inserts the selection, %km_cbtext the clipboard.",
                ),
            );
            show_mode_row(ui, pal, show_mode, "web_sw", zh);
        }

        ActionKind::CreateEmail {
            to,
            cc,
            bcc,
            subject,
            body,
        } => {
            for (name, field) in [
                (tr(zh, "收件人", "To"), to),
                (tr(zh, "抄送", "Cc"), cc),
                (tr(zh, "密送", "Bcc"), bcc),
                (tr(zh, "主题", "Subject"), subject),
            ] {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(56.0, CTRL_HEIGHT), Sense::hover());
                    ui.painter().text(
                        r.left_center(),
                        Align2::LEFT_CENTER,
                        name,
                        font(12.0),
                        pal.text_muted,
                    );
                    let w = ui.available_width();
                    text_input(ui, pal, field, "", w);
                });
            }
            field_label(ui, pal, tr(zh, "正文", "Body"));
            text_area(ui, pal, body, "", 6, true);
        }

        ActionKind::MakeScreenshot { .. } => render_screenshot_editor(ui, pal, zh, &mut kind),

        ActionKind::SystemCommand { command } => {
            render_system_command_editor(ui, pal, zh, command);
        }

        ActionKind::KeyManagerControl { control } => {
            let mode = match control {
                KmControlKind::PauseToggle => 0usize,
                KmControlKind::Pause => 1,
                KmControlKind::Unpause => 2,
                KmControlKind::StopAction => 3,
                KmControlKind::PreviousProfile => 4,
                KmControlKind::NextProfile => 5,
                KmControlKind::SelectProfile(_) => 6,
            };
            let mut next = mode;
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (i, name) in [
                    tr(zh, "暂停或恢复", "Pause or resume"),
                    tr(zh, "暂停", "Pause"),
                    tr(zh, "恢复", "Resume"),
                    tr(zh, "停止正在执行的动作", "Stop the running action"),
                    tr(zh, "切换到上一个配置", "Previous profile"),
                    tr(zh, "切换到下一个配置", "Next profile"),
                    tr(zh, "切换到指定配置", "Switch to a profile"),
                ]
                .into_iter()
                .enumerate()
                {
                    radio_row(ui, pal, &mut next, i, name, None);
                }
            });
            if next != mode {
                *control = match next {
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
                let options: Vec<(String, String)> = cfg
                    .profiles
                    .iter()
                    .map(|p| (p.name.clone(), p.name.clone()))
                    .collect();
                ui.horizontal(|ui| {
                    ui.add_space(28.0);
                    dropdown(ui, pal, "kmctrl_profile", pname, &options, 264.0);
                });
            }
        }

        ActionKind::ExtendedClipboard { op, slot } => {
            segmented(
                ui,
                pal,
                op,
                &[
                    (ExtClipboardOp::CopyTo, tr(zh, "复制到槽位", "Copy to slot")),
                    (ExtClipboardOp::CutTo, tr(zh, "剪切到槽位", "Cut to slot")),
                    (
                        ExtClipboardOp::PasteFrom,
                        tr(zh, "从槽位粘贴", "Paste from slot"),
                    ),
                ],
            );
            ui.add_space(8.0);
            field_label(ui, pal, tr(zh, "槽位", "Slot"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for i in 0..EXTENDED_CLIPBOARD_SLOTS {
                    if chip(ui, pal, &(i + 1).to_string(), *slot == i).clicked() {
                        *slot = i;
                    }
                }
            });
            ui.add_space(4.0);
            field_label(ui, pal, tr(zh, "槽位里的内容", "Slot contents"));
            let mut preview = cfg
                .extended_clipboard
                .get(*slot)
                .cloned()
                .unwrap_or_default();
            let empty = tr(zh, "这个槽位是空的", "This slot is empty");
            text_area(ui, pal, &mut preview, empty, 3, false);
        }

        ActionKind::MenuSeparator => {
            hint(
                ui,
                pal,
                tr(
                    zh,
                    "在菜单中显示为一条分隔线。",
                    "Shown as a line in the menu.",
                ),
            );
        }
    }
    st.node.kind = kind;
}

fn render_screenshot_editor(ui: &mut Ui, pal: &Palette, zh: bool, kind: &mut ActionKind) {
    let ActionKind::MakeScreenshot {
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
    } = kind
    else {
        return;
    };
    setting_row(
        ui,
        pal,
        tr(zh, "截取", "Capture"),
        (*source == ScreenshotSource::SelectedRegion).then(|| {
            tr(
                zh,
                "执行时拖动鼠标框选",
                "Drag to select when the action runs",
            )
        }),
        320.0,
        |ui| {
            segmented(
                ui,
                pal,
                source,
                &[
                    (
                        ScreenshotSource::FullScreen,
                        tr(zh, "整个屏幕", "Full screen"),
                    ),
                    (ScreenshotSource::ActiveWindow, tr(zh, "活动窗口", "Window")),
                    (
                        ScreenshotSource::SelectedRegion,
                        tr(zh, "框选区域", "Region"),
                    ),
                ],
            );
        },
    );
    divider(ui, pal);
    switch_row(
        ui,
        pal,
        tr(zh, "包含窗口边框", "Include window frame"),
        None,
        include_frame,
    );
    divider(ui, pal);
    switch_row(
        ui,
        pal,
        tr(zh, "缩放图片", "Resize image"),
        None,
        resize_enabled,
    );
    if *resize_enabled {
        ui.horizontal(|ui| {
            label(ui, tr(zh, "宽", "Width"), 12.0, pal.text_muted);
            number_input(ui, pal, resize_w, 16..=16000, " px");
            ui.add_space(8.0);
            label(ui, tr(zh, "高", "Height"), 12.0, pal.text_muted);
            number_input(ui, pal, resize_h, 16..=16000, " px");
            ui.add_space(8.0);
            checkbox(
                ui,
                pal,
                keep_aspect,
                tr(zh, "保持宽高比", "Keep aspect ratio"),
            );
        });
    }
    divider(ui, pal);
    switch_row(
        ui,
        pal,
        tr(zh, "复制到剪贴板", "Copy to clipboard"),
        None,
        save_to_clipboard,
    );
    divider(ui, pal);
    switch_row(
        ui,
        pal,
        tr(zh, "保存为文件", "Save as a file"),
        None,
        save_to_file,
    );
    if !*save_to_file {
        return;
    }
    divider(ui, pal);
    setting_row(ui, pal, tr(zh, "格式", "Format"), None, 208.0, |ui| {
        segmented(
            ui,
            pal,
            format,
            &[
                (ImageFormatKind::Png, "PNG"),
                (ImageFormatKind::Jpeg, "JPEG"),
                (ImageFormatKind::Bmp, "BMP"),
            ],
        );
    });
    if *format == ImageFormatKind::Jpeg {
        let mut q = *quality as u32;
        setting_row(ui, pal, tr(zh, "质量", "Quality"), None, 280.0, |ui| {
            number_input(ui, pal, &mut q, 0..=100, " %");
            slider_u32(ui, pal, &mut q, 0..=100, 144.0);
        });
        *quality = q.min(100) as u8;
    }
    divider(ui, pal);
    switch_row(
        ui,
        pal,
        tr(zh, "每次询问保存位置", "Ask where to save"),
        None,
        ask_path,
    );
    if *ask_path {
        return;
    }
    field_label(ui, pal, tr(zh, "保存到", "Folder"));
    ui.horizontal(|ui| {
        let browse = Btn::new(tr(zh, "选择文件夹", "Choose folder"), BtnKind::Secondary);
        let w = (ui.available_width() - browse.measure(ui) - 8.0).max(160.0);
        text_input(ui, pal, folder, "", w);
        if browse.show(ui, pal).clicked() {
            if let Some(d) = rfd::FileDialog::new().pick_folder() {
                *folder = d.display().to_string();
            }
        }
    });
    ui.add_space(4.0);
    ui.columns(2, |cols| {
        text_field(
            &mut cols[0],
            pal,
            tr(zh, "文件名前缀", "File name prefix"),
            prefix,
            "",
        );
        text_field(
            &mut cols[1],
            pal,
            tr(zh, "文件名后缀", "File name suffix"),
            suffix,
            "",
        );
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        checkbox(ui, pal, include_date, tr(zh, "加入日期", "Add date"));
        checkbox(ui, pal, include_counter, tr(zh, "加入编号", "Add number"));
        if *include_counter {
            number_input(ui, pal, counter, 0..=999999, "");
        }
    });
}

fn show_mode_row(ui: &mut Ui, pal: &Palette, show_mode: &mut WindowShowMode, id: &str, zh: bool) {
    let options: Vec<(WindowShowMode, String)> = WindowShowMode::ALL
        .iter()
        .map(|m| (*m, m.label(zh).to_string()))
        .collect();
    setting_row(
        ui,
        pal,
        tr(zh, "窗口打开方式", "Open window as"),
        None,
        232.0,
        |ui| {
            dropdown(ui, pal, id, show_mode, &options, 224.0);
        },
    );
}

fn render_text_editor(
    ui: &mut Ui,
    st: &mut ActionEditorState,
    pal: &Palette,
    zh: bool,
    text: &mut String,
    allow_key_tokens: bool,
) {
    title_with_action(ui, pal, tr(zh, "文本", "Text"), |ui| {
        let resp = Btn::new(tr(zh, "插入模板", "Insert template"), BtnKind::Ghost)
            .chevron()
            .show(ui, pal);
        let id = ui.id().with("tpl");
        if resp.clicked() {
            toggle_popup(ui.ctx(), id);
        }
        popup(ui, pal, id, resp.rect, true, 384.0, |ui| {
            for (name, tok) in preset_templates(zh) {
                if !allow_key_tokens && tok.starts_with("%km_vk_") {
                    continue;
                }
                if menu_item(ui, pal, None, name, tok, true, false) {
                    text.push_str(tok);
                    close_popup(ui.ctx());
                }
            }
        });
    });
    text_area(
        ui,
        pal,
        text,
        tr(
            zh,
            "输入要发送的文本，可插入日期、剪贴板等模板",
            "Text to send. Templates insert dates, the clipboard and more",
        ),
        6,
        true,
    );
    ui.add_space(4.0);
    title_with_action(ui, pal, tr(zh, "预览", "Preview"), |ui| {
        if button(
            ui,
            pal,
            tr(zh, "重新读取剪贴板", "Reload clipboard"),
            BtnKind::Ghost,
        )
        .clicked()
        {
            st.clipboard_preview = get_clipboard_text().unwrap_or_default();
        }
    });
    // 预览用打开时读到的剪贴板快照，不每帧读系统剪贴板。
    let mut preview = expand_templates(
        text,
        &st.clipboard_preview,
        tr(zh, "〈选中的文本〉", "<selected text>"),
    );
    text_area(
        ui,
        pal,
        &mut preview,
        tr(
            zh,
            "输入文本后在这里查看展开结果",
            "The expanded text appears here",
        ),
        3,
        false,
    );
}

/// 字段标签 + 右侧轻量操作。
fn title_with_action(ui: &mut Ui, pal: &Palette, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CTRL_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            field_label(ui, pal, title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
        },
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

#[allow(clippy::too_many_arguments)]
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

    ui.horizontal(|ui| {
        let (text, kind) = if is_recording {
            (tr(zh, "停止录制", "Stop recording"), BtnKind::Danger)
        } else {
            (tr(zh, "录制按键", "Record keys"), BtnKind::Secondary)
        };
        if button(ui, pal, text, kind).clicked() {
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
        keycaps(
            ui,
            pal,
            if is_recording { &stop_key } else { &start_key },
            true,
        );
        ui.add_space(8.0);
        if is_recording {
            let msg = if zh {
                format!("正在录制，已有 {} 步", steps.len())
            } else {
                format!("Recording, {} steps so far", steps.len())
            };
            label(ui, &msg, 12.0, pal.danger);
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        let mut sync = false;
        sync |= checkbox(
            ui,
            pal,
            &mut st.rec_delays,
            tr(zh, "记录间隔", "Record delays"),
        );
        sync |= checkbox(
            ui,
            pal,
            &mut st.rec_mouse,
            tr(zh, "记录鼠标键", "Record mouse buttons"),
        );
        sync |= checkbox(
            ui,
            pal,
            &mut st.rec_pass_through,
            tr(zh, "录制时按键照常生效", "Let keys through while recording"),
        );
        if sync {
            sync_recording_options(st, engine);
        }
    });
    let modes = [
        (CursorMoveMode::Screen, tr(zh, "相对屏幕", "Screen")),
        (
            CursorMoveMode::ActiveWindow,
            tr(zh, "相对活动窗口", "Active window"),
        ),
        (
            CursorMoveMode::RelativeShift,
            tr(zh, "相对位移", "Relative shift"),
        ),
    ];
    setting_row(
        ui,
        pal,
        tr(zh, "录制光标位置", "Record cursor position"),
        None,
        184.0,
        |ui| {
            let mut options = vec![(None, tr(zh, "不录制", "Off").to_owned())];
            options.extend(modes.iter().map(|(m, s)| (Some(*m), s.to_string())));
            if dropdown(
                ui,
                pal,
                "rec_cursor_mode",
                &mut st.rec_cursor_mode,
                &options,
                176.0,
            ) {
                sync_recording_options(st, engine);
            }
        },
    );
    divider(ui, pal);
    switch_row(
        ui,
        pal,
        tr(zh, "执行后把光标移回原处", "Return the cursor afterwards"),
        None,
        return_cursor,
    );

    // 步骤列表与就地操作
    let count = if zh {
        format!("步骤 {}", steps.len())
    } else {
        format!("Steps {}", steps.len())
    };
    title_with_action(ui, pal, &count, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let sel = st.seq_selected_step.filter(|i| *i < steps.len());
        let t = tr(zh, "清空全部步骤", "Clear all steps");
        if icon_button(ui, pal, Icon::Eraser, !steps.is_empty(), false, t).clicked() {
            steps.clear();
            st.seq_selected_step = None;
            return;
        }
        let t = tr(zh, "删除步骤", "Delete step");
        if icon_button(ui, pal, Icon::Trash, sel.is_some(), false, t).clicked() {
            if let Some(i) = sel {
                steps.remove(i);
                st.seq_selected_step = (!steps.is_empty()).then(|| i.min(steps.len() - 1));
                return;
            }
        }
        let can = sel.is_some_and(|i| i + 1 < steps.len());
        let t = tr(zh, "下移", "Move down");
        if icon_button(ui, pal, Icon::ArrowDown, can, false, t).clicked() {
            if let Some(i) = sel {
                steps.swap(i, i + 1);
                st.seq_selected_step = Some(i + 1);
            }
        }
        let can = sel.is_some_and(|i| i > 0);
        let t = tr(zh, "上移", "Move up");
        if icon_button(ui, pal, Icon::ArrowUp, can, false, t).clicked() {
            if let Some(i) = sel {
                steps.swap(i, i - 1);
                st.seq_selected_step = Some(i - 1);
            }
        }
    });
    card_with_margin(ui, pal, egui::Margin::same(4.0), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt("seq_steps")
            .max_height(196.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if steps.is_empty() {
                    let (r, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::hover());
                    ui.painter().text(
                        r.center(),
                        Align2::CENTER_CENTER,
                        tr(
                            zh,
                            "还没有步骤，录制按键或在下面手动添加",
                            "No steps yet. Record keys or add them below",
                        ),
                        font(12.0),
                        pal.text_hint,
                    );
                }
                for (idx, step) in steps.iter().enumerate() {
                    if step_row(ui, pal, zh, idx, step, st.seq_selected_step == Some(idx)) {
                        st.seq_selected_step = Some(idx);
                    }
                }
            });
    });

    ui.add_space(4.0);
    field_label(ui, pal, tr(zh, "手动添加", "Add manually"));
    segmented(
        ui,
        pal,
        &mut st.seq_add_kind,
        &[
            (0, tr(zh, "按键", "Key")),
            (1, tr(zh, "移动光标", "Move cursor")),
            (2, tr(zh, "等待", "Wait")),
        ],
    );
    ui.horizontal_wrapped(|ui| {
        let add = tr(zh, "添加步骤", "Add step");
        match st.seq_add_kind {
            0 => {
                let mut k = Some(st.seq_add_key);
                let name = st.seq_add_key.display_name();
                key_pick_dropdown(ui, pal, "seq_key", &mut k, &name, 144.0);
                if let Some(k) = k {
                    st.seq_add_key = k;
                }
                ui.add_space(4.0);
                checkbox(ui, pal, &mut st.seq_add_pressed, tr(zh, "按下", "Down"));
                ui.add_space(4.0);
                checkbox(ui, pal, &mut st.seq_add_released, tr(zh, "松开", "Up"));
                ui.add_space(4.0);
                checkbox(
                    ui,
                    pal,
                    &mut st.seq_add_extended,
                    tr(zh, "扩展键", "Extended"),
                );
                ui.add_space(4.0);
                let can = st.seq_add_pressed || st.seq_add_released;
                if button_enabled(ui, pal, add, BtnKind::Secondary, can).clicked() {
                    for (on, pressed) in [(st.seq_add_pressed, true), (st.seq_add_released, false)]
                    {
                        if on {
                            steps.push(SequenceStep::KeyEvent {
                                key: st.seq_add_key,
                                pressed,
                                extended: st.seq_add_extended,
                            });
                        }
                    }
                }
            }
            1 => {
                let options: Vec<(CursorMoveMode, String)> =
                    modes.iter().map(|(m, s)| (*m, s.to_string())).collect();
                dropdown(
                    ui,
                    pal,
                    "seq_cur_mode",
                    &mut st.seq_cursor_mode,
                    &options,
                    136.0,
                );
                if st.seq_cursor_mode != CursorMoveMode::RelativeShift {
                    let anchors: Vec<(CornerAnchor, String)> = [
                        CornerAnchor::UpperLeft,
                        CornerAnchor::UpperRight,
                        CornerAnchor::LowerLeft,
                        CornerAnchor::LowerRight,
                    ]
                    .iter()
                    .map(|a| (*a, anchor_name(*a, zh).to_owned()))
                    .collect();
                    dropdown(
                        ui,
                        pal,
                        "seq_cur_anchor",
                        &mut st.seq_cursor_anchor,
                        &anchors,
                        96.0,
                    );
                }
                label(ui, "X", 12.0, pal.text_muted);
                number_input(ui, pal, &mut st.seq_cursor_x, -16000..=16000, "");
                label(ui, "Y", 12.0, pal.text_muted);
                number_input(ui, pal, &mut st.seq_cursor_y, -16000..=16000, "");
                if button(ui, pal, add, BtnKind::Secondary).clicked() {
                    steps.push(SequenceStep::CursorMove {
                        mode: st.seq_cursor_mode,
                        anchor: st.seq_cursor_anchor,
                        x: st.seq_cursor_x,
                        y: st.seq_cursor_y,
                    });
                }
            }
            _ => {
                number_input(ui, pal, &mut st.seq_add_delay_ms, 0..=600_000, " ms");
                if button(ui, pal, add, BtnKind::Secondary).clicked() {
                    steps.push(SequenceStep::Delay {
                        ms: st.seq_add_delay_ms,
                    });
                }
            }
        }
    });
}

fn anchor_name(a: CornerAnchor, zh: bool) -> &'static str {
    match a {
        CornerAnchor::UpperLeft => tr(zh, "左上角", "Top left"),
        CornerAnchor::UpperRight => tr(zh, "右上角", "Top right"),
        CornerAnchor::LowerLeft => tr(zh, "左下角", "Bottom left"),
        CornerAnchor::LowerRight => tr(zh, "右下角", "Bottom right"),
    }
}

/// 步骤行：序号 + 图标 + 动作 + 键帽或数值。
fn step_row(
    ui: &mut Ui,
    pal: &Palette,
    zh: bool,
    idx: usize,
    step: &SequenceStep,
    selected: bool,
) -> bool {
    let resp = list_row(ui, pal, None, "", None, selected);
    let rect = resp.rect;
    if ui.is_rect_visible(rect) {
        let cy = rect.center().y;
        let p = ui.painter();
        p.text(
            pos2(rect.left() + 12.0, cy),
            Align2::LEFT_CENTER,
            format!("{:02}", idx + 1),
            font(11.0),
            pal.text_hint,
        );
        let (icon, text) = match step {
            SequenceStep::KeyEvent { pressed: true, .. } => {
                (Icon::ArrowDown, tr(zh, "按下", "Down").to_owned())
            }
            SequenceStep::KeyEvent { .. } => (Icon::ArrowUp, tr(zh, "松开", "Up").to_owned()),
            SequenceStep::Delay { ms } => {
                (Icon::Clock, format!("{} {ms} ms", tr(zh, "等待", "Wait")))
            }
            SequenceStep::CursorMove { mode, anchor, x, y } => {
                let place = match mode {
                    CursorMoveMode::RelativeShift => tr(zh, "相对位移", "Shift by").to_owned(),
                    CursorMoveMode::Screen => {
                        format!("{} {}", tr(zh, "屏幕", "Screen"), anchor_name(*anchor, zh))
                    }
                    CursorMoveMode::ActiveWindow => format!(
                        "{} {}",
                        tr(zh, "活动窗口", "Window"),
                        anchor_name(*anchor, zh)
                    ),
                };
                (Icon::Cursor, format!("{place}  {x}, {y}"))
            }
        };
        paint_icon(
            p,
            Rect::from_center_size(pos2(rect.left() + 48.0, cy), Vec2::splat(14.0)),
            icon,
            pal.text_muted,
        );
        let r = p.text(
            pos2(rect.left() + 64.0, cy),
            Align2::LEFT_CENTER,
            text,
            font(14.0),
            pal.text,
        );
        if let SequenceStep::KeyEvent { key, extended, .. } = step {
            let name = key.display_name();
            let x = r.right() + 12.0;
            paint_keycaps(p, pal, x, cy, &name, true);
            if *extended {
                p.text(
                    pos2(x + keycaps_width(p, &name) + 8.0, cy),
                    Align2::LEFT_CENTER,
                    tr(zh, "扩展", "extended"),
                    font(11.0),
                    pal.text_hint,
                );
            }
        }
    }
    resp.clicked()
}

fn render_system_command_editor(
    ui: &mut Ui,
    pal: &Palette,
    zh: bool,
    command: &mut SysCommandKind,
) {
    let cur = match command {
        SysCommandKind::ActiveWindow { .. } => 0usize,
        SysCommandKind::MinimizeAllWindows => 1,
        SysCommandKind::MinimizeOrRestoreAllWindows => 2,
        SysCommandKind::StartScreensaver => 3,
        SysCommandKind::Power { .. } => 4,
        SysCommandKind::Monitor { .. } => 5,
        SysCommandKind::Sound { .. } => 6,
    };
    let options: Vec<(usize, String)> = [
        tr(zh, "活动窗口", "Active window"),
        tr(zh, "最小化所有窗口", "Minimize all windows"),
        tr(
            zh,
            "最小化或还原所有窗口",
            "Minimize or restore all windows",
        ),
        tr(zh, "启动屏幕保护程序", "Start screensaver"),
        tr(zh, "电脑电源", "Computer power"),
        tr(zh, "显示器电源", "Display power"),
        tr(zh, "音量", "Volume"),
    ]
    .iter()
    .enumerate()
    .map(|(i, s)| (i, s.to_string()))
    .collect();
    let mut cat = cur;
    setting_row(ui, pal, tr(zh, "命令", "Command"), None, 256.0, |ui| {
        dropdown(ui, pal, "syscmd_cat", &mut cat, &options, 248.0);
    });
    if cat != cur {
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
            divider(ui, pal);
            let options: Vec<(ActiveWindowOp, String)> = [
                (ActiveWindowOp::Close, tr(zh, "关闭", "Close")),
                (ActiveWindowOp::Minimize, tr(zh, "最小化", "Minimize")),
                (ActiveWindowOp::Maximize, tr(zh, "最大化", "Maximize")),
                (
                    ActiveWindowOp::MinimizeRestore,
                    tr(zh, "最小化或还原", "Minimize or restore"),
                ),
                (
                    ActiveWindowOp::MinimizeMaximize,
                    tr(zh, "最小化或最大化", "Minimize or maximize"),
                ),
                (ActiveWindowOp::Hide, tr(zh, "隐藏", "Hide")),
                (
                    ActiveWindowOp::HideShow,
                    tr(zh, "隐藏或显示", "Hide or show"),
                ),
                (ActiveWindowOp::Redraw, tr(zh, "重绘", "Redraw")),
                (ActiveWindowOp::Move, tr(zh, "移动", "Move")),
                (ActiveWindowOp::Resize, tr(zh, "调整大小", "Resize")),
                (
                    ActiveWindowOp::MoveAndResize,
                    tr(zh, "移动并调整大小", "Move and resize"),
                ),
            ]
            .iter()
            .map(|(o, s)| (*o, s.to_string()))
            .collect();
            setting_row(ui, pal, tr(zh, "操作", "Action"), None, 256.0, |ui| {
                dropdown(ui, pal, "syscmd_win_op", op, &options, 248.0);
            });
            if matches!(
                op,
                ActiveWindowOp::Move | ActiveWindowOp::Resize | ActiveWindowOp::MoveAndResize
            ) {
                divider(ui, pal);
                switch_row(
                    ui,
                    pal,
                    tr(zh, "移动到指定坐标", "Move to exact coordinates"),
                    None,
                    move_enabled,
                );
                if *move_enabled {
                    ui.horizontal(|ui| {
                        label(ui, tr(zh, "左", "Left"), 12.0, pal.text_muted);
                        number_input(ui, pal, left, -32000..=32000, " px");
                        ui.add_space(8.0);
                        label(ui, tr(zh, "上", "Top"), 12.0, pal.text_muted);
                        number_input(ui, pal, top, -32000..=32000, " px");
                    });
                }
                divider(ui, pal);
                switch_row(
                    ui,
                    pal,
                    tr(zh, "调整到指定尺寸", "Resize to exact size"),
                    None,
                    resize_enabled,
                );
                if *resize_enabled {
                    ui.horizontal(|ui| {
                        label(ui, tr(zh, "宽", "Width"), 12.0, pal.text_muted);
                        number_input(ui, pal, width, 0..=32000, " px");
                        ui.add_space(8.0);
                        label(ui, tr(zh, "高", "Height"), 12.0, pal.text_muted);
                        number_input(ui, pal, height, 0..=32000, " px");
                    });
                }
                divider(ui, pal);
                switch_row(
                    ui,
                    pal,
                    tr(zh, "完成后重绘窗口", "Redraw the window afterwards"),
                    Some(tr(
                        zh,
                        "建议开启，避免残留旧画面",
                        "Recommended, avoids stale content",
                    )),
                    redraw,
                );
            }
        }
        SysCommandKind::Power { op, force } => {
            divider(ui, pal);
            let options: Vec<(PowerOp, String)> = [
                (PowerOp::Sleep, tr(zh, "睡眠", "Sleep")),
                (PowerOp::LightSleep, tr(zh, "轻度睡眠", "Light sleep")),
                (PowerOp::Hibernate, tr(zh, "休眠", "Hibernate")),
                (PowerOp::LogOut, tr(zh, "注销", "Log out")),
                (PowerOp::Restart, tr(zh, "重启", "Restart")),
                (PowerOp::ShutDown, tr(zh, "关机", "Shut down")),
            ]
            .iter()
            .map(|(o, s)| (*o, s.to_string()))
            .collect();
            setting_row(ui, pal, tr(zh, "操作", "Action"), None, 256.0, |ui| {
                dropdown(ui, pal, "syscmd_pwr_op", op, &options, 248.0);
            });
            divider(ui, pal);
            switch_row(
                ui,
                pal,
                tr(zh, "强制执行", "Force"),
                Some(tr(
                    zh,
                    "不等待程序关闭，未保存的内容会丢失",
                    "Does not wait for programs to close; unsaved work is lost",
                )),
                force,
            );
        }
        SysCommandKind::Monitor { op } => {
            divider(ui, pal);
            setting_row(ui, pal, tr(zh, "操作", "Action"), None, 256.0, |ui| {
                segmented(
                    ui,
                    pal,
                    op,
                    &[
                        (MonitorOp::TurnOff, tr(zh, "关闭显示器", "Turn off")),
                        (MonitorOp::TurnOn, tr(zh, "打开显示器", "Turn on")),
                    ],
                );
            });
        }
        SysCommandKind::Sound { op, volume_percent } => {
            divider(ui, pal);
            let options: Vec<(SoundOp, String)> = [
                (SoundOp::ToggleMute, tr(zh, "切换静音", "Toggle mute")),
                (SoundOp::Mute, tr(zh, "静音", "Mute")),
                (SoundOp::Unmute, tr(zh, "取消静音", "Unmute")),
                (SoundOp::SetVolume, tr(zh, "设为指定音量", "Set volume")),
                (SoundOp::VolumeDown, tr(zh, "调低音量", "Volume down")),
                (SoundOp::VolumeUp, tr(zh, "调高音量", "Volume up")),
            ]
            .iter()
            .map(|(o, s)| (*o, s.to_string()))
            .collect();
            setting_row(ui, pal, tr(zh, "操作", "Action"), None, 256.0, |ui| {
                dropdown(ui, pal, "syscmd_snd_op", op, &options, 248.0);
            });
            if *op == SoundOp::SetVolume {
                divider(ui, pal);
                let mut vol = *volume_percent as u32;
                setting_row(ui, pal, tr(zh, "音量", "Volume"), None, 280.0, |ui| {
                    number_input(ui, pal, &mut vol, 0..=100, " %");
                    slider_u32(ui, pal, &mut vol, 0..=100, 144.0);
                });
                *volume_percent = vol.min(100) as u8;
            }
        }
        _ => {}
    }
}
