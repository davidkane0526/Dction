//! 动作页：配置切换、动作列表（选择、拖放、右键菜单、键盘操作）与配套命令。

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::{App, Confirm, Dialog, Tone};
use super::dialogs::ProfileState;
use super::editor::Editor;
use super::gfx::{font, strong};
use super::icons::Icon;
use super::state::Page;
use super::text::TextOpt;
use super::tr;
use super::tree::*;
use super::ui::{id, vk, Cursor, Look, MenuItem, Resp, Ui, CTRL_H, CTRL_RADIUS};
use crate::model::{ActionKind, ActionNode, AppConfig, ExceptionScope, MenuPosition};

const ROW_H: f32 = 40.0;
const SEP_H: f32 = 20.0;
const INDENT: f32 = 20.0;
/// 按住后移动这么远才算拖动。
const DRAG_START: f32 = 6.0;

#[derive(Default)]
pub struct ActionsState {
    pub selected: Option<u64>,
    /// 复制或剪切下来的动作。
    pub clip: Option<ActionNode>,
    pub search: String,
    pub cache: Option<SearchCache>,
    drag: Drag,
    /// 选中项刚由键盘移动，列表要跟过去。
    reveal: bool,
    /// 打开着的右键菜单里每一项对应的命令。
    menu: Vec<Option<Act>>,
}

#[derive(Default, Clone, Copy)]
enum Drag {
    #[default]
    None,
    Pressed(u64, Pos2),
    Moving(u64),
}

#[derive(Clone)]
pub enum Act {
    ClearSearch,
    Select(u64),
    ToggleExpand(u64),
    SetEnabled(u64, bool),
    Edit(u64),
    Run(u64),
    Move(u64, i32),
    Delete(u64),
    /// 在某个菜单里（或顶层）新建。
    New(Option<u64>, New),
    Cut(u64),
    Copy(u64),
    Paste(Option<u64>),
    CopyProfile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum New {
    Action,
    Menu,
    Separator,
}

fn popup_kind() -> ActionKind {
    ActionKind::PopupMenu {
        focus_menu: true,
        position: MenuPosition::default(),
    }
}

/// 一次绘制里所有行共用的信息。
struct Rows<'a> {
    cfg: &'a AppConfig,
    mods: Vec<String>,
    selected: Option<u64>,
    dragging: Option<u64>,
    searching: bool,
    can_paste: bool,
    zh: bool,
}

/// 一行的绘制结果。
#[derive(Default)]
struct RowOut {
    acts: Vec<Act>,
    pressed: bool,
    drop: Option<DropPos>,
    menu: bool,
}

impl App {
    pub(super) fn actions_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        self.refresh_search();
        let (folders, actions) = self.config.active_profile().count_stats();
        let desc = match &self.actions.cache {
            Some(c) if zh => format!("找到 {} 个匹配", c.matched.len()),
            Some(c) => format!("{} matches", c.matched.len()),
            None if zh => format!("{actions} 个动作，{folders} 个菜单"),
            None => format!(
                "{actions} action{}, {folders} menu{}",
                if actions == 1 { "" } else { "s" },
                if folders == 1 { "" } else { "s" }
            ),
        };
        let mut acts = Vec::new();
        let target = self.selected_folder();
        let top = ui.header(area, Page::Actions.title(zh), &desc, 400.0);
        self.header_controls(
            ui,
            pos2(area.max.x, area.min.y + 28.0),
            area.width(),
            target,
            &mut acts,
        );

        let cy = top + CTRL_H / 2.0 - 4.0;
        self.profile_controls(ui, pos2(area.min.x, cy), area.width(), &mut acts);
        self.toolbar(ui, pos2(area.max.x, cy), target, &mut acts);
        self.list(
            ui,
            area.with_min_y(cy + CTRL_H / 2.0 + 12.0)
                .with_max_y(area.max.y - 16.0),
            &mut acts,
        );
        if !ui.modal_open() {
            self.action_keys(ui, target, &mut acts);
        }
        for a in acts {
            self.act(a);
            ui.redo();
        }
    }

    fn header_controls(
        &mut self,
        ui: &mut Ui,
        mut right: Pos2,
        w: f32,
        target: Option<u64>,
        acts: &mut Vec<Act>,
    ) {
        let zh = self.zh();
        let r = Rect::from_min_size(pos2(right.x - CTRL_H, right.y - 16.0), Vec2::splat(CTRL_H));
        let tip = tr(zh, "新建其他类型", "Create something else");
        let more = ui.icon_button("new-more", r, Icon::ChevronDown, false, tip);
        let items = || {
            let item = |i, cn, en, key| MenuItem::new(tr(zh, cn, en)).icon(i).note(key);
            vec![
                item(Icon::Plus, "动作", "Action", "Insert"),
                item(Icon::FolderPlus, "弹出菜单", "Popup menu", "Shift+Insert"),
                item(
                    Icon::Separator,
                    "菜单分隔线",
                    "Menu separator",
                    "Alt+Insert",
                ),
            ]
        };
        if let Some(i) = ui.menu(&more, r, items, None, 224.0) {
            acts.push(Act::New(
                target,
                [New::Action, New::Menu, New::Separator][i],
            ));
        }
        right.x = r.min.x - 6.0;
        let t = tr(zh, "新建动作", "New action");
        if ui.button(&mut right, t, Look::Primary, Some(Icon::Plus)) {
            acts.push(Act::New(target, New::Action));
        }
        let left = pos2(right.x, right.y);
        let sw = (w - 340.0).clamp(160.0, 232.0);
        let r = Rect::from_min_size(pos2(left.x - sw, left.y - 16.0), vec2(sw, CTRL_H));
        let filled = !self.actions.search.is_empty();
        let clear = Rect::from_center_size(pos2(r.max.x - 16.0, r.center().y), Vec2::splat(24.0));
        if filled {
            let tip = tr(zh, "清除搜索", "Clear search");
            if ui
                .icon_button("clear-search", clear, Icon::Close, false, tip)
                .clicked
            {
                acts.push(Act::ClearSearch);
            }
        }
        let opt = TextOpt {
            hint: tr(zh, "搜索名称或按键", "Search name or key"),
            icon: Some(Icon::Search),
            right: if filled { 20.0 } else { 40.0 },
            ..Default::default()
        };
        let out = ui.text_box("search", r, &mut self.actions.search, opt);
        if !filled && !out.focused {
            let c = ui.pal.text_hint;
            ui.text_right(pos2(r.max.x - 12.0, r.center().y), "Ctrl F", font(11.0), c);
        }
        if out.changed {
            self.refresh_search();
            ui.redo();
        }
        if out.focused && ui.input.take_if(|k| k.vk == vk::ESCAPE).is_some() {
            self.actions.search.clear();
            ui.blur();
        }
    }

    fn refresh_search(&mut self) {
        let query = self.actions.search.trim().to_lowercase();
        let st = &mut self.actions;
        if query.is_empty() {
            st.cache = None;
        } else if st
            .cache
            .as_ref()
            .is_none_or(|c| c.query != query || c.config_version != self.version)
        {
            st.cache = Some(SearchCache::build(&self.config, query, self.version));
        }
    }

    fn profile_controls(&mut self, ui: &mut Ui, left: Pos2, w: f32, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let names: Vec<String> = self
            .config
            .profiles
            .iter()
            .map(|p| p.name.clone())
            .collect();
        let options: Vec<(usize, &str)> = names.iter().map(String::as_str).enumerate().collect();
        let mut sel = self.config.active_profile_idx;
        // 窄窗口给右侧工具栏让位
        let dw = (w - 380.0).clamp(140.0, 200.0);
        let r = Rect::from_min_size(pos2(left.x, left.y - 16.0), vec2(dw, CTRL_H));
        if ui.select("profile", r, &mut sel, &options) {
            self.config.active_profile_idx = sel;
            self.select_first();
            self.persist_and_sync();
            ui.redo();
        }
        let r = Rect::from_min_size(pos2(r.max.x + 6.0, r.min.y), Vec2::splat(CTRL_H));
        let tip = tr(zh, "管理配置", "Manage profile");
        let more = ui.icon_button("profile-menu", r, Icon::More, false, tip);
        let any = !self.config.active_profile().items.is_empty();
        let many = names.len() > 1;
        let items = || {
            let item = |i, cn, en| MenuItem::new(tr(zh, cn, en)).icon(i);
            vec![
                item(Icon::Plus, "新建配置", "New profile"),
                item(Icon::Pencil, "重命名", "Rename"),
                item(Icon::Duplicate, "复制为菜单", "Copy as a menu")
                    .note("Ctrl+Shift+C")
                    .enabled(any),
                MenuItem::separator(),
                item(Icon::Eraser, "清空全部动作", "Remove all actions")
                    .note("Ctrl+Del")
                    .enabled(any)
                    .danger(),
                item(Icon::Trash, "删除这个配置", "Delete this profile")
                    .enabled(many)
                    .danger(),
            ]
        };
        match ui.menu(&more, r, items, None, 248.0) {
            Some(0) => {
                let n = tr(zh, "配置", "Profile");
                self.dialog = Some(Dialog::Profile(ProfileState::new(
                    format!("{n} {}", names.len() + 1),
                    false,
                )));
            }
            Some(1) => {
                let name = self.config.active_profile().name.clone();
                self.dialog = Some(Dialog::Profile(ProfileState::new(name, true)));
            }
            Some(2) => acts.push(Act::CopyProfile),
            Some(4) => self.confirm = Some(Confirm::DeleteAll),
            Some(5) => self.confirm = Some(Confirm::DeleteProfile),
            _ => {}
        }
    }

    /// 选中项的操作，从右往左排。
    fn toolbar(&mut self, ui: &mut Ui, right: Pos2, target: Option<u64>, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let sel = self
            .actions
            .selected
            .and_then(|i| find_node(&self.config.active_profile().items, i))
            .map(|n| (n.id, n.kind.is_separator()));
        let has = sel.is_some();
        let editable = sel.is_some_and(|(_, sep)| !sep);
        let i = sel.map_or(0, |s| s.0);
        let paste = self.actions.clip.is_some();
        let mut x = right.x;
        for item in [
            Some((
                Icon::Trash,
                has,
                "删除 (Del)",
                "Delete (Del)",
                Act::Delete(i),
            )),
            None,
            Some((
                Icon::ArrowDown,
                has,
                "下移 (Ctrl+↓)",
                "Move down (Ctrl+Down)",
                Act::Move(i, 1),
            )),
            Some((
                Icon::ArrowUp,
                has,
                "上移 (Ctrl+↑)",
                "Move up (Ctrl+Up)",
                Act::Move(i, -1),
            )),
            None,
            Some((
                Icon::Paste,
                paste,
                "粘贴 (Ctrl+V)",
                "Paste (Ctrl+V)",
                Act::Paste(target),
            )),
            Some((Icon::Cut, has, "剪切 (Ctrl+X)", "Cut (Ctrl+X)", Act::Cut(i))),
            Some((
                Icon::Copy,
                has,
                "复制 (Ctrl+C)",
                "Copy (Ctrl+C)",
                Act::Copy(i),
            )),
            None,
            Some((
                Icon::Play,
                editable,
                "立即执行一次",
                "Run once now",
                Act::Run(i),
            )),
            Some((
                Icon::Pencil,
                editable,
                "编辑 (Enter)",
                "Edit (Enter)",
                Act::Edit(i),
            )),
        ] {
            let Some((icon, on, cn, en, act)) = item else {
                let line = Rect::from_center_size(pos2(x - 6.5, right.y), vec2(1.0, 16.0));
                ui.fill(line, 0.0, ui.pal.divider);
                x -= 15.0;
                continue;
            };
            let r = Rect::from_min_size(pos2(x - CTRL_H, right.y - 16.0), Vec2::splat(CTRL_H));
            x -= CTRL_H + 2.0;
            if ui.tool(cn, r, icon, on, tr(zh, cn, en)) {
                acts.push(act);
            }
        }
    }

    // ------------------------------------------------------------ 列表

    fn list(&mut self, ui: &mut Ui, card: Rect, acts: &mut Vec<Act>) {
        let zh = self.zh();
        ui.fill(card, 12.0, ui.pal.card);
        ui.stroke(card, 12.0, 1.0, ui.pal.border);
        let searching = self.actions.cache.is_some();
        if ui.shortcut(vk::ESCAPE, false, false, false) {
            self.actions.drag = Drag::None;
        }
        // 松开的那一遍 `down` 已是假，落点还要再算一次
        if !ui.input.down && !ui.input.released {
            self.actions.drag = Drag::None;
        }
        if let (Drag::Pressed(i, from), Some(m)) = (self.actions.drag, ui.input.mouse) {
            if ui.input.down && !searching && (m - from).length() > DRAG_START {
                self.actions.drag = Drag::Moving(i);
            }
        }
        let dragging = match self.actions.drag {
            Drag::Moving(i) => Some(i),
            _ => None,
        };
        if dragging.is_some() {
            ui.cursor = Cursor::Grab;
        }

        let items = &self.config.active_profile().items;
        let nodes = flatten_visible(items, self.actions.cache.as_ref());
        if nodes.is_empty() {
            let c = card.center() - vec2(0.0, 16.0);
            if searching {
                let t = tr(zh, "没有匹配的动作", "No matching actions");
                let d = tr(
                    zh,
                    "换个名称、按键或动作类型试试",
                    "Try another name, key or action type",
                );
                ui.empty(c, Icon::Search, t, d, None);
            } else {
                let t = tr(zh, "这个配置还没有动作", "No actions in this profile");
                let d = tr(
                    zh,
                    "给按键或鼠标键指定一件事，例如把 CapsLock 改成 Esc",
                    "Give a key or mouse button something to do, such as turning CapsLock into Esc",
                );
                ui.scoped("empty", |ui| {
                    if ui.empty(
                        c,
                        Icon::Keyboard,
                        t,
                        d,
                        Some(tr(zh, "新建动作", "New action")),
                    ) {
                        acts.push(Act::New(None, New::Action));
                    }
                });
            }
            return;
        }

        let cx = Rows {
            cfg: &self.config,
            mods: self.config.user_mod_names(),
            selected: self.actions.selected,
            dragging,
            searching,
            can_paste: self.actions.clip.is_some(),
            zh,
        };
        let view = card.shrink(4.0);
        let mut reveal = std::mem::take(&mut self.actions.reveal);
        let mut pressed = None;
        let mut drop = None;
        let mut menu = None;
        ui.scroll_box("actions", view, |ui, top| {
            let mut y = top.y;
            for (node, depth) in &nodes {
                let h = if node.kind.is_separator() {
                    SEP_H
                } else {
                    ROW_H
                };
                let r = Rect::from_min_size(pos2(top.x, y), vec2(view.width() - 8.0, h));
                y += h;
                if reveal && cx.selected == Some(node.id) {
                    reveal = false;
                    ui.reveal_in(r, 8.0);
                }
                // 看不见的行不必排版
                if !view.intersects(r) {
                    continue;
                }
                let out = cx.show(ui, node, *depth, r);
                acts.extend(out.acts);
                if out.pressed {
                    pressed = ui.input.mouse.map(|m| (node.id, m));
                }
                if let Some(p) = out.drop {
                    drop = Some((node.id, p));
                }
                if out.menu {
                    menu = Some(cx.menu(node));
                }
            }
            if !searching {
                let r = Rect::from_min_size(pos2(top.x, y), vec2(view.width() - 8.0, 36.0));
                y += 36.0;
                let t = tr(zh, "添加动作", "Add an action");
                if ui
                    .list_item("add", r, Some(Icon::Plus), t, "", false)
                    .clicked
                {
                    acts.push(Act::New(None, New::Action));
                }
            }
            if let (Some(_), Some(m)) = (dragging, ui.input.mouse) {
                // 拖到边缘时自动滚动
                ui.reveal_in(Rect::from_center_size(m, Vec2::ZERO), 28.0);
            }
            y - top.y
        });

        if let Some((i, at)) = pressed {
            self.actions.drag = Drag::Pressed(i, at);
        }
        let owner = id("action-menu");
        if let Some((items, cmds)) = menu {
            self.actions.menu = cmds;
            let at = ui.input.mouse.unwrap_or(card.min);
            ui.open_popup(
                owner,
                Rect::from_min_size(at, Vec2::ZERO),
                items,
                None,
                232.0,
            );
        }
        if let Some(i) = ui.take_pick(owner) {
            acts.extend(self.actions.menu.get(i).cloned().flatten());
        }
        if ui.input.released {
            self.actions.drag = Drag::None;
            if let (Some(src), Some((to, pos))) = (dragging, drop) {
                let items = &mut self.config.active_profile_mut().items;
                if to != src && !is_descendant(items, src, to) && move_node_to(items, src, to, pos)
                {
                    self.persist_and_sync();
                    ui.redo();
                }
            }
        }
    }

    // ------------------------------------------------------------ 键盘

    fn action_keys(&mut self, ui: &mut Ui, target: Option<u64>, acts: &mut Vec<Act>) {
        let sel = self.actions.selected;
        if ui.shortcut(b'F' as u16, true, false, false) {
            ui.focus_text("search");
        }
        for (shift, alt, what) in [
            (false, false, New::Action),
            (true, false, New::Menu),
            (false, true, New::Separator),
        ] {
            if ui.shortcut(vk::INSERT, false, shift, alt) {
                acts.push(Act::New(target, what));
            }
        }
        if ui.shortcut(vk::DELETE, true, false, false)
            && !self.config.active_profile().items.is_empty()
        {
            self.confirm = Some(Confirm::DeleteAll);
        }
        if ui.shortcut(b'P' as u16, true, false, false) {
            self.config.paused = !self.config.paused;
            self.persist_and_sync();
        }
        if ui.shortcut(b'O' as u16, true, false, false) {
            self.go(Page::Options);
        }
        if ui.shortcut(b'C' as u16, true, true, false) {
            acts.push(Act::CopyProfile);
        }
        if ui.shortcut(b'V' as u16, true, false, false) {
            acts.push(Act::Paste(target));
        }
        if let Some(i) = sel {
            for (vk, ctrl, act) in [
                (vk::UP, true, Act::Move(i, -1)),
                (vk::DOWN, true, Act::Move(i, 1)),
                (vk::DELETE, false, Act::Delete(i)),
                (b'C' as u16, true, Act::Copy(i)),
                (b'X' as u16, true, Act::Cut(i)),
            ] {
                if ui.shortcut(vk, ctrl, false, false) {
                    acts.push(act);
                }
            }
        }
        // 焦点在某个控件上时，方向键、回车和空格归它
        if ui.has_focus() {
            return;
        }
        let nodes = flatten_visible(
            &self.config.active_profile().items,
            self.actions.cache.as_ref(),
        );
        let mut at = nodes.iter().position(|(n, _)| Some(n.id) == sel);
        let from = at;
        while ui.shortcut(vk::UP, false, false, false) {
            at = Some(at.map_or(0, |i| i.saturating_sub(1)));
        }
        while ui.shortcut(vk::DOWN, false, false, false) {
            at = Some(at.map_or(0, |i| (i + 1).min(nodes.len().saturating_sub(1))));
        }
        let Some((n, _)) = at.and_then(|i| nodes.get(i)) else {
            return;
        };
        if at != from {
            acts.push(Act::Select(n.id));
            self.actions.reveal = true;
            return;
        }
        let folder = n.kind.is_folder();
        if ui.shortcut(vk::RETURN, false, false, false) {
            acts.push(Act::Edit(n.id));
        }
        if ui.shortcut(vk::SPACE, false, false, false) && !n.kind.is_separator() {
            acts.push(Act::SetEnabled(n.id, !n.enabled));
        }
        let left = ui.shortcut(vk::LEFT, false, false, false);
        let right = ui.shortcut(vk::RIGHT, false, false, false);
        if folder && ((left && n.expanded) || (right && !n.expanded)) {
            acts.push(Act::ToggleExpand(n.id));
        }
    }

    // ------------------------------------------------------------ 命令

    fn act(&mut self, a: Act) {
        let zh = self.zh();
        match a {
            Act::ClearSearch => self.actions.search.clear(),
            Act::Select(i) => {
                if self.actions.selected.replace(i) != Some(i) {
                    self.mark_state_dirty();
                }
            }
            Act::ToggleExpand(i) => {
                if let Some(n) = find_node_mut(&mut self.config.active_profile_mut().items, i) {
                    n.expanded = !n.expanded;
                }
                self.persist_and_sync();
            }
            Act::SetEnabled(i, on) => {
                if let Some(n) = find_node_mut(&mut self.config.active_profile_mut().items, i) {
                    n.enabled = on;
                }
                self.persist_and_sync();
            }
            Act::Edit(i) => {
                let items = &self.config.active_profile().items;
                if let Some(n) = find_node(items, i).filter(|n| !n.kind.is_separator()) {
                    self.editor = Some(Editor::edit(n.clone(), node_has_parent(items, i)));
                }
            }
            Act::Run(i) => {
                if let Some(n) = find_node(&self.config.active_profile().items, i).cloned() {
                    let t = if zh {
                        format!("已执行“{}”", n.name)
                    } else {
                        format!("Ran \"{}\"", n.name)
                    };
                    self.engine.execute_node_async(n);
                    self.toast(Tone::Info, t);
                }
            }
            Act::Move(i, d) => {
                if move_node(&mut self.config.active_profile_mut().items, i, d) {
                    self.actions.reveal = true;
                    self.persist_and_sync();
                }
            }
            Act::Delete(i) => {
                let node = find_node(&self.config.active_profile().items, i);
                match node.map(|n| n.kind.is_folder() && !n.children.is_empty()) {
                    Some(true) => self.confirm = Some(Confirm::DeleteNode(i)),
                    Some(false) => self.delete_node(i),
                    None => {}
                }
            }
            Act::New(parent, New::Separator) => self.new_separator(parent),
            Act::New(parent, what) => {
                let kind = if what == New::Menu {
                    popup_kind()
                } else {
                    ActionKind::default_for_index(1)
                };
                let i = self.config.alloc_id();
                self.editor = Some(Editor::new(i, parent, kind));
            }
            Act::Cut(i) => {
                let name = self.node_name(i);
                self.push_undo(if zh {
                    format!("剪切“{name}”")
                } else {
                    format!("Cut \"{name}\"")
                });
                if let Some(n) = remove_node(&mut self.config.active_profile_mut().items, i) {
                    self.actions.clip = Some(n);
                    self.actions.selected = None;
                    self.persist_and_sync();
                }
            }
            Act::Copy(i) => {
                if let Some(n) = find_node(&self.config.active_profile().items, i) {
                    self.actions.clip = Some(n.clone());
                    self.toast(Tone::Info, tr(zh, "已复制动作", "Action copied").into());
                }
            }
            Act::Paste(parent) => self.paste(parent),
            Act::CopyProfile => self.copy_profile(),
        }
    }

    pub(super) fn node_name(&self, i: u64) -> String {
        find_node(&self.config.active_profile().items, i)
            .map(|n| n.name.clone())
            .unwrap_or_default()
    }

    pub(super) fn select_first(&mut self) {
        self.actions.selected = self.config.active_profile().items.first().map(|n| n.id);
        self.mark_state_dirty();
    }

    fn selected_folder(&self) -> Option<u64> {
        let i = self.actions.selected?;
        let n = find_node(&self.config.active_profile().items, i)?;
        n.kind.is_folder().then_some(i)
    }

    pub(super) fn delete_node(&mut self, i: u64) {
        let zh = self.zh();
        let name = self.node_name(i);
        self.push_undo(if zh {
            format!("删除“{name}”")
        } else {
            format!("Delete \"{name}\"")
        });
        // 选中相邻的一项，便于接着用键盘操作
        let next = {
            let nodes = flatten_visible(&self.config.active_profile().items, None);
            let at = nodes.iter().position(|(n, _)| n.id == i);
            at.and_then(|at| {
                let inside = count_visible(nodes[at].0);
                let after = nodes.get(at + 1 + inside);
                after
                    .or(at.checked_sub(1).and_then(|p| nodes.get(p)))
                    .map(|(n, _)| n.id)
            })
        };
        remove_node(&mut self.config.active_profile_mut().items, i);
        if self.actions.selected == Some(i) {
            self.actions.selected = next;
        }
        self.persist_and_sync();
        self.toast_undo(if zh {
            format!("已删除“{name}”")
        } else {
            format!("Deleted \"{name}\"")
        });
    }

    /// 放进菜单 `parent` 或顶层末尾；菜单已不存在时返回假。
    fn insert(&mut self, parent: Option<u64>, node: ActionNode) -> bool {
        let items = &mut self.config.active_profile_mut().items;
        match parent {
            Some(p) => insert_child_node(items, p, node),
            None => {
                items.push(node);
                true
            }
        }
    }

    fn new_separator(&mut self, parent: Option<u64>) {
        let i = self.config.alloc_id();
        let node = ActionNode {
            id: i,
            enabled: true,
            name: "──────────".into(),
            auto_name: true,
            trigger: Default::default(),
            condition: Default::default(),
            kind: ActionKind::MenuSeparator,
            children: Vec::new(),
            expanded: false,
        };
        self.place(
            parent,
            node,
            (
                "目标文件夹不存在，分隔符未添加。",
                "Target folder no longer exists; separator not added.",
            ),
        );
    }

    fn paste(&mut self, parent: Option<u64>) {
        let Some(mut node) = self.actions.clip.clone() else {
            return;
        };
        reassign_single_and_children(&mut node, &mut self.config);
        self.place(
            parent,
            node,
            (
                "目标文件夹不存在，粘贴失败。",
                "Target folder no longer exists; paste failed.",
            ),
        );
    }

    fn place(&mut self, parent: Option<u64>, node: ActionNode, (cn, en): (&str, &str)) {
        let i = node.id;
        if self.insert(parent, node) {
            self.actions.selected = Some(i);
            self.actions.reveal = true;
            self.persist_and_sync();
        } else {
            self.toast(Tone::Error, tr(self.zh(), cn, en).into());
        }
    }

    fn copy_profile(&mut self) {
        let prof = self.config.active_profile().clone();
        if prof.items.is_empty() {
            return;
        }
        let i = self.config.alloc_id();
        let mut children = prof.items;
        reassign_ids(&mut children, &mut self.config);
        self.actions.clip = Some(ActionNode {
            id: i,
            enabled: true,
            name: prof.name,
            auto_name: false,
            trigger: Default::default(),
            condition: Default::default(),
            kind: popup_kind(),
            children,
            expanded: true,
        });
        let t = tr(
            self.zh(),
            "已将当前配置复制为菜单（Ctrl+V 粘贴）",
            "Copied the profile as a menu (Ctrl+V to paste)",
        );
        self.toast(Tone::Info, t.into());
    }

    /// 编辑器里点了保存。
    pub(super) fn save_action(&mut self, ed: Editor) {
        let node = ed.node.clone();
        let i = node.id;
        let ok = if ed.is_new {
            self.insert(ed.parent, node)
        } else {
            replace_node(&mut self.config.active_profile_mut().items, node)
        };
        if ok {
            self.actions.selected = Some(i);
            self.actions.reveal = true;
            self.persist_and_sync();
            return;
        }
        // 原来的位置已经没有了：不静默丢掉内容，改为在顶层新建
        let zh = self.zh();
        let mut again = Editor::edit(ed.node, false);
        again.is_new = true;
        again.error = Some(
            tr(
                zh,
                "保存失败：目标位置已不存在，动作内容已保留在编辑器中。",
                "Save failed: target no longer exists. Your edits are kept in the editor.",
            )
            .into(),
        );
        self.editor = Some(again);
    }
}

/// 列表里展开显示着的子孙数量。
fn count_visible(node: &ActionNode) -> usize {
    flatten_visible(std::slice::from_ref(node), None).len() - 1
}

// ---------------------------------------------------------------- 行

impl Rows<'_> {
    fn show(&self, ui: &mut Ui, node: &ActionNode, depth: usize, r: Rect) -> RowOut {
        let mut out = RowOut::default();
        let i = node.id;
        let separator = node.kind.is_separator();
        let folder = node.kind.is_folder();
        let x = r.min.x + 8.0 + depth as f32 * INDENT;
        let cy = r.center().y;
        let sw = Rect::from_center_size(pos2(r.max.x - 32.0, cy), vec2(42.0, 24.0));
        let chevron = Rect::from_center_size(pos2(x + 8.0, cy), Vec2::splat(24.0));
        let has_chevron = folder && !self.searching;

        // 开关与展开箭头各管各的，不算点在行上
        let inner = !separator && (ui.pointer_in(sw) || (has_chevron && ui.pointer_in(chevron)));
        let resp = if inner {
            Resp::default()
        } else {
            ui.interact(id(("action", i)), r, false)
        };
        if resp.pressed {
            out.acts.push(Act::Select(i));
            out.pressed = !separator;
        }
        if resp.right {
            out.acts.push(Act::Select(i));
            out.menu = true;
        }
        if resp.double && !separator {
            out.acts.push(Act::Edit(i));
        }

        let pal = ui.pal;
        if self.selected == Some(i) || self.dragging == Some(i) {
            ui.fill(r, CTRL_RADIUS, pal.selected);
        } else if self.dragging.is_none() && ui.pointer_in(r) {
            ui.fill(r, CTRL_RADIUS, pal.hover);
        }
        if separator {
            let line = Rect::from_min_max(pos2(x + 20.0, cy), pos2(r.max.x - 12.0, cy + 1.0));
            ui.fill(line, 0.0, pal.border);
        } else {
            self.contents(ui, node, r, x);
            if has_chevron {
                let c = ui.interact(id(("expand", i)), chevron, false);
                if c.clicked {
                    out.acts.push(Act::ToggleExpand(i));
                }
                let icon = if node.expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                let color = if c.hovered { pal.text } else { pal.text_hint };
                ui.icon(icon, chevron.center(), 14.0, color);
            }
            let mut on = node.enabled;
            let tip = if on {
                tr(self.zh, "停用", "Disable")
            } else {
                tr(self.zh, "启用", "Enable")
            };
            // 行里的开关不进入 Tab 序列：列表用方向键和空格操作
            if ui.quiet_switch(("enable", i), pos2(sw.max.x, cy), &mut on, tip) {
                out.acts.push(Act::SetEnabled(i, on));
            }
        }

        // 落点：上下边缘插到前后，菜单中部放进去
        if let (Some(d), Some(m)) = (self.dragging, ui.input.mouse) {
            if d != i && ui.pointer_in(r) {
                let rel = (m.y - r.min.y) / r.height();
                let pos = if folder && (0.3..0.7).contains(&rel) {
                    DropPos::Into
                } else if rel < 0.5 {
                    DropPos::Before
                } else {
                    DropPos::After
                };
                let line = |y: f32| Rect::from_min_max(pos2(x, y - 1.0), pos2(r.max.x, y + 1.0));
                match pos {
                    DropPos::Before => ui.fill(line(r.min.y + 1.0), 1.0, pal.accent),
                    DropPos::After => ui.fill(line(r.max.y - 1.0), 1.0, pal.accent),
                    DropPos::Into => ui.stroke(r.shrink(1.0), CTRL_RADIUS, 2.0, pal.accent),
                }
                out.drop = Some(pos);
            }
        }
        out
    }

    fn contents(&self, ui: &mut Ui, node: &ActionNode, r: Rect, x: f32) {
        let pal = ui.pal;
        let cy = r.center().y;
        let mut right = r.max.x - 69.0;
        if node.trigger.key.is_some() {
            let s = node.trigger.display_summary(&self.mods);
            let w = ui.keycaps_width(&s);
            ui.keycaps(pos2(right - w, cy), &s, node.enabled);
            right -= w + 12.0;
        }
        if node.condition.scope != ExceptionScope::Everywhere {
            let gone = matches!(node.condition.scope, ExceptionScope::Exception(e)
                if !self.cfg.exceptions.iter().any(|r| r.id == e));
            let name = self.cfg.exception_name(&node.condition.scope, self.zh);
            right -= ui.badge(pos2(right, cy), &name, gone) + 12.0;
        }
        let (icon, text) = if node.enabled {
            (pal.text_muted, pal.text)
        } else {
            (pal.disabled, pal.text_hint)
        };
        ui.icon(Icon::for_action(&node.kind), pos2(x + 32.0, cy), 18.0, icon);
        let f = if node.kind.is_folder() {
            strong(14.0)
        } else {
            font(14.0)
        };
        ui.text(
            pos2(x + 52.0, cy),
            &node.name,
            f,
            text,
            (right - x - 52.0).max(24.0),
        );
    }

    /// 右键菜单：各项与对应的命令。
    fn menu(&self, node: &ActionNode) -> (Vec<MenuItem>, Vec<Option<Act>>) {
        let zh = self.zh;
        let i = node.id;
        let folder = node.kind.is_folder();
        let mut items = Vec::new();
        let mut acts = Vec::new();
        let mut add = |item: MenuItem, act: Option<Act>| {
            items.push(item);
            acts.push(act);
        };
        let item = |icon, cn, en, key| MenuItem::new(tr(zh, cn, en)).icon(icon).note(key);
        if !node.kind.is_separator() {
            add(
                item(Icon::Pencil, "编辑", "Edit", "Enter"),
                Some(Act::Edit(i)),
            );
            add(
                item(Icon::Play, "立即执行一次", "Run once now", ""),
                Some(Act::Run(i)),
            );
            add(MenuItem::separator(), None);
        }
        if folder {
            for (icon, cn, en, what) in [
                (
                    Icon::Plus,
                    "在菜单里新建动作",
                    "New action in this menu",
                    New::Action,
                ),
                (Icon::FolderPlus, "新建子菜单", "New submenu", New::Menu),
                (
                    Icon::Separator,
                    "插入分隔线",
                    "Insert separator",
                    New::Separator,
                ),
            ] {
                add(item(icon, cn, en, ""), Some(Act::New(Some(i), what)));
            }
            add(MenuItem::separator(), None);
        }
        add(item(Icon::Cut, "剪切", "Cut", "Ctrl+X"), Some(Act::Cut(i)));
        add(
            item(Icon::Copy, "复制", "Copy", "Ctrl+C"),
            Some(Act::Copy(i)),
        );
        add(
            item(Icon::Paste, "粘贴", "Paste", "Ctrl+V").enabled(self.can_paste),
            Some(Act::Paste(folder.then_some(i))),
        );
        add(MenuItem::separator(), None);
        add(
            item(Icon::ArrowUp, "上移", "Move up", "Ctrl+↑"),
            Some(Act::Move(i, -1)),
        );
        add(
            item(Icon::ArrowDown, "下移", "Move down", "Ctrl+↓"),
            Some(Act::Move(i, 1)),
        );
        add(MenuItem::separator(), None);
        add(
            item(Icon::Trash, "删除", "Delete", "Del").danger(),
            Some(Act::Delete(i)),
        );
        (items, acts)
    }
}
