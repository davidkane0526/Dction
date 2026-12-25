//! 动作页：配置切换、动作列表（选择、拖放、右键菜单、键盘操作）与配套命令。

use std::collections::BTreeSet;

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::access::Role;
use super::app::{App, Confirm, Tone};
use super::board::{scope_of, Filter};
use super::editor::Editor;
use super::gfx::font;
use super::icons::Icon;
use super::state::Page;
use super::steps::{
    can_pause, copy_steps, delete_step, delete_steps, fold_all, fold_mut, group_steps, hidden,
    insert_step, is_group, move_step, neighbor, paste_steps, pause_mut, paused, shown, step_kinds,
    ungroup, unit, whole,
};
use super::tr;
use super::tree::*;
use super::ui::{id, vk, MenuItem, Ui, CTRL_RADIUS};
use crate::gesture::Dir;
use crate::keys::InputKey;
use crate::model::{ActionKind, ActionNode, ActionStep, AppConfig, ExceptionScope, MenuPosition};
use crate::win_engine::Part;

const F9: u16 = 0x78;
const ROW_H: f32 = 40.0;
const TALL_H: f32 = 52.0;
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
    /// 应用列里选中的例外规则，`None` 是所有应用。
    pub app: Option<u64>,
    pub filter: Filter,
    /// 打开着的应用右键菜单属于哪条规则。
    pub app_menu: Option<u64>,
    drag: Drag,
    /// 正在拖动的步骤，编号是第几步。
    /// 拖动栏宽时，按下的地方离栏边多远
    pub grip: f32,
    pub step_drag: Drag,
    /// 一起选中的几步属于哪个触发器、是哪些；只选一步时不用它。
    pub step_marks: (u64, BTreeSet<usize>),
    /// 按着 Shift 连选时从第几步选起。
    pub step_from: usize,
    /// 刚点的是步骤，复制、删除这些快捷键归步骤。
    pub steps_active: bool,
    /// 复制或剪切下来的步骤，可以粘贴到别的触发器。
    pub step_clip: Vec<ActionStep>,
    /// 选中项刚由键盘移动，列表要跟过去。
    pub(super) reveal: bool,
    /// 打开着的右键菜单里每一项对应的命令。
    menu: Vec<Option<Act>>,
}

#[derive(Default, Clone, Copy)]
pub enum Drag {
    #[default]
    None,
    Pressed(u64, Pos2),
    Moving(u64),
}

impl Drag {
    /// 每帧调用一次：按住移开一点才算拖动，返回正在拖的编号。
    pub fn follow(&mut self, ui: &mut Ui, can: bool) -> Option<u64> {
        // 松开的那一遍 `down` 已是假，落点还要再算一次
        if ui.shortcut(vk::ESCAPE, false, false, false) || !ui.input.down && !ui.input.released {
            *self = Drag::None;
        }
        if let (Drag::Pressed(i, from), Some(m)) = (*self, ui.input.mouse) {
            if ui.input.down && can && (m - from).length() > DRAG_START {
                *self = Drag::Moving(i);
            }
        }
        let Drag::Moving(i) = *self else { return None };
        ui.dragging = true;
        Some(i)
    }

    /// 按住了还没移开的，以及按在哪一点；这时抄下它的样子。
    pub fn held(&self) -> Option<(u64, Pos2)> {
        match *self {
            Drag::Pressed(i, from) => Some((i, from)),
            _ => None,
        }
    }
}

impl ActionsState {
    /// 正在拖动的触发器。
    pub fn dragging(&self) -> Option<u64> {
        match self.drag {
            Drag::Moving(i) => Some(i),
            _ => None,
        }
    }
}

/// 被拖走的那一行在原处淡到几成。
pub const LIFTED: f32 = 0.4;

/// 触发键一行、名称一行；菜单里没有触发键的只有名称。
fn two_lines(n: &ActionNode, depth: usize) -> bool {
    depth == 0 || n.trigger.key.is_some() || n.trigger.special.is_some()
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
    /// 只看某个应用的触发器。
    App(Option<u64>),
    /// 把触发器移到另一个应用下。
    Rescope(u64, Option<u64>),
    /// 编辑第几步。
    Step(usize),
    StepOn(usize, bool),
    AddStep(ActionKind),
    /// 打开选动作的面板：给第几步换，`None` 是再加一个。
    PickKind(Option<usize>),
    /// 第几步（整块一起），移到第几条缝。
    MoveStep(usize, usize),
    DeleteStep(usize),
    /// 对选中的几步做这件事。
    Steps(Vec<usize>, Many),
    /// 收起或展开第几步的“如果”“重复”。
    Fold(usize, bool),
    FoldAll(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Many {
    Run,
    /// 从这里一直执行到最后
    RunOn,
    /// 从这一步起每一步都先停下来
    Walk,
    /// 设断点
    Pause(bool),
    /// 编成一组
    Group,
    Ungroup,
    Copy,
    Cut,
    /// 粘贴在它们后面
    Paste,
    On(bool),
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum New {
    Action,
    Gesture,
    /// 别的触发方式，`editor::WAYS` 里的第几种。
    Way(usize),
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
    pub(super) fn refresh_search(&mut self) {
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

    /// 列表里从上到下的行与层级：搜索时不分应用，平时只看选中的应用和种类。
    pub(super) fn rows(&self) -> Vec<(&ActionNode, usize)> {
        let st = &self.actions;
        let all = flatten_visible(&self.config.active_profile().items, st.cache.as_ref());
        if st.cache.is_some() {
            return all;
        }
        let mut keep = false;
        all.into_iter()
            .filter(|(n, depth)| {
                if *depth == 0 {
                    keep = self.config.app_of(n) == st.app && st.filter.admits(n);
                }
                keep
            })
            .collect()
    }

    /// 选中项被筛掉时，改选看得见的第一项。
    pub(super) fn keep_selection_visible(&mut self) {
        let rows = self.rows();
        let seen = |i: u64| rows.iter().any(|(n, _)| n.id == i);
        if self.actions.selected.is_some_and(seen) {
            return;
        }
        let first = rows.first().map(|(n, _)| n.id);
        if self.actions.selected != first {
            self.actions.selected = first;
            self.mark_state_dirty();
        }
    }

    // ------------------------------------------------------------ 列表

    pub(super) fn list(&mut self, ui: &mut Ui, view: Rect, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let searching = self.actions.cache.is_some();
        let dragging = self.actions.drag.follow(ui, !searching);

        let mut reveal = std::mem::take(&mut self.actions.reveal);
        let nodes = self.rows();
        if nodes.is_empty() {
            let c = view.center() - vec2(0.0, 16.0);
            if searching {
                let t = tr(zh, "没有匹配的触发器", "No matches");
                let d = tr(zh, "换个名称或按键试试", "Try another name or key");
                ui.empty(c, Icon::Search, t, d, None);
            } else {
                let gesture = self.actions.filter == Filter::Gesture;
                let (icon, t, d, new) = if gesture {
                    (
                        Icon::Gesture,
                        tr(zh, "还没有鼠标手势", "No mouse gestures yet"),
                        tr(zh, "按住右键或侧键画出方向", "Hold a button and draw"),
                        New::Gesture,
                    )
                } else {
                    (
                        Icon::Keyboard,
                        tr(zh, "这里还没有触发器", "No triggers here yet"),
                        tr(zh, "按键、鼠标键都可以", "Any key or mouse button"),
                        New::Action,
                    )
                };
                let label = tr(zh, "新建触发器", "New trigger");
                ui.scoped("empty", |ui| {
                    if ui.empty(c, icon, t, d, Some(label)) {
                        acts.push(Act::New(None, new));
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
        let held = self.actions.drag.held().filter(|_| !searching);
        let mut pressed = None;
        let mut drop = None;
        let mut menu = None;
        ui.scroll_box("actions", view, |ui, top| {
            let mut y = top.y;
            for (node, depth) in &nodes {
                let h = if node.kind.is_separator() {
                    SEP_H
                } else if two_lines(node, *depth) {
                    TALL_H
                } else {
                    ROW_H
                };
                let r = Rect::from_min_size(pos2(top.x, y), vec2(view.width() - 8.0, h));
                y += h + 2.0;
                if reveal && cx.selected == Some(node.id) {
                    reveal = false;
                    ui.reveal_in(r, 8.0);
                }
                // 看不见的行不必排版
                if !view.intersects(r) && !ui.acc.on {
                    continue;
                }
                if let Some((_, from)) = held.filter(|(i, _)| *i == node.id) {
                    ui.grab = Some((r.intersect(view), from));
                }
                if dragging == Some(node.id) {
                    ui.g.fade = LIFTED;
                }
                let out = cx.show(ui, node, *depth, r);
                ui.g.fade = 1.0;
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
            let at = ui.input.mouse.unwrap_or(view.min);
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

    pub(super) fn action_keys(&mut self, ui: &mut Ui, target: Option<u64>, acts: &mut Vec<Act>) {
        let sel = self.actions.selected;
        if ui.shortcut(b'F' as u16, true, false, false) {
            ui.focus_text("search");
        }
        if ui.shortcut(b'H' as u16, true, false, false) {
            self.open_replace();
            ui.redo();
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
        if self.actions.steps_active {
            self.step_keys(ui, acts);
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
        let nodes = self.rows();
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

    /// 刚点过步骤时，这些快捷键归步骤，不会误删整个触发器。
    fn step_keys(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let part = self.picked_steps();
        let Some((n, now)) = self.inspect.as_ref().map(|i| (i.result(), i.step)) else {
            return;
        };
        if ui.shortcut(b'A' as u16, true, false, false) {
            self.actions.step_marks = (n.id, (0..=n.extra.len()).collect());
            ui.redo();
        }
        for (vk, ctrl, what) in [
            (b'C' as u16, true, Many::Copy),
            (b'X' as u16, true, Many::Cut),
            (vk::DELETE, false, Many::Delete),
        ] {
            if ui.shortcut(vk, ctrl, false, false) && !(what != Many::Copy && n.extra.is_empty()) {
                acts.push(Act::Steps(part.clone(), what));
            }
        }
        if !self.actions.step_clip.is_empty() && ui.shortcut(b'V' as u16, true, false, false) {
            acts.push(Act::Steps(part.clone(), Many::Paste));
        }
        if ui.shortcut(F9, false, false, false) {
            let on = !part.iter().any(|k| paused(&n, *k));
            acts.push(Act::Steps(self.picked_steps(), Many::Pause(on)));
        }
        if ui.shortcut(b'G' as u16, true, false, false) {
            acts.push(Act::Steps(self.picked_steps(), Many::Group));
        }
        if ui.shortcut(b'G' as u16, true, true, false) && is_group(&n, &self.picked_steps()) {
            acts.push(Act::Steps(self.picked_steps(), Many::Ungroup));
        }
        for (vk, up) in [(vk::UP, true), (vk::DOWN, false)] {
            if ui.shortcut(vk, true, false, false) {
                acts.extend(neighbor(&n, now, up).map(|g| Act::MoveStep(now, g)));
            }
        }
    }

    // ------------------------------------------------------------ 命令

    pub(super) fn act(&mut self, a: Act) {
        let zh = self.zh();
        match a {
            Act::App(app) => self.actions.app = app,
            Act::Rescope(i, app) => {
                let items = &mut self.config.active_profile_mut().items;
                if let Some(n) = find_node_mut(items, i) {
                    n.condition.scope = scope_of(app);
                    self.actions.app = app;
                    self.actions.selected = Some(i);
                    self.persist_and_sync();
                }
            }
            Act::Step(k) => self.change_step(k),
            Act::FoldAll(on) => {
                let Some(ins) = &self.inspect else { return };
                let (mut n, now) = (ins.result(), ins.step);
                fold_all(&mut n, on);
                let at = shown(&n).into_iter().rfind(|k| *k <= now).unwrap_or(0);
                self.actions.step_marks.1.clear();
                self.change_steps(at, |old| *old = n);
            }
            Act::StepOn(k, on) => {
                let now = self.inspect.as_ref().map_or(0, |i| i.step);
                self.change_steps(now, |n| {
                    if let Some(s) = k.checked_sub(1).and_then(|i| n.extra.get_mut(i)) {
                        s.disabled = !on;
                    }
                });
            }
            Act::AddStep(kind) => {
                let at = self.step_after();
                self.actions.step_marks.1.clear();
                self.change_steps(at, |n| insert_step(n, at, kind));
            }
            Act::PickKind(step) => self.pick_kind(step),
            Act::MoveStep(k, gap) => {
                let to = self.inspect.as_ref().and_then(|i| {
                    let mut n = i.result();
                    Some((move_step(&mut n, k, gap)?, n))
                });
                self.actions.step_marks.1.clear();
                if let Some((at, n)) = to {
                    self.change_steps(at, |old| *old = n);
                }
            }
            Act::DeleteStep(k) => {
                let mut gone = 0;
                self.actions.step_marks.1.clear();
                self.change_steps(k.saturating_sub(1), |n| gone = delete_step(n, k));
                self.note_removed(gone);
            }
            Act::Steps(part, what) => self.steps_do(part, what),
            Act::Fold(k, on) => {
                let Some(ins) = &self.inspect else { return };
                let (mut n, now) = (ins.result(), ins.step);
                *fold_mut(&mut n, k) = on;
                // 正打开的一步收进去了，就停在外面那一步上
                let at = if hidden(&n, k).contains(&now) { k } else { now };
                self.actions.step_marks.1.clear();
                self.change_steps(at, |old| *old = n);
            }
            Act::ClearSearch => self.actions.search.clear(),
            Act::Select(i) => {
                self.actions.steps_active = false;
                self.actions.step_marks.1.clear();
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
                    let name = n.name.clone();
                    let ok = self.engine.run_by_hand(n);
                    self.say_ran(&name, ok);
                }
            }
            Act::Move(i, d) => {
                // 顶层隔着被筛掉的触发器时，要跳到看得见的下一个
                let roots: Vec<u64> = self
                    .rows()
                    .iter()
                    .filter(|(_, depth)| *depth == 0)
                    .map(|(n, _)| n.id)
                    .collect();
                let at = roots.iter().position(|r| *r == i);
                let next = at.and_then(|at| at.checked_add_signed(d as isize));
                let items = &mut self.config.active_profile_mut().items;
                let moved = match (at, next.and_then(|n| roots.get(n))) {
                    (None, _) => move_node(items, i, d),
                    (Some(_), None) => false,
                    (Some(_), Some(to)) if d < 0 => move_node_to(items, i, *to, DropPos::Before),
                    (Some(_), Some(to)) => move_node_to(items, i, *to, DropPos::After),
                };
                if moved {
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
                let mut node = Editor::new(i, parent, kind).node;
                node.name = match what {
                    New::Menu => tr(zh, "新菜单", "New menu").into(),
                    _ => tr(zh, "新触发器", "New trigger").into(),
                };
                if parent.is_none() {
                    node.condition.scope = scope_of(self.actions.app);
                }
                if what == New::Gesture {
                    node.trigger.key = Some(InputKey::MouseRight);
                    node.trigger.gesture = vec![Dir::Down];
                }
                if let New::Way(i) = what {
                    node.trigger.special = super::editor::new_special(i);
                }
                // 筛选着别的种类时，新建的也要看得见
                self.actions.filter = if what == New::Gesture {
                    Filter::Gesture
                } else {
                    Filter::All
                };
                self.actions.search.clear();
                let gone = (
                    "目标菜单不存在，没有新建。",
                    "That menu no longer exists; nothing was added.",
                );
                self.place(parent, node, gone);
                self.show_trigger_tab(parent.is_some());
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

    fn say_ran(&mut self, name: &str, ok: bool) {
        let t = match (ok, self.zh()) {
            (true, true) => format!("开始执行“{name}”"),
            (true, false) => format!("Running \"{name}\""),
            (false, true) => format!("“{name}”还在执行，这次没有重复开始"),
            (false, false) => format!("\"{name}\" is still running; not started again"),
        };
        self.toast(if ok { Tone::Info } else { Tone::Warning }, t);
    }

    /// 选中的几步。
    pub(super) fn picked_steps(&self) -> Vec<usize> {
        let Some(ins) = &self.inspect else {
            return Vec::new();
        };
        let n = ins.result();
        let (owner, marks) = &self.actions.step_marks;
        if *owner == n.id && marks.len() > 1 {
            whole(&n, marks)
        } else {
            // 只选一步时：“否则”“结束”就是它自己
            unit(&n, ins.step).collect()
        }
    }

    /// 点了第 `k` 步。Ctrl 逐个加减，Shift 连着选。返回接下来在右侧打开哪一步。
    pub(super) fn click_step(&mut self, k: usize, ctrl: bool, shift: bool) -> Option<usize> {
        let (owner, now) = self.inspect.as_ref().map(|i| (i.base.id, i.step))?;
        let a = &mut self.actions;
        a.steps_active = true;
        if a.step_marks.0 != owner || a.step_marks.1.is_empty() {
            a.step_marks = (owner, BTreeSet::from([now]));
            a.step_from = now;
        }
        let marks = &mut a.step_marks.1;
        if shift {
            *marks = (a.step_from.min(k)..=a.step_from.max(k)).collect();
            return Some(k);
        }
        a.step_from = k;
        if !ctrl {
            *marks = BTreeSet::from([k]);
            return Some(k);
        }
        if marks.len() > 1 && marks.remove(&k) {
            // 打开着的那步总在选中的里面，免得复制、删除时弄错
            return marks
                .first()
                .copied()
                .filter(|_| k == now || marks.len() == 1);
        }
        marks.insert(k);
        Some(k)
    }

    fn steps_do(&mut self, part: Vec<usize>, what: Many) {
        let zh = self.zh();
        let Some(n) = self.inspect.as_ref().map(|i| i.result()) else {
            return;
        };
        let (Some(first), Some(last)) = (part.first().copied(), part.last().copied()) else {
            return;
        };
        let many = |n: usize| match zh {
            true => format!("{n} 步"),
            false => format!("{n} step(s)"),
        };
        match what {
            Many::Run | Many::RunOn | Many::Walk => {
                let steps = match what {
                    Many::Run => part,
                    _ => (first..=n.extra.len()).collect(),
                };
                let name = n.name.clone();
                let walk = what == Many::Walk;
                let ok = self.engine.run_part(n, Part { steps, walk });
                self.say_ran(&name, ok);
                return;
            }
            Many::Copy | Many::Cut => {
                let got = copy_steps(&n, &part);
                if got.is_empty() {
                    return;
                }
                let t = many(got.len());
                self.actions.step_clip = got;
                if what == Many::Copy {
                    let t = format!("{} {t}", tr(zh, "已复制", "Copied"));
                    self.toast(Tone::Info, t);
                    return;
                }
                let at = first.saturating_sub(1);
                self.change_steps(at, |n| {
                    delete_steps(n, &part);
                });
                let t = format!(
                    "{} {t}{}",
                    tr(zh, "已剪切", "Cut"),
                    tr(
                        zh,
                        "，可以粘贴到别的触发器",
                        "; paste them into any trigger"
                    )
                );
                self.toast(Tone::Info, t);
            }
            Many::Paste => {
                let mut to = n;
                let clip = std::mem::take(&mut self.actions.step_clip);
                match paste_steps(&mut to, last, &clip) {
                    Some(at) => {
                        let owner = to.id;
                        self.change_steps(at.start, |n| *n = to);
                        self.actions.step_clip = clip;
                        // 刚粘贴的留着选中，方便接着操作
                        self.actions.step_from = at.start;
                        self.actions.step_marks = (owner, at.collect());
                        return;
                    }
                    None => {
                        let t = tr(zh, "放不下，步骤已经太多了", "Too many steps to paste");
                        self.toast(Tone::Warning, t.into());
                    }
                }
                self.actions.step_clip = clip;
            }
            Many::Pause(on) => {
                let now = self.inspect.as_ref().map_or(0, |i| i.step);
                self.change_steps(now, |n| {
                    for k in part {
                        if !on || can_pause(step_kinds(n)[k]) {
                            *pause_mut(n, k) = on;
                        }
                    }
                });
                return;
            }
            Many::Group => {
                let kinds = step_kinds(&n);
                let count = kinds
                    .iter()
                    .filter(|k| matches!(k, ActionKind::Group { .. }))
                    .count()
                    + 1;
                let name = match zh {
                    true => format!("第 {count} 组"),
                    false => format!("Group {count}"),
                };
                let mut to = n.clone();
                let Some(at) = group_steps(&mut to, &part, name) else {
                    let t = tr(
                        zh,
                        "只能把连在一起的动作编成一组",
                        "Only steps next to each other can be grouped",
                    );
                    return self.toast(Tone::Info, t.into());
                };
                self.change_steps(at, |n| *n = to);
                self.note_apart();
            }
            Many::Ungroup => {
                let mut to = n.clone();
                if !ungroup(&mut to, first) {
                    let t = tr(
                        zh,
                        "组里第一个动作停用了或要先等待，不能排在最前面。请先启用它并去掉等待。",
                        "The first step in this group is disabled or waits first, so it cannot lead. Enable it and clear its wait.",
                    );
                    return self.toast(Tone::Warning, t.into());
                }
                let at = first.min(to.extra.len());
                self.change_steps(at, |n| *n = to);
                self.note_apart();
            }
            Many::On(on) => {
                let now = self.inspect.as_ref().map_or(0, |i| i.step);
                self.change_steps(now, |n| {
                    for k in part.into_iter().filter(|k| *k > 0) {
                        n.extra[k - 1].disabled = !on;
                    }
                });
            }
            Many::Delete => {
                let mut gone = 0;
                let at = first.saturating_sub(1);
                self.change_steps(at, |n| gone = delete_steps(n, &part));
                self.note_removed(gone);
            }
        }
        self.actions.step_marks.1.clear();
    }

    pub(super) fn node_name(&self, i: u64) -> String {
        find_node(&self.config.active_profile().items, i)
            .map(|n| n.name.clone())
            .unwrap_or_default()
    }

    pub(super) fn select_first(&mut self) {
        let first = self.config.active_profile().items.first();
        self.actions.selected = first.map(|n| n.id);
        self.actions.app = first.and_then(|n| self.config.app_of(n));
        self.mark_state_dirty();
    }

    pub(super) fn selected_folder(&self) -> Option<u64> {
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
            let nodes = self.rows();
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
            extra: Vec::new(),
            rest_s: 0,
            pause: false,
            folded: false,
            draft: false,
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
        if parent.is_none() {
            node.condition.scope = scope_of(self.actions.app);
        }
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
            extra: Vec::new(),
            rest_s: 0,
            pause: false,
            folded: false,
            draft: false,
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
        let chevron = Rect::from_center_size(pos2(x + 6.0, cy), Vec2::splat(24.0));
        let has_chevron = folder && !self.searching;

        // 开关与展开箭头各管各的，不算点在行上
        let inner = !separator && (ui.pointer_in(sw) || (has_chevron && ui.pointer_in(chevron)));
        let resp = ui.interact_unless(inner, id(("action", i)), r);
        ui.acc.set(resp.id, |n| {
            n.role = Role::TreeItem;
            n.selected = Some(self.selected == Some(i));
            if separator {
                n.name = tr(self.zh, "分隔线", "Separator").to_owned();
            }
            if has_chevron {
                n.expanded = Some(node.expanded);
                n.expander = Some(id(("expand", i)));
            }
        });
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
                let t = if node.expanded {
                    tr(self.zh, "折叠", "Collapse")
                } else {
                    tr(self.zh, "展开", "Expand")
                };
                ui.acc.set(c.id, |n| n.name = t.to_owned());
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
            // 开关状态另有说明，名字不跟着变
            let t = tr(self.zh, "启用", "Enabled");
            ui.acc.set(ui.key(("enable", i)), |n| n.name = t.to_owned());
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
        let right = r.max.x - 64.0;
        let zh = self.zh;
        let (icon, fg) = if node.enabled {
            (pal.text_muted, pal.text)
        } else {
            (pal.disabled, pal.text_hint)
        };
        // 有展开箭头的才需要给它留位置
        let x = if node.kind.is_folder() || x > r.min.x + 8.0 {
            x + 16.0
        } else {
            x
        };
        let glyph = if node.kind.is_folder() {
            Icon::Folder
        } else if let Some(s) = &node.trigger.special {
            Icon::for_special(s)
        } else if !node.trigger.gesture.is_empty() {
            Icon::Gesture
        } else {
            match node.trigger.key {
                Some(k) if k.is_mouse() => Icon::Mouse,
                Some(_) => Icon::Keyboard,
                None => Icon::for_action(&node.kind),
            }
        };
        ui.icon(glyph, pos2(x + 13.0, cy), 18.0, icon);
        let x = x + 32.0;
        let w = (right - x).max(24.0);
        if !two_lines(node, usize::from(x > r.min.x + 56.0)) {
            ui.text(pos2(x, cy), &node.name, font(14.0), fg, w);
            return;
        }
        let special = node.trigger.special.as_ref().map(|s| s.summary(zh));
        let plain = special.is_some();
        let keys = special.unwrap_or_else(|| node.trigger.display_summary(&self.mods));
        // 手势先写方向：同一个键上往往有好几个，只有方向不同
        let keys = match keys.split_once(" -> ") {
            _ if plain => keys,
            Some((key, dirs)) if !node.trigger.gesture.is_empty() => {
                format!("{dirs}  {}", key.replace(" Button", ""))
            }
            _ => match keys.split_once(" [长按 ") {
                Some((key, n)) => {
                    let n = n.trim_end_matches("t]");
                    if zh {
                        format!("{key} · 长按 {n} 拍")
                    } else {
                        format!("{key} · hold {n} ticks")
                    }
                }
                None => keys,
            },
        };
        let (title, c) = if plain {
            let ok = node.trigger.is_set();
            (keys.as_str(), if ok { fg } else { pal.warning })
        } else if node.trigger.key.is_none() {
            (tr(zh, "未设置触发键", "No trigger yet"), pal.warning)
        } else {
            (keys.as_str(), fg)
        };
        ui.text(pos2(x, cy - 9.0), title, font(14.0), c, w);
        let mut sub = if node.kind.is_incomplete() && node.extra.is_empty() {
            tr(zh, "未设置动作", "No action yet").to_owned()
        } else {
            node.name.clone()
        };
        if !node.extra.is_empty() {
            let (_, n) = crate::flow::step_number(&step_kinds(node), 0);
            sub = match zh {
                true => format!("{n} 步 · {sub}"),
                false => format!("{n} steps · {sub}"),
            };
        }
        if node.draft {
            sub = format!("{} · {sub}", tr(zh, "AI 写的，待确认", "By AI, review"));
        }
        let missing = matches!(node.condition.scope, ExceptionScope::Exception(_))
            && self.cfg.app_of(node).is_none();
        if self.searching || missing {
            sub += &format!(" · {}", self.cfg.exception_name(&node.condition.scope, zh));
        }
        let c = match (missing, node.draft) {
            (true, _) => pal.danger,
            (_, true) => pal.accent,
            _ => pal.text_hint,
        };
        ui.text(pos2(x, cy + 10.0), &sub, font(12.0), c, w);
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
