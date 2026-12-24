//! 动作编辑器：左侧动作类型，右侧自上而下为 名称 → 触发 → 参数 → 生效条件。
//! 各类型的参数在 `kinds`。

use std::collections::HashMap;

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::{App, Confirm, Dialog, Pick};
use super::dialogs::RuleState;
use super::gfx::{font, strong};
use super::icons::Icon;
use super::text::TextOpt;
use super::tr;
use super::ui::{Look, Rows, Ui, CTRL_H, CTRL_RADIUS};
use super::validate::validate_action;
use super::widgets::Note;
use crate::gesture::{arrows, Dir, MAX_STROKES};
use crate::keys::{InputKey, ModifierFlags};
use crate::model::{
    ActionKind, ActionNode, AppConfig, CornerAnchor, CursorMoveMode, ExceptionScope,
    ScreenModeCondition, TriState, MAX_STEP_DELAY_MS,
};
use crate::win_engine::{CapturedInput, KeyManagerEngine};

const WIDTH: f32 = 864.0;
const TYPES_W: f32 = 184.0;
/// 右侧各段之间的留白。
pub(super) const GAP: f32 = 20.0;
const PICK_W: f32 = 104.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Trigger,
    Second,
    Combo,
}

/// 编辑器请应用去做的事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    NewRule,
    EditRule(u64),
    DeleteRule(u64),
    Pick(Pick),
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
    pub capture: Option<Target>,
    pub error: Option<String>,
    /// 等待确认的警告。
    warning: Option<String>,
    confirmed: bool,
    pub seq: Seq,
    /// 预览用的剪贴板内容：第一次用到时读取，之后手动刷新。
    pub clip: Option<String>,
    pub asks: Vec<Ask>,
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
            node,
            drafts: HashMap::new(),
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
            },
            clip: None,
            asks: Vec::new(),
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
            }
        }
    }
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
            for i in 0..13 {
                let r = Rect::from_min_size(
                    top + vec2(0.0, i as f32 * 36.0),
                    vec2(TYPES_W - 4.0, 35.0),
                );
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
            13.0 * 36.0 - 1.0
        });
        if let Some(i) = to {
            ed.switch_kind(i);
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
            self.conditions(ui, &mut rows, ed);
            rows.y - top.y + 4.0
        });
    }

    /// 配置栏里的触发器一页。
    pub(super) fn trigger_tab(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) {
        self.trigger(ui, rows, ed);
        rows.y += GAP;
        self.conditions(ui, rows, ed);
        rows.y += GAP;
        self.name(ui, rows, ed);
    }

    /// 配置栏里的动作一页，`kinds` 是可选的类型。
    pub(super) fn action_tab(
        &self,
        ui: &mut Ui,
        rows: &mut Rows,
        ed: &mut Editor,
        kinds: &[usize],
    ) {
        let zh = self.zh;
        rows.y += ui.label(rows.at(), tr(zh, "动作类型", "Action type"));
        let mut i = ed.node.kind.type_index();
        let options: Vec<_> = kinds
            .iter()
            .map(|k| (*k, ActionKind::type_name_by_index(*k, zh)))
            .collect();
        let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
        if ui.select("type", r, &mut i, &options) {
            ed.switch_kind(i);
            ui.redo();
        }
        rows.y += CTRL_H + GAP;
        ui.scoped(("kind", i), |ui| self.kind(ui, rows, ed));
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

    fn conditions(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) {
        let zh = self.zh;
        section(ui, rows, tr(zh, "生效条件", "Conditions"));
        let c = &mut ed.node.condition;
        let rules = &self.cfg.exceptions;
        let mut scopes = vec![(
            ExceptionScope::Everywhere,
            tr(zh, "所有程序", "All applications").to_owned(),
        )];
        scopes.extend(
            rules
                .iter()
                .map(|e| (ExceptionScope::Exception(e.id), e.name.clone())),
        );
        let known = scopes.iter().any(|(s, _)| *s == c.scope);
        if !known {
            scopes.push((c.scope.clone(), self.cfg.exception_name(&c.scope, zh)));
        }

        let gutter = 16.0;
        let narrow = rows.w < 440.0;
        let half = if narrow {
            rows.w
        } else {
            (rows.w - gutter) / 2.0
        };
        let a = rows.at();
        let h = ui.label(a, tr(zh, "生效范围", "Applies to"));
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

        let b = if narrow {
            rows.y += h + CTRL_H + 12.0;
            rows.at()
        } else {
            pos2(rows.x + half + gutter, rows.y)
        };
        ui.label(b, tr(zh, "键盘布局", "Keyboard layout"));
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
        rows.y += line * (4 / cols) as f32 - 12.0;
    }
}

/// 段落标题。
pub(super) fn section(ui: &mut Ui, rows: &mut Rows, s: &str) {
    rows.y += ui.paragraph(rows.at(), s, strong(14.0), ui.pal.text, rows.w) + 8.0;
}

/// 嵌在编辑器里的浅底框。
pub(super) fn well(ui: &mut Ui, r: Rect) {
    ui.fill(r, CTRL_RADIUS, ui.pal.field);
}
