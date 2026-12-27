//! 主界面：顶栏加四列——应用、触发器、动作、配置。
//!
//! 选中的触发器在右侧直接编辑，改动随手写回配置，停顿片刻后落盘并交给引擎。

use std::time::{Duration, Instant};

use ecolor::Color32;
use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::access::Role;
use super::actions::{Act, Drag, Many, New, LIFTED};
use super::apps::Pic;
use super::app::{App, Confirm, Dialog, Tone};
use super::dialogs::{ProfileState, RuleState};
use super::kind_picker::{Choice, KindPicker};
use super::steps::{
    after_retype, blocks, can_move, can_pause, copy_steps, groupable, is_group, else_fits, first_is_fixed, hidden, neighbor, paused, place_after,
    removal, shown, step_kinds, unfold_to, unit,
};
use super::editor::{new_special, way_name, Ctx, Editor, WAYS};
use super::gfx::font;
use super::icons::Icon;
use super::state::Page;
use super::text::TextOpt;
use super::tr;
use super::tree::{find_node, node_has_parent, replace_node};
use super::ui::{id, vk, Cursor, MenuItem, Rows, Ui, CTRL_H, CTRL_RADIUS};
use super::validate::{takes_left_click, validate_action};
use super::widgets::Note;
use crate::flow::{step_number, Block};
use crate::templates::secrets_in;
use crate::model::{
    AskHow,
    ActionKind, ActionNode, ExceptionMode, ExceptionScope, Special, MAX_EXTRA_STEPS,
};

const GAP: f32 = 8.0;
const HEAD: f32 = 44.0;
const FOOT: f32 = 44.0;
const STEP_H: f32 = 52.0;
/// 步骤栏里序号占的宽度。
const RAIL: f32 = 26.0;
const EDIT_DELAY: Duration = Duration::from_millis(500);

/// 应用、触发器、动作、配置四栏最窄能到多少；加起来放得进最小的窗口。
const MIN_COLUMNS: [f32; 4] = [140.0, 180.0, 216.0, 300.0];

/// 四栏的宽度，`saved` 是用户拖过的比例。
fn columns(w: f32, saved: Option<[f32; 4]>) -> [f32; 4] {
    let ok = saved.filter(|s| s.iter().all(|x| x.is_finite() && *x >= 0.0) && s.iter().sum::<f32>() > 0.0);
    let want = match ok {
        Some(s) => {
            let sum: f32 = s.iter().sum();
            s.map(|x| x / sum * w)
        }
        None => {
            let apps = (w * 0.16).clamp(158.0, 320.0);
            let steps = (w * 0.22).clamp(226.0, 480.0);
            let config = (w * 0.33).clamp(330.0, 820.0);
            [apps, w - apps - steps - config, steps, config]
        }
    };
    // 太窄的补到最窄，从有富余的栏里匀出来
    let gap = |i: usize| want[i] - MIN_COLUMNS[i];
    let lack: f32 = (0..4).map(|i| (-gap(i)).max(0.0)).sum();
    let spare: f32 = (0..4).map(|i| gap(i).max(0.0)).sum();
    if lack <= 0.0 || spare <= 0.0 {
        return want;
    }
    let keep = (1.0 - lack / spare).max(0.0);
    std::array::from_fn(|i| MIN_COLUMNS[i] + gap(i).max(0.0) * keep)
}

/// 列表只看哪一种触发器。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Keyboard,
    Mouse,
    Gesture,
}

impl Filter {
    /// 还没设触发键的总是显示，否则刚建好就找不到了。
    pub fn admits(self, n: &ActionNode) -> bool {
        if let Some(s) = &n.trigger.special {
            return match s {
                Special::DoubleTap { .. } | Special::Typed { .. } => {
                    matches!(self, Filter::All | Filter::Keyboard)
                }
                Special::Corner { .. } | Special::HoldWheel { .. } => {
                    matches!(self, Filter::All | Filter::Mouse)
                }
                Special::Touch { .. } => matches!(self, Filter::All | Filter::Gesture),
                Special::External => self == Filter::All,
            };
        }
        let Some(key) = n.trigger.key else {
            return true;
        };
        let gesture = !n.trigger.gesture.is_empty();
        match self {
            Filter::All => true,
            Filter::Keyboard => !key.is_mouse(),
            Filter::Mouse => key.is_mouse() && !gesture,
            Filter::Gesture => gesture,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Tab {
    #[default]
    Trigger,
    Action,
}

/// 右侧正在编辑的触发器。
pub struct Inspect {
    /// 配置里的样子；对不上时说明别处改过，要重新取。
    pub(super) base: ActionNode,
    /// 0 是主动作，之后是追加的步骤。
    pub step: usize,
    pub tab: Tab,
    /// 编辑第几步，`node.kind` 就是第几步的内容。
    pub ed: Editor,
    /// 这次选中以来已经记过一次撤销。
    noted: bool,
    /// 刚一次删掉了几步，写回配置时提示。
    removed: usize,
}

/// 把第 `step` 步换到主动作的位置，再调一次就换回来。
fn swap_step(n: &mut ActionNode, step: usize) {
    if let Some(s) = step.checked_sub(1).and_then(|i| n.extra.get_mut(i)) {
        std::mem::swap(&mut n.kind, &mut s.kind);
    }
}

impl Inspect {
    fn new(base: ActionNode, in_menu: bool, step: usize, tab: Tab) -> Self {
        let step = step.min(base.extra.len());
        let mut node = base.clone();
        swap_step(&mut node, step);
        Self {
            base,
            step,
            tab,
            ed: Editor::edit(node, in_menu),
            noted: false,
            removed: 0,
        }
    }

    /// 编辑后的完整触发器。
    pub(super) fn result(&self) -> ActionNode {
        let mut n = self.ed.node.clone();
        swap_step(&mut n, self.step);
        n
    }
}

/// 一列：标题在上，操作在下，中间是内容。
struct Column {
    card: Rect,
    head: Pos2,
    body: Rect,
    foot: Pos2,
}

fn column(ui: &mut Ui, r: Rect, title: &str, icon: Option<Icon>, count: usize, level: usize) -> Column {
    let pal = ui.pal;
    let key = ui.key("column");
    ui.region(key, Role::Group, title, r);
    ui.fill(r, 12.0, pal.layers[level]);
    // 透出材质时靠深浅就分得清，不再描边
    if !pal.translucent {
        ui.stroke(r, 12.0, 1.0, pal.border);
    }
    let mut head = pos2(r.min.x + 16.0, r.min.y + HEAD / 2.0);
    if let Some(i) = icon {
        ui.icon(i, head + vec2(8.0, 0.0), 16.0, pal.text_hint);
        head.x += 24.0;
    }
    let w = ui.text(head, title, font(13.0), pal.text_muted, r.width() - 32.0);
    if count > 0 {
        let c = pal.text_hint;
        ui.text(
            head + vec2(w + 8.0, 0.0),
            &count.to_string(),
            font(12.0),
            c,
            40.0,
        );
    }
    Column {
        card: r,
        head,
        body: Rect::from_min_max(
            pos2(r.min.x + 6.0, r.min.y + HEAD),
            pos2(r.max.x - 6.0, r.max.y - FOOT),
        ),
        foot: pos2(r.min.x + 8.0, r.max.y - FOOT / 2.0),
    }
}

/// 列底部从左往右的一个小按钮。
fn foot_tool(ui: &mut Ui, at: &mut Pos2, icon: Icon, on: bool, tip: &str) -> bool {
    let r = Rect::from_min_size(pos2(at.x, at.y - 16.0), Vec2::splat(CTRL_H));
    at.x += CTRL_H + 2.0;
    ui.tool(tip, r, icon, on, tip)
}

/// 第 `k` 步要用、却既没保存也没在前面问过的保密内容。
fn lost_secret(node: &ActionNode, k: usize) -> Option<String> {
    let kinds = step_kinds(node);
    let asked = |name: &str| {
        kinds[..k].iter().any(|a| {
            matches!(a, ActionKind::Ask { how: AskHow::Secret, var, .. } if var.trim() == name)
        })
    };
    let used = kinds[k].secret_text().map(secrets_in).unwrap_or_default();
    used.into_iter().find(|n| !asked(n) && !crate::vault::saved(n))
}

impl App {
    pub(super) fn actions_page(&mut self, ui: &mut Ui, full: Rect) {
        self.refresh_search();
        self.keep_selection_visible();
        self.sync_inspect();
        let mut acts = Vec::new();
        self.topbar(ui, full, &mut acts);

        let area = Rect::from_min_max(
            pos2(full.min.x + 12.0, full.min.y + 88.0),
            pos2(full.max.x - 12.0, full.max.y - 12.0),
        );
        let w = area.width() - GAP * 3.0;
        let sizes = columns(w, self.state.columns);
        let [apps, list, steps, config] = sizes;
        let mut x = area.min.x;
        let mut next = |w: f32| {
            let r = Rect::from_min_size(pos2(x, area.min.y), vec2(w, area.height()));
            x += w + GAP;
            r
        };
        let (apps, list, steps, config) = (next(apps), next(list), next(steps), next(config));
        ui.scoped("apps", |ui| self.apps(ui, apps, &mut acts));
        ui.scoped("list", |ui| self.triggers(ui, list, &mut acts));
        ui.scoped("steps", |ui| self.steps(ui, steps, &mut acts));
        ui.scoped("config", |ui| self.inspector(ui, config, &mut acts));
        self.grips(ui, area, sizes);
        self.commit_inspect(ui);
        if !ui.modal_open() {
            let target = self.selected_folder();
            self.action_keys(ui, target, &mut acts);
        }
        for a in acts {
            self.act(a);
            ui.redo();
        }
    }

    /// 两栏之间的空隙：拖动改宽度，双击恢复自动。平时不画线，指上去才显示手柄。
    fn grips(&mut self, ui: &mut Ui, area: Rect, sizes: [f32; 4]) {
        let zh = self.zh();
        let total: f32 = sizes.iter().sum();
        let mut x = area.min.x;
        for i in 0..3 {
            let left = x;
            x += sizes[i] + GAP;
            let r = Rect::from_min_max(pos2(x - GAP - 1.0, area.min.y), pos2(x + 1.0, area.max.y));
            let resp = ui.interact(id(("grip", i)), r, false);
            let tip = tr(zh, "拖动调整宽度，双击恢复自动", "Drag to resize; double-click to reset");
            ui.acc.set(resp.id, |n| {
                n.name = tr(zh, "调整栏宽", "Resize columns").to_owned();
                n.help = tip.to_owned();
            });
            let held = ui.holding(&resp);
            if resp.hovered || held {
                ui.cursor = Cursor::Sides;
                let bar = Rect::from_center_size(r.center(), vec2(4.0, 48.0));
                ui.fill(bar, 2.0, if held { ui.pal.accent } else { ui.pal.text_hint });
                ui.tooltip(&resp, bar, tip);
            }
            if resp.double {
                self.state.columns = None;
                self.mark_state_dirty();
                ui.redo();
            } else if let Some(m) = ui.input.mouse.filter(|_| held) {
                if resp.pressed {
                    self.actions.grip = m.x - (left + sizes[i]);
                }
                let both = sizes[i] + sizes[i + 1];
                let w = (m.x - self.actions.grip - left).clamp(MIN_COLUMNS[i], both - MIN_COLUMNS[i + 1]);
                if (w - sizes[i]).abs() >= 0.5 {
                    let mut new = sizes;
                    (new[i], new[i + 1]) = (w, both - w);
                    self.state.columns = Some(new.map(|w| w / total));
                    self.mark_state_dirty();
                    ui.redo();
                }
            }
        }
    }

    // ------------------------------------------------------------ 顶栏

    fn topbar(&mut self, ui: &mut Ui, full: Rect, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let cy = full.min.y + 60.0;
        let left = self.profile_controls(ui, pos2(full.min.x + 16.0, cy), acts);
        let kinds = [
            (Filter::All, tr(zh, "全部", "All")),
            (Filter::Keyboard, tr(zh, "键盘", "Keyboard")),
            (Filter::Mouse, tr(zh, "鼠标", "Mouse")),
            (Filter::Gesture, tr(zh, "手势", "Gestures")),
        ];
        let at = pos2(left + 14.0, cy);
        let icons = [Icon::Layers, Icon::Keyboard, Icon::Mouse, Icon::Gesture];
        // 窗口窄时先省掉图标，给搜索框留地方
        let room = full.max.x - at.x - 514.0;
        let icons = if ui.segments_width(&kinds, &icons) > room {
            &[][..]
        } else {
            &icons[..]
        };
        let segments = at.x + ui.segments_width(&kinds, icons);
        ui.name_next(tr(zh, "只看哪一种触发器", "Trigger type"));
        if ui.segmented_left("filter", at, &mut self.actions.filter, &kinds, icons) {
            ui.redo();
        }

        let mut right = pos2(full.max.x - 16.0, cy);
        self.running_switch(ui, right);
        right.x -= 54.0;
        let (dot, text, err) = self.status(ui);
        let w = ui.g.text_width(text, font(12.0));
        ui.text(
            pos2(right.x - w, cy),
            text,
            font(12.0),
            ui.pal.text,
            w + 1.0,
        );
        ui.circle(pos2(right.x - w - 10.0, cy), 3.5, dot);
        if let Some(e) = err {
            let r = Rect::from_min_max(
                pos2(right.x - w - 16.0, cy - 12.0),
                pos2(right.x, cy + 12.0),
            );
            let resp = ui.interact(id("hook-error"), r, false);
            ui.tooltip(&resp, r, &e);
        }
        right.x -= w + 28.0;
        let slot = |right: &mut Pos2| {
            right.x -= CTRL_H;
            let r = Rect::from_min_size(pos2(right.x, cy - 16.0), Vec2::splat(CTRL_H));
            right.x -= 2.0;
            r
        };
        let r = slot(&mut right);
        self.app_menu(ui, r);
        for (page, icon, tip) in [
            (Page::Options, Icon::Sliders, Page::Options.title(zh)),
            (Page::Snap, Icon::Snap, Page::Snap.title(zh)),
            (Page::Params, Icon::Variable, Page::Params.title(zh)),
            (Page::Secrets, Icon::Lock, Page::Secrets.title(zh)),
        ] {
            let r = slot(&mut right);
            if ui.icon_button(page.as_key(), r, icon, false, tip).clicked {
                self.go(page);
            }
        }
        right.x -= 10.0;
        self.search_box(ui, right, segments + 12.0, acts);
    }

    fn search_box(&mut self, ui: &mut Ui, right: Pos2, left: f32, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let w = (right.x - left).clamp(110.0, 220.0);
        let r = Rect::from_min_size(pos2(right.x - w, right.y - 16.0), vec2(w, CTRL_H));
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
            hint: tr(zh, "搜索", "Search"),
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

    /// 返回右边缘。
    fn profile_controls(&mut self, ui: &mut Ui, left: Pos2, acts: &mut Vec<Act>) -> f32 {
        let zh = self.zh();
        let names: Vec<String> = self
            .config
            .profiles
            .iter()
            .map(|p| p.name.clone())
            .collect();
        let options: Vec<(usize, &str)> = names.iter().map(String::as_str).enumerate().collect();
        let mut sel = self.config.active_profile_idx;
        let r = Rect::from_min_size(pos2(left.x, left.y - 16.0), vec2(160.0, CTRL_H));
        ui.name_next(tr(zh, "配置", "Profile"));
        if ui.select("profile", r, &mut sel, &options) {
            self.config.active_profile_idx = sel;
            self.select_first();
            self.persist_and_sync();
            ui.redo();
        }
        let r = Rect::from_min_size(pos2(r.max.x + 4.0, r.min.y), Vec2::splat(CTRL_H));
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
                item(Icon::Eraser, "清空全部触发器", "Remove all triggers")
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
        r.max.x
    }

    // ------------------------------------------------------------ 应用

    fn apps(&mut self, ui: &mut Ui, r: Rect, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let col = column(ui, r, tr(zh, "应用", "Apps"), Some(Icon::Apps), 0, 0);
        let filter = self.actions.filter;
        let items = &self.config.active_profile().items;
        let count = |app: Option<u64>| {
            let hit = |n: &&ActionNode| {
                !n.kind.is_separator() && filter.admits(n) && self.config.app_of(n) == app
            };
            items.iter().filter(hit).count()
        };
        let mut rows = vec![(None, tr(zh, "所有应用", "All apps").to_owned(), false)];
        rows.extend(self.config.exceptions.iter().map(|e| {
            (
                Some(e.id),
                app_name(&e.name).to_owned(),
                e.mode == ExceptionMode::ExceptIn,
            )
        }));
        let rows: Vec<_> = rows
            .into_iter()
            .map(|(app, name, except)| (app, name, except, count(app)))
            .collect();
        // 只有顶层的触发器能换应用
        let dragging = self
            .actions
            .dragging()
            .filter(|i| items.iter().any(|n| n.id == *i));
        let now = self.actions.app;
        let mut edit = None;
        let mut menu = None;
        ui.scroll_box("list", col.body, |ui, top| {
            for (i, (app, name, except, n)) in rows.iter().enumerate() {
                let r = Rect::from_min_size(
                    top + vec2(0.0, i as f32 * 54.0),
                    vec2(col.body.width() - 8.0, 52.0),
                );
                let n = match (n, zh) {
                    (0, true) => "没有触发器".to_owned(),
                    (0, false) => "No triggers".to_owned(),
                    (n, true) => format!("{n} 个触发器"),
                    (1, false) => "1 trigger".to_owned(),
                    (n, false) => format!("{n} triggers"),
                };
                let sub = if *except {
                    format!("{} · {n}", tr(zh, "除此之外", "Except in"))
                } else {
                    n
                };
                let rule = app.and_then(|i| self.config.exceptions.iter().find(|e| e.id == i));
                let pic = rule.map_or(Pic::Glyph(Icon::Apps), Pic::of_rule);
                let resp = ui.list_item(("app", app), r, Some(pic), name, &sub, now == *app);
                if resp.pressed || resp.right {
                    acts.push(Act::App(*app));
                }
                if resp.double {
                    edit = *app;
                }
                if resp.right && app.is_some() {
                    menu = *app;
                }
                if let Some(d) = dragging.filter(|_| ui.pointer_in(r)) {
                    ui.stroke(r.shrink(1.0), CTRL_RADIUS, 2.0, ui.pal.accent);
                    if ui.input.released {
                        acts.push(Act::Rescope(d, *app));
                    }
                }
            }
            rows.len() as f32 * 54.0
        });

        let owner = id("app-menu");
        if let Some(i) = menu {
            self.actions.app_menu = Some(i);
            let at = ui.input.mouse.unwrap_or(r.min);
            let items = vec![
                MenuItem::new(tr(zh, "编辑应用规则", "Edit rule")).icon(Icon::Pencil),
                MenuItem::new(tr(zh, "删除", "Delete"))
                    .icon(Icon::Trash)
                    .danger(),
            ];
            ui.open_popup(
                owner,
                Rect::from_min_size(at, Vec2::ZERO),
                items,
                None,
                200.0,
            );
        }
        let mut delete = None;
        match (ui.take_pick(owner), self.actions.app_menu) {
            (Some(0), i) => edit = i,
            (Some(1), i) => delete = i,
            _ => {}
        }
        let mut at = col.foot;
        if foot_tool(ui, &mut at, Icon::Plus, true, tr(zh, "添加应用", "Add app")) {
            self.rule_for_trigger = false;
            let i = self.config.alloc_id();
            self.dialog = Some(Dialog::Rule(RuleState::new(i)));
            ui.redo();
        }
        let tip = tr(zh, "编辑应用规则", "Edit rule");
        if foot_tool(ui, &mut at, Icon::Pencil, now.is_some(), tip) {
            edit = now;
        }
        let tip = tr(zh, "删除应用规则", "Delete rule");
        if foot_tool(ui, &mut at, Icon::Trash, now.is_some(), tip) {
            delete = now;
        }
        if let Some(i) = delete {
            self.confirm = Some(Confirm::DeleteRule(i));
            ui.redo();
        }
        let rule = edit.and_then(|i| self.config.exceptions.iter().find(|e| e.id == i));
        if let Some(rule) = rule.cloned() {
            self.rule_for_trigger = false;
            self.dialog = Some(Dialog::Rule(RuleState::edit(rule)));
            ui.redo();
        }
    }

    // ------------------------------------------------------------ 触发器

    fn triggers(&mut self, ui: &mut Ui, r: Rect, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let n = match &self.actions.cache {
            Some(c) => c.matched.len(),
            None => {
                let roots = self.rows();
                let root = |(n, d): &&(&ActionNode, usize)| *d == 0 && !n.kind.is_separator();
                roots.iter().filter(root).count()
            }
        };
        let title = if self.actions.cache.is_some() {
            tr(zh, "搜索结果", "Results")
        } else {
            tr(zh, "触发器", "Triggers")
        };
        let col = column(ui, r, title, Some(Icon::Actions), n, 1);
        self.list(ui, col.body, acts);

        let sel = self
            .actions
            .selected
            .and_then(|i| find_node(&self.config.active_profile().items, i))
            .map(|n| (n.id, n.kind.is_separator()));
        let target = self.selected_folder();
        let i = sel.map_or(0, |s| s.0);
        let has = sel.is_some();
        let mut at = col.foot;
        let plus = Rect::from_min_size(pos2(at.x, at.y - 16.0), Vec2::splat(CTRL_H));
        at.x += CTRL_H + 2.0;
        let tip = tr(zh, "新建", "New");
        let more = ui.icon_button("new", plus, Icon::Plus, false, tip);
        let inside = target.is_some();
        let items = || {
            let item = |i, cn, en, key| MenuItem::new(tr(zh, cn, en)).icon(i).note(key);
            let mut v = vec![
                item(
                    Icon::Keyboard,
                    "键盘或鼠标触发器",
                    "Keyboard or mouse trigger",
                    "",
                ),
                item(Icon::Gesture, "鼠标手势", "Mouse gesture", ""),
            ];
            v.extend((1..WAYS).filter_map(|i| {
                let icon = Icon::for_special(&new_special(i)?);
                Some(MenuItem::new(way_name(i, zh)).icon(icon))
            }));
            v.push(item(Icon::Folder, "弹出菜单", "Popup menu", ""));
            if inside {
                v.push(MenuItem::separator());
                v.push(item(
                    Icon::Plus,
                    "选中菜单里的动作",
                    "Action in this menu",
                    "Insert",
                ));
                v.push(item(
                    Icon::Separator,
                    "选中菜单里的分隔线",
                    "Separator in this menu",
                    "Alt+Insert",
                ));
            }
            v
        };
        match ui.menu(&more, plus, items, None, 280.0) {
            Some(0) => acts.push(Act::New(None, New::Action)),
            Some(1) => acts.push(Act::New(None, New::Gesture)),
            // 前两项之后是其余触发方式，再往后隔着一条线
            Some(i) if i <= WAYS => acts.push(Act::New(None, New::Way(i - 1))),
            Some(i) if i == WAYS + 1 => acts.push(Act::New(None, New::Menu)),
            Some(i) if i == WAYS + 3 => acts.push(Act::New(target, New::Action)),
            Some(i) if i == WAYS + 4 => acts.push(Act::New(target, New::Separator)),
            _ => {}
        }
        if foot_tool(
            ui,
            &mut at,
            Icon::Trash,
            has,
            tr(zh, "删除 (Del)", "Delete (Del)"),
        ) {
            acts.push(Act::Delete(i));
        }
        let tip = tr(zh, "复制 (Ctrl+C)", "Copy (Ctrl+C)");
        if foot_tool(ui, &mut at, Icon::Copy, has, tip) {
            acts.push(Act::Copy(i));
        }
        let paste = self.actions.clip.is_some();
        let tip = tr(zh, "粘贴 (Ctrl+V)", "Paste (Ctrl+V)");
        if foot_tool(ui, &mut at, Icon::Paste, paste, tip) {
            acts.push(Act::Paste(target));
        }
    }

    // ------------------------------------------------------------ 动作

    fn steps(&mut self, ui: &mut Ui, r: Rect, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let n = self.inspect.as_ref().map_or(0, |i| step_number(&step_kinds(&i.base), 0).1);
        let picked = self.picked_steps();
        let several = self.actions.step_marks.1.len() > 1
            && self.inspect.as_ref().is_some_and(|i| i.base.id == self.actions.step_marks.0);
        let title = match several {
            true => tr(zh, "已选中的步骤", "Selected steps"),
            false => tr(zh, "依次执行的动作", "Actions, in order"),
        };
        let n = match &self.inspect {
            Some(i) if several => {
                let base = i.result();
                let kinds = step_kinds(&base);
                picked.iter().filter(|k| !kinds[**k].is_mark()).count()
            }
            _ => n,
        };
        let col = column(ui, r, title, Some(Icon::Steps), n, 1);
        let mods = self.config.user_mod_names();
        let Some(ins) = &self.inspect else {
            let t = tr(zh, "先选一个触发器", "Select a trigger");
            ui.text_center(col.card.center(), t, font(13.0), ui.pal.text_hint);
            return;
        };
        let (node, now) = (ins.result(), ins.step);
        let on_action = ins.tab == Tab::Action;
        let dragging = self.actions.step_drag.follow(ui, true).map(|k| k as usize);
        let taken = dragging.map(|k| unit(&node, k));
        let mut pressed = None;
        let mut gap = None;
        let owner = node.id;
        let depth = blocks(&node).depth;
        let running = self.engine.state.lock().ok().and_then(|s| s.progress);
        let running = running.filter(|p| p.0 == owner).map(|p| p.1);
        if running.is_some() && self.failed.as_ref().is_some_and(|f| f.node == owner) {
            self.failed = None;
        }
        let failed = self.failed.as_ref().filter(|f| f.node == owner);
        let menu = id(("step-menu", owner));
        let mut open = None;
        let mut clicked = None;
        let rows = shown(&node);
        let all = blocks(&node);
        let kinds = step_kinds(&node);
        if !all.blocks.is_empty() {
            let open = all.blocks.iter().any(|b| hidden(&node, b.start).is_empty());
            let (icon, tip) = match open {
                true => (Icon::FoldAll, tr(zh, "全部收起", "Collapse all")),
                false => (Icon::UnfoldAll, tr(zh, "全部展开", "Expand all")),
            };
            let b = Rect::from_center_size(pos2(r.max.x - 24.0, col.head.y), Vec2::splat(CTRL_H));
            if ui.icon_button("fold-all", b, icon, false, tip).clicked {
                acts.push(Act::FoldAll(open));
            }
        }
        let held = self.actions.step_drag.held().map(|(k, from)| (unit(&node, k as usize), from));
        // 停用了的块，里面的也不会执行
        let asleep = |k: usize| {
            let off = |b: &Block| b.start > 0 && node.extra[b.start - 1].disabled;
            all.blocks.iter().any(|b| b.start < k && k <= b.end && off(b))
        };
        ui.scroll_box("list", col.body, |ui, top| {
            let w = col.body.width() - 8.0;
            let pal = ui.pal;
            // 左边一条线串起所有步骤，从头到尾
            let rail = top.x + 14.0;
            let line = |ui: &Ui, from: f32, to: f32| {
                ui.fill(Rect::from_min_max(pos2(rail - 0.75, from), pos2(rail + 0.75, to)), 0.0, pal.divider);
            };
            let start = top.y;
            for (row, &k) in rows.iter().enumerate() {
                let r = Rect::from_min_size(
                    top + vec2(0.0, row as f32 * (STEP_H + 2.0)),
                    vec2(w, STEP_H),
                );
                let step = k.checked_sub(1).map(|k| &node.extra[k]);
                let kind = step.map_or(&node.kind, |s| &s.kind);
                if !col.body.expand(STEP_H).intersects(r) && !ui.acc.on {
                    continue;
                }
                let on = !asleep(k) && step.is_none_or(|s| !s.disabled || ActionKind::needs_opening(s.kind.type_index()));
                let sw =
                    Rect::from_center_size(pos2(r.max.x - 30.0, r.center().y), vec2(42.0, 24.0));
                // “否则”和“结束”只是标记，停用没有意义
                let step = step.filter(|s| !ActionKind::needs_opening(s.kind.type_index()));
                let inside = hidden(&node, k);
                // 列很窄，缩进到第三层为止
                let mut indent = RAIL + depth[k].min(3) as f32 * 14.0;
                let block = all.starting(k).is_some();
                let arrow = Rect::from_center_size(pos2(r.min.x + 10.0 + indent, r.center().y), vec2(20.0, 28.0));
                if block {
                    indent += 14.0;
                }
                let inner = step.is_some() && ui.pointer_in(sw) || block && ui.pointer_in(arrow);
                let resp = ui.interact_unless(inner, id(("step", owner, k)), r);
                ui.acc.set(resp.id, |n| {
                    n.role = Role::ListItem;
                    n.selected = Some(match several {
                        true => picked.contains(&k),
                        false => k == now && on_action,
                    });
                });
                if resp.pressed {
                    clicked = Some((k, ui.input.ctrl, ui.input.shift));
                    if !ui.input.ctrl && !ui.input.shift {
                        pressed = ui.input.mouse.map(|m| (k as u64, m));
                    }
                }
                if resp.right {
                    if !(several && picked.contains(&k)) {
                        clicked = Some((k, false, false));
                    }
                    open = Some((k, ui.input.mouse.unwrap_or(r.center())));
                }
                let lifted = taken.as_ref().is_some_and(|t| t.contains(&k));
                if let Some((_, from)) = held.as_ref().filter(|(t, _)| t.contains(&k)) {
                    // 整块一起拖的，连成一片
                    let r = r.intersect(col.body);
                    ui.grab = Some((ui.grab.map_or(r, |(all, _)| all.union(r)), *from));
                }
                if lifted {
                    ui.g.fade = LIFTED;
                }
                let chosen = if several { picked.contains(&k) } else { k == now };
                if lifted || chosen && on_action && taken.is_none() {
                    ui.fill(r, CTRL_RADIUS, pal.selected);
                } else if taken.is_none() && ui.pointer_in(r) {
                    ui.fill(r, CTRL_RADIUS, pal.hover);
                }
                let cy = r.center().y;
                let fg = if on { pal.text } else { pal.text_hint };
                let glyph = Icon::for_action(kind);
                let pic = match kind {
                    ActionKind::LaunchProgram { path, .. } if !path.trim().is_empty() => Pic::App(path, glyph),
                    _ => Pic::Glyph(glyph),
                };
                ui.pic(pic, pos2(r.min.x + 20.0 + indent, cy), 22.0, pal.text_muted);
                let here = |i: usize| i == k || inside.contains(&i);
                let active = running.is_some_and(here);
                let brk = paused(&node, k);
                if kind.is_mark() {
                    let from = if row > 0 { r.min.y - 2.0 } else { cy };
                    line(ui, from, r.max.y);
                } else {
                    if row > 0 {
                        line(ui, r.min.y - 2.0, cy - 10.0);
                    }
                    line(ui, cy + 10.0, r.max.y);
                    let (fill, c) = match (active, brk) {
                        (true, _) => (pal.accent_fill, Color32::WHITE),
                        (_, true) => (pal.danger, pal.elevated),
                        _ => (pal.field, pal.text_muted),
                    };
                    let c = if on || active || brk { c } else { pal.text_hint };
                    ui.circle(pos2(rail, cy), 10.0, fill);
                    let n = step_number(&kinds, k).0.to_string();
                    ui.text_center(pos2(rail, cy), &n, font(11.0), c);
                }
                if brk {
                    ui.acc.set(resp.id, |n| n.help = tr(zh, "断点", "Breakpoint").to_owned());
                }
                if block {
                    let folded = !inside.is_empty();
                    let (icon, tip) = match folded {
                        true => (Icon::ChevronRight, tr(zh, "展开", "Expand")),
                        false => (Icon::ChevronDown, tr(zh, "收起", "Collapse")),
                    };
                    let hit = ui.interact(id(("fold", owner, k)), arrow, true);
                    ui.acc.set(hit.id, |n| {
                        n.role = Role::Button;
                        n.name = tip.to_owned();
                    });
                    let c = if hit.hovered { pal.text } else { pal.text_hint };
                    ui.icon(icon, arrow.center(), 13.0, c);
                    ui.tooltip(&hit, arrow, tip);
                    if hit.clicked {
                        acts.push(Act::Fold(k, !folded));
                    }
                }
                let x = r.min.x + 40.0 + indent;
                let right = if step.is_some() {
                    sw.min.x - 8.0
                } else {
                    r.max.x - 10.0
                };
                let why = failed.filter(|f| here(f.step)).map(|f| f.why.as_str());
                let lost = step.is_none_or(|s| !s.disabled).then(|| lost_secret(&node, k)).flatten();
                let (name, sub, warn) = if active {
                    let t = tr(zh, "正在执行", "Running").to_owned();
                    (kind.auto_name(&mods, zh), t, false)
                } else if let Some(why) = why {
                    let t = match zh {
                        true => format!("上次停在这里：{why}"),
                        false => format!("Stopped here: {why}"),
                    };
                    (kind.auto_name(&mods, zh), t, true)
                } else if let Some(s) = lost {
                    let t = match zh {
                        true => format!("没有保存“{s}”"),
                        false => format!("\"{s}\" is not saved"),
                    };
                    (kind.auto_name(&mods, zh), t, true)
                } else if kind.is_incomplete() {
                    let t = ActionKind::type_name_by_index(kind.type_index(), zh).to_owned();
                    (t, tr(zh, "还没填完", "Not set up yet").to_owned(), true)
                } else if !inside.is_empty() {
                    let bad = inside.clone().any(|i| kinds[i].is_incomplete() || lost_secret(&node, i).is_some());
                    let count = inside.clone().filter(|i| !kinds[*i].is_mark()).count();
                    let t = match (bad, zh) {
                        (true, true) => "里面有没填完的动作".to_owned(),
                        (true, false) => "Some steps inside are not set up".to_owned(),
                        (_, true) => format!("收起了 {count} 个动作"),
                        (_, false) => format!("{count} step(s) hidden"),
                    };
                    (kind.auto_name(&mods, zh), t, bad)
                } else {
                    let wait = step.map_or(0, |s| s.delay_ms);
                    let sub = match (wait, zh) {
                        (0, _) if matches!(kind, ActionKind::End) => {
                            let start = all.blocks.iter().find(|b| b.end == k).map(|b| kinds[b.start]);
                            match (start, zh) {
                                (Some(g @ ActionKind::Group { .. }), true) => format!("“{}”到这里为止", g.auto_name(&mods, zh)),
                                (Some(g @ ActionKind::Group { .. }), false) => format!("Ends \"{}\"", g.auto_name(&mods, zh)),
                                _ => flow_note(kind, zh).to_owned(),
                            }
                        }
                        (0, _) if kind.is_flow() => flow_note(kind, zh).to_owned(),
                        (0, _) => ActionKind::type_name_by_index(kind.type_index(), zh).to_owned(),
                        (ms, true) if ms % 100 == 0 && ms >= 1000 => format!("先等 {} 秒", ms as f32 / 1000.0),
                        (ms, false) if ms % 100 == 0 && ms >= 1000 => format!("After {} s", ms as f32 / 1000.0),
                        (ms, true) => format!("先等 {ms} 毫秒"),
                        (ms, false) => format!("After {ms} ms"),
                    };
                    (kind.auto_name(&mods, zh), sub, false)
                };
                let c = match (warn, active) {
                    (true, _) => pal.warning,
                    (_, true) => pal.accent,
                    _ => pal.text_hint,
                };
                if warn && why.is_some() {
                    ui.tooltip(&resp, r, &sub);
                }
                ui.text(pos2(x, cy - 9.0), &name, font(14.0), fg, right - x);
                ui.text(pos2(x, cy + 10.0), &sub, font(12.0), c, right - x);
                if let Some(s) = step {
                    let mut v = !s.disabled;
                    let tip = tr(zh, "启用这一步", "Enable this step");
                    if ui.quiet_switch(("step-on", k), pos2(sw.max.x, cy), &mut v, tip) {
                        acts.push(Act::StepOn(k, v));
                    }
                }
                ui.g.fade = 1.0;
            }
            let count = rows.len();
            // 接在最后的“再加一个”
            let end = top.y + count as f32 * (STEP_H + 2.0);
            let add = Rect::from_min_size(pos2(top.x, end), vec2(w, CTRL_H + 4.0));
            let resp = ui.interact(id(("add-last", owner)), add, false);
            let c = add.center().y;
            let next = match (kinds.len(), zh) {
                (1, true) => "接着再做一个动作",
                (1, false) => "Then do another action",
                (_, true) => "再加一个动作",
                (_, false) => "Add another action",
            };
            ui.acc.set(resp.id, |n| n.name = next.to_owned());
            let room = kinds.len() <= MAX_EXTRA_STEPS;
            if room {
                if resp.hovered {
                    ui.fill(add, CTRL_RADIUS, pal.hover);
                }
                line(ui, end - 2.0, c - 9.0);
                let fg = if resp.hovered { pal.accent } else { pal.text_hint };
                ui.icon(Icon::Plus, pos2(rail, c), 14.0, fg);
                ui.text(pos2(top.x + RAIL + 6.0, c), next, font(13.0), fg, w - RAIL - 10.0);
                if resp.clicked {
                    acts.push(Act::Step(rows[count - 1]));
                    acts.push(Act::PickKind(None));
                }
            }
            let mut foot = add.max.y;
            if kinds.len() == 1 {
                let t = tr(zh, "一个触发器可以做好几件事：前一个做完，才做下一个。", "One trigger can do several things. Each starts when the one before is done.");
                foot += ui.hint(pos2(top.x + RAIL + 6.0, foot + 4.0), w - RAIL - 14.0, t) + 4.0;
            }
            if let (Some(k), Some(m)) = (dragging, ui.input.mouse) {
                let g = ((m.y - top.y) / (STEP_H + 2.0)).round().clamp(0.0, count as f32) as usize;
                let row = g;
                // 看得见的第几行，换算成第几步
                let g = rows.get(g).copied().unwrap_or(node.extra.len() + 1);
                let inside = (col.card.min.x..col.card.max.x).contains(&m.x);
                if inside && can_move(&node, k, g) {
                    gap = Some((k, g));
                    // 横线缩进到落下去以后的那一层
                    let level = depth.get(g).map_or(0, |d| *d + usize::from(ends(&node, g)));
                    let x = top.x + 8.0 + level.min(3) as f32 * 14.0 + RAIL;
                    let y = top.y + row as f32 * (STEP_H + 2.0) - 1.0;
                    let line = Rect::from_min_max(pos2(x, y - 1.0), pos2(top.x + w - 8.0, y + 1.0));
                    ui.fill(line, 1.0, pal.accent);
                    ui.circle(pos2(x, y), 3.5, pal.accent);
                }
                // 拖到边缘时自动滚动
                ui.reveal_in(Rect::from_center_size(m, Vec2::ZERO), 28.0);
            }
            foot - start + 6.0
        });
        if let Some((k, at)) = pressed {
            self.actions.step_drag = Drag::Pressed(k, at);
        }
        if ui.input.released {
            self.actions.step_drag = Drag::None;
            if let Some((k, g)) = gap {
                acts.push(Act::MoveStep(k, g));
            }
        }

        if let Some((k, ctrl, shift)) = clicked {
            acts.extend(self.click_step(k, ctrl, shift).map(Act::Step));
            ui.redo();
        }
        if let Some((k, at)) = open {
            let part = match several && picked.contains(&k) {
                true => picked.clone(),
                false => unit(&node, k).collect(),
            };
            // 编组不影响执行，里面的也能从半路开始
            let inside = |b: &Block| b.start < part[0] && part[0] <= b.end && !matches!(kinds[b.start], ActionKind::Group { .. });
            let outer = !all.blocks.iter().any(inside);
            let items = self.step_menu(&node, &part, outer);
            ui.open_popup(menu, Rect::from_min_size(at, Vec2::ZERO), items, None, 220.0);
        }
        if let Some(i) = ui.take_pick(menu) {
            let on = picked.iter().any(|k| *k > 0 && !node.extra[k - 1].disabled);
            let part = picked.clone();
            let what = match i {
                0 => Some(Many::Run),
                1 => Some(Many::RunOn),
                2 => Some(Many::Walk),
                4 => Some(Many::Copy),
                5 => Some(Many::Cut),
                6 => Some(Many::Paste),
                8 if is_group(&node, &picked) => Some(Many::Ungroup),
                8 => Some(Many::Group),
                9 => Some(Many::Pause(!picked.iter().any(|k| paused(&node, *k)))),
                10 => Some(Many::On(!on)),
                11 => Some(Many::Delete),
                _ => None,
            };
            acts.extend(what.map(|w| Act::Steps(part, w)));
        }

        let len = node.extra.len();
        let mut at = col.foot;
        let plus = Rect::from_min_size(pos2(at.x, at.y - 16.0), Vec2::splat(CTRL_H));
        at.x += CTRL_H + 2.0;
        let tip = tr(zh, "再加一个动作", "Add another action");
        let tip = if len < MAX_EXTRA_STEPS {
            tip
        } else {
            tr(zh, "最多 256 个，已经加满了", "The limit of 256 steps is reached")
        };
        if ui.tool("add-step", plus, Icon::Plus, len < MAX_EXTRA_STEPS, tip) {
            acts.push(Act::PickKind(None));
        }
        let movable = copy_steps(&node, &picked);
        let bare = picked.len() == 1 && ActionKind::needs_opening(step_kinds(&node)[now].type_index());
        let tip = tr(zh, "复制选中的步骤 (Ctrl+C)\n按住 Ctrl 或 Shift 可以选多个", "Copy selected steps (Ctrl+C)\nHold Ctrl or Shift to select several");
        if foot_tool(ui, &mut at, Icon::Copy, !movable.is_empty() && !bare, tip) {
            acts.push(Act::Steps(picked.clone(), Many::Copy));
        }
        let tip = tr(zh, "粘贴到选中的步骤后面 (Ctrl+V)", "Paste after the selected step (Ctrl+V)");
        if foot_tool(ui, &mut at, Icon::Paste, !self.actions.step_clip.is_empty(), tip) {
            acts.push(Act::Steps(picked.clone(), Many::Paste));
        }
        let gone = removal(&node, now);
        let tip = match &gone {
            _ if several => tr(zh, "删除选中的步骤", "Delete selected steps"),
            Some(r) if r.len() > 1 => tr(zh, "删除这一整块", "Delete the whole block"),
            None if matches!(step_kinds(&node)[now], ActionKind::End) => {
                tr(zh, "删除这一块的开头时会一起删", "Removed together with the start of its block")
            }
            _ => tr(zh, "删除这一步", "Delete step"),
        };
        if foot_tool(ui, &mut at, Icon::Trash, gone.is_some() || several, tip) {
            acts.push(match several {
                true => Act::Steps(picked.clone(), Many::Delete),
                false => Act::DeleteStep(now),
            });
        }
        if several {
            let tip = tr(zh, "把选中的编成一组 (Ctrl+G)", "Group selected steps (Ctrl+G)");
            if foot_tool(ui, &mut at, Icon::Group, groupable(&node, &picked).is_some(), tip) {
                acts.push(Act::Steps(picked.clone(), Many::Group));
            }
        }
        for (icon, up, tip) in [
            (Icon::ArrowUp, true, tr(zh, "上移，也可以直接拖动", "Move up, or just drag it")),
            (Icon::ArrowDown, false, tr(zh, "下移，也可以直接拖动", "Move down, or just drag it")),
        ] {
            // 栏太窄放不下，可以拖动或用 Ctrl+方向键
            if several || r.width() < 250.0 {
                break;
            }
            let to = neighbor(&node, now, up);
            if foot_tool(ui, &mut at, icon, to.is_some(), tip) {
                acts.extend(to.map(|g| Act::MoveStep(now, g)));
            }
        }
        let tip = tr(zh, "立即执行一次", "Run once now");
        if foot_tool(ui, &mut at, Icon::Play, true, tip) {
            acts.push(Act::Run(owner));
        }
    }

    /// 步骤的右键菜单，各项的位置与 `steps` 里取用时一致。
    fn step_menu(&self, n: &ActionNode, part: &[usize], outer: bool) -> Vec<MenuItem> {
        let zh = self.zh();
        let kinds = step_kinds(n);
        let item = |icon, cn, en| MenuItem::new(tr(zh, cn, en)).icon(icon);
        let one = part.len() == 1;
        let marker = one && ActionKind::needs_opening(kinds[part[0]].type_index());
        let ready = !part.iter().any(|k| kinds[*k].is_incomplete());
        let on = part.iter().any(|k| *k > 0 && !n.extra[k - 1].disabled);
        let fixed = part[0] == 0 && first_is_fixed(n);
        let movable = !marker && !(fixed && one);
        let run = match one {
            true => item(Icon::Play, "只执行这一步", "Run only this step"),
            false => item(Icon::Play, "只执行这几步", "Run only these steps"),
        };
        vec![
            run.enabled(!marker && ready && !kinds[part[0]].is_folder()),
            item(Icon::Play, "从这一步执行到最后", "Run from here to the end").enabled(outer && !marker),
            item(Icon::Steps, "从这一步逐步执行", "Step through from here").enabled(outer && !marker),
            MenuItem::separator(),
            item(Icon::Copy, "复制", "Copy").note("Ctrl+C").enabled(movable),
            item(Icon::Cut, "剪切", "Cut").note("Ctrl+X").enabled(movable),
            item(Icon::Paste, "粘贴到后面", "Paste after").note("Ctrl+V").enabled(!self.actions.step_clip.is_empty()),
            MenuItem::separator(),
            match is_group(n, part) {
                true => item(Icon::Group, "取消编组", "Ungroup").note("Ctrl+Shift+G"),
                false => item(Icon::Group, "编成一组", "Group").note("Ctrl+G").enabled(groupable(n, part).is_some()),
            },
            match part.iter().any(|k| paused(n, *k)) {
                true => item(Icon::Record, "去掉断点", "Remove breakpoint"),
                false => item(Icon::Record, "加断点", "Add breakpoint"),
            }
            .note("F9")
            .enabled(part.iter().any(|k| can_pause(kinds[*k]))),
            match on {
                true => item(Icon::Stop, "停用", "Disable"),
                false => item(Icon::Check, "启用", "Enable"),
            }
            .enabled(!marker && part.last() > Some(&0)),
            item(Icon::Trash, "删除", "Delete").note("Del").danger().enabled(movable && !n.extra.is_empty()),
        ]
    }

    pub(super) fn change_step(&mut self, k: usize) {
        if self
            .inspect
            .as_ref()
            .is_some_and(|i| i.step == k && i.tab == Tab::Action)
        {
            return;
        }
        self.change_steps(k, |_| {});
    }

    /// 选中项直接显示动作页。
    pub(super) fn show_action_tab(&mut self) {
        self.sync_inspect();
        self.change_steps(0, |_| {});
    }

    pub(super) fn show_step(&mut self, k: usize) {
        self.sync_inspect();
        self.change_steps(k, |_| {});
    }

    /// 刚新建的：先设触发键；菜单里的直接设动作。
    pub(super) fn show_trigger_tab(&mut self, in_menu: bool) {
        self.sync_inspect();
        if let Some(i) = &mut self.inspect {
            i.step = 0;
            i.tab = if in_menu { Tab::Action } else { Tab::Trigger };
        }
    }

    /// 改动选中触发器的步骤，改完停在第 `at` 步。
    pub(super) fn change_steps(&mut self, at: usize, f: impl FnOnce(&mut ActionNode)) {
        let Some(ins) = &mut self.inspect else { return };
        let mut n = ins.result();
        f(&mut n);
        ins.step = at.min(n.extra.len());
        unfold_to(&mut n, ins.step);
        swap_step(&mut n, ins.step);
        // 步骤换了位置，各类型留着的草稿不再对得上
        let in_menu = node_has_parent(&self.config.active_profile().items, n.id);
        ins.ed.cleanup(&self.engine);
        ins.ed = Editor::edit(n, in_menu);
        ins.tab = Tab::Action;
    }

    // ------------------------------------------------------------ 配置

    fn inspector(&mut self, ui: &mut Ui, r: Rect, acts: &mut Vec<Act>) {
        let zh = self.zh();
        let Some(mut ins) = self.inspect.take() else {
            column(ui, r, tr(zh, "配置", "Settings"), Some(Icon::Sliders), 0, 2);
            return;
        };
        let col = column(ui, r, "", None, 0, 2);
        let name = tr(zh, "配置", "Settings");
        ui.acc.set(ui.key("column"), |n| n.name = name.to_owned());
        ui.name_next(name);
        let tabs = [
            (Tab::Trigger, tr(zh, "触发器", "Trigger")),
            (Tab::Action, tr(zh, "动作", "Action")),
        ];
        let before = ins.tab;
        ui.segmented_left("tab", col.head - vec2(4.0, 0.0), &mut ins.tab, &tabs, &[Icon::Keyboard, Icon::Actions]);
        if ins.tab != before {
            ins.ed.stop_capture(&self.engine);
            ui.redo();
        }
        let b = Rect::from_min_size(
            pos2(r.max.x - 8.0 - CTRL_H, col.head.y - 16.0),
            Vec2::splat(CTRL_H),
        );
        let tip = tr(
            zh,
            "在大窗口里编辑 (Enter)",
            "Open in a larger editor (Enter)",
        );
        if ui
            .icon_button("expand", b, Icon::Expand, false, tip)
            .clicked
        {
            acts.push(Act::Edit(ins.base.id));
        }

        let cx = Ctx {
            cfg: &self.config,
            engine: &self.engine,
            mods: self.config.user_mod_names(),
            zh,
        };
        ins.ed.take_recorded(&self.engine);
        let view = Rect::from_min_max(
            pos2(r.min.x + 16.0, r.min.y + HEAD + 4.0),
            pos2(r.max.x - 6.0, r.max.y - 10.0),
        );
        let (step, tab) = (ins.step, ins.tab);
        let whole = ins.result();
        ui.scoped((ins.base.id, step, tab), |ui| {
            ui.scroll_box("detail", view, |ui, top| {
                let mut rows = Rows::new(top, view.width() - 14.0);
                let in_menu = node_has_parent(&cx.cfg.active_profile().items, whole.id);
                let left = takes_left_click(&whole);
                let note = match validate_action(&ins.ed.node, cx.cfg, in_menu, zh) {
                    _ if left => Some(
                        tr(
                            zh,
                            "启用后，鼠标左键在所有程序里都不能点击。请加上修饰键，或在左侧选定应用。",
                            "Once enabled, the left button stops clicking everywhere. Add a modifier or limit it to an app.",
                        )
                        .to_owned(),
                    ),
                    Ok(w) => (!w.is_empty()).then(|| w.join("\n")),
                    Err(e) => Some(e),
                };
                if let Some(t) = note {
                    rows.y += ui.banner(rows.at(), rows.w, Note::Warning, &t) + 16.0;
                }
                match tab {
                    Tab::Trigger => cx.trigger_tab(ui, &mut rows, &mut ins.ed),
                    Tab::Action => {
                        if cx.action_tab(ui, &mut rows, &mut ins.ed) {
                            acts.push(Act::PickKind(Some(step)));
                        }
                        // 只管分段和重复的不执行，等待对它们没有作用
                        let runs = !ins.ed.node.kind.is_mark() && !matches!(ins.ed.node.kind, ActionKind::Repeat { .. });
                        if let Some(s) = step.checked_sub(1).filter(|_| runs).and_then(|k| ins.ed.node.extra.get_mut(k)) {
                            cx.wait(ui, &mut rows, &mut s.delay_ms);
                        }
                    }
                }
                rows.y - top.y + 8.0
            });
        });
        let asks = std::mem::take(&mut ins.ed.asks);
        self.inspect = Some(ins);
        self.rule_for_trigger |= !asks.is_empty();
        self.answer(ui, asks);
    }

    /// 选中项换了，或者别处改过它：重新取一份来编辑。
    fn sync_inspect(&mut self) {
        let items = &self.config.active_profile().items;
        let node = self
            .actions
            .selected
            .and_then(|i| find_node(items, i))
            .filter(|n| !n.kind.is_separator());
        if self.inspect.as_ref().map(|i| &i.base) == node {
            return;
        }
        let new = node.map(|n| {
            let (step, tab) = match &self.inspect {
                Some(i) if i.base.id == n.id => (i.step, i.tab),
                Some(i) => (0, i.tab),
                None => Default::default(),
            };
            Inspect::new(n.clone(), node_has_parent(items, n.id), step, tab)
        });
        if let Some(mut old) = std::mem::replace(&mut self.inspect, new) {
            old.ed.cleanup(&self.engine);
        }
    }

    /// 把右侧的改动写回配置。
    pub(super) fn commit_inspect(&mut self, ui: &mut Ui) {
        let Some(ins) = &mut self.inspect else { return };
        let mut n = ins.result();
        // 名字只在内容变了时才重新生成，光是看一眼不改动配置
        if n.auto_name && (n.kind != ins.base.kind || !ins.base.auto_name) {
            n.name = n.kind.auto_name(&self.config.user_mod_names(), ui.zh);
        }
        if n == ins.base {
            return;
        }
        let left = takes_left_click(&n) && !takes_left_click(&ins.base);
        if left {
            n.enabled = false;
        }
        let unpacked = !n.kind.is_folder() && !ins.base.children.is_empty();
        let count = n.children.len();
        // 只是收起或展开，不值得占一次撤销
        let looks = folds_only(&n, &ins.base);
        let note = !looks && !std::mem::replace(&mut ins.noted, true) || unpacked;
        let removed = std::mem::take(&mut ins.removed);
        let (i, scope) = (n.id, n.condition.scope != ins.base.condition.scope);
        let zh = self.zh();
        if note {
            let name = self.node_name(i);
            self.push_undo(if zh {
                format!("修改“{name}”")
            } else {
                format!("Edit \"{name}\"")
            });
        }
        replace_node(&mut self.config.active_profile_mut().items, n);
        let items = &self.config.active_profile().items;
        let (Some(ins), Some(now)) = (&mut self.inspect, find_node(items, i)) else {
            return;
        };
        ins.base = now.clone();
        ins.ed.node = now.clone();
        swap_step(&mut ins.ed.node, ins.step);
        if scope && !node_has_parent(items, i) {
            // 换了应用就跟过去，免得从列表里消失
            self.actions.app = self.config.app_of(now);
        }
        self.version += 1;
        self.edit_at = Some(Instant::now() + EDIT_DELAY);
        if removed > 0 {
            self.toast_undo(if zh {
                format!("已删除 {removed} 个动作")
            } else {
                format!("Deleted {removed} steps")
            });
        }
        if unpacked {
            self.toast_undo(if zh {
                format!("菜单里的 {count} 个动作移到了上一级")
            } else {
                format!("{count} action(s) moved out of the menu")
            });
        }
        if left {
            let t = tr(
                zh,
                "这会占用鼠标左键，已先停用",
                "This takes over the left button, so it was turned off",
            );
            self.toast(Tone::Warning, t.into());
        }
        ui.redo();
    }

    /// 把还没落盘的编辑写下去。
    pub(super) fn flush_edits(&mut self) {
        if self.edit_at.take().is_some() {
            self.persist_and_sync();
        }
    }
}

/// 两份只差在哪些块收着。
fn folds_only(a: &ActionNode, b: &ActionNode) -> bool {
    let open = |n: &ActionNode| {
        let mut n = n.clone();
        n.folded = false;
        n.extra.iter_mut().for_each(|s| s.folded = false);
        n
    };
    open(a) == open(b)
}

/// 追加的步骤能用的类型：弹出菜单要带子项，屏蔽按键只对触发键有意义。
fn extra_kinds() -> Vec<usize> {
    (1..ActionKind::COUNT)
        .filter(|i| *i != 2 && !ActionKind::needs_opening(*i))
        .collect()
}

/// 第一个动作能用的类型。
pub(super) fn main_kinds() -> Vec<usize> {
    (0..ActionKind::COUNT)
        .filter(|i| !ActionKind::needs_opening(*i))
        .collect()
}

/// 第 `k` 步是“否则”或“结束”：落在它前面就是落在块里。
fn ends(n: &ActionNode, k: usize) -> bool {
    let all = blocks(n);
    all.is_else(k) || all.blocks.iter().any(|b| b.end == k && k <= n.extra.len())
}

fn flow_note(kind: &ActionKind, zh: bool) -> &'static str {
    match kind {
        ActionKind::If { .. } => tr(zh, "成立时执行下面的动作", "Runs the steps below if true"),
        ActionKind::Else => tr(zh, "不成立时执行下面的动作", "Runs the steps below if not"),
        ActionKind::Group { .. } => tr(zh, "编组", "Group"),
        ActionKind::Repeat { .. } => tr(zh, "反复执行下面的动作", "Repeats the steps below"),
        _ => tr(zh, "到这里为止", "The block ends here"),
    }
}

impl App {
    pub(super) fn step_after(&self) -> usize {
        let at = |i: &Inspect| place_after(&i.result(), i.step);
        self.inspect.as_ref().map_or(1, at)
    }

    pub(super) fn pick_kind(&mut self, step: Option<usize>) {
        let Some(ins) = &self.inspect else { return };
        let n = ins.result();
        let now = step.map(|k| step_kinds(&n)[k.min(n.extra.len())].type_index());
        let mut kinds = if step == Some(0) { main_kinds() } else { extra_kinds() };
        if step.is_none() && else_fits(&n, place_after(&n, ins.step)) {
            kinds.push(16);
        }
        self.dialog = Some(Dialog::Kinds(KindPicker::new(step, kinds, now)));
    }

    /// 给第 `k` 步换动作，配对的“结束”跟着增减。
    pub(super) fn retype(&mut self, k: usize, c: Choice) {
        let Some(ins) = self.inspect.as_mut().filter(|i| i.step == k) else {
            return;
        };
        let old = blocks(&ins.result()).starting(k);
        ins.ed.choose(c);
        if old.is_some() || ins.ed.node.kind.is_opener() {
            self.change_steps(k, |n| after_retype(n, k, old));
        }
    }

    /// 接下来的改动单独算一次撤销。
    pub(super) fn note_apart(&mut self) {
        if let Some(ins) = &mut self.inspect {
            ins.noted = false;
        }
    }

    /// 一次删掉好几步时单独记一次撤销，并提示可以撤销。
    pub(super) fn note_removed(&mut self, n: usize) {
        if let Some(ins) = self.inspect.as_mut().filter(|_| n > 1) {
            ins.noted = false;
            ins.removed = n;
        }
    }
}

/// 自动生成的规则名以“Only in”开头，列里很窄，只留程序名。
fn app_name(name: &str) -> &str {
    let s = name
        .strip_prefix("Only in ")
        .or(name.strip_prefix("Except "))
        .unwrap_or(name);
    let s = s.strip_suffix(".exe").unwrap_or(s);
    if s.is_empty() {
        name
    } else {
        s
    }
}

/// 新触发器放在哪个应用下。
pub(super) fn scope_of(app: Option<u64>) -> ExceptionScope {
    app.map_or(ExceptionScope::Everywhere, ExceptionScope::Exception)
}
