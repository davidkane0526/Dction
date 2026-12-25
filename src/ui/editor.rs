//! 动作编辑器：左侧动作类型，右侧自上而下为 名称 → 触发 → 参数 → 生效条件。
//! 各类型的参数在 `kinds`。

use std::collections::HashMap;

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::{App, AppSlot, Confirm, Dialog, Pick};
use super::dialogs::{AppPicker, RuleState};
use super::gfx::{font, strong};
use super::access::Role;
use super::icons::Icon;
use super::kind_picker::{Choice, GROUPS};
use super::steps::{after_retype, blocks};
use super::text::TextOpt;
use super::tr;
use super::ui::{Look, Rows, Ui, CTRL_H, CTRL_RADIUS};
use super::validate::validate_action;
use super::widgets::Note;
use crate::gesture::{arrows, Dir, MAX_STROKES};
use crate::keys::{InputKey, ModifierFlags};
use crate::model::{
    ActionKind, ActionNode, AppConfig, CmpOp, ConditionSpec, CornerAnchor, CursorMoveMode, ExceptionScope,
    ModKey, ScreenModeCondition, Side, Special, Subject, Test, TouchMotion, TriState, TriggerSpec, UiTarget,
    MAX_CORNER_WAIT_MS, MAX_REST_S, MAX_STEP_DELAY_MS, MAX_TYPED,
};
use crate::{remote, touchpad};
use crate::win_engine::{CapturedInput, KeyManagerEngine};

const WIDTH: f32 = 864.0;
const TYPES_W: f32 = 184.0;
/// 右侧各段之间的留白。
pub(super) const GAP: f32 = 20.0;
const PICK_W: f32 = 104.0;

/// 触发方式的种数，第 0 种是按键或鼠标键。
pub(super) const WAYS: usize = 7;

pub(super) fn way_name(i: usize, zh: bool) -> &'static str {
    match i {
        1 => tr(zh, "双击修饰键", "Double-tap a modifier"),
        2 => tr(zh, "屏幕角落", "Screen corner"),
        3 => tr(zh, "按住鼠标键滚动", "Hold a button and scroll"),
        4 => tr(zh, "输入缩写", "Typed abbreviation"),
        5 => tr(zh, "触控板手势", "Touchpad gesture"),
        6 => tr(zh, "外部调用", "External call"),
        _ => tr(zh, "按键或鼠标键", "Key or mouse button"),
    }
}

pub(super) fn new_special(i: usize) -> Option<Special> {
    Some(match i {
        1 => Special::DoubleTap {
            key: ModKey::Ctrl,
            side: Side::Any,
        },
        2 => Special::Corner {
            at: CornerAnchor::UpperRight,
            wait_ms: 300,
        },
        3 => Special::HoldWheel {
            button: InputKey::MouseRight,
            up: true,
        },
        4 => Special::Typed {
            text: String::new(),
        },
        5 => Special::Touch {
            fingers: 3,
            motion: TouchMotion::Tap,
        },
        6 => Special::External,
        _ => return None,
    })
}

fn way_of(t: &TriggerSpec) -> usize {
    match t.special {
        None => 0,
        Some(Special::DoubleTap { .. }) => 1,
        Some(Special::Corner { .. }) => 2,
        Some(Special::HoldWheel { .. }) => 3,
        Some(Special::Typed { .. }) => 4,
        Some(Special::Touch { .. }) => 5,
        Some(Special::External) => 6,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Trigger,
    Second,
    Combo,
}

/// 编辑器请应用去做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    NewRule,
    EditRule(u64),
    DeleteRule(u64),
    Pick(Pick),
    /// 在屏幕上选取控件；真为要能点的。
    PickTarget(bool),
    /// 找找看，把找到的框出来；为真时只找窗口。
    FindTarget(UiTarget, bool),
    /// 打开选软件的名单。
    PickApp(AppSlot),
}

/// 按键序列里手动添加步骤的草稿与录制选项。
pub struct Seq {
    pub selected: Option<usize>,
    /// 0 按键 / 1 光标 / 2 等待。
    pub adding: u8,
    pub key: Option<InputKey>,
    pub down: bool,
    pub up: bool,
    pub extended: bool,
    pub wait: u32,
    pub mode: CursorMoveMode,
    pub anchor: CornerAnchor,
    pub x: i32,
    pub y: i32,
    pub pass_through: bool,
    pub delays: bool,
    pub mouse: bool,
    pub cursor: Option<CursorMoveMode>,
    /// 开始录制时已有几步
    pub from: Option<usize>,
    /// 刚才那次什么也没录到
    pub nothing: bool,
}

pub struct Editor {
    pub is_new: bool,
    pub parent: Option<u64>,
    /// 在弹出菜单里：触发键可以不设。
    in_menu: bool,
    pub node: ActionNode,
    was_folder: bool,
    children: usize,
    /// 切走的类型仍保留参数，误点不丢。
    drafts: HashMap<usize, ActionKind>,
    /// 切走的触发方式也一样。
    old_ways: HashMap<usize, TriggerSpec>,
    /// 展开着生效条件；一开始只在设过时展开。
    more: bool,
    pub capture: Option<Target>,
    pub error: Option<String>,
    /// 等待确认的警告。
    warning: Option<String>,
    confirmed: bool,
    pub seq: Seq,
    /// 预览用的剪贴板内容：第一次用到时读取，之后手动刷新。
    pub clip: Option<String>,
    pub asks: Vec<Ask>,
    /// 在运行的软件，“启动程序”还没填时列出来。
    pub(super) running: Option<AppPicker>,
}

impl Editor {
    pub fn new(i: u64, parent: Option<u64>, kind: ActionKind) -> Self {
        let node = ActionNode {
            id: i,
            enabled: true,
            name: String::new(),
            auto_name: !kind.is_folder(),
            trigger: Default::default(),
            condition: Default::default(),
            kind,
            children: Vec::new(),
            expanded: true,
            extra: Vec::new(),
            rest_s: 0,
            pause: false,
            folded: false,
            draft: false,
        };
        Self {
            is_new: true,
            parent,
            ..Self::edit(node, parent.is_some())
        }
    }

    pub fn edit(node: ActionNode, in_menu: bool) -> Self {
        Self {
            is_new: false,
            parent: None,
            in_menu,
            was_folder: node.kind.is_folder(),
            children: node.children.len(),
            more: conditions_set(&node.condition, in_menu) > 0,
            node,
            drafts: HashMap::new(),
            old_ways: HashMap::new(),
            capture: None,
            error: None,
            warning: None,
            confirmed: false,
            seq: Seq {
                selected: None,
                adding: 0,
                key: Some(InputKey::VirtualKey(0x41)),
                down: true,
                up: true,
                extended: false,
                wait: 100,
                mode: CursorMoveMode::Screen,
                anchor: CornerAnchor::UpperLeft,
                x: 0,
                y: 0,
                pass_through: false,
                delays: true,
                mouse: true,
                cursor: None,
                from: None,
                nothing: false,
            },
            clip: None,
            asks: Vec::new(),
            running: None,
        }
    }

    /// 收掉捕获与录制。所有关闭路径都要调用，否则按键会一直被吞。
    pub fn cleanup(&mut self, engine: &KeyManagerEngine) {
        self.capture = None;
        engine.cancel_capture();
        if let Ok(mut st) = engine.state.lock() {
            st.captured_input = None;
            st.record_settings.active = false;
            st.recorded_steps.clear();
            st.last_record_time = None;
            st.last_record_cursor = None;
        }
    }

    pub(super) fn start_capture(&mut self, engine: &KeyManagerEngine, target: Target) {
        if self.capture == Some(target) {
            self.capture = None;
            engine.cancel_capture();
        } else {
            self.capture = Some(target);
            engine.start_capture();
        }
    }

    pub(super) fn stop_capture(&mut self, engine: &KeyManagerEngine) {
        if self.capture.take().is_some() {
            engine.cancel_capture();
        }
    }

    /// 录制中的步骤不断流入。
    pub(super) fn take_recorded(&mut self, engine: &KeyManagerEngine) {
        if let ActionKind::KeySequence { steps, .. } = &mut self.node.kind {
            if let Ok(mut st) = engine.state.lock() {
                steps.append(&mut st.recorded_steps);
            }
        }
    }

    pub fn captured(&mut self, cap: CapturedInput) {
        let t = &mut self.node.trigger;
        match self.capture.take() {
            Some(Target::Trigger) => {
                t.key = Some(cap.key);
                t.modifiers = cap.modifiers;
                t.extended = cap.extended;
            }
            Some(Target::Second) => t.second_press = Some(cap.key),
            Some(Target::Combo) => {
                if let ActionKind::KeyCombination {
                    key,
                    modifiers,
                    extended,
                    ..
                } = &mut self.node.kind
                {
                    *key = Some(cap.key);
                    *modifiers = cap.modifiers;
                    *extended = cap.extended;
                }
            }
            None => {}
        }
        self.error = None;
        self.recheck();
    }

    /// 触发键改过之后，之前确认过的警告不再算数。
    fn recheck(&mut self) {
        self.confirmed = false;
        self.warning = None;
    }

    pub(super) fn switch_way(&mut self, to: usize) {
        let from = way_of(&self.node.trigger);
        if from == to {
            return;
        }
        let next = self.old_ways.remove(&to).unwrap_or_else(|| TriggerSpec {
            special: new_special(to),
            ..Default::default()
        });
        let old = std::mem::replace(&mut self.node.trigger, next);
        self.old_ways.insert(from, old);
        self.error = None;
        self.recheck();
    }

    /// 换成面板里选中的动作。
    pub(super) fn choose(&mut self, c: Choice) {
        self.switch_kind(c.index());
        if let Choice::Ready(k) = c {
            self.node.kind = k;
            self.error = None;
        }
    }

    pub(super) fn switch_kind(&mut self, to: usize) {
        let from = self.node.kind.type_index();
        if from == to {
            return;
        }
        let next = self
            .drafts
            .remove(&to)
            .unwrap_or_else(|| ActionKind::default_for_index(to));
        let old = std::mem::replace(&mut self.node.kind, next);
        self.drafts.insert(from, old);
        if to == 0 {
            // 菜单的名字就是用户看到的标题，不自动生成
            self.node.auto_name = false;
        }
        self.error = None;
        self.recheck();
    }

    /// 校验并整理。返回真时 `node` 可以落盘。
    fn try_save(&mut self, cfg: &AppConfig, zh: bool) -> bool {
        match validate_action(&self.node, cfg, self.in_menu, zh) {
            Ok(w) if !w.is_empty() && !self.confirmed => {
                self.warning = Some(w.join("\n"));
                self.error = None;
                false
            }
            Ok(_) => {
                let n = &mut self.node;
                if n.name.trim().is_empty() {
                    n.name = n.kind.auto_name(&cfg.user_mod_names(), zh);
                }
                n.trigger.long_press_tacts = n.trigger.long_press_tacts.clamp(1, 50);
                true
            }
            Err(e) => {
                self.error = Some(e);
                self.warning = None;
                false
            }
        }
    }

    fn notices(&self, zh: bool) -> Vec<(Note, String)> {
        let mut out = Vec::new();
        if self.was_folder && !self.node.kind.is_folder() && self.children > 0 {
            let n = self.children;
            out.push((
                Note::Warning,
                if zh {
                    format!("这个菜单里有 {n} 个动作。改成普通动作后，它们会移到上一级，不会被删除。")
                } else {
                    format!("This menu holds {n} action(s). They move up one level and are not deleted.")
                },
            ));
        }
        out.extend(self.error.clone().map(|m| (Note::Error, m)));
        out.extend(self.warning.clone().map(|m| (Note::Warning, m)));
        out
    }
}

/// 绘制编辑器要用到的外部信息。
pub(super) struct Ctx<'a> {
    pub cfg: &'a AppConfig,
    pub engine: &'a KeyManagerEngine,
    pub mods: Vec<String>,
    pub zh: bool,
}

/// 编辑器这一帧的去向。
enum Out {
    Stay,
    Cancel,
    Save,
}

impl App {
    pub(super) fn editor_dialog(&mut self, ui: &mut Ui) {
        let Some(mut ed) = self.editor.take() else {
            return;
        };
        let cx = Ctx {
            cfg: &self.config,
            engine: &self.engine,
            mods: self.config.user_mod_names(),
            zh: self.zh(),
        };
        let out = cx.show(ui, &mut ed);
        let asks = std::mem::take(&mut ed.asks);
        match out {
            Out::Stay => self.editor = Some(ed),
            Out::Cancel => {
                ed.cleanup(&self.engine);
                ui.redo();
            }
            Out::Save => {
                ed.cleanup(&self.engine);
                self.save_action(ed);
                ui.redo();
            }
        }
        self.rule_for_trigger = false;
        self.answer(ui, asks);
    }

    pub(super) fn answer(&mut self, ui: &mut Ui, asks: Vec<Ask>) {
        for a in asks {
            ui.redo();
            match a {
                Ask::NewRule => {
                    let i = self.config.alloc_id();
                    self.dialog = Some(Dialog::Rule(RuleState::new(i)));
                }
                Ask::EditRule(i) => {
                    let rule = self.config.exceptions.iter().find(|e| e.id == i);
                    self.dialog = rule.cloned().map(|r| Dialog::Rule(RuleState::edit(r)));
                }
                Ask::DeleteRule(i) => self.confirm = Some(Confirm::DeleteRule(i)),
                Ask::Pick(p) => self.pick(p),
                Ask::PickApp(slot) => {
                    let p = AppPicker::open(ui.icons.wake.clone());
                    self.dialog = Some(Dialog::Apps(p, slot));
                }
                Ask::PickTarget(clicking) => self.pick_target(clicking),
                Ask::FindTarget(t, window) => self.find_target(t, window),
            }
        }
    }
}

/// 填程序名的框，右端的按钮打开选软件的名单；点了返回真。
pub(super) fn app_box(ui: &mut Ui, r: Rect, key: &str, value: &mut String, hint: &str, zh: bool) -> bool {
    let opt = TextOpt {
        hint,
        right: 32.0,
        ..Default::default()
    };
    ui.text_box(key, r, value, opt);
    let b = Rect::from_center_size(pos2(r.max.x - 17.0, r.center().y), Vec2::splat(26.0));
    let tip = tr(zh, "选择软件", "Choose app");
    ui.icon_button(&format!("{key}-apps"), b, Icon::Apps, false, tip).clicked
}

impl Ctx<'_> {
    fn show(&self, ui: &mut Ui, ed: &mut Editor) -> Out {
        let zh = self.zh;
        ed.take_recorded(self.engine);
        if ed.node.auto_name {
            ed.node.name = ed.node.kind.auto_name(&self.mods, zh);
        }
        let title = if ed.is_new {
            tr(zh, "新建动作", "New action")
        } else {
            tr(zh, "编辑动作", "Edit action")
        };
        let sub = if ed.in_menu {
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
        let mut out = Out::Stay;
        let total = (ui.size.y - 104.0).clamp(320.0, 720.0);
        let close = ui.dialog(
            "editor",
            WIDTH,
            (title, sub),
            tr(zh, "关闭", "Close"),
            |ui, at, w| {
                let notices = ed.notices(zh);
                let notice_h: f32 = notices
                    .iter()
                    .map(|(_, m)| ui.banner_height(w, m) + 8.0)
                    .sum();
                // 标题区约 84，下边距 24
                let body_h = (total - 84.0 - 24.0 - notice_h - CTRL_H - 16.0).max(120.0);
                let body = Rect::from_min_size(at, vec2(w, body_h));
                self.body(ui, ed, body);
                let mut y = body.max.y;
                for (note, m) in &notices {
                    y += 8.0;
                    y += ui.banner(pos2(at.x, y), w, *note, m);
                }
                y += 16.0 + CTRL_H / 2.0;
                let t = tr(zh, "启用这个动作", "Enable this action");
                ui.checkbox(pos2(at.x, y), &mut ed.node.enabled, t);
                let mut right = pos2(at.x + w, y);
                let asking = ed.warning.is_some();
                let ok = if asking {
                    tr(zh, "仍要保存", "Save anyway")
                } else {
                    tr(zh, "保存动作", "Save action")
                };
                if ui.button(&mut right, ok, Look::Primary, None) {
                    ed.confirmed |= asking;
                    if ed.try_save(self.cfg, zh) {
                        out = Out::Save;
                    }
                    ui.redo();
                }
                if asking {
                    if ui.button(
                        &mut right,
                        tr(zh, "返回修改", "Go back"),
                        Look::Secondary,
                        None,
                    ) {
                        ed.warning = None;
                    }
                } else if ui.button(&mut right, tr(zh, "取消", "Cancel"), Look::Secondary, None) {
                    out = Out::Cancel;
                }
                y + CTRL_H / 2.0 - at.y
            },
        );
        match (close, ed.capture.is_some()) {
            // 正在录入时，Esc 只取消录入
            (true, true) => {
                ed.capture = None;
                self.engine.cancel_capture();
                Out::Stay
            }
            (true, false) => Out::Cancel,
            _ => out,
        }
    }

    fn body(&self, ui: &mut Ui, ed: &mut Editor, body: Rect) {
        let zh = self.zh;
        let left = body.with_max_x(body.min.x + TYPES_W);
        let right = body.with_min_x(left.max.x + 24.0);
        let line = Rect::from_min_size(
            pos2(left.max.x + 11.0, body.min.y),
            vec2(1.0, body.height()),
        );
        ui.fill(line, 0.0, ui.pal.divider);
        let mut to = None;
        ui.scroll_box("types", left, |ui, top| {
            let cur = ed.node.kind.type_index();
            let kinds = super::board::main_kinds();
            let mut y = top.y;
            for (cn, en, list) in GROUPS {
                let mut list = list.iter().copied().filter(|i| kinds.contains(i)).peekable();
                if list.peek().is_some() {
                    let at = pos2(top.x + 12.0, y + 15.0);
                    ui.text(at, tr(zh, cn, en), font(12.0), ui.pal.text_muted, TYPES_W - 20.0);
                    y += 28.0;
                }
                for i in list {
                    let r = Rect::from_min_size(pos2(top.x, y), vec2(TYPES_W - 4.0, 35.0));
                    y += 36.0;
                    let icon = Icon::for_action(&ActionKind::default_for_index(i));
                    let name = ActionKind::type_name_by_index(i, zh);
                    if ui.list_item(i, r, Some(icon.into()), name, "", cur == i).clicked {
                        to = Some(i);
                    }
                    if ed.drafts.contains_key(&i) {
                        // 切走后仍保留着参数的类型
                        ui.circle(pos2(r.max.x - 10.0, r.center().y), 2.5, ui.pal.accent);
                    }
                }
                y += 6.0;
            }
            y - top.y
        });
        if let Some(i) = to {
            let old = blocks(&ed.node).starting(0);
            ed.switch_kind(i);
            after_retype(&mut ed.node, 0, old);
            ui.scroll_home("detail");
            ui.redo();
        }
        ui.scroll_box("detail", right, |ui, top| {
            let mut rows = Rows::new(top, right.width() - 14.0);
            self.name(ui, &mut rows, ed);
            rows.y += GAP;
            self.trigger(ui, &mut rows, ed);
            rows.y += GAP;
            let i = ed.node.kind.type_index();
            section(ui, &mut rows, ActionKind::type_name_by_index(i, zh));
            // 每种类型各有作用域，同名控件的状态不会串
            ui.scoped(("kind", i), |ui| self.kind(ui, &mut rows, ed));
            rows.y += GAP;
            self.rest(ui, &mut rows, ed);
            self.conditions(ui, &mut rows, ed, true);
            rows.y - top.y + 4.0
        });
    }

    /// 配置栏里的触发器一页。
    pub(super) fn trigger_tab(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) {
        self.trigger(ui, rows, ed);
        rows.y += GAP;
        self.rest(ui, rows, ed);
        // 顶层触发器属于哪个应用，左边一栏已经选了
        self.conditions(ui, rows, ed, ed.in_menu);
        rows.y += GAP;
        self.name(ui, rows, ed);
    }

    /// 刚执行过的，隔多久才能再执行。
    fn rest(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) {
        if ed.node.kind.is_folder() {
            return;
        }
        let zh = self.zh;
        let t = tr(zh, "防止重复执行", "Prevent repeats");
        let d = tr(
            zh,
            "执行后这么久不再触发",
            "Ignores the trigger for this long",
        );
        let mut right = ui.row(rows, t, d, 140.0);
        ui.number("rest", &mut right, &mut ed.node.rest_s, MAX_REST_S, tr(zh, " 秒", " s"));
    }

    /// 配置栏里的动作一页。返回要不要打开选动作的面板。
    pub(super) fn action_tab(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) -> bool {
        let zh = self.zh;
        let i = ed.node.kind.type_index();
        let label = tr(zh, "动作类型", "Action type");
        let name = ActionKind::type_name_by_index(i, zh);
        let mut open = false;
        if ActionKind::needs_opening(i) {
            // “否则”和“结束”跟着“如果”走，不能换成别的
            section(ui, rows, name);
        } else {
            rows.y += ui.label(rows.at(), label);
            let r = Rect::from_min_size(rows.at(), vec2(rows.w, 40.0));
            let resp = ui.interact(ui.key("type"), r, true);
            ui.acc.set(resp.id, |n| {
                n.role = Role::Combo;
                n.name = label.to_owned();
                n.value = Some(name.to_owned());
            });
            ui.paint_field(r, resp.id, resp.hovered, false);
            let cy = r.center().y;
            let c = ui.pal.text_muted;
            ui.icon(Icon::for_action(&ed.node.kind), pos2(r.min.x + 20.0, cy), 18.0, c);
            ui.text(pos2(r.min.x + 38.0, cy), name, font(14.0), ui.pal.text, rows.w - 130.0);
            let t = tr(zh, "更换", "Change");
            ui.text_right(pos2(r.max.x - 30.0, cy), t, font(12.0), ui.pal.text_hint);
            ui.icon(Icon::ChevronRight, pos2(r.max.x - 16.0, cy), 14.0, c);
            ui.ring(&resp, r, CTRL_RADIUS);
            open = resp.clicked;
            rows.y += 40.0 + GAP;
        }
        ui.scoped(("kind", i), |ui| self.kind(ui, rows, ed));
        open
    }

    /// 上一步之后等多久。
    pub(super) fn wait(&self, ui: &mut Ui, rows: &mut Rows, ms: &mut u32) {
        let zh = self.zh;
        rows.y += 8.0;
        let t = tr(zh, "执行前等待", "Wait before this step");
        let mut right = ui.row(rows, t, "", 140.0);
        ui.number("wait", &mut right, ms, MAX_STEP_DELAY_MS, " ms");
    }

    fn name(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) {
        let zh = self.zh;
        rows.y += ui.label(rows.at(), tr(zh, "名称", "Name"));
        let auto = tr(zh, "自动命名", "Auto name");
        let aw = ui.g.text_width(auto, font(14.0)) + 28.0;
        let r = Rect::from_min_size(rows.at(), vec2(rows.w - aw - 24.0, CTRL_H));
        let opt = TextOpt {
            hint: tr(zh, "动作名称", "Action name"),
            enabled: !ed.node.auto_name,
            ..Default::default()
        };
        ui.text_box("name", r, &mut ed.node.name, opt);
        if ui
            .checkbox(
                pos2(r.max.x + 16.0, r.center().y),
                &mut ed.node.auto_name,
                auto,
            )
            .0
        {
            ui.redo();
        }
        rows.y += CTRL_H;
    }

    /// 录入框 + “从列表选”。返回录入框右侧剩下的位置。
    pub(super) fn capture_row(
        &self,
        ui: &mut Ui,
        rows: &mut Rows,
        ed: &mut Editor,
        (target, hint): (Target, &str),
        (key, mods): (&mut Option<InputKey>, &ModifierFlags),
        reserve: f32,
    ) -> Pos2 {
        let zh = self.zh;
        let r = Rect::from_min_size(rows.at(), vec2(rows.w - PICK_W - 8.0 - reserve, 40.0));
        let summary = self.combo(*key, mods);
        let listening = (ed.capture == Some(target)).then(|| {
            tr(
                zh,
                "按下按键、鼠标键或组合键，Esc 取消",
                "Press a key, mouse button or combination. Esc cancels",
            )
        });
        if ui
            .key_field("capture", r, &summary, hint, listening)
            .clicked
        {
            ed.start_capture(self.engine, target);
            ui.redo();
        }
        let p = Rect::from_min_size(
            pos2(r.max.x + 8.0, r.center().y - CTRL_H / 2.0),
            vec2(PICK_W, CTRL_H),
        );
        if ui.key_picker("pick", p, tr(zh, "从列表选", "From list"), key) {
            ed.recheck();
        }
        rows.y += 48.0;
        pos2(p.max.x + 8.0, r.center().y)
    }

    fn combo(&self, key: Option<InputKey>, mods: &ModifierFlags) -> String {
        let Some(k) = key else {
            return String::new();
        };
        let m = mods.format_with_user_names(&self.mods);
        if m.is_empty() {
            k.display_name()
        } else {
            format!("{m} + {}", k.display_name())
        }
    }

    pub(super) fn modifiers(&self, ui: &mut Ui, rows: &mut Rows, m: &mut ModifierFlags) -> bool {
        let mut chips = vec![
            ("LCtrl", m.l_ctrl),
            ("RCtrl", m.r_ctrl),
            ("LAlt", m.l_alt),
            ("RAlt", m.r_alt),
            ("LShift", m.l_shift),
            ("RShift", m.r_shift),
            ("LWin", m.l_win),
            ("RWin", m.r_win),
        ];
        let mut slots = Vec::new();
        for (i, name) in self.mods.iter().enumerate() {
            let on = m.user_mods & (1 << i) != 0;
            // 没命名也没用到的槽位不占位置
            if on || !name.starts_with("Mod") {
                chips.push((name, on));
                slots.push(i);
            }
        }
        let (hit, h) = ui.chips("mod", rows.at(), rows.w, &chips);
        rows.y += h;
        let Some(i) = hit else { return false };
        let flag = match i {
            0 => &mut m.l_ctrl,
            1 => &mut m.r_ctrl,
            2 => &mut m.l_alt,
            3 => &mut m.r_alt,
            4 => &mut m.l_shift,
            5 => &mut m.r_shift,
            6 => &mut m.l_win,
            7 => &mut m.r_win,
            _ => {
                m.user_mods ^= 1 << slots[i - 8];
                ui.redo();
                return true;
            }
        };
        *flag = !*flag;
        ui.redo();
        true
    }

    fn trigger(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) {
        let zh = self.zh;
        section(ui, rows, tr(zh, "触发", "Trigger"));
        let mut way = way_of(&ed.node.trigger);
        let ways: Vec<_> = (0..WAYS).map(|i| (i, way_name(i, zh))).collect();
        let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
        ui.name_next(tr(zh, "触发方式", "Trigger type"));
        if ui.select("way", r, &mut way, &ways) {
            ed.stop_capture(self.engine);
            ed.switch_way(way);
            ui.redo();
        }
        rows.y += CTRL_H + 12.0;
        if let Some(mut s) = ed.node.trigger.special.take() {
            let old = s.clone();
            ui.scoped(("way", way), |ui| self.special(ui, rows, &mut s, &ed.node));
            if s != old {
                ed.recheck();
                ui.redo();
            }
            ed.node.trigger.special = Some(s);
            return;
        }
        let (mut key, mut mods) = (ed.node.trigger.key, ed.node.trigger.modifiers);
        let hint = tr(zh, "点击录入触发键", "Click to record a trigger");
        let at = self.capture_row(
            ui,
            rows,
            ed,
            (Target::Trigger, hint),
            (&mut key, &mods),
            40.0,
        );
        ed.node.trigger.key = key;
        let r = Rect::from_min_size(pos2(at.x, at.y - 16.0), Vec2::splat(CTRL_H));
        let tip = tr(zh, "清除触发键", "Clear trigger");
        if ui.tool("clear", r, Icon::Close, key.is_some(), tip) {
            let t = &mut ed.node.trigger;
            t.key = None;
            t.second_press = None;
            t.long_press = false;
            mods = ModifierFlags::default();
            ed.recheck();
            ui.redo();
        }
        if self.modifiers(ui, rows, &mut mods) {
            ed.recheck();
        }
        ed.node.trigger.modifiers = mods;
        rows.y += 6.0;

        let mut sub = Rows::new(rows.at(), rows.w);
        if !key.is_some_and(|k| k.can_draw_gesture()) {
            ed.node.trigger.gesture.clear();
        } else {
            self.gesture(ui, &mut sub, ed);
            if !ed.node.trigger.gesture.is_empty() {
                // 手势与长按、二次按键不能同时用
                ed.node.trigger.second_press = None;
                ed.node.trigger.long_press = false;
                rows.y = sub.y;
                return;
            }
        }
        let t = tr(zh, "随后再按一个键", "Then press another key");
        let d = tr(
            zh,
            "先按触发键，再按这个键才执行",
            "Runs only when this key follows the trigger",
        );
        let right = ui.row(&mut sub, t, d, 208.0);
        let second = ed.node.trigger.second_press;
        let r = Rect::from_min_size(pos2(right.x - CTRL_H, right.y - 16.0), Vec2::splat(CTRL_H));
        let tip = tr(zh, "清除", "Clear");
        if ui.tool("clear-second", r, Icon::Close, second.is_some(), tip) {
            ed.node.trigger.second_press = None;
            ed.recheck();
            ui.redo();
        }
        let f = Rect::from_min_size(pos2(r.min.x - 168.0, r.min.y), vec2(160.0, CTRL_H));
        let summary = second.map(|k| k.display_name()).unwrap_or_default();
        let on = (ed.capture == Some(Target::Second)).then(|| tr(zh, "按下按键…", "Press a key…"));
        if ui
            .key_field("second", f, &summary, tr(zh, "无", "None"), on)
            .clicked
        {
            ed.start_capture(self.engine, Target::Second);
            ui.redo();
        }

        let t = tr(zh, "长按触发", "Long press");
        let d = tr(
            zh,
            "按住达到设定拍数后执行，一拍约等于一次键盘重复",
            "Runs after holding for the set number of key repeats",
        );
        let reserve = if ed.node.trigger.long_press {
            208.0
        } else {
            48.0
        };
        let mut right = ui.row(&mut sub, t, d, reserve);
        let trig = &mut ed.node.trigger;
        if ui.switch("long", right, &mut trig.long_press, "") {
            ui.redo();
        }
        if trig.long_press {
            right.x -= 54.0;
            let mut n = trig.long_press_tacts as i64;
            ui.integer(
                "tacts",
                &mut right,
                &mut n,
                (1, 50),
                tr(zh, " 拍", " ticks"),
            );
            trig.long_press_tacts = n as u32;
        }
        rows.y = sub.y;
    }

    /// 按键以外的触发方式各自的参数。
    fn special(&self, ui: &mut Ui, rows: &mut Rows, s: &mut Special, node: &ActionNode) {
        let zh = self.zh;
        let hint = |ui: &mut Ui, rows: &mut Rows, cn, en| {
            rows.y += ui.hint(rows.at(), rows.w, tr(zh, cn, en)) + 4.0;
        };
        let mut sub = Rows::new(rows.at(), rows.w);
        match s {
            Special::DoubleTap { key, side } => {
                let right = ui.row(&mut sub, tr(zh, "修饰键", "Modifier"), "", 232.0);
                let keys = [
                    (ModKey::Ctrl, "Ctrl"),
                    (ModKey::Shift, "Shift"),
                    (ModKey::Alt, "Alt"),
                    (ModKey::Win, "Win"),
                ];
                ui.segmented("mod", right, key, &keys);
                let right = ui.row(&mut sub, tr(zh, "左右", "Side"), "", 200.0);
                let sides = [
                    (Side::Any, tr(zh, "不分", "Either")),
                    (Side::Left, tr(zh, "左边", "Left")),
                    (Side::Right, tr(zh, "右边", "Right")),
                ];
                ui.segmented("side", right, side, &sides);
                rows.y = sub.y + 4.0;
                hint(
                    ui,
                    rows,
                    "快速单独按两下，第二下松开时执行。和别的键一起按不算，这个键原来的作用不变。",
                    "Tap it twice quickly on its own; runs when released. Shortcuts using this key are unaffected.",
                );
            }
            Special::Corner { at, wait_ms } => {
                let corners = [
                    (CornerAnchor::UpperLeft, tr(zh, "左上", "Top left")),
                    (CornerAnchor::UpperRight, tr(zh, "右上", "Top right")),
                    (CornerAnchor::LowerLeft, tr(zh, "左下", "Bottom left")),
                    (CornerAnchor::LowerRight, tr(zh, "右下", "Bottom right")),
                ];
                let chips = corners.map(|(c, n)| (n, c == *at));
                let (hit, h) = ui.chips("corner", rows.at(), rows.w, &chips);
                if let Some(i) = hit {
                    *at = corners[i].0;
                }
                rows.y += h + 10.0;
                let mut sub = Rows::new(rows.at(), rows.w);
                let mut right = ui.row(&mut sub, tr(zh, "停留多久", "Stay for"), "", 140.0);
                ui.number("stay", &mut right, wait_ms, MAX_CORNER_WAIT_MS, " ms");
                rows.y = sub.y + 4.0;
                hint(
                    ui,
                    rows,
                    "光标推到角落并停够时间就执行，离开后才能再次触发。按着鼠标键拖动时不算。",
                    "Runs once the pointer rests in the corner, and again only after it leaves. Ignored while dragging.",
                );
            }
            Special::HoldWheel { button, up } => {
                let right = ui.row(&mut sub, tr(zh, "按住", "Hold"), "", 208.0);
                let buttons = [
                    (InputKey::MouseRight, tr(zh, "右键", "Right button")),
                    (InputKey::MouseMiddle, tr(zh, "中键", "Middle button")),
                    (InputKey::MouseX1, tr(zh, "侧键 1", "Side button 1")),
                    (InputKey::MouseX2, tr(zh, "侧键 2", "Side button 2")),
                ];
                ui.dropdown("button", right, 200.0, button, &buttons);
                let right = ui.row(&mut sub, tr(zh, "滚轮方向", "Scroll"), "", 208.0);
                let ways = [
                    (true, tr(zh, "向上", "Up")),
                    (false, tr(zh, "向下", "Down")),
                ];
                ui.segmented("up", right, up, &ways);
                rows.y = sub.y + 4.0;
                hint(
                    ui,
                    rows,
                    "每滚一格执行一次。只按不滚时，这个键照常单击和拖动。",
                    "Runs once per notch. Without scrolling, the button still clicks and drags as usual.",
                );
            }
            Special::Typed { text } => {
                rows.y += ui.label(rows.at(), tr(zh, "缩写", "Abbreviation"));
                let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
                let opt = TextOpt {
                    hint: tr(zh, "例如 ;sig", "e.g. ;sig"),
                    accept: |c| !c.is_whitespace() && !c.is_control(),
                    ..Default::default()
                };
                ui.text_box("typed", r, text, opt);
                if text.chars().count() > MAX_TYPED {
                    *text = text.chars().take(MAX_TYPED).collect();
                }
                rows.y += CTRL_H + 10.0;
                hint(
                    ui,
                    rows,
                    "在任何程序里打完这几个字，就把它们删掉并执行动作，区分大小写。用中文输入法时请选英文字母或符号；开头加个符号不容易误触。",
                    "When you finish typing this in any app, it is erased and the action runs. Case matters. Starting with a symbol avoids accidents.",
                );
                hint(
                    ui,
                    rows,
                    "为了认出缩写，会在内存里记住刚打的几十个字，不保存也不写日志。",
                    "To spot it, the last few dozen characters are kept in memory only, never saved or logged.",
                );
            }
            Special::Touch { fingers, motion } => {
                if !touchpad::present() {
                    let t = tr(
                        zh,
                        "没有检测到精确式触控板，这个触发器暂时不会起作用。",
                        "No precision touchpad was found, so this trigger will not fire.",
                    );
                    rows.y += ui.banner(rows.at(), rows.w, Note::Warning, t) + 12.0;
                }
                let mut sub = Rows::new(rows.at(), rows.w);
                let right = ui.row(&mut sub, tr(zh, "手指", "Fingers"), "", 208.0);
                ui.segmented("fingers", right, fingers, &[(3, "3"), (4, "4"), (5, "5")]);
                let right = ui.row(&mut sub, tr(zh, "动作", "Motion"), "", 208.0);
                let motions = [
                    (TouchMotion::Tap, tr(zh, "轻点", "Tap")),
                    (TouchMotion::Swipe(Dir::Up), tr(zh, "向上滑", "Swipe up")),
                    (TouchMotion::Swipe(Dir::Down), tr(zh, "向下滑", "Swipe down")),
                    (TouchMotion::Swipe(Dir::Left), tr(zh, "向左滑", "Swipe left")),
                    (TouchMotion::Swipe(Dir::Right), tr(zh, "向右滑", "Swipe right")),
                ];
                ui.dropdown("motion", right, 200.0, motion, &motions);
                rows.y = sub.y + 4.0;
                hint(
                    ui,
                    rows,
                    "Windows 自己的三指、四指手势会同时发生，Dction 拦不住。请在 Windows 设置的“触控板”里把同样的手势改成“无”。",
                    "Windows' own three- and four-finger gestures still happen; Dction cannot block them. Set the same gesture to \"Nothing\" in Windows touchpad settings.",
                );
            }
            Special::External => {
                hint(
                    ui,
                    rows,
                    "由别的程序、快捷方式或脚本来触发。Dction 要在运行，动作要启用。",
                    "Started by another program, shortcut or script while Dction is running and the action is on.",
                );
                rows.y += 6.0;
                let exe = std::env::current_exe().unwrap_or_default();
                let name = node.name.replace('"', "");
                let command = format!("\"{}\" --run \"{name}\"", exe.display());
                let url = remote::run_url(&node.name);
                for (key, title, value) in [
                    ("command", tr(zh, "命令行", "Command line"), command),
                    ("url", tr(zh, "网址", "Link"), url),
                ] {
                    rows.y += ui.label(rows.at(), title);
                    let copy = tr(zh, "复制", "Copy");
                    let w = ui.button_width(copy, false);
                    let mut v = value.clone();
                    let r = Rect::from_min_size(rows.at(), vec2(rows.w - w - 8.0, CTRL_H));
                    let opt = TextOpt {
                        enabled: false,
                        ..Default::default()
                    };
                    ui.text_box(key, r, &mut v, opt);
                    let mut left = pos2(r.max.x + 8.0, r.center().y);
                    ui.scoped(key, |ui| {
                        if ui.button_left(&mut left, copy, Look::Secondary, None) {
                            (ui.clipboard.1)(&value);
                        }
                    });
                    rows.y += CTRL_H + 12.0;
                }
                if !self.cfg.options.allow_links {
                    hint(
                        ui,
                        rows,
                        "网址现在不能用，要先在“选项 → 外部调用”里打开。",
                        "Links are off. Turn them on in Options under External calls.",
                    );
                }
            }
        }
    }

    /// 编辑一个判断；`fixed` 时只能看变量。
    pub(super) fn test(
        &self,
        ui: &mut Ui,
        rows: &mut Rows,
        t: &mut Test,
        asks: &mut Vec<Ask>,
        fixed: bool,
    ) {
        let zh = self.zh;
        if !fixed {
            let subjects = Subject::ALL.map(|s| (s, s.label(zh)));
            let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
            ui.name_next(tr(zh, "判断什么", "Check"));
            if ui.select("subject", r, &mut t.subject, &subjects) {
                if !t.subject.ops().contains(&t.op) {
                    t.op = CmpOp::Eq;
                }
                ui.redo();
            }
            rows.y += CTRL_H + 8.0;
        }
        if t.subject == Subject::Variable {
            let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
            let hint = tr(zh, "变量名", "Variable name");
            ui.name_next(hint);
            let opt = TextOpt {
                hint,
                ..Default::default()
            };
            ui.text_box("var-name", r, &mut t.name, opt);
            rows.y += CTRL_H + 8.0;
        }
        let ops: Vec<_> = (t.subject.ops().iter())
            .map(|o| (*o, t.subject.op_label(*o, zh)))
            .collect();
        let w = 132.0;
        let r = Rect::from_min_size(rows.at(), vec2(w, CTRL_H));
        ui.name_next(tr(zh, "怎么比较", "Comparison"));
        if ui.select("op", r, &mut t.op, &ops) {
            ui.redo();
        }
        if t.subject == Subject::Element {
            // 是哪个控件由调用方接着画
            rows.y += CTRL_H + 12.0;
            return;
        }
        let r = Rect::from_min_size(rows.at() + vec2(w + 8.0, 0.0), vec2(rows.w - w - 8.0, CTRL_H));
        let hint = match t.subject {
            Subject::App | Subject::Running => tr(zh, "例如 chrome.exe", "e.g. chrome.exe"),
            Subject::File => tr(zh, r"例如 D:\文档\清单.txt", r"e.g. D:\list.txt"),
            Subject::Time => tr(zh, "例如 9:00-18:00", "e.g. 9:00-18:00"),
            Subject::Title | Subject::Clipboard => tr(zh, "文字", "Text"),
            Subject::Variable => tr(zh, "值；留空表示没设过", "Value; blank means not set"),
            Subject::Window => tr(zh, "标题的一部分，或程序名", "Part of the title, or an app name"),
            Subject::Element => "",
            Subject::ElementText => tr(zh, "文字或金额，例如 10,000", "Text or an amount, e.g. 10,000"),
        };
        ui.name_next(tr(zh, "比较的内容", "Value"));
        let opt = TextOpt {
            hint,
            ..Default::default()
        };
        let app = matches!(t.subject, Subject::App | Subject::Running | Subject::Window);
        if !app {
            ui.text_box("value", r, &mut t.value, opt);
        } else if app_box(ui, r, "value", &mut t.value, hint, zh) {
            asks.push(Ask::PickApp(AppSlot::Value));
        }
        rows.y += CTRL_H + 8.0;
    }

    /// 按住触发键画出的方向。
    fn gesture(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) {
        let zh = self.zh;
        let t = tr(zh, "按住并画出方向", "Hold and draw");
        let d = tr(
            zh,
            "点箭头依次加入，松开触发键时执行；不画就还是普通单击",
            "Add strokes with the arrows. Runs on release; a plain click still works",
        );
        let right = ui.row(rows, t, d, 96.0);
        let g = &mut ed.node.trigger.gesture;
        if g.is_empty() {
            let c = ui.pal.text_hint;
            ui.text_right(right, tr(zh, "未使用", "Off"), font(13.0), c);
        } else {
            let r =
                Rect::from_min_size(pos2(right.x - CTRL_H, right.y - 16.0), Vec2::splat(CTRL_H));
            let c = ui.pal.accent;
            ui.text_right(pos2(r.min.x - 6.0, right.y), &arrows(g), strong(16.0), c);
            let tip = tr(zh, "去掉最后一笔", "Remove last stroke");
            if ui.tool("undo-stroke", r, Icon::Close, true, tip) {
                g.pop();
                ed.recheck();
                ui.redo();
                return;
            }
        }
        let chips = Dir::ALL.map(|d| (d.arrow(), false));
        let (hit, h) = ui.chips("stroke", rows.at(), rows.w, &chips);
        rows.y += h + 12.0;
        if let Some(d) = hit.map(|i| Dir::ALL[i]) {
            // 连着两笔同方向画不出来
            if g.len() < MAX_STROKES && g.last() != Some(&d) {
                g.push(d);
                ed.recheck();
            }
            ui.redo();
        }
    }

    /// `scope` 为假时不再列出生效范围，除非它指向的规则已经没了。
    fn conditions(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor, scope: bool) {
        let zh = self.zh;
        // 外部调用不看条件
        if ed.node.trigger.special == Some(Special::External) {
            return;
        }
        let gone = match ed.node.condition.scope {
            ExceptionScope::Exception(i) => !self.cfg.exceptions.iter().any(|e| e.id == i),
            ExceptionScope::Everywhere => false,
        };
        let scope = scope || gone;
        let title = tr(zh, "生效条件", "Conditions");
        let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
        let resp = ui.interact(ui.key("more"), r, true);
        let open = ed.more || gone;
        ui.acc.set(resp.id, |n| {
            n.role = Role::Button;
            n.name = title.to_owned();
            n.expanded = Some(open);
        });
        if resp.hovered {
            ui.fill(r.expand2(vec2(6.0, 0.0)), CTRL_RADIUS, ui.pal.hover);
        }
        let cy = r.center().y;
        let icon = if open { Icon::ChevronDown } else { Icon::ChevronRight };
        ui.icon(icon, pos2(r.min.x + 7.0, cy), 14.0, ui.pal.text_muted);
        ui.text(pos2(r.min.x + 22.0, cy), title, strong(14.0), ui.pal.text, rows.w - 120.0);
        if !open {
            let t = match (conditions_set(&ed.node.condition, scope), zh) {
                (0, true) => "不限".to_owned(),
                (0, false) => "Always".to_owned(),
                (n, true) => format!("设了 {n} 项"),
                (n, false) => format!("{n} set"),
            };
            ui.text_right(pos2(r.max.x - 4.0, cy), &t, font(13.0), ui.pal.text_hint);
        }
        ui.ring(&resp, r, CTRL_RADIUS);
        if resp.clicked {
            ed.more = !open;
            ui.redo();
        }
        rows.y += CTRL_H;
        if !open {
            return;
        }
        rows.y += 8.0;
        let c = &mut ed.node.condition;
        let rules = &self.cfg.exceptions;
        let mut scopes = vec![(
            ExceptionScope::Everywhere,
            tr(zh, "所有程序", "All applications").to_owned(),
        )];
        scopes.extend(
            rules
                .iter()
                .map(|e| (ExceptionScope::Exception(e.id), e.label(zh))),
        );
        let known = scopes.iter().any(|(s, _)| *s == c.scope);
        if !known {
            scopes.push((c.scope.clone(), self.cfg.exception_name(&c.scope, zh)));
        }

        let gutter = 16.0;
        let narrow = rows.w < 440.0;
        let half = if narrow || !scope {
            rows.w
        } else {
            (rows.w - gutter) / 2.0
        };
        let mut h = 0.0;
        if scope {
            let a = rows.at();
            h = ui.label(a, tr(zh, "生效范围", "Applies to"));
            let options: Vec<(usize, &str)> = scopes.iter().map(|s| s.1.as_str()).enumerate().collect();
            let mut i = scopes.iter().position(|(s, _)| *s == c.scope).unwrap_or(0);
            let r = Rect::from_min_size(a + vec2(0.0, h), vec2(half - 108.0, CTRL_H));
            if ui.select("scope", r, &mut i, &options) {
                c.scope = scopes[i].0.clone();
                ui.redo();
            }
            let rule = match c.scope {
                ExceptionScope::Exception(i) if known => Some(i),
                _ => None,
            };
            let mut x = r.max.x + 6.0;
            for (icon, on, cn, en, ask) in [
                (
                    Icon::Plus,
                    true,
                    "新建例外规则",
                    "New exception",
                    Ask::NewRule,
                ),
                (
                    Icon::Pencil,
                    rule.is_some(),
                    "编辑例外规则",
                    "Edit exception",
                    Ask::EditRule(rule.unwrap_or(0)),
                ),
                (
                    Icon::Trash,
                    rule.is_some(),
                    "删除例外规则",
                    "Delete exception",
                    Ask::DeleteRule(rule.unwrap_or(0)),
                ),
            ] {
                let b = Rect::from_min_size(pos2(x, r.min.y), Vec2::splat(CTRL_H));
                x += CTRL_H + 2.0;
                if ui.tool(cn, b, icon, on, tr(zh, cn, en)) {
                    ed.asks.push(ask);
                }
            }
        }

        let b = if !scope {
            rows.at()
        } else if narrow {
            rows.y += h + CTRL_H + 12.0;
            rows.at()
        } else {
            pos2(rows.x + half + gutter, rows.y)
        };
        h = ui.label(b, tr(zh, "键盘布局", "Keyboard layout"));
        let mut layouts = vec![
            ("", tr(zh, "任意布局", "Any layout")),
            ("0409", "EN-US (0409)"),
            ("0804", "ZH-CN (0804)"),
            ("0419", "RU (0419)"),
            ("0407", "DE (0407)"),
            ("0411", "JA (0411)"),
        ];
        let now = c.keyboard_layout.clone();
        if !layouts.iter().any(|(k, _)| *k == now) {
            layouts.push((&now, &now));
        }
        let mut v = now.as_str();
        let r = Rect::from_min_size(b + vec2(0.0, h), vec2(half, CTRL_H));
        if ui.select("layout", r, &mut v, &layouts) {
            c.keyboard_layout = v.to_owned();
        }
        rows.y += h + CTRL_H + 12.0;
        if !known {
            let t = tr(
                zh,
                "所选的例外规则已被删除，这个动作目前不会执行。请换一个范围。",
                "The selected exception was deleted, so this action will not run. Pick another scope.",
            );
            rows.y += ui.banner(rows.at(), rows.w, Note::Error, t) + 12.0;
        }

        let locks = [
            (TriState::Ignore, tr(zh, "不限", "Any")),
            (TriState::On, tr(zh, "开启时", "On")),
            (TriState::Off, tr(zh, "关闭时", "Off")),
        ];
        let screens = [
            (ScreenModeCondition::Ignore, tr(zh, "不限", "Any")),
            (
                ScreenModeCondition::Fullscreen,
                tr(zh, "全屏时", "Fullscreen"),
            ),
            (ScreenModeCondition::Windowed, tr(zh, "窗口时", "Windowed")),
        ];
        let cols = if narrow { 2 } else { 4 };
        let q = (rows.w - gutter * (cols - 1) as f32) / cols as f32;
        let line = h + CTRL_H + 12.0;
        let (x, y) = (rows.x, rows.y);
        let cell = |i: usize| {
            pos2(
                x + (q + gutter) * (i % cols) as f32,
                y + line * (i / cols) as f32,
            )
        };
        for (i, (name, v)) in [
            ("Caps Lock", &mut c.caps_lock),
            ("Num Lock", &mut c.num_lock),
            ("Scroll Lock", &mut c.scroll_lock),
        ]
        .into_iter()
        .enumerate()
        {
            ui.label(cell(i), name);
            let r = Rect::from_min_size(cell(i) + vec2(0.0, h), vec2(q, CTRL_H));
            ui.select(name, r, v, &locks);
        }
        ui.label(cell(3), tr(zh, "前台程序", "Foreground app"));
        let r = Rect::from_min_size(cell(3) + vec2(0.0, h), vec2(q, CTRL_H));
        ui.select("screen", r, &mut c.fullscreen, &screens);
        rows.y += line * (4 / cols) as f32 - 8.0;
        let mut sub = Rows::new(rows.at(), rows.w);
        let mut on = c.variable.is_some();
        let t = tr(zh, "只在变量满足时触发", "Only when a variable matches");
        if ui.switch_row(&mut sub, t, "", &mut on) {
            c.variable = on.then(Test::default);
            ui.redo();
        }
        rows.y = sub.y;
        if let Some(t) = &mut c.variable {
            rows.y += 4.0;
            ui.scoped("only-if", |ui| self.test(ui, rows, t, &mut Vec::new(), true));
        }
    }
}

/// 设过几项生效条件；`scope` 为真时把生效范围也算上。
fn conditions_set(c: &ConditionSpec, scope: bool) -> usize {
    [
        scope && c.scope != ExceptionScope::Everywhere,
        !c.keyboard_layout.is_empty(),
        c.caps_lock != TriState::Ignore,
        c.num_lock != TriState::Ignore,
        c.scroll_lock != TriState::Ignore,
        c.fullscreen != ScreenModeCondition::Ignore,
        c.variable.is_some(),
    ]
    .into_iter()
    .filter(|on| *on)
    .count()
}

/// 段落标题。
pub(super) fn section(ui: &mut Ui, rows: &mut Rows, s: &str) {
    rows.y += ui.paragraph(rows.at(), s, strong(14.0), ui.pal.text, rows.w) + 8.0;
}

/// 嵌在编辑器里的浅底框。
pub(super) fn well(ui: &mut Ui, r: Rect) {
    ui.fill(r, CTRL_RADIUS, ui.pal.field);
}
