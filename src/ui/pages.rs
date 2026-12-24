//! 主窗口各页面：动作、例外规则、自定义修饰键、扩展剪贴板、日志、选项。

use super::controls::*;
use super::dialogs::{
    modifiers_intro, render_appearance_section, render_delays_and_remapping_section,
    render_exception_editor, render_general_and_recording_section, render_modifiers_editor,
    stop_modifier_capture, tr, try_apply_options,
    ExceptionDialogState, ImportExportDialogState, OptionsDialogState, ProfileDialogState,
    UserModifiersDialogState,
};
use super::icons::{paint_icon, Icon};
use super::theme::{font, font_mono, font_semibold, Palette};
use super::validate::{validate_exception, validate_modifiers};
use super::{
    find_node, find_node_mut, flatten_visible, is_descendant, move_node, move_node_to, remove_node,
    ConfirmAction, DragState, DropPos, KeyManagerApp, Page, ToastKind, TreeCommand,
};
use crate::model::{ActionKind, ActionNode, AppConfig, ExceptionScope, MenuPosition, UiLanguage};
use crate::updater;
use egui::{pos2, vec2, Align2, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::time::{Duration, Instant};

const ROW_H: f32 = 40.0;
const INDENT: f32 = 20.0;
/// 设置类内容的可读宽度上限。
const FORM_W: f32 = 760.0;

/// 页眉：标题 + 说明在左，操作在右。
fn page_header(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    desc: &str,
    reserve_right: f32,
    actions: impl FnOnce(&mut Ui),
) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 56.0), Sense::hover());
    let text_w = (w - reserve_right - 16.0).max(80.0);
    let t = fit_text(ui.painter(), title, font_semibold(20.0), pal.text, text_w);
    let d = fit_text(ui.painter(), desc, font(13.0), pal.text_hint, text_w);
    let y = rect.center().y - (t.size().y + d.size().y + 4.0) / 2.0;
    let th = t.size().y;
    ui.painter().galley(pos2(rect.left(), y), t, pal.text);
    ui.painter()
        .galley(pos2(rect.left(), y + th + 4.0), d, pal.text_hint);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("header_actions")
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    actions(&mut child);
    ui.add_space(8.0);
}

/// 有未保存更改时出现在页面底部的操作条。Some(true)=保存，Some(false)=放弃。
fn save_bar(ui: &mut Ui, pal: &Palette, zh: bool, save: &str) -> Option<bool> {
    let mut out = None;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.top(),
        Stroke::new(1.0_f32, pal.divider),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("save_bar")
            .max_rect(rect.with_min_y(rect.top() + 12.0))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let ui = &mut child;
    if button(ui, pal, save, BtnKind::Primary).clicked() {
        out = Some(true);
    }
    if button(ui, pal, tr(zh, "放弃更改", "Discard"), BtnKind::Secondary).clicked() {
        out = Some(false);
    }
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let t = tr(zh, "有未保存的更改", "Unsaved changes");
        label(ui, t, 12.0, pal.text_muted);
    });
    out
}
const SAVE_BAR_H: f32 = 56.0;

impl KeyManagerApp {
    pub(super) fn render_page(&mut self, ui: &mut Ui) {
        ui.push_id(self.page.as_key(), |ui| match self.page {
            Page::Actions => self.render_actions_page(ui),
            Page::Exceptions => self.render_exceptions_page(ui),
            Page::Modifiers => self.render_modifiers_page(ui),
            Page::Clipboard => self.render_clipboard_page(ui),
            Page::Logs => self.render_logs_page(ui),
            Page::Options => self.render_options_page(ui),
        });
    }

    // ------------------------------------------------------------ 动作

    fn new_popup_menu_kind() -> ActionKind {
        ActionKind::PopupMenu {
            focus_menu: true,
            position: MenuPosition::default(),
        }
    }

    fn render_actions_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        self.rebuild_search_cache();

        let (folders, actions) = self.config.active_profile().count_stats();
        let desc = match &self.search_cache {
            Some(c) if zh => format!("找到 {} 个匹配", c.matched.len()),
            Some(c) => format!("{} matches", c.matched.len()),
            None if zh => format!("{actions} 个动作，{folders} 个菜单"),
            None => format!(
                "{actions} action{}, {folders} menu{}",
                if actions == 1 { "" } else { "s" },
                if folders == 1 { "" } else { "s" }
            ),
        };
        let target = self.selected_folder_id();
        page_header(ui, &pal, tr(zh, "动作", "Actions"), &desc, 400.0, |ui| {
            let id = ui.id().with("new_menu");
            let open = ui.memory(|m| m.is_popup_open(id));
            let tip = tr(zh, "新建其他类型", "Create something else");
            let more = icon_button(ui, &pal, Icon::ChevronDown, true, open, tip);
            if more.clicked() {
                toggle_popup(ui.ctx(), id);
            }
            popup(ui, &pal, id, more.rect, true, 224.0, |ui| {
                let mut picked = true;
                if menu_item(
                    ui,
                    &pal,
                    Some(Icon::Plus),
                    tr(zh, "动作", "Action"),
                    "Insert",
                    true,
                    false,
                ) {
                    self.open_new_action(target, ActionKind::default_for_index(1));
                } else if menu_item(
                    ui,
                    &pal,
                    Some(Icon::FolderPlus),
                    tr(zh, "弹出菜单", "Popup menu"),
                    "Shift+Insert",
                    true,
                    false,
                ) {
                    self.open_new_action(target, Self::new_popup_menu_kind());
                } else if menu_item(
                    ui,
                    &pal,
                    Some(Icon::Separator),
                    tr(zh, "菜单分隔线", "Menu separator"),
                    "Alt+Insert",
                    true,
                    false,
                ) {
                    self.open_new_separator(target);
                } else {
                    picked = false;
                }
                if picked {
                    close_popup(ui.ctx());
                }
            });
            let t = tr(zh, "新建动作", "New action");
            if button_icon(ui, &pal, Icon::Plus, t, BtnKind::Primary).clicked() {
                self.open_new_action(target, ActionKind::default_for_index(1));
            }
            let w = (ui.available_width() - 120.0).clamp(160.0, 232.0);
            let resp = search_box(
                ui,
                &pal,
                &mut self.search_query,
                tr(zh, "搜索名称或按键", "Search name or key"),
                "Ctrl F",
                tr(zh, "清除搜索", "Clear search"),
                w,
            );
            if std::mem::take(&mut self.focus_search) {
                resp.request_focus();
            }
        });

        ui.horizontal(|ui| {
            self.profile_controls(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.selection_toolbar(ui, target);
            });
        });
        self.render_action_tree(ui);
    }

    fn profile_controls(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let options: Vec<(usize, String)> = self
            .config
            .profiles
            .iter()
            .enumerate()
            .map(|(i, p)| (i, p.name.clone()))
            .collect();
        let mut sel = self.config.active_profile_idx;
        // 窄窗口给右侧工具栏让位
        let w = (ui.available_width() - 360.0).clamp(160.0, 200.0);
        if dropdown(ui, &pal, "main_profile", &mut sel, &options, w) {
            self.config.active_profile_idx = sel;
            self.selected_node_id = self.config.active_profile().items.first().map(|n| n.id);
            self.persist_and_sync();
        }
        let id = ui.id().with("profile_menu");
        let open = ui.memory(|m| m.is_popup_open(id));
        let tip = tr(zh, "管理配置", "Manage profile");
        let more = icon_button(ui, &pal, Icon::More, true, open, tip);
        if more.clicked() {
            toggle_popup(ui.ctx(), id);
        }
        popup(ui, &pal, id, more.rect, false, 248.0, |ui| {
            let mut picked = true;
            let has_items = !self.config.active_profile().items.is_empty();
            let many = self.config.profiles.len() > 1;
            let t = tr(zh, "新建配置", "New profile");
            if menu_item(ui, &pal, Some(Icon::Plus), t, "", true, false) {
                self.profile_dialog = Some(ProfileDialogState {
                    is_rename: false,
                    name: format!(
                        "{} {}",
                        tr(zh, "配置", "Profile"),
                        self.config.profiles.len() + 1
                    ),
                    copy_current: false,
                    status_msg: None,
                });
            } else if menu_item(
                ui,
                &pal,
                Some(Icon::Pencil),
                tr(zh, "重命名", "Rename"),
                "",
                true,
                false,
            ) {
                self.profile_dialog = Some(ProfileDialogState {
                    is_rename: true,
                    name: self.config.active_profile().name.clone(),
                    copy_current: false,
                    status_msg: None,
                });
            } else if menu_item(
                ui,
                &pal,
                Some(Icon::Duplicate),
                tr(zh, "复制为菜单", "Copy as a menu"),
                "Ctrl+Shift+C",
                has_items,
                false,
            ) {
                self.copy_entire_profile_as_folder();
            } else {
                picked = false;
            }
            menu_separator(ui, &pal);
            let t = tr(zh, "清空全部动作", "Remove all actions");
            if menu_item(ui, &pal, Some(Icon::Eraser), t, "Ctrl+Del", has_items, true) {
                self.confirm = Some(ConfirmAction::DeleteAll);
                picked = true;
            }
            let t = tr(zh, "删除这个配置", "Delete this profile");
            if menu_item(ui, &pal, Some(Icon::Trash), t, "", many, true) {
                self.confirm = Some(ConfirmAction::DeleteProfile);
                picked = true;
            }
            if picked {
                close_popup(ui.ctx());
            }
        });
    }

    /// 选中项操作（右对齐，因此按从右到左的顺序添加）。
    fn selection_toolbar(&mut self, ui: &mut Ui, target: Option<u64>) {
        let pal = self.palette;
        let zh = self.zh();
        ui.spacing_mut().item_spacing.x = 2.0;
        let gap = |ui: &mut Ui| {
            let (r, _) = ui.allocate_exact_size(vec2(13.0, 16.0), Sense::hover());
            ui.painter()
                .vline(r.center().x, r.y_range(), Stroke::new(1.0_f32, pal.divider));
        };
        let sel = self
            .selected_node_id
            .and_then(|id| find_node(&self.config.active_profile().items, id))
            .map(|n| (n.id, n.kind.is_separator()));
        let mut cmd = None;
        let has = sel.is_some();
        let editable = sel.is_some_and(|(_, sep)| !sep);
        let id = sel.map_or(0, |s| s.0);
        let mut btn = |ui: &mut Ui, icon, on: bool, cn, en, c: TreeCommand| {
            if icon_button(ui, &pal, icon, on, false, tr(zh, cn, en)).clicked() {
                cmd = Some(c);
            }
        };
        use TreeCommand::*;
        btn(
            ui,
            Icon::Trash,
            has,
            "删除 (Del)",
            "Delete (Del)",
            Delete(id),
        );
        gap(ui);
        btn(
            ui,
            Icon::ArrowDown,
            has,
            "下移 (Ctrl+↓)",
            "Move down (Ctrl+Down)",
            MoveDown(id),
        );
        btn(
            ui,
            Icon::ArrowUp,
            has,
            "上移 (Ctrl+↑)",
            "Move up (Ctrl+Up)",
            MoveUp(id),
        );
        gap(ui);
        btn(
            ui,
            Icon::Paste,
            self.clipboard_node.is_some(),
            "粘贴 (Ctrl+V)",
            "Paste (Ctrl+V)",
            PasteInto(target),
        );
        btn(ui, Icon::Cut, has, "剪切 (Ctrl+X)", "Cut (Ctrl+X)", Cut(id));
        btn(
            ui,
            Icon::Copy,
            has,
            "复制 (Ctrl+C)",
            "Copy (Ctrl+C)",
            Copy(id),
        );
        gap(ui);
        btn(
            ui,
            Icon::Play,
            editable,
            "立即执行一次",
            "Run once now",
            TestRun(id),
        );
        btn(
            ui,
            Icon::Pencil,
            editable,
            "编辑 (Enter)",
            "Edit (Enter)",
            Edit(id),
        );
        if let Some(c) = cmd {
            self.apply_tree_command(c);
        }
    }

    fn render_action_tree(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let user_mods = self.config.user_mod_names();
        let mut cmds: Vec<TreeCommand> = Vec::new();
        let (pointer, released, esc) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.any_released(),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if esc {
            self.drag = None;
        }
        let drag_id = self.drag.as_ref().map(|d| d.id);
        let mut drop: Option<(u64, DropPos)> = None;
        let mut drag_start = None;
        let scroll_to = std::mem::take(&mut self.scroll_to_selected);
        let searching = self.search_cache.is_some();

        card_with_margin(ui, &pal, egui::Margin::same(4.0), |ui| {
            let h = (ui.available_height() - 5.0).max(0.0);
            ui.set_min_height(h);
            let rows = flatten_visible(
                &self.config.active_profile().items,
                self.search_cache.as_ref(),
            );
            if rows.is_empty() {
                if searching {
                    if empty_state(
                        ui,
                        &pal,
                        Icon::Search,
                        tr(zh, "没有匹配的动作", "No matching actions"),
                        tr(
                            zh,
                            "换个名称、按键或动作类型试试",
                            "Try another name, key or action type",
                        ),
                        Some(tr(zh, "清除搜索", "Clear search")),
                    ) {
                        cmds.push(TreeCommand::ClearSearch);
                    }
                } else if empty_state(
                    ui,
                    &pal,
                    Icon::Keyboard,
                    tr(zh, "这个配置还没有动作", "No actions in this profile"),
                    tr(
                        zh,
                        "给按键或鼠标键指定一件事，例如把 CapsLock 改成 Esc",
                        "Give a key or mouse button something to do, such as turning CapsLock into Esc",
                    ),
                    Some(tr(zh, "新建动作", "New action")),
                ) {
                    cmds.push(TreeCommand::AddChildAction(u64::MAX));
                }
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt("action_tree")
                .max_height(h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (node, depth) in &rows {
                        let row = TreeRow {
                            node,
                            depth: *depth,
                            selected: self.selected_node_id == Some(node.id),
                            cfg: &self.config,
                            user_mods: &user_mods,
                            drag_id,
                            pointer,
                            searching,
                        };
                        let out = row.show(ui, &pal, zh, &mut cmds);
                        if out.drop.is_some() {
                            drop = out.drop;
                        }
                        if out.drag_started {
                            drag_start = Some(node.id);
                        }
                        if scroll_to && self.selected_node_id == Some(node.id) {
                            ui.scroll_to_rect(out.rect, None);
                        }
                    }
                    if !searching {
                        let t = tr(zh, "添加动作", "Add an action");
                        if menu_item(ui, &pal, Some(Icon::Plus), t, "", true, false) {
                            cmds.push(TreeCommand::AddChildAction(u64::MAX));
                        }
                    }
                });
        });

        if let (None, Some(id)) = (&self.drag, drag_start) {
            self.drag = Some(DragState { id, target: None });
        }
        if let Some(d) = &mut self.drag {
            d.target = drop;
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if released {
            if let Some(DragState {
                id,
                target: Some((target, pos)),
            }) = self.drag.take()
            {
                if target != id
                    && !is_descendant(&self.config.active_profile().items, id, target)
                    && move_node_to(&mut self.config.active_profile_mut().items, id, target, pos)
                {
                    self.persist_and_sync();
                }
            }
        }
        for cmd in cmds {
            self.apply_tree_command(cmd);
        }
    }

    pub(super) fn apply_tree_command(&mut self, cmd: TreeCommand) {
        let zh = self.zh();
        match cmd {
            TreeCommand::ClearSearch => self.search_query.clear(),
            TreeCommand::Select(id) => {
                self.selected_node_id = Some(id);
                self.mark_ui_state_dirty();
            }
            TreeCommand::ToggleExpand(id) => {
                if let Some(n) = find_node_mut(&mut self.config.active_profile_mut().items, id) {
                    n.expanded = !n.expanded;
                }
                self.persist_and_sync();
            }
            TreeCommand::ToggleEnabled(id, en) => {
                if let Some(n) = find_node_mut(&mut self.config.active_profile_mut().items, id) {
                    n.enabled = en;
                }
                self.persist_and_sync();
            }
            TreeCommand::Edit(id) => self.open_edit_action(id),
            TreeCommand::TestRun(id) => self.test_run(id),
            TreeCommand::MoveUp(id) | TreeCommand::MoveDown(id) => {
                let delta = if matches!(cmd, TreeCommand::MoveUp(_)) {
                    -1
                } else {
                    1
                };
                if move_node(&mut self.config.active_profile_mut().items, id, delta) {
                    self.scroll_to_selected = true;
                    self.persist_and_sync();
                }
            }
            TreeCommand::Delete(id) => self.delete_node(id),
            TreeCommand::AddChildAction(pid) => {
                let parent = (pid != u64::MAX).then_some(pid);
                self.open_new_action(parent, ActionKind::default_for_index(1));
            }
            TreeCommand::AddChildFolder(pid) => {
                self.open_new_action(Some(pid), Self::new_popup_menu_kind());
            }
            TreeCommand::AddChildSeparator(pid) => self.open_new_separator(Some(pid)),
            TreeCommand::Cut(id) => {
                let name = find_node(&self.config.active_profile().items, id)
                    .map(|n| n.name.clone())
                    .unwrap_or_default();
                self.push_undo(if zh {
                    format!("剪切“{name}”")
                } else {
                    format!("Cut \"{name}\"")
                });
                if let Some(n) = remove_node(&mut self.config.active_profile_mut().items, id) {
                    self.clipboard_node = Some(n);
                    self.selected_node_id = None;
                    self.persist_and_sync();
                }
            }
            TreeCommand::Copy(id) => {
                if let Some(n) = find_node(&self.config.active_profile().items, id) {
                    self.clipboard_node = Some(n.clone());
                    self.info_toast(tr(zh, "已复制动作", "Action copied").to_owned());
                }
            }
            TreeCommand::PasteInto(pid) => self.paste_clipboard_node(pid),
        }
    }

    /// 列表键盘导航：上下移动选中项，左右收起/展开菜单，空格切换启用。
    pub(super) fn handle_tree_keys(&mut self, ctx: &egui::Context) {
        use egui::Key;
        if ctx.memory(|m| m.focused().is_some()) || popup_active(ctx) {
            return;
        }
        let (up, down, left, right, space, plain) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::Space),
                i.modifiers.is_none(),
            )
        });
        if !plain || !(up || down || left || right || space) {
            return;
        }
        let rows = flatten_visible(
            &self.config.active_profile().items,
            self.search_cache.as_ref(),
        );
        let cur = rows
            .iter()
            .position(|(n, _)| Some(n.id) == self.selected_node_id);
        if up || down {
            let next = match cur {
                None => 0,
                Some(i) if up => i.saturating_sub(1),
                Some(i) => (i + 1).min(rows.len().saturating_sub(1)),
            };
            let id = rows.get(next).map(|(n, _)| n.id);
            if let Some(id) = id {
                self.scroll_to_selected = true;
                self.apply_tree_command(TreeCommand::Select(id));
            }
            return;
        }
        let Some((n, _)) = cur.map(|i| rows[i]) else {
            return;
        };
        let cmd = if space && !n.kind.is_separator() {
            TreeCommand::ToggleEnabled(n.id, !n.enabled)
        } else if n.kind.is_folder() && ((left && n.expanded) || (right && !n.expanded)) {
            TreeCommand::ToggleExpand(n.id)
        } else {
            return;
        };
        self.apply_tree_command(cmd);
    }

    pub(super) fn test_run(&mut self, id: u64) {
        if let Some(node) = find_node(&self.config.active_profile().items, id).cloned() {
            let name = node.name.clone();
            self.engine.execute_node_async(node);
            let zh = self.zh();
            self.info_toast(if zh {
                format!("已执行“{name}”")
            } else {
                format!("Ran \"{name}\"")
            });
        }
    }

    // ------------------------------------------------------------ 例外规则

    fn new_exception(&mut self) {
        let id = self.config.alloc_id();
        self.exception_page = Some(ExceptionDialogState::new_rule(id));
    }

    fn render_exceptions_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let new_label = tr(zh, "新建规则", "New rule");
        page_header(
            ui,
            &pal,
            Page::Exceptions.title(zh),
            tr(
                zh,
                "让动作只在某些程序里生效，或避开某些程序",
                "Limit actions to certain programs, or keep them out of others",
            ),
            120.0,
            |ui| {
                if button_icon(ui, &pal, Icon::Plus, new_label, BtnKind::Primary).clicked() {
                    self.new_exception();
                }
            },
        );
        if self.exception_page.is_none() {
            let Some(first) = self.config.exceptions.first().cloned() else {
                if empty_state(
                    ui,
                    &pal,
                    Icon::Shield,
                    tr(zh, "还没有例外规则", "No exception rules yet"),
                    tr(
                        zh,
                        "建一条规则选好程序，再到动作的“生效范围”里使用它",
                        "Create a rule, pick its programs, then choose it as an action's scope",
                    ),
                    Some(new_label),
                ) {
                    self.new_exception();
                }
                return;
            };
            self.exception_page = Some(ExceptionDialogState::edit_rule(first));
        }

        let body = ui.available_rect_before_wrap();
        let left = body.with_max_x(body.left() + 224.0);
        let right = body.with_min_x(left.right() + 25.0);
        ui.painter().vline(
            left.right() + 12.0,
            body.y_range(),
            Stroke::new(1.0_f32, pal.divider),
        );
        let editing = self.exception_page.as_ref().map(|s| s.rule.id);
        let draft = editing.filter(|id| !self.config.exceptions.iter().any(|e| e.id == *id));
        let mut open = None;
        let mut lui = ui.new_child(egui::UiBuilder::new().id_salt("rules").max_rect(left));
        egui::ScrollArea::vertical()
            .id_salt("exceptions_list")
            .auto_shrink([false, false])
            .show(&mut lui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for rule in &self.config.exceptions {
                    let n = rule.entries.len();
                    let sub = if zh {
                        format!("{n} 个条目")
                    } else {
                        format!("{n} entries")
                    };
                    let on = editing == Some(rule.id);
                    if list_row(ui, &pal, None, &rule.name, Some(&sub), on).clicked() && !on {
                        open = Some(rule.clone());
                    }
                }
                if draft.is_some() {
                    list_row(
                        ui,
                        &pal,
                        None,
                        tr(zh, "新规则", "New rule"),
                        Some(tr(zh, "尚未保存", "Not saved yet")),
                        true,
                    );
                }
            });
        if let Some(rule) = open {
            self.exception_page = Some(ExceptionDialogState::edit_rule(rule));
        }

        let Some(mut st) = self.exception_page.take() else {
            return;
        };
        let mut keep = true;
        let saved = self
            .config
            .exceptions
            .iter()
            .find(|e| e.id == st.rule.id)
            .cloned();
        let dirty = saved.as_ref() != Some(&st.rule);
        let mut rui = ui.new_child(egui::UiBuilder::new().id_salt("rule").max_rect(right));
        let ui = &mut rui;
        let h = body.height() - if dirty { SAVE_BAR_H } else { 0.0 };
        scroll(ui, "exception_editor", h, |ui| {
            render_exception_editor(ui, &mut st, &pal, zh);
            if saved.is_some() {
                ui.add_space(16.0);
                let t = tr(zh, "删除这条规则", "Delete this rule");
                if button_icon(ui, &pal, Icon::Trash, t, BtnKind::Ghost).clicked() {
                    self.confirm = Some(ConfirmAction::DeleteException(st.rule.id));
                }
            }
        });
        if dirty {
            match save_bar(ui, &pal, zh, tr(zh, "保存规则", "Save rule")) {
                Some(true) => match validate_exception(&st.rule, &self.config, zh) {
                    Ok(()) => {
                        match self
                            .config
                            .exceptions
                            .iter_mut()
                            .find(|e| e.id == st.rule.id)
                        {
                            Some(e) => *e = st.rule.clone(),
                            None => self.config.exceptions.push(st.rule.clone()),
                        }
                        st.editing_id = Some(st.rule.id);
                        st.status_msg = None;
                        if self.persist_and_sync() {
                            let t = tr(zh, "例外规则已保存", "Rule saved").to_owned();
                            self.toast(ToastKind::Success, t, false);
                        }
                    }
                    Err(e) => st.status_msg = Some(e),
                },
                Some(false) => match saved {
                    Some(r) => st = ExceptionDialogState::edit_rule(r),
                    None => keep = false,
                },
                None => {}
            }
        }
        if keep {
            self.exception_page = Some(st);
        }
    }

    // ------------------------------------------------------------ 自定义修饰键

    fn render_modifiers_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        page_header(
            ui,
            &pal,
            Page::Modifiers.title(zh),
            modifiers_intro(zh),
            0.0,
            |_| {},
        );
        let mut fresh = UserModifiersDialogState::from_config(&self.config);
        if fresh.auto_name {
            // 编辑器会按键名重写名称，比较前先取得同样的结果，避免误报“未保存”
            for s in &mut fresh.slots {
                s.name = s.key.map(|k| k.display_name()).unwrap_or_default();
            }
        }
        let mut st = self.modifiers_page.take().unwrap_or_else(|| fresh.clone());
        let dirty = st.auto_name != fresh.auto_name || st.slots != fresh.slots;
        let h = (ui.available_height() - if dirty { SAVE_BAR_H } else { 0.0 }).max(0.0);
        scroll(ui, "modifiers_page", h, |ui| {
            render_modifiers_editor(ui, &mut st, &self.engine, &pal, zh);
        });
        if dirty {
            match save_bar(ui, &pal, zh, tr(zh, "保存修饰键", "Save modifiers")) {
                Some(true) => match validate_modifiers(&st.slots, zh) {
                    Ok(()) => {
                        stop_modifier_capture(&mut st, &self.engine);
                        self.config.user_modifiers = st.slots.clone();
                        self.config.user_modifiers_auto_name = st.auto_name;
                        st.status_msg = None;
                        if self.persist_and_sync() {
                            let t = tr(zh, "自定义修饰键已保存", "Modifiers saved").to_owned();
                            self.toast(ToastKind::Success, t, false);
                        }
                    }
                    Err(e) => st.status_msg = Some(e),
                },
                Some(false) => {
                    stop_modifier_capture(&mut st, &self.engine);
                    st = fresh;
                }
                None => {}
            }
        }
        self.modifiers_page = Some(st);
    }

    // ------------------------------------------------------------ 扩展剪贴板

    fn render_clipboard_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        // 防抖保存：停顿 800ms 后落盘，不每字符写盘
        if let Some(deadline) = self.clipboard_save_deadline {
            let now = Instant::now();
            if now >= deadline {
                self.clipboard_save_deadline = None;
                self.persist_and_sync();
            } else {
                ui.ctx().request_repaint_after(deadline - now);
            }
        }
        page_header(
            ui,
            &pal,
            Page::Clipboard.title(zh),
            tr(
                zh,
                "10 个文本槽位，用“扩展剪贴板”动作存取",
                "Ten text slots used by Extended clipboard actions",
            ),
            0.0,
            |_| {},
        );
        let h = ui.available_height();
        scroll(ui, "clipboard_page", h, |ui| {
            group(ui, &pal, "", |ui| {
                let n = self.config.extended_clipboard.len();
                for i in 0..n {
                    if i > 0 {
                        divider(ui, &pal);
                    }
                    self.clipboard_row(ui, &pal, zh, i);
                }
            });
            hint(
                ui,
                &pal,
                tr(
                    zh,
                    "内容在本机用 Windows DPAPI 加密保存，默认不随配置导出；若导出时选择包含，备份文件中将是明文。请不要长期存放密码。",
                    "Slots are encrypted on this PC with Windows DPAPI and left out of exports by default. If you include them, the backup holds plain text. Avoid keeping passwords here.",
                ),
            );
        });
    }

    fn clipboard_row(&mut self, ui: &mut Ui, pal: &Palette, zh: bool, i: usize) {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 48.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let (r, _) = ui.allocate_exact_size(vec2(28.0, CTRL_HEIGHT), Sense::hover());
                ui.painter().text(
                    r.left_center(),
                    Align2::LEFT_CENTER,
                    i + 1,
                    font(12.0),
                    pal.text_hint,
                );
                let width = (ui.available_width() - 3.0 * 34.0 - 8.0).max(120.0);
                let resp = text_input(
                    ui,
                    pal,
                    &mut self.config.extended_clipboard[i],
                    tr(zh, "空", "Empty"),
                    width,
                );
                if resp.changed() {
                    self.clipboard_save_deadline =
                        Some(Instant::now() + Duration::from_millis(800));
                }
                if resp.lost_focus() && self.clipboard_save_deadline.take().is_some() {
                    self.persist_and_sync();
                }
                ui.add_space(6.0);
                let filled = !self.config.extended_clipboard[i].is_empty();
                let t = tr(zh, "复制到系统剪贴板", "Copy to the system clipboard");
                if icon_button(ui, pal, Icon::Copy, filled, false, t).clicked() {
                    let content = self.config.extended_clipboard[i].clone();
                    if crate::win_engine::set_clipboard_text(&content) {
                        self.info_toast(if zh {
                            format!("已复制槽位 {}", i + 1)
                        } else {
                            format!("Copied slot {}", i + 1)
                        });
                    } else {
                        self.clipboard_write_failed();
                    }
                }
                let t = tr(zh, "用系统剪贴板内容填入", "Fill from the system clipboard");
                if icon_button(ui, pal, Icon::Paste, true, false, t).clicked() {
                    match crate::win_engine::get_clipboard_text() {
                        Some(text) => {
                            self.config.extended_clipboard[i] = text;
                            self.persist_and_sync();
                        }
                        None => self.error_toast(
                            tr(
                                zh,
                                "系统剪贴板里没有文本",
                                "The system clipboard has no text",
                            )
                            .to_owned(),
                        ),
                    }
                }
                let t = tr(zh, "清空槽位", "Clear slot");
                if icon_button(ui, pal, Icon::Close, filled, false, t).clicked() {
                    let label = if zh {
                        format!("清空槽位 {}", i + 1)
                    } else {
                        format!("Clear slot {}", i + 1)
                    };
                    self.push_undo(label);
                    self.config.extended_clipboard[i].clear();
                    self.persist_and_sync();
                    let t = if zh {
                        format!("已清空槽位 {}", i + 1)
                    } else {
                        format!("Cleared slot {}", i + 1)
                    };
                    self.toast(ToastKind::Info, t, true);
                }
            },
        );
    }

    fn clipboard_write_failed(&mut self) {
        let zh = self.zh();
        self.error_toast(
            tr(
                zh,
                "写入系统剪贴板失败，可能正被其他程序占用，请重试",
                "Could not write to the system clipboard. Another program may be using it; try again",
            )
            .to_owned(),
        );
    }

    // ------------------------------------------------------------ 日志

    fn render_logs_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let any = !self.logs.is_empty();
        page_header(
            ui,
            &pal,
            Page::Logs.title(zh),
            tr(
                zh,
                "最近的触发与执行记录，最新的在最上面",
                "Recent triggers and runs, newest first",
            ),
            200.0,
            |ui| {
                if !any {
                    return;
                }
                let t = tr(zh, "复制全部", "Copy all");
                if button_icon(ui, &pal, Icon::Copy, t, BtnKind::Secondary).clicked() {
                    let all: Vec<&str> = self.logs.iter().map(String::as_str).collect();
                    if crate::win_engine::set_clipboard_text(&all.join("\n")) {
                        self.info_toast(tr(zh, "日志已复制", "Logs copied").to_owned());
                    } else {
                        self.clipboard_write_failed();
                    }
                }
                if button(ui, &pal, tr(zh, "清空", "Clear"), BtnKind::Ghost).clicked() {
                    self.logs.clear();
                    self.logs.shrink_to_fit();
                }
            },
        );
        if !any {
            empty_state(
                ui,
                &pal,
                Icon::Logs,
                tr(zh, "还没有记录", "Nothing logged yet"),
                tr(
                    zh,
                    "触发动作后，执行结果会显示在这里",
                    "Results appear here once an action runs",
                ),
                None,
            );
            return;
        }
        card_with_margin(ui, &pal, egui::Margin::symmetric(16.0, 8.0), |ui| {
            let h = (ui.available_height() - 9.0).max(0.0);
            egui::ScrollArea::vertical()
                .id_salt("logs_scroll")
                .max_height(h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for line in &self.logs {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(line)
                                    .font(font_mono(12.0))
                                    .color(pal.text_muted),
                            )
                            .selectable(true)
                            .wrap(),
                        );
                    }
                });
        });
    }

    // ------------------------------------------------------------ 选项

    fn render_options_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        page_header(
            ui,
            &pal,
            Page::Options.title(zh),
            tr(
                zh,
                "外观立即生效，其余更改需要保存",
                "Appearance applies right away; other changes need saving",
            ),
            0.0,
            |_| {},
        );
        let mut st = self
            .options_page
            .take()
            .unwrap_or_else(|| OptionsDialogState::from_config(&self.config));
        let prefs_before = self.prefs;
        let dirty = st.opts != self.config.options || st.status_msg.is_some();
        let h = (ui.available_height() - if dirty { SAVE_BAR_H } else { 0.0 }).max(0.0);
        scroll(ui, "options_page", h, |ui| {
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width().min(FORM_W));
                if let Some(msg) = st.status_msg.clone() {
                    banner(ui, &pal, BannerKind::Error, &msg);
                    ui.add_space(8.0);
                }
                let status = self.material_session.status_text(zh);
                render_appearance_section(ui, &mut self.prefs, &pal, zh, Some(&status));
                group(ui, &pal, tr(zh, "语言", "Language"), |ui| {
                    let mut lang = self.config.language;
                    let t = tr(zh, "界面语言", "Display language");
                    setting_row(ui, &pal, t, None, 200.0, |ui| {
                        segmented(
                            ui,
                            &pal,
                            &mut lang,
                            &[
                                (UiLanguage::Chinese, "简体中文"),
                                (UiLanguage::English, "English"),
                            ],
                        );
                    });
                    if lang != self.config.language {
                        self.config.language = lang;
                        self.persist_and_sync();
                    }
                });
                render_general_and_recording_section(ui, &mut st, &mut self.prefs, &pal, zh);
                render_delays_and_remapping_section(ui, &mut st, &pal, zh);
                group(ui, &pal, tr(zh, "备份", "Backup"), |ui| {
                    setting_row(
                        ui,
                        &pal,
                        tr(zh, "导入与导出", "Import and export"),
                        Some(tr(
                            zh,
                            "也可以从 ATNSOFT Key Manager 迁移",
                            "Also migrates from ATNSOFT Key Manager",
                        )),
                        208.0,
                        |ui| {
                            let t = tr(zh, "导出", "Export");
                            if button_icon(ui, &pal, Icon::Export, t, BtnKind::Secondary).clicked()
                            {
                                self.open_export();
                            }
                            let t = tr(zh, "导入", "Import");
                            if button_icon(ui, &pal, Icon::Import, t, BtnKind::Secondary).clicked()
                            {
                                self.import_export_dialog =
                                    Some(ImportExportDialogState::new(false, false));
                            }
                        },
                    );
                });
                self.render_update_section(ui, &pal, zh);
            });
        });
        if dirty {
            match save_bar(ui, &pal, zh, tr(zh, "保存选项", "Save options")) {
                Some(true) if try_apply_options(&mut st, zh) => {
                    self.config.options = st.opts.clone();
                    if self.persist_and_sync() {
                        let t = tr(zh, "选项已保存", "Options saved").to_owned();
                        self.toast(ToastKind::Success, t, false);
                    }
                }
                Some(false) => st = OptionsDialogState::from_config(&self.config),
                _ => {}
            }
        }
        if self.prefs != prefs_before {
            self.mark_ui_state_dirty();
            self.save_ui_state();
        }
        self.options_page = Some(st);
    }

    fn render_update_section(&mut self, ui: &mut Ui, pal: &Palette, zh: bool) {
        let ctx = ui.ctx().clone();
        group(ui, pal, tr(zh, "更新", "Updates"), |ui| {
            let source = if zh {
                format!("从 GitHub {} 获取", updater::GITHUB_REPO)
            } else {
                format!("From GitHub {}", updater::GITHUB_REPO)
            };
            let status = self.update_status.clone();
            let release = self
                .update_available
                .as_ref()
                .map(|i| (i.release_url.clone(), i.notes.trim().to_owned()));
            setting_row(
                ui,
                pal,
                &status,
                Some(&source),
                224.0,
                |ui| match &release {
                    Some((url, _)) => {
                        if self.update_downloading {
                            return;
                        }
                        let t = tr(zh, "立即更新", "Update now");
                        if button(ui, pal, t, BtnKind::Primary).clicked() {
                            self.start_update_download(&ctx);
                        }
                        let t = tr(zh, "查看说明", "Release notes");
                        if button(ui, pal, t, BtnKind::Ghost).clicked() {
                            updater::open_release_page(url);
                        }
                    }
                    None => {
                        let busy = self.update_checking || self.update_downloading;
                        let t = if self.update_checking {
                            tr(zh, "正在检查…", "Checking…")
                        } else {
                            tr(zh, "检查更新", "Check for updates")
                        };
                        if button_enabled(ui, pal, t, BtnKind::Secondary, !busy).clicked() {
                            self.start_update_check(&ctx, false);
                        }
                    }
                },
            );
            if let Some(p) = &self.update_progress {
                let f = p
                    .total
                    .filter(|&t| t > 0)
                    .map(|t| p.downloaded as f32 / t as f32);
                progress_bar(ui, pal, f);
                ui.add_space(12.0);
            }
            if let Some((_, notes)) = release.filter(|(_, n)| !n.is_empty()) {
                hint(ui, pal, &notes.chars().take(240).collect::<String>());
                ui.add_space(12.0);
            }
            divider(ui, pal);
            switch_row(
                ui,
                pal,
                tr(zh, "启动时检查更新", "Check for updates at startup"),
                Some(tr(
                    zh,
                    "有新版本时提示，不会自动安装",
                    "Tells you about new versions; never installs on its own",
                )),
                &mut self.prefs.auto_check_updates,
            );
        });
    }
}

// ================================================================ 动作行

struct TreeRow<'a> {
    node: &'a ActionNode,
    depth: usize,
    selected: bool,
    cfg: &'a AppConfig,
    user_mods: &'a [String],
    drag_id: Option<u64>,
    pointer: Option<Pos2>,
    searching: bool,
}

struct RowOut {
    rect: Rect,
    drop: Option<(u64, DropPos)>,
    drag_started: bool,
}

impl TreeRow<'_> {
    fn show(&self, ui: &mut Ui, pal: &Palette, zh: bool, cmds: &mut Vec<TreeCommand>) -> RowOut {
        let node = self.node;
        let id = node.id;
        let separator = node.kind.is_separator();
        // 行不进入 Tab 序列：列表用方向键浏览
        let sense = Sense {
            click: true,
            drag: !separator,
            focusable: false,
        };
        let h = if separator { 20.0 } else { ROW_H };
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), sense);
        let mut out = RowOut {
            rect,
            drop: None,
            drag_started: resp.drag_started_by(egui::PointerButton::Primary) && !self.searching,
        };
        if resp.clicked() || resp.secondary_clicked() || out.drag_started {
            cmds.push(TreeCommand::Select(id));
        }
        if resp.double_clicked() && !separator {
            cmds.push(TreeCommand::Edit(id));
        }
        resp.context_menu(|ui| self.context_menu(ui, pal, zh, cmds));

        if ui.is_rect_visible(rect) {
            if self.selected || self.drag_id == Some(id) {
                ui.painter().rect_filled(rect, CTRL_RADIUS, pal.selected);
            } else if resp.hovered() && self.drag_id.is_none() {
                ui.painter().rect_filled(rect, CTRL_RADIUS, pal.hover);
            }
        }
        let x = rect.left() + 8.0 + self.depth as f32 * INDENT;
        if separator {
            ui.painter().hline(
                x + 20.0..=rect.right() - 12.0,
                rect.center().y,
                Stroke::new(1.0_f32, pal.border),
            );
        } else {
            self.contents(ui, pal, zh, rect, x, cmds);
        }

        // 拖放落点：上/下边缘插入，菜单中部放入其中
        if let (Some(d), Some(p)) = (self.drag_id, self.pointer) {
            if d != id && rect.contains(p) {
                let rel = (p.y - rect.top()) / rect.height();
                let pos = if node.kind.is_folder() && (0.3..0.7).contains(&rel) {
                    DropPos::Into
                } else if rel < 0.5 {
                    DropPos::Before
                } else {
                    DropPos::After
                };
                out.drop = Some((id, pos));
                let line = Stroke::new(2.0_f32, pal.accent);
                match pos {
                    DropPos::Before => ui.painter().hline(x..=rect.right(), rect.top(), line),
                    DropPos::After => ui.painter().hline(x..=rect.right(), rect.bottom(), line),
                    DropPos::Into => ui
                        .painter()
                        .rect_stroke(rect.shrink(1.0), CTRL_RADIUS, line),
                };
            }
        }
        out
    }

    fn contents(
        &self,
        ui: &mut Ui,
        pal: &Palette,
        zh: bool,
        rect: Rect,
        x: f32,
        cmds: &mut Vec<TreeCommand>,
    ) {
        let node = self.node;
        let cy = rect.center().y;

        if node.kind.is_folder() && !self.searching {
            let r = Rect::from_center_size(pos2(x + 8.0, cy), Vec2::splat(24.0));
            let c = ui.interact(
                r,
                ui.id().with(("chevron", node.id)),
                Sense {
                    click: true,
                    drag: false,
                    focusable: false,
                },
            );
            if c.clicked() {
                cmds.push(TreeCommand::ToggleExpand(node.id));
            }
            let icon = if node.expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            let color = if c.hovered() { pal.text } else { pal.text_hint };
            let ir = Rect::from_center_size(r.center(), Vec2::splat(14.0));
            paint_icon(ui.painter(), ir, icon, color);
        }

        // 右侧固定列：开关始终在同一位置，悬停不移动内容
        let sw = Rect::from_center_size(pos2(rect.right() - 32.0, cy), vec2(40.0, 24.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("enable", node.id))
                .max_rect(sw),
        );
        let mut on = node.enabled;
        if switch(&mut child, pal, &mut on)
            .on_hover_text(if node.enabled {
                tr(zh, "停用", "Disable")
            } else {
                tr(zh, "启用", "Enable")
            })
            .changed()
        {
            cmds.push(TreeCommand::ToggleEnabled(node.id, on));
        }
        if !ui.is_rect_visible(rect) {
            return;
        }

        let p = ui.painter();
        let mut right = sw.left() - 16.0;
        if node.trigger.key.is_some() {
            let s = node.trigger.display_summary(self.user_mods);
            let w = keycaps_width(p, &s);
            paint_keycaps(p, pal, right - w, cy, &s, node.enabled);
            right -= w + 12.0;
        }
        if node.condition.scope != ExceptionScope::Everywhere {
            let dangling = matches!(node.condition.scope, ExceptionScope::Exception(id)
                if !self.cfg.exceptions.iter().any(|e| e.id == id));
            let text = self.cfg.exception_name(&node.condition.scope, zh);
            let w = (text_width(ui, &text, font(11.0)) + 14.0).min(144.0).ceil();
            let r = Rect::from_min_size(pos2(right - w, cy - 10.0), vec2(w, 20.0));
            if dangling {
                p.rect_filled(r, SMALL_RADIUS, pal.danger_soft);
                let g = fit_text(p, &text, font(11.0), pal.danger, w - 12.0);
                p.galley(r.center() - g.size() / 2.0, g, pal.danger);
            } else {
                paint_badge(p, pal, r, &text);
            }
            right -= w + 12.0;
        }

        let icon_color = if node.enabled {
            pal.text_muted
        } else {
            pal.disabled
        };
        paint_icon(
            p,
            Rect::from_center_size(pos2(x + 32.0, cy), Vec2::splat(18.0)),
            Icon::for_action(&node.kind),
            icon_color,
        );
        let left = x + 52.0;
        let f = if node.kind.is_folder() {
            font_semibold(14.0)
        } else {
            font(14.0)
        };
        let color = if node.enabled {
            pal.text
        } else {
            pal.text_hint
        };
        let g = fit_text(p, &node.name, f, color, right - left);
        p.galley(pos2(left, cy - g.size().y / 2.0), g, color);
    }

    fn context_menu(&self, ui: &mut Ui, pal: &Palette, zh: bool, cmds: &mut Vec<TreeCommand>) {
        ui.set_width(232.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        let id = self.node.id;
        let folder = self.node.kind.is_folder();
        let before = cmds.len();
        let mut item = |ui: &mut Ui, icon, text: &str, key: &str, danger, c: TreeCommand| {
            if menu_item(ui, pal, Some(icon), text, key, true, danger) {
                cmds.push(c);
            }
        };
        use TreeCommand::*;
        if !self.node.kind.is_separator() {
            let t = tr(zh, "编辑", "Edit");
            item(ui, Icon::Pencil, t, "Enter", false, Edit(id));
            let t = tr(zh, "立即执行一次", "Run once now");
            item(ui, Icon::Play, t, "", false, TestRun(id));
            menu_separator(ui, pal);
        }
        if folder {
            let t = tr(zh, "在菜单里新建动作", "New action in this menu");
            item(ui, Icon::Plus, t, "", false, AddChildAction(id));
            let t = tr(zh, "新建子菜单", "New submenu");
            item(ui, Icon::FolderPlus, t, "", false, AddChildFolder(id));
            let t = tr(zh, "插入分隔线", "Insert separator");
            item(ui, Icon::Separator, t, "", false, AddChildSeparator(id));
            menu_separator(ui, pal);
        }
        let t = tr(zh, "剪切", "Cut");
        item(ui, Icon::Cut, t, "Ctrl+X", false, Cut(id));
        let t = tr(zh, "复制", "Copy");
        item(ui, Icon::Copy, t, "Ctrl+C", false, Copy(id));
        let t = tr(zh, "粘贴", "Paste");
        let into = PasteInto(folder.then_some(id));
        item(ui, Icon::Paste, t, "Ctrl+V", false, into);
        menu_separator(ui, pal);
        let t = tr(zh, "上移", "Move up");
        item(ui, Icon::ArrowUp, t, "Ctrl+↑", false, MoveUp(id));
        let t = tr(zh, "下移", "Move down");
        item(ui, Icon::ArrowDown, t, "Ctrl+↓", false, MoveDown(id));
        menu_separator(ui, pal);
        let t = tr(zh, "删除", "Delete");
        item(ui, Icon::Trash, t, "Del", true, Delete(id));
        if cmds.len() > before {
            ui.close_menu();
        }
    }
}
