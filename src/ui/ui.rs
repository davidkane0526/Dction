//! 即时模式的小型控件层：输入、焦点、动画、滚动、弹出菜单与提示。
//!
//! 有点击或按键的一帧先「空跑」一遍处理输入（不画），再按新状态画一遍，
//! 所以控件返回的变化总能反映在同一次上屏里。
//!
//! 层级从低到高：页面、对话框（可叠放）、通知、弹出菜单。低层控件在高层打开时收不到输入。
//! 文本框在 `text`，其余成组控件在 `widgets`。

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ecolor::Color32;
use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::access::{Builder, Remote, Role, Tree};
use super::apps::{Icons, Pic};
use super::gfx::{font, strong, Font, Gfx, Text};
use super::ghost::Lift;
use super::material::SurfaceRole;
use super::icons::Icon;
use super::text::Field;
use super::theme::{mix, motion, Palette};

pub const CTRL_RADIUS: f32 = 8.0;
pub const SMALL_RADIUS: f32 = 6.0;
pub const CTRL_H: f32 = 32.0;
const POPUP_ROW: f32 = 32.0;
const POPUP_SEP: f32 = 9.0;
const POPUP_PAD: f32 = 4.0;
const TIP_DELAY: Duration = Duration::from_millis(400);
pub(super) const BLINK: Duration = Duration::from_millis(530);
/// 菜单最高多少，再长就滚动。
const POPUP_MAX: f32 = 388.0;
const TOAST: u8 = 100;
const POPUP: u8 = 200;

pub type Id = u64;

pub fn id(v: impl Hash) -> Id {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

pub mod vk {
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const RETURN: u16 = 0x0D;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const PRIOR: u16 = 0x21;
    pub const NEXT: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const INSERT: u16 = 0x2D;
    pub const DELETE: u16 = 0x2E;
}

/// 一次按键，或（`ch` 有值时）一个输入的字符。两者放在同一个队列里才能保住先后。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyPress {
    pub vk: u16,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub ch: Option<char>,
}

/// 输入法正在组的字。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Compose {
    pub text: String,
    /// 组字光标，UTF-16 单位。
    pub caret: usize,
}

/// 两帧之间积累的输入。
#[derive(Default)]
pub struct Input {
    pub mouse: Option<Pos2>,
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    /// 右键松开。
    pub right: bool,
    /// 最近一次左键按下是连击的第几下。
    pub clicks: u8,
    /// 鼠标按下时是否按着 Shift、Ctrl。
    pub shift: bool,
    pub ctrl: bool,
    pub wheel: f32,
    pub keys: Vec<KeyPress>,
    pub compose: Option<Compose>,
    /// 辅助工具要求的操作。
    pub remote: Vec<(Id, Remote)>,
}

impl Input {
    fn has_events(&self) -> bool {
        self.pressed || self.released || self.right || !self.keys.is_empty() || !self.remote.is_empty()
    }
    fn clear_events(&mut self) {
        self.pressed = false;
        self.released = false;
        self.right = false;
        self.wheel = 0.0;
        self.keys.clear();
        self.remote.clear();
    }
    pub fn type_text(&mut self, s: &str) {
        self.keys.extend(s.chars().map(|c| KeyPress {
            ch: Some(c),
            ..Default::default()
        }));
    }
    /// 取走一次不带 Ctrl、Alt 的按键，避免同一按键被多个控件响应。
    fn take(&mut self, vk: u16) -> bool {
        self.take_if(|k| k.vk == vk && !k.ctrl && !k.alt).is_some()
    }
    pub fn take_if(&mut self, f: impl Fn(&KeyPress) -> bool) -> Option<KeyPress> {
        let i = self.keys.iter().position(f)?;
        Some(self.keys.remove(i))
    }
}

#[derive(Clone, Copy)]
struct Anim {
    from: f32,
    to: f32,
    start: Instant,
}

impl Anim {
    fn value(&self, now: Instant, dur: f32) -> (f32, bool) {
        if dur <= 0.0 {
            return (self.to, true);
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32() / dur;
        if t >= 1.0 {
            return (self.to, true);
        }
        // 先快后慢
        let e = 1.0 - (1.0 - t).powi(3);
        (self.from + (self.to - self.from) * e, false)
    }
}

#[derive(Clone, Copy, Default)]
struct Scroll {
    pos: f32,
    target: f32,
    content: f32,
    /// 拖动滚动条时指针相对滑块顶端的偏移。
    grab: Option<f32>,
    /// 内容里要求的滚动，下一遍并入 `target`。
    nudge: f32,
}

#[derive(Clone)]
pub struct MenuItem {
    /// 空文字表示分隔线。
    pub text: String,
    pub icon: Option<Icon>,
    /// 右侧的快捷键或补充说明。
    pub note: String,
    pub enabled: bool,
    pub danger: bool,
}

impl MenuItem {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            icon: None,
            note: String::new(),
            enabled: true,
            danger: false,
        }
    }
    pub fn separator() -> Self {
        Self::new("")
    }
    pub fn icon(mut self, i: Icon) -> Self {
        self.icon = Some(i);
        self
    }
    pub fn note(mut self, s: &str) -> Self {
        self.note = s.to_owned();
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    fn height(&self) -> f32 {
        if self.text.is_empty() {
            POPUP_SEP
        } else {
            POPUP_ROW
        }
    }
    fn selectable(&self) -> bool {
        self.enabled && !self.text.is_empty()
    }
}

struct Popup {
    owner: Id,
    anchor: Rect,
    items: Vec<MenuItem>,
    checked: Option<usize>,
    hover: Option<usize>,
    width: f32,
    scroll: f32,
    /// 键盘刚移动过，要把当前项露出来。
    reveal: bool,
}

/// 鼠标指针的样子，由窗口设置。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Text,
    Grab,
    /// 左右拖动改宽度
    Sides,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Resp {
    pub id: Id,
    pub rect_center: Pos2,
    pub hovered: bool,
    pub held: bool,
    pub clicked: bool,
    pub focused: bool,
    /// 左键刚在这里按下。
    pub pressed: bool,
    /// 双击完成。
    pub double: bool,
    /// 右键单击。
    pub right: bool,
}

pub struct Ui {
    pub g: Gfx,
    pub pal: Palette,
    /// 浮层各放进一个挂了 DKMaterial 的小窗；值是四周留给描边的宽度。`None` 时画在同一张画面上。
    pub panes: Option<f32>,
    pub input: Input,
    pub size: Vec2,
    pub now: Instant,
    last: Instant,
    /// 本遍只处理输入，不画。
    pub(super) mute: bool,
    /// 正在排的这一行被搜索筛掉了：不画，也不响应。里面是原来的 `mute`。
    hidden: Option<bool>,
    /// 搜索词，小写；不为空时 `group` 里只留对得上的行。
    pub find: Vec<String>,
    /// 状态刚变，需要再画一遍。
    again: bool,
    animating: bool,
    wake: Option<Duration>,
    clip: Vec<Rect>,
    layer: u8,
    /// 打开着的对话框层数：上一遍与本遍。
    modals: u8,
    modals_next: u8,
    /// 控件标识的前缀，让对话框和列表行里的同名控件互不相干。
    scope: Id,
    pub(super) active: Option<Id>,
    pub(super) focus: Option<Id>,
    /// 焦点由键盘移动而来时才画焦点环。
    pub(super) focus_ring: bool,
    /// 键盘刚移来焦点，滚动区要把它露出来。
    pub(super) reveal: bool,
    /// 下一次画到这个文本框时把焦点给它。
    pub(super) want_focus: Option<Id>,
    order: Vec<(Id, u8)>,
    anims: HashMap<Id, Anim>,
    scrolls: HashMap<Id, Scroll>,
    /// 正在排的滚动区，最里面的在最后。
    scrolling: Vec<Id>,
    heights: HashMap<Id, f32>,
    popup: Option<Popup>,
    popup_rect: Option<Rect>,
    picked: Option<(Id, usize)>,
    /// 正在编辑的文本框；焦点刚离开时会短暂多留一遍，好让主人收尾。
    pub(super) fields: Vec<Field>,
    /// 文本框失去焦点时的光标位置。
    pub(super) carets: HashMap<Id, usize>,
    /// 正在输入文字的位置，供输入法摆放候选窗。
    pub(super) ime_at: Option<Rect>,
    pub cursor: Cursor,
    /// 控件自带文字（如右键菜单）用的语言。
    pub zh: bool,
    /// 读写剪贴板；测试里换成假的。
    pub clipboard: (fn() -> Option<String>, fn(&str) -> bool),
    /// 浮在页面之上的区域（Toast），上一帧与本帧。
    covers: Vec<Rect>,
    covers_next: Vec<Rect>,
    last_mouse: Option<Pos2>,
    moved: bool,
    tip: Option<(Id, Instant)>,
    tip_draw: Option<(Rect, String)>,
    tip_seen: bool,
    /// 按住了可以拖的东西：它在哪里，按在哪一点。
    pub grab: Option<(Rect, Pos2)>,
    /// 这一帧正在拖。
    pub dragging: bool,
    /// 被拖的东西原来的样子。
    lift: Option<Lift>,
    pub icons: Icons,
    pub(super) acc: Builder,
    /// 最近一个行标题或字段标题，作为后面控件的名字。
    label: String,
}

/// 一帧结束后窗口该何时再画。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Next {
    Idle,
    Animate,
    After(Duration),
}

impl Ui {
    pub fn new(g: Gfx, pal: Palette) -> Self {
        let now = Instant::now();
        Self {
            g,
            pal,
            panes: None,
            input: Input::default(),
            size: Vec2::ZERO,
            now,
            last: now,
            mute: false,
            hidden: None,
            find: Vec::new(),
            again: false,
            animating: false,
            wake: None,
            clip: Vec::new(),
            layer: 0,
            modals: 0,
            modals_next: 0,
            scope: 0,
            active: None,
            focus: None,
            focus_ring: false,
            reveal: false,
            want_focus: None,
            order: Vec::new(),
            anims: HashMap::new(),
            scrolls: HashMap::new(),
            scrolling: Vec::new(),
            heights: HashMap::new(),
            popup: None,
            popup_rect: None,
            picked: None,
            fields: Vec::new(),
            carets: HashMap::new(),
            ime_at: None,
            cursor: Cursor::Arrow,
            zh: true,
            clipboard: (
                crate::win_engine::get_clipboard_text,
                crate::win_engine::set_clipboard_text,
            ),
            covers: Vec::new(),
            covers_next: Vec::new(),
            last_mouse: None,
            moved: false,
            tip: None,
            tip_draw: None,
            tip_seen: false,
            grab: None,
            dragging: false,
            lift: None,
            icons: Icons::default(),
            acc: Builder::default(),
            label: String::new(),
        }
    }

    /// 画完整的一帧。`f` 可能被调用多次，最后一次的结果留在位图里。
    pub fn frame(
        &mut self,
        (w, h): (i32, i32),
        scale: f32,
        mut f: impl FnMut(&mut Ui),
    ) -> windows::core::Result<Next> {
        self.last = self.now;
        self.now = Instant::now();
        self.size = vec2(w as f32 / scale, h as f32 / scale);
        self.moved = self.input.mouse != self.last_mouse;
        self.last_mouse = self.input.mouse;
        self.icons.collect(&self.g);
        let mut passes = 0;
        loop {
            passes += 1;
            self.mute = self.input.has_events();
            self.again = self.mute;
            self.animating = false;
            self.wake = None;
            self.g.begin(w, h, scale)?;
            self.pass(&mut f);
            self.g.end()?;
            self.input.clear_events();
            if !self.again || passes >= 5 {
                break;
            }
        }
        match self.grab {
            Some((r, from)) => self.lift = Lift::copy(&mut self.g, r, from, self.pal.elevated, CTRL_RADIUS),
            None if !self.dragging => self.lift = None,
            None => {}
        }
        Ok(match (self.animating, self.wake) {
            (true, _) => Next::Animate,
            (_, Some(d)) => Next::After(d),
            _ => Next::Idle,
        })
    }

    fn pass(&mut self, f: &mut impl FnMut(&mut Ui)) {
        self.clip = vec![Rect::from_min_size(Pos2::ZERO, self.size)];
        self.layer = 0;
        self.scope = 0;
        self.modals_next = 0;
        self.ime_at = None;
        self.cursor = Cursor::Arrow;
        self.tip_seen = false;
        self.tip_draw = None;
        self.grab = None;
        self.dragging = false;
        self.acc.reset();
        self.label.clear();
        if self.input.remote.iter().any(|(_, r)| *r == Remote::Close) {
            self.close_popup();
        }
        if self.input.pressed {
            self.focus = None;
            self.focus_ring = false;
            let inside = |r: Option<Rect>, m: Option<Pos2>| matches!((r, m), (Some(r), Some(m)) if r.contains(m));
            if self.popup.is_some() && !inside(self.popup_rect, self.input.mouse) {
                // 点在菜单外：只关菜单，不触发下面的控件
                self.popup = None;
                self.popup_rect = None;
                self.input.pressed = false;
            }
        }
        if self.popup.is_none() {
            while let Some(k) = self.input.take_if(|k| k.vk == vk::TAB && !k.ctrl && !k.alt) {
                self.move_focus(k.shift);
            }
        }
        self.order.clear();
        f(self);
        self.popup_layer();
        self.draw_tip();
        self.covers = std::mem::take(&mut self.covers_next);
        if self.input.released || !self.input.down {
            self.active = None;
        }
        if self.modals != self.modals_next {
            self.modals = self.modals_next;
            // 对话框开关之后，焦点不能留在够不着的控件上
            let live = |f: &Id| self.order.iter().any(|(i, l)| i == f && *l >= self.modals);
            self.focus = self.focus.filter(live);
            self.again = true;
        }
        let focus = self.focus;
        self.fields.retain(|f| focus == Some(f.owner));
        if !self.tip_seen {
            self.tip = None;
        }
        self.reveal = false;
    }

    fn move_focus(&mut self, back: bool) {
        let modals = self.modals;
        self.order.retain(|(_, l)| *l >= modals);
        let n = self.order.len();
        if n == 0 {
            return;
        }
        let at = self
            .focus
            .and_then(|f| self.order.iter().position(|(i, _)| *i == f));
        let next = match (at, back) {
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
            (None, false) => 0,
            (None, true) => n - 1,
        };
        self.focus = Some(self.order[next].0);
        self.focus_ring = true;
        self.reveal = true;
    }

    /// 状态变了，这一帧再画一遍。
    pub fn redo(&mut self) {
        self.again = true;
    }

    /// 键盘焦点停在某个控件上，回车归它。
    pub fn ringed(&self) -> bool {
        self.focus.is_some() && self.focus_ring
    }

    pub fn wake_after(&mut self, d: Duration) {
        self.wake = Some(self.wake.map_or(d, |w| w.min(d)));
    }

    /// 键盘输入正被某个控件占用。
    pub fn is_editing(&self) -> bool {
        self.fields.iter().any(|f| self.focus == Some(f.owner))
    }
    /// 有对话框开着。
    pub fn modal_open(&self) -> bool {
        self.modals > 0 || self.modals_next > 0
    }
    /// 焦点在某个控件上。
    pub fn has_focus(&self) -> bool {
        self.focus.is_some()
    }
    /// 正在输入文字时光标的位置。
    pub fn ime_rect(&self) -> Option<Rect> {
        self.ime_at
    }
    /// 取走一次快捷键；弹出菜单打开或正在输入文字时不响应。
    pub fn shortcut(&mut self, vk: u16, ctrl: bool, shift: bool, alt: bool) -> bool {
        self.popup.is_none()
            && !self.is_editing()
            && self.layer >= self.modals
            && self
                .input
                .take_if(|k| (k.vk, k.ctrl, k.shift, k.alt) == (vk, ctrl, shift, alt))
                .is_some()
    }

    /// 当前作用域下的控件标识。
    /// 正在拖的东西，拖起来以后才有。
    pub fn lifted(&self) -> Option<&Lift> {
        self.lift.as_ref().filter(|_| self.dragging)
    }

    pub(super) fn key(&self, v: impl Hash) -> Id {
        id((self.scope, v))
    }
    /// 在一个子作用域里摆控件，里面的同名控件与外面互不相干。
    pub fn scoped<R>(&mut self, key: impl Hash, f: impl FnOnce(&mut Self) -> R) -> R {
        let inner = self.key(key);
        let outer = std::mem::replace(&mut self.scope, inner);
        let region = self.acc.current();
        let out = f(self);
        self.acc.leave(region);
        self.scope = outer;
        out
    }
    pub fn popup_open(&self) -> bool {
        self.popup.is_some()
    }
    pub fn close_popup(&mut self) {
        self.popup = None;
        self.popup_rect = None;
    }

    // ------------------------------------------------------------ 控件树

    /// 刚画完的一帧对应的控件树。
    pub fn tree(&mut self) -> Tree {
        self.acc.finish(self.focus, self.modals, self.g.scale)
    }

    pub(super) fn listening(&self) -> bool {
        self.acc.on && !self.mute
    }

    /// 开始一个有名字的区域，之后的控件都算在里面。返回值交给 `acc.leave`。
    pub(super) fn region(&mut self, key: Id, role: Role, name: &str, r: Rect) -> Id {
        self.label.clear();
        if self.listening() {
            let (clip, layer) = (self.clip_rect(), self.layer);
            self.acc.add(key, role, r, clip, layer).name = name.to_owned();
        }
        self.acc.enter(key)
    }

    /// 登记一个不可用、只画出来的控件。
    pub(super) fn ghost(&mut self, key: Id, role: Role, r: Rect, name: &str) {
        if self.listening() {
            let (clip, layer) = (self.clip_rect(), self.layer);
            let n = self.acc.add(key, role, r, clip, layer);
            n.name = name.to_owned();
            n.enabled = false;
        }
    }

    /// 后面的控件叫什么，直到下一个标题或区域。
    pub fn name_next(&mut self, s: &str) {
        if self.listening() {
            s.clone_into(&mut self.label);
        }
    }

    /// 控件的名字：前面的标题，没有就用 `or`。
    pub(super) fn named(&self, or: &str) -> String {
        if self.label.is_empty() {
            or.to_owned()
        } else {
            self.label.clone()
        }
    }

    /// 取走发给这个控件的操作；被弹出菜单或对话框挡着的不响应。
    pub(super) fn take_remote(&mut self, key: Id, f: impl Fn(&Remote) -> bool) -> Option<Remote> {
        let i = self.input.remote.iter().position(|(k, r)| *k == key && f(r))?;
        let open = self.layer == POPUP || (self.layer >= self.modals && self.popup.is_none());
        open.then(|| self.input.remote.remove(i).1)
    }

    // ------------------------------------------------------------ 动画

    pub fn anim(&mut self, key: Id, to: f32) -> f32 {
        let dur = motion();
        let now = self.now;
        let a = self.anims.entry(key).or_insert(Anim {
            from: to,
            to,
            start: now,
        });
        if a.to != to {
            let from = a.value(now, dur).0;
            *a = Anim {
                from,
                to,
                start: now,
            };
        }
        let (v, done) = a.value(now, dur);
        if !done {
            self.animating = true;
        }
        v
    }

    pub(super) fn anim_bool(&mut self, key: Id, on: bool) -> f32 {
        self.anim(key, if on { 1.0 } else { 0.0 })
    }

    pub(super) fn hover(&mut self, r: &Resp) -> f32 {
        self.anim_bool(id((r.id, "hover")), r.hovered || r.held)
    }

    // ------------------------------------------------------------ 绘制

    pub(super) fn clip_rect(&self) -> Rect {
        *self.clip.last().unwrap_or(&Rect::EVERYTHING)
    }
    pub(super) fn visible(&self, r: Rect) -> bool {
        !self.mute && self.clip_rect().intersects(r)
    }

    pub(super) fn with_clip<R>(&mut self, r: Rect, f: impl FnOnce(&mut Self) -> R) -> R {
        self.clip.push(self.clip_rect().intersect(r));
        self.g.push_clip(r);
        let out = f(self);
        self.g.pop_clip();
        self.clip.pop();
        out
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Color32) {
        if self.visible(r) {
            self.g.fill(r, radius, c);
        }
    }
    pub fn stroke(&self, r: Rect, radius: f32, w: f32, c: Color32) {
        if self.visible(r) {
            self.g.stroke(r, radius, w, c);
        }
    }
    pub fn circle(&self, c: Pos2, r: f32, col: Color32) {
        if self.visible(Rect::from_center_size(c, Vec2::splat(r * 2.0))) {
            self.g.circle(c, r, col);
        }
    }
    pub fn icon(&mut self, i: Icon, c: Pos2, size: f32, col: Color32) {
        if self.visible(Rect::from_center_size(c, Vec2::splat(size))) {
            self.g.icon(i, c, size, col);
        }
    }

    /// 左对齐、以 `at.y` 为中线的单行文字，返回宽度。
    pub fn text(&mut self, at: Pos2, s: &str, f: Font, c: Color32, max_w: f32) -> f32 {
        let Some(t) = self.g.layout(s, f, max_w, false) else {
            return 0.0;
        };
        self.draw(&t, pos2(at.x, at.y - t.h / 2.0), c);
        t.w
    }
    pub fn text_center(&mut self, at: Pos2, s: &str, f: Font, c: Color32) {
        if let Some(t) = self.g.layout(s, f, 2000.0, false) {
            self.draw(&t, pos2(at.x - t.w / 2.0, at.y - t.h / 2.0), c);
        }
    }
    pub fn text_right(&mut self, at: Pos2, s: &str, f: Font, c: Color32) {
        if let Some(t) = self.g.layout(s, f, 2000.0, false) {
            self.draw(&t, pos2(at.x - t.w, at.y - t.h / 2.0), c);
        }
    }
    /// 从 `at` 向下折行的一段文字，返回高度。
    pub fn paragraph(&mut self, at: Pos2, s: &str, f: Font, c: Color32, w: f32) -> f32 {
        let Some(t) = self.g.layout(s, f, w, true) else {
            return 0.0;
        };
        self.draw(&t, at, c);
        t.h
    }
    pub(super) fn draw(&mut self, t: &Rc<Text>, at: Pos2, c: Color32) {
        let r = Rect::from_min_size(at, vec2(t.w, t.h));
        if self.listening() && !t.text.trim().is_empty() {
            let (clip, layer) = (self.clip_rect(), self.layer);
            t.text.clone_into(&mut self.acc.add(0, Role::Text, r, clip, layer).name);
        }
        if self.visible(r) {
            self.g.draw(t, at, c);
        }
    }

    /// 线性图标或程序图标，画在 `c` 处。
    pub fn pic(&mut self, p: Pic, c: Pos2, size: f32, col: Color32) {
        let (path, glyph) = match p {
            Pic::Glyph(i) => return self.icon(i, c, size * 0.8, col),
            Pic::App(path, glyph) => (path, glyph),
        };
        if !self.visible(Rect::from_center_size(c, Vec2::splat(size))) {
            return;
        }
        match self.icons.get(&self.g, path, size) {
            Some(Some(b)) => self.g.image(&b, c, size),
            Some(None) => self.icon(glyph, c, size * 0.8, col),
            // 还在读，先空着
            None => {}
        }
    }

    /// 凸起面：贴地阴影、面、发丝边；按下时阴影消失。
    pub(super) fn raised(&self, r: Rect, radius: f32, c: Color32, pressed: bool) {
        if !pressed {
            let a = if self.pal.dark { 70 } else { 26 };
            self.fill(
                r.translate(vec2(0.0, 1.0)),
                radius,
                Color32::from_black_alpha(a),
            );
        }
        self.fill(r, radius, c);
        self.stroke(r, radius, 1.0, self.pal.border);
    }

    /// 浮层投影：一层贴边的浅影，加一层向下偏移、按高斯曲线淡出的软影。
    ///
    /// 每一圈的浓度相同，圈距按高斯分布的分位数排开，叠起来就是平滑的衰减。
    /// 只画面板外沿：面板自己会盖住中间，不必反复填满整块。
    pub(super) fn shadow(&self, r: Rect, radius: f32) {
        // (向下偏移, 模糊的标准差, 圈数, 每圈浓度)
        let layers: [(f32, f32, usize, u8); 2] = if self.pal.dark {
            // 深色下黑影叠重了像一圈脏边；层级主要靠更亮的面和 `edge` 描边
            [(1.0, 1.6, 6, 3), (6.0, 10.0, 24, 1)]
        } else {
            [(1.0, 1.2, 6, 2), (8.0, 9.0, 22, 1)]
        };
        let out = r.expand(32.0);
        let hole = r.shrink(radius);
        for side in [
            Rect::from_min_max(out.min, pos2(out.max.x, hole.min.y)),
            Rect::from_min_max(pos2(out.min.x, hole.max.y), out.max),
            Rect::from_min_max(pos2(out.min.x, hole.min.y), pos2(hole.min.x, hole.max.y)),
            Rect::from_min_max(pos2(hole.max.x, hole.min.y), pos2(out.max.x, hole.max.y)),
        ] {
            if !self.visible(side) {
                continue;
            }
            self.g.push_clip(side);
            for (dy, sigma, n, a) in layers {
                for i in 0..n {
                    // 逻辑分布近似正态分布的分位数
                    let q = (i as f32 + 0.5) / n as f32;
                    let e = sigma * 0.5513 * (q / (1.0 - q)).ln();
                    self.g.fill_exact(
                        r.expand(e).translate(vec2(0.0, dy)),
                        (radius + e).max(sigma),
                        Color32::from_black_alpha(a),
                    );
                }
            }
            self.g.pop_clip();
        }
    }

    /// 从这里到 `land` 之间画的都属于浮层 `r`，底色已经铺好，影子和描边由玻璃负责。
    /// 返回假时没有分出去，由调用方在原处画底。
    fn float(&mut self, r: Rect, radius: f32, role: SurfaceRole) -> bool {
        let Some(rim) = self.panes.filter(|_| !self.mute && self.clip.len() == 1) else {
            return false;
        };
        if !self.g.open_pane(r, radius, rim, role) {
            return false;
        }
        self.fill(r.shrink(rim), radius - rim, self.pal.glass_face(true));
        if rim == 0.0 {
            self.edge(r, radius);
        }
        true
    }

    fn land(&mut self, floated: bool) {
        if floated {
            self.g.close_pane();
        }
    }

    /// 浮在上面的面板的描边。
    pub(super) fn edge(&self, r: Rect, radius: f32) {
        self.stroke(r, radius, 1.0, self.pal.edge());
    }

    pub(super) fn ring(&self, r: &Resp, rect: Rect, radius: f32) {
        if r.focused && self.focus_ring {
            self.stroke(rect.expand(3.0), radius + 3.0, 2.0, self.pal.accent);
        }
    }

    // ------------------------------------------------------------ 交互

    pub(super) fn pointer_in(&self, r: Rect) -> bool {
        let Some(m) = self.input.mouse.filter(|_| self.hidden.is_none()) else {
            return false;
        };
        let behind = match self.layer {
            POPUP => false,
            _ if self.popup.is_some() => true,
            TOAST => false,
            l => l < self.modals || self.covers.iter().any(|c| c.contains(m)),
        };
        if behind {
            return false;
        }
        self.clip_rect().contains(m) && r.contains(m)
    }

    /// 可点击区域。`focusable` 决定能否用 Tab 到达。
    pub fn interact(&mut self, key: Id, r: Rect, focusable: bool) -> Resp {
        if self.hidden.is_some() {
            return Resp { id: key, ..Default::default() };
        }
        let over = self.pointer_in(r);
        let live = self.layer >= self.modals;
        let pressed = over && self.input.pressed && self.active.is_none();
        if pressed {
            self.active = Some(key);
            if focusable {
                self.focus = Some(key);
            }
        }
        let mine = self.active == Some(key);
        let hovered = over && (mine || (self.active.is_none() && !self.input.down));
        let mut clicked = mine && over && self.input.released;
        let double = clicked && self.input.clicks == 2;
        if focusable && live {
            self.order.push((key, self.layer));
        }
        let focused = self.focus == Some(key);
        if focused && focusable && live && self.popup.is_none() && !self.is_editing() {
            clicked |= self.input.take(vk::SPACE) || self.input.take(vk::RETURN);
        }
        if focused && self.reveal {
            self.reveal_rect(r);
        }
        let mut pressed = pressed;
        if !self.input.remote.is_empty() {
            if self.take_remote(key, |r| *r == Remote::Press).is_some() {
                (pressed, clicked) = (true, true);
            }
            if self.take_remote(key, |r| *r == Remote::Focus).is_some() && focusable {
                self.focus = Some(key);
                self.focus_ring = true;
            }
            if self.take_remote(key, |r| *r == Remote::Reveal).is_some() {
                self.reveal_rect(r);
            }
        }
        if self.listening() {
            let (clip, layer) = (self.clip_rect(), self.layer);
            self.acc.add(key, Role::Button, r, clip, layer).focusable = focusable;
        }
        Resp {
            id: key,
            rect_center: r.center(),
            hovered,
            held: mine && over,
            clicked,
            focused,
            pressed,
            double,
            right: over && self.input.right && self.active.is_none(),
        }
    }

    /// 按下以后还没松开，指针移到外面也算。
    pub fn holding(&self, r: &Resp) -> bool {
        self.active == Some(r.id)
    }

    /// 指针落在里面另一个控件上时，这一块仍算存在，只是不响应鼠标。
    pub fn interact_unless(&mut self, inner: bool, key: Id, r: Rect) -> Resp {
        let mouse = if inner { self.input.mouse.take() } else { None };
        let resp = self.interact(key, r, false);
        if inner {
            self.input.mouse = mouse;
        }
        resp
    }

    fn reveal_rect(&mut self, r: Rect) {
        self.reveal_in(r, 24.0);
    }

    /// 滚动最里层的滚动区，让 `r` 连同 `margin` 露出来。
    pub fn reveal_in(&mut self, r: Rect, margin: f32) {
        let clip = self.clip_rect();
        let d = if r.min.y < clip.min.y + margin {
            r.min.y - clip.min.y - margin
        } else if r.max.y > clip.max.y - margin {
            r.max.y - clip.max.y + margin
        } else {
            return;
        };
        let Some(s) = self.scrolling.last().and_then(|k| self.scrolls.get_mut(k)) else {
            return;
        };
        s.nudge += d;
        self.animating = true;
        self.again |= motion() <= 0.0;
    }

    /// 悬停片刻后显示提示。
    pub fn tooltip(&mut self, r: &Resp, rect: Rect, text: &str) {
        if !r.hovered || r.held || text.is_empty() {
            return;
        }
        self.tip_seen = true;
        let since = match self.tip {
            Some((i, t)) if i == r.id => t,
            _ => {
                self.tip = Some((r.id, self.now));
                self.now
            }
        };
        let shown = self.now.saturating_duration_since(since);
        if shown >= TIP_DELAY {
            self.tip_draw = Some((rect, text.to_owned()));
        } else {
            self.wake_after(TIP_DELAY - shown);
        }
    }

    fn draw_tip(&mut self) {
        let Some((anchor, text)) = self.tip_draw.take() else {
            return;
        };
        let Some(t) = self.g.layout(&text, font(12.0), 320.0, true) else {
            return;
        };
        let size = vec2(t.w + 16.0, t.h + 10.0);
        let x = (anchor.center().x - size.x / 2.0).clamp(8.0, (self.size.x - size.x - 8.0).max(8.0));
        let y = if anchor.max.y + 6.0 + size.y < self.size.y - 4.0 {
            anchor.max.y + 6.0
        } else {
            anchor.min.y - 6.0 - size.y
        };
        let r = Rect::from_min_size(pos2(x, y), size);
        let floated = self.float(r, SMALL_RADIUS, SurfaceRole::Tooltip);
        if !floated {
            let drop = r.translate(vec2(0.0, 1.0));
            self.fill(drop, SMALL_RADIUS, Color32::from_black_alpha(40));
            self.fill(r, SMALL_RADIUS, self.pal.elevated);
            self.stroke(r, SMALL_RADIUS, 1.0, self.pal.border);
        }
        self.draw(&t, r.min + vec2(8.0, 5.0), self.pal.text);
        self.land(floated);
    }

    // ------------------------------------------------------------ 弹出菜单

    /// 打开菜单。选中的项由 `take_pick(owner)` 取走。
    pub fn open_popup(
        &mut self,
        owner: Id,
        anchor: Rect,
        items: Vec<MenuItem>,
        checked: Option<usize>,
        min_w: f32,
    ) {
        let mut width = min_w;
        for i in &items {
            let note = if i.note.is_empty() {
                0.0
            } else {
                self.g.text_width(&i.note, font(12.0)) + 20.0
            };
            let icon = if i.icon.is_some() { 28.0 } else { 0.0 };
            width = width.max(self.g.text_width(&i.text, font(14.0)) + 56.0 + icon + note);
        }
        self.popup = Some(Popup {
            owner,
            anchor,
            items,
            checked,
            hover: checked,
            width: width.min(420.0),
            scroll: 0.0,
            reveal: checked.is_some(),
        });
        self.popup_rect = None;
        self.again = true;
    }

    pub fn take_pick(&mut self, owner: Id) -> Option<usize> {
        let (_, i) = self.picked.take_if(|p| p.0 == owner)?;
        self.again = true;
        Some(i)
    }

    /// 切换菜单；返回上一遍里选中的项。
    pub fn menu(
        &mut self,
        r: &Resp,
        anchor: Rect,
        items: impl FnOnce() -> Vec<MenuItem>,
        checked: Option<usize>,
        min_w: f32,
    ) -> Option<usize> {
        if r.clicked {
            self.open_popup(r.id, anchor, items(), checked, min_w);
        }
        self.take_pick(r.id)
    }

    pub(super) fn is_open(&self, key: Id) -> bool {
        self.popup.as_ref().is_some_and(|p| p.owner == key)
    }

    fn popup_layer(&mut self) {
        let Some(mut p) = self.popup.take() else {
            return;
        };
        self.layer = POPUP;
        let total = p.items.iter().map(MenuItem::height).sum::<f32>();
        let h = (total + POPUP_PAD * 2.0).min(POPUP_MAX).min(self.size.y - 16.0);
        let r = popup_rect(p.anchor, vec2(p.width, h), self.size);
        self.popup_rect = Some(r);
        let view = r.shrink2(vec2(0.0, POPUP_PAD));
        let max = (total - view.height()).max(0.0);

        let mut done = None;
        for k in std::mem::take(&mut self.input.keys) {
            match (k.vk, k.ch) {
                (vk::DOWN, _) => p.step(true),
                (vk::UP, _) => p.step(false),
                (vk::ESCAPE | vk::TAB, _) => done = Some(None),
                (vk::RETURN | vk::SPACE, _) if p.hover.is_some() => done = Some(p.hover),
                (_, Some(c)) if c != ' ' => p.jump(c),
                _ => {}
            }
        }
        if self.pointer_in(r) {
            p.scroll -= std::mem::take(&mut self.input.wheel);
        }
        if let (true, Some(i)) = (std::mem::take(&mut p.reveal), p.hover) {
            let top = p.items[..i].iter().map(MenuItem::height).sum::<f32>();
            p.scroll = p.scroll.clamp(top + POPUP_ROW - view.height(), top.max(0.0));
        }
        p.scroll = p.scroll.clamp(0.0, max);

        let floated = self.float(r, 10.0, SurfaceRole::Menu);
        if !floated {
            self.shadow(r, 10.0);
            self.fill(r, 10.0, self.pal.elevated);
            self.edge(r, 10.0);
        }
        let start = view.min.y - self.g.px(p.scroll);
        let outer = self.region(id((p.owner, "menu")), Role::Menu, "", r);
        self.with_clip(view, |ui| {
            let mut y = start;
            for i in 0..p.items.len() {
                let row = Rect::from_min_size(
                    pos2(r.min.x + POPUP_PAD, y),
                    vec2(r.width() - POPUP_PAD * 2.0, p.items[i].height()),
                );
                y = row.max.y;
                if !view.intersects(row) && !ui.acc.on {
                    continue;
                }
                if ui.popup_row(&mut p, i, row) {
                    done = Some(Some(i));
                }
            }
        });
        self.acc.leave(outer);
        if max > 0.0 {
            let bar = view.height() * view.height() / total;
            let y = view.min.y + (view.height() - bar) * p.scroll / max;
            let t = Rect::from_min_size(pos2(r.max.x - 5.0, y), vec2(3.0, bar));
            self.fill(t, 1.5, self.pal.text_hint.gamma_multiply(0.45));
        }
        self.land(floated);
        self.layer = 0;
        match done {
            Some(pick) => {
                self.popup_rect = None;
                self.picked = pick.map(|i| (p.owner, i));
                self.again = true;
            }
            None => self.popup = Some(p),
        }
    }

    fn popup_row(&mut self, p: &mut Popup, i: usize, row: Rect) -> bool {
        let item = p.items[i].clone();
        let pal = self.pal;
        let cy = row.center().y;
        if item.text.is_empty() {
            if !self.mute {
                self.g
                    .hline(row.min.x + 8.0, row.max.x - 8.0, cy, pal.divider);
            }
            return false;
        }
        let resp = self.interact(id((p.owner, "item", i)), row, false);
        self.acc.set(resp.id, |n| {
            n.role = Role::MenuItem;
            n.name.clone_from(&item.text);
            n.enabled = item.enabled;
            n.selected = p.checked.map(|c| c == i);
        });
        // 指针没动时不改当前项，否则键盘移动会被停着的鼠标抢回去
        if resp.hovered && self.moved {
            p.hover = item.selectable().then_some(i);
        }
        if p.hover == Some(i) {
            self.fill(row, SMALL_RADIUS, pal.press);
        }
        let (fg, dim) = match (item.enabled, item.danger) {
            (false, _) => (pal.disabled, pal.disabled),
            (_, true) => (pal.danger, pal.danger),
            _ => (pal.text, pal.text_muted),
        };
        let mut x = row.min.x + 12.0;
        if let Some(ic) = item.icon {
            self.icon(ic, pos2(x + 8.0, cy), 16.0, dim);
            x += 28.0;
        }
        let mut right = row.max.x - 12.0;
        if !item.note.is_empty() {
            let c = if item.enabled { pal.text_hint } else { pal.disabled };
            right -= self.g.text_width(&item.note, font(12.0)) + 12.0;
            self.text(pos2(right + 12.0, cy), &item.note, font(12.0), c, 400.0);
        } else if p.checked.is_some() {
            right -= 16.0;
        }
        self.text(pos2(x, cy), &item.text, font(14.0), fg, right - x);
        if p.checked == Some(i) {
            self.icon(Icon::Check, pos2(row.max.x - 16.0, cy), 14.0, pal.accent);
        }
        resp.clicked && item.enabled
    }

    // ------------------------------------------------------------ 按钮类

    pub fn button_width(&mut self, label: &str, icon: bool) -> f32 {
        (self.g.text_width(label, font(14.0)) + 28.0 + if icon { 22.0 } else { 0.0 })
            .max(64.0)
            .ceil()
    }

    /// 右端中点在 `right` 的按钮；`right` 随之左移，便于连续摆放。
    pub fn button(&mut self, right: &mut Pos2, label: &str, look: Look, ic: Option<Icon>) -> bool {
        let w = self.button_width(label, ic.is_some());
        let r = Rect::from_min_size(pos2(right.x - w, right.y - CTRL_H / 2.0), vec2(w, CTRL_H));
        right.x -= w + 8.0;
        self.button_in(r, label, look, ic)
    }

    /// 左端中点在 `left` 的按钮；`left` 随之右移。
    pub fn button_left(&mut self, left: &mut Pos2, label: &str, look: Look, ic: Option<Icon>) -> bool {
        let w = self.button_width(label, ic.is_some());
        let r = Rect::from_min_size(pos2(left.x, left.y - CTRL_H / 2.0), vec2(w, CTRL_H));
        left.x += w + 8.0;
        self.button_in(r, label, look, ic)
    }

    pub fn button_in(&mut self, r: Rect, label: &str, look: Look, ic: Option<Icon>) -> bool {
        if look == Look::Disabled {
            self.fill(r, CTRL_RADIUS, self.pal.field);
            self.ghost(self.key(("button", label)), Role::Button, r, label);
            self.text_center(r.center(), label, font(14.0), self.pal.disabled);
            return false;
        }
        let resp = self.interact(self.key(("button", label)), r, true);
        let h = self.hover(&resp);
        let pal = self.pal;
        let fg = match look {
            Look::Primary | Look::Danger => {
                let c = if look == Look::Danger {
                    mix(pal.danger_fill, pal.danger_fill_hover, h)
                } else {
                    mix(pal.accent_fill, pal.accent_fill_hover, h)
                };
                self.raised(r, CTRL_RADIUS, c, resp.held);
                Color32::WHITE
            }
            Look::Ghost => {
                let c = if resp.held {
                    pal.press
                } else {
                    mix(Color32::TRANSPARENT, pal.hover, h)
                };
                self.fill(r, CTRL_RADIUS, c);
                mix(pal.text_muted, pal.text, h)
            }
            _ => {
                let over = if pal.dark {
                    mix(pal.raised, Color32::WHITE, 0.07)
                } else {
                    mix(pal.raised, Color32::BLACK, 0.035)
                };
                let t = if resp.held { 1.0 } else { h };
                self.raised(r, CTRL_RADIUS, mix(pal.raised, over, t), resp.held);
                pal.text
            }
        };
        let mut c = r.center();
        if let Some(ic) = ic {
            let tw = self.g.text_width(label, font(14.0));
            self.icon(ic, pos2(c.x - tw / 2.0 - 3.0, c.y), 16.0, fg);
            c.x += 11.0;
        }
        self.text_center(c, label, font(14.0), fg);
        self.ring(&resp, r, CTRL_RADIUS);
        resp.clicked
    }

    pub fn icon_button(&mut self, key: &str, r: Rect, ic: Icon, toggled: bool, tip: &str) -> Resp {
        let resp = self.interact(self.key(("icon", key)), r, true);
        self.acc.set(resp.id, |n| n.name = (if tip.is_empty() { key } else { tip }).to_owned());
        let on = toggled || self.is_open(resp.id);
        let h = self.hover(&resp);
        let bg = if resp.held || on {
            self.pal.press
        } else {
            mix(Color32::TRANSPARENT, self.pal.hover, h)
        };
        self.fill(r, CTRL_RADIUS, bg);
        let fg = mix(self.pal.text_muted, self.pal.text, if on { 1.0 } else { h });
        self.icon(ic, r.center(), 18.0, fg);
        self.ring(&resp, r, CTRL_RADIUS);
        self.tooltip(&resp, r, tip);
        resp
    }

    /// 标题栏按钮。
    pub fn caption(&mut self, r: Rect, ic: Icon, tip: &str, close: bool) -> bool {
        let resp = self.interact(self.key(("caption", tip)), r, false);
        self.acc.set(resp.id, |n| n.name = tip.to_owned());
        let h = self.hover(&resp);
        let (bg, to) = if close {
            (self.pal.danger_fill, Color32::WHITE)
        } else {
            (self.pal.press, self.pal.text)
        };
        self.fill(r, 0.0, mix(Color32::TRANSPARENT, bg, h));
        self.icon(ic, r.center(), 14.0, mix(self.pal.text_muted, to, h));
        self.tooltip(&resp, r, tip);
        resp.clicked
    }

    pub fn nav_item(
        &mut self,
        r: Rect,
        ic: Icon,
        label: &str,
        selected: bool,
        count: Option<&str>,
    ) -> bool {
        let resp = self.interact(self.key(("nav", label)), r, true);
        self.acc.set(resp.id, |n| {
            n.role = Role::ListItem;
            n.name = label.to_owned();
            n.selected = Some(selected);
        });
        let h = self.hover(&resp);
        let t = self.anim_bool(id((resp.id, "sel")), selected);
        let pal = self.pal;
        self.fill(
            r,
            CTRL_RADIUS,
            mix(mix(Color32::TRANSPARENT, pal.hover, h), pal.selected, t),
        );
        let cy = r.center().y;
        self.icon(
            ic,
            pos2(r.min.x + 20.0, cy),
            18.0,
            mix(pal.text_muted, pal.accent, t),
        );
        self.text(
            pos2(r.min.x + 40.0, cy),
            label,
            font(14.0),
            mix(pal.text_muted, pal.text, t.max(h)),
            r.width() - 88.0,
        );
        if let Some(c) = count {
            self.text_right(pos2(r.max.x - 12.0, cy), c, font(12.0), pal.text_hint);
        }
        self.ring(&resp, r.shrink(3.0), CTRL_RADIUS - 3.0);
        resp.clicked
    }

    // ------------------------------------------------------------ 表单控件

    /// 右端贴在 `right` 的开关；返回是否改变。
    pub fn switch(&mut self, key: &str, right: Pos2, on: &mut bool, tip: &str) -> bool {
        let i = self.key(("switch", key));
        let changed = self.switch_with(i, right, on, tip, true);
        if tip.is_empty() {
            let name = self.named(key);
            self.acc.set(i, |n| n.name = name);
        }
        changed
    }

    /// 不进入 Tab 序列的开关。
    pub fn quiet_switch(&mut self, key: impl Hash, right: Pos2, on: &mut bool, tip: &str) -> bool {
        self.switch_with(self.key(key), right, on, tip, false)
    }

    fn switch_with(&mut self, key: Id, right: Pos2, on: &mut bool, tip: &str, focusable: bool) -> bool {
        let r = Rect::from_min_size(pos2(right.x - 42.0, right.y - 12.0), vec2(42.0, 24.0));
        let resp = self.interact(key, r, focusable);
        if resp.clicked {
            *on = !*on;
        }
        self.acc.set(key, |n| {
            n.role = Role::CheckBox;
            n.name = tip.to_owned();
            n.toggled = Some(*on);
        });
        let t = self.anim_bool(id((resp.id, "on")), *on);
        let h = self.hover(&resp);
        let pal = self.pal;
        let on_fill = mix(pal.accent_fill, pal.accent_fill_hover, h);
        self.fill(r, 12.0, mix(mix(pal.field, pal.field_hover, h), on_fill, t));
        self.stroke(r, 12.0, 1.0, mix(pal.control_border, on_fill, t));
        let x = r.min.x + 12.0 + (r.width() - 24.0) * t;
        self.circle(
            pos2(x, r.center().y),
            7.0 + 0.5 * h + t,
            mix(pal.text_muted, Color32::WHITE, t),
        );
        self.ring(&resp, r, 12.0);
        self.tooltip(&resp, r, tip);
        resp.clicked
    }

    /// 分段选择的总宽。
    pub fn segments_width<T>(&mut self, options: &[(T, &str)], icons: &[Icon]) -> f32 {
        self.segment_widths(options, icons).iter().sum::<f32>() + 4.0
    }

    fn segment_widths<T>(&mut self, options: &[(T, &str)], icons: &[Icon]) -> Vec<f32> {
        let extra = if icons.is_empty() { 24.0 } else { 42.0 };
        options
            .iter()
            .map(|(_, l)| (self.g.text_width(l, font(13.0)) + extra).ceil())
            .collect()
    }

    /// 左端中点在 `left` 的分段选择。
    pub fn segmented_left<T: PartialEq + Copy>(
        &mut self,
        key: &str,
        left: Pos2,
        value: &mut T,
        options: &[(T, &str)],
        icons: &[Icon],
    ) -> bool {
        let total = self.segments_width(options, icons);
        self.segmented_icons(key, left + vec2(total, 0.0), value, options, icons)
    }

    pub fn segmented<T: PartialEq + Copy>(
        &mut self,
        key: &str,
        right: Pos2,
        value: &mut T,
        options: &[(T, &str)],
    ) -> bool {
        self.segmented_icons(key, right, value, options, &[])
    }

    /// `icons` 与选项一一对应，或者为空。
    pub fn segmented_icons<T: PartialEq + Copy>(
        &mut self,
        key: &str,
        right: Pos2,
        value: &mut T,
        options: &[(T, &str)],
        icons: &[Icon],
    ) -> bool {
        let widths = self.segment_widths(options, icons);
        let total = widths.iter().sum::<f32>() + 4.0;
        let r = Rect::from_min_size(
            pos2(right.x - total, right.y - CTRL_H / 2.0),
            vec2(total, CTRL_H),
        );
        self.fill(r, CTRL_RADIUS, self.pal.field);
        let mut segs = Vec::with_capacity(widths.len());
        let mut x = r.min.x + 2.0;
        for w in &widths {
            segs.push(Rect::from_min_size(
                pos2(x, r.min.y + 2.0),
                vec2(*w, CTRL_H - 4.0),
            ));
            x += w;
        }
        let group = self.key(("seg", key));
        let name = self.named("");
        let outer = self.region(group, Role::Group, &name, r);
        let mut changed = false;
        let resps: Vec<Resp> = segs
            .iter()
            .enumerate()
            .map(|(i, s)| self.interact(id((group, i)), *s, true))
            .collect();
        for (i, q) in resps.iter().enumerate() {
            if q.clicked && *value != options[i].0 {
                *value = options[i].0;
                changed = true;
            }
        }
        self.acc.leave(outer);
        let sel = options.iter().position(|(v, _)| v == value);
        for (i, q) in resps.iter().enumerate() {
            self.acc.set(q.id, |n| {
                n.role = Role::Radio;
                n.name = options[i].1.to_owned();
                n.selected = Some(sel == Some(i));
            });
        }
        if let Some(i) = sel {
            let l = self.anim(id((group, "l")), segs[i].min.x - r.min.x);
            let w = self.anim(id((group, "w")), widths[i]);
            let thumb = Rect::from_min_size(pos2(r.min.x + l, segs[i].min.y), vec2(w, CTRL_H - 4.0));
            self.raised(thumb, SMALL_RADIUS, self.pal.raised, false);
        }
        for (i, q) in resps.iter().enumerate() {
            let fg = if sel == Some(i) {
                self.pal.text
            } else {
                let h = self.hover(q);
                mix(self.pal.text_muted, self.pal.text, h)
            };
            let mut c = segs[i].center();
            if let Some(ic) = icons.get(i) {
                self.icon(*ic, pos2(segs[i].min.x + 18.0, c.y), 15.0, fg);
                c.x += 9.0;
            }
            self.text_center(c, options[i].1, font(13.0), fg);
            self.ring(q, segs[i], SMALL_RADIUS);
        }
        changed
    }

    /// 滑杆，占据 `r`（高 24）。
    pub fn slider(&mut self, key: &str, r: Rect, value: &mut f32, lo: f32, hi: f32, step: f32) -> bool {
        let resp = self.interact(self.key(("slider", key)), r, true);
        let (x0, x1) = (r.min.x + 8.0, r.max.x - 8.0);
        let mut new = *value;
        if let Some(Remote::Number(v)) = self.take_remote(resp.id, |r| matches!(r, Remote::Number(_))) {
            new = v as f32;
        }
        if self.active == Some(resp.id) {
            if let Some(m) = self.input.mouse {
                new = lo + ((m.x - x0) / (x1 - x0)).clamp(0.0, 1.0) * (hi - lo);
            }
        }
        if resp.focused {
            let d = |s: &mut Self, k: u16| {
                let mut n = 0.0;
                while s.input.take(k) {
                    n += 1.0;
                }
                n
            };
            let n = d(self, vk::RIGHT) - d(self, vk::LEFT);
            new += n * step.max((hi - lo) / 100.0);
        }
        if step > 0.0 {
            new = (new / step).round() * step;
        }
        new = new.clamp(lo, hi);
        let changed = new != *value;
        *value = new;
        let name = self.named(key);
        self.acc.set(resp.id, |n| {
            n.role = Role::Slider;
            n.name = name;
            n.range = Some((new as f64, lo as f64, hi as f64));
        });

        let pal = self.pal;
        let cy = r.center().y;
        let kx = x0 + (x1 - x0) * ((new - lo) / (hi - lo)).clamp(0.0, 1.0);
        let track = |a: f32, b: f32| Rect::from_min_max(pos2(a, cy - 2.0), pos2(b, cy + 2.0));
        self.fill(track(x0, x1), 2.0, pal.selected);
        self.fill(track(x0, kx), 2.0, pal.accent_fill);
        let h = self.hover(&Resp {
            held: self.active == Some(resp.id),
            ..resp
        });
        let k = pos2(kx, cy);
        self.circle(
            k + vec2(0.0, 1.0),
            8.0,
            Color32::from_black_alpha(if pal.dark { 90 } else { 36 }),
        );
        self.circle(k, 8.0, pal.raised);
        if self.visible(r) {
            self.g.ring(k, 7.5, 1.0, pal.border);
        }
        self.circle(k, 4.0 + h, pal.accent_fill);
        if resp.focused && self.focus_ring && self.visible(r) {
            self.g.ring(k, 11.0, 2.0, pal.accent);
        }
        changed
    }

    pub(super) fn paint_field(&mut self, r: Rect, key: Id, hot: bool, active: bool) {
        let h = self.anim_bool(id((key, "field")), hot || active);
        self.fill(r, CTRL_RADIUS, mix(self.pal.field, self.pal.field_hover, h));
        if active {
            self.stroke(r, CTRL_RADIUS, 1.5, self.pal.accent);
        }
    }

    pub fn dropdown<T: PartialEq + Copy>(
        &mut self,
        key: &str,
        right: Pos2,
        w: f32,
        value: &mut T,
        options: &[(T, &str)],
    ) -> bool {
        let r = Rect::from_min_size(pos2(right.x - w, right.y - CTRL_H / 2.0), vec2(w, CTRL_H));
        self.select(key, r, value, options)
    }

    /// 下拉选择，占据 `r`。
    pub fn select<T: PartialEq + Copy>(
        &mut self,
        key: &str,
        r: Rect,
        value: &mut T,
        options: &[(T, &str)],
    ) -> bool {
        let w = r.width();
        let resp = self.interact(self.key(("drop", key)), r, true);
        let sel = options.iter().position(|(v, _)| v == value);
        let open = self.is_open(resp.id);
        let name = self.named(key);
        self.acc.set(resp.id, |n| {
            n.role = Role::Combo;
            n.name = name;
            n.value = Some(sel.map_or("", |i| options[i].1).to_owned());
            n.expanded = Some(open);
        });
        let mut pick = self.menu(
            &resp,
            r,
            || options.iter().map(|(_, l)| MenuItem::new(*l)).collect(),
            sel,
            w,
        );
        if resp.focused && !open {
            // 不展开也能用方向键切换
            if self.input.take(vk::DOWN) {
                pick = sel.map(|i| (i + 1).min(options.len() - 1));
            } else if self.input.take(vk::UP) {
                pick = sel.map(|i| i.saturating_sub(1));
            }
        }
        self.paint_field(r, resp.id, resp.hovered || open, false);
        let cy = r.center().y;
        if let Some(i) = sel {
            self.text(
                pos2(r.min.x + 12.0, cy),
                options[i].1,
                font(14.0),
                self.pal.text,
                w - 44.0,
            );
        }
        self.icon(
            Icon::ChevronDown,
            pos2(r.max.x - 16.0, cy),
            14.0,
            self.pal.text_muted,
        );
        self.ring(&resp, r, CTRL_RADIUS);
        match pick {
            Some(i) if Some(i) != sel => {
                *value = options[i].0;
                true
            }
            _ => false,
        }
    }

    pub fn progress(&mut self, r: Rect, fraction: f32) {
        if self.listening() {
            let (key, clip, layer) = (self.key("progress"), self.clip_rect(), self.layer);
            let n = self.acc.add(key, Role::Progress, r, clip, layer);
            n.range = Some((fraction.clamp(0.0, 1.0) as f64 * 100.0, 0.0, 100.0));
        }
        self.fill(r, r.height() / 2.0, self.pal.selected);
        let w = r.width() * fraction.clamp(0.0, 1.0);
        self.fill(r.with_max_x(r.min.x + w), r.height() / 2.0, self.pal.accent_fill);
    }

    // ------------------------------------------------------------ 版式

    /// 纵向滚动区，滚动条贴在窗口右缘。`f` 拿到内容左上角，返回内容高度。
    pub fn scroll(&mut self, key: &str, view: Rect, f: impl FnOnce(&mut Self, Pos2) -> f32) {
        let x = self.size.x - 4.0;
        self.scroll_to(key, view, x, f);
    }

    /// 滚动条贴在自己右缘的滚动区，可以放在别的滚动区里。
    pub fn scroll_box(&mut self, key: &str, view: Rect, f: impl FnOnce(&mut Self, Pos2) -> f32) {
        self.scroll_to(key, view, view.max.x - 2.0, f);
    }

    fn scroll_to(&mut self, key: &str, view: Rect, bar_x: f32, f: impl FnOnce(&mut Self, Pos2) -> f32) {
        let key = self.key(("scroll", key));
        let mut s = self.scrolls.get(&key).copied().unwrap_or_default();
        let max = (s.content - view.height()).max(0.0);
        s.target += std::mem::take(&mut s.nudge);
        let bar_w = 6.0;
        let track = Rect::from_min_max(
            pos2(bar_x - bar_w, view.min.y + 4.0),
            pos2(bar_x, view.max.y - 8.0),
        );
        let thumb_h = (track.height() * view.height() / s.content.max(1.0))
            .max(32.0)
            .min(track.height());
        let room = (track.height() - thumb_h).max(1.0);
        let thumb_y = |pos: f32| track.min.y + room * (pos / max.max(1.0)).clamp(0.0, 1.0);
        let mut bar = Resp::default();
        if max > 0.0 {
            bar = self.interact(id((key, "bar")), track.expand2(vec2(4.0, 0.0)), false);
            self.acc.forget(bar.id);
            if let (true, Some(m)) = (self.active == Some(bar.id), self.input.mouse) {
                let top = thumb_y(s.pos);
                let grab = *s.grab.get_or_insert(if (top..top + thumb_h).contains(&m.y) {
                    m.y - top
                } else {
                    thumb_h / 2.0
                });
                s.target = (m.y - grab - track.min.y) / room * max;
                s.pos = s.target.clamp(0.0, max);
            } else {
                s.grab = None;
            }
        }
        s.target = s.target.clamp(0.0, max);
        let d = s.target - s.pos;
        if d.abs() < 0.5 || motion() <= 0.0 {
            s.pos = s.target;
        } else if !self.mute {
            let dt = self.now.saturating_duration_since(self.last).as_secs_f32();
            s.pos += d * (1.0 - (-dt.clamp(0.004, 0.05) * 20.0).exp());
            self.animating = true;
        }
        self.scrolls.insert(key, s);

        let top = pos2(view.min.x, view.min.y - self.g.px(s.pos));
        self.scrolling.push(key);
        let h = self.with_clip(view, |ui| f(ui, top));
        self.scrolling.pop();
        // 里层的滚动区先用滚轮，用不上的才轮到外层
        let wheel = if max > 0.0 && self.input.wheel != 0.0 && self.pointer_in(view) {
            self.input.wheel
        } else {
            0.0
        };
        if let Some(e) = self.scrolls.get_mut(&key) {
            let to = (e.target - wheel).clamp(0.0, max);
            if to != e.target {
                e.target = to;
                self.input.wheel = 0.0;
                self.animating = true;
                self.again |= motion() <= 0.0;
            }
            if (e.content - h).abs() > 0.5 {
                e.content = h;
                self.again = true;
            }
        }
        if max > 0.0 {
            let t = self.hover(&Resp {
                held: s.grab.is_some(),
                ..bar
            });
            let w = 3.0 + 3.0 * t;
            let y = thumb_y(s.pos);
            let r = Rect::from_min_max(pos2(track.max.x - w, y), pos2(track.max.x, y + thumb_h));
            let c = self.pal.text_hint.gamma_multiply(0.35 + 0.3 * t);
            self.fill(r, w / 2.0, c);
        }
    }

    /// 高度随内容、最高到 `max` 的滚动区。`f` 拿到左上角与宽度，返回内容高度。
    pub fn fit_scroll(
        &mut self,
        key: &str,
        at: Pos2,
        w: f32,
        max: f32,
        f: impl FnOnce(&mut Self, Pos2, f32) -> f32,
    ) -> f32 {
        let hkey = self.key(("fit", key));
        let known = self.heights.get(&hkey).copied().unwrap_or(max);
        let h = known.min(max);
        let inner = if known > max { w - 14.0 } else { w };
        // 四周多留一点，焦点环才不会被裁掉
        let view = Rect::from_min_size(at, vec2(w, h)).expand(4.0);
        let mut real = 0.0;
        self.scroll_box(key, view, |ui, top| {
            real = f(ui, top + Vec2::splat(4.0), inner);
            real + 8.0
        });
        self.remember(hkey, real);
        h
    }

    /// 回到滚动区顶端，用于换了内容的时候。
    pub fn scroll_home(&mut self, key: &str) {
        let key = self.key(("scroll", key));
        self.scrolls.remove(&key);
    }

    /// 高度由内容决定的卡片；`f` 拿到内边距以内的左上角与宽度，返回内容高度。返回卡片高度。
    pub fn panel(
        &mut self,
        key: &str,
        at: Pos2,
        w: f32,
        pad: Vec2,
        f: impl FnOnce(&mut Self, Pos2, f32) -> f32,
    ) -> f32 {
        let key = self.key(("panel", key));
        let known = self.heights.get(&key).copied().unwrap_or(0.0);
        let card = Rect::from_min_size(at, vec2(w, known));
        self.fill(card, 12.0, self.pal.card);
        self.stroke(card, 12.0, 1.0, self.pal.border);
        let real = f(self, at + pad, w - pad.x * 2.0) + pad.y * 2.0;
        self.remember(key, real);
        real
    }

    fn remember(&mut self, key: Id, h: f32) {
        if self.heights.insert(key, h).is_none_or(|k| (k - h).abs() > 0.1) {
            self.again = true;
        }
    }

    /// 居中的对话框，高度随内容。`f` 拿到正文左上角与宽度，返回正文高度。
    /// 按 Esc 或点关闭按钮时返回真。
    pub fn dialog(
        &mut self,
        key: &str,
        w: f32,
        (title, sub): (&str, &str),
        close_tip: &str,
        f: impl FnOnce(&mut Self, Pos2, f32) -> f32,
    ) -> bool {
        const PAD: f32 = 24.0;
        let (layer, scope, pal) = (self.layer, self.scope, self.pal);
        self.modals_next += 1;
        self.layer = self.modals_next;
        self.scope = id(("dialog", key));
        let top = self.modals == self.layer;

        let w = w.min(self.size.x - 32.0);
        let hkey = self.key("height");
        let known = self.heights.get(&hkey).copied().unwrap_or(120.0);
        let full = Rect::from_min_size(Pos2::ZERO, self.size);
        let shade = Color32::from_black_alpha(if pal.dark { 120 } else { 72 });
        self.fill(full, 0.0, shade);
        if !self.mute {
            self.g.dim_panes(shade);
        }
        let y = ((self.size.y - known) / 2.0).max(16.0);
        let r = Rect::from_min_size(pos2((self.size.x - w) / 2.0, y).round(), vec2(w, known));
        let outer = self.region(self.key("dialog"), Role::Window, title, r);
        let floated = self.float(r, 12.0, SurfaceRole::Dialog);
        if !floated {
            self.shadow(r, 12.0);
            self.fill(r, 12.0, pal.elevated);
            self.edge(r, 12.0);
        }
        self.pal = pal.on_elevated();

        let x = r.min.x + PAD;
        let mut y = r.min.y + 20.0;
        let hit = Rect::from_center_size(pos2(r.max.x - 32.0, y + 12.0), Vec2::splat(CTRL_H));
        let mut close = self
            .icon_button("dialog-close", hit, Icon::Close, false, close_tip)
            .clicked;
        y += self.paragraph(pos2(x, y), title, strong(18.0), pal.text, w - PAD * 2.0 - 40.0);
        if !sub.is_empty() {
            y += 2.0 + self.paragraph(pos2(x, y + 2.0), sub, font(13.0), pal.text_hint, w - PAD * 2.0 - 40.0);
        }
        y += 16.0;
        y += f(self, pos2(x, y), w - PAD * 2.0) + PAD;
        self.remember(hkey, y - r.min.y);
        if top && self.popup.is_none() {
            close |= self.input.take(vk::ESCAPE);
        }
        self.land(floated);
        self.acc.leave(outer);
        (self.layer, self.scope, self.pal) = (layer, scope, pal);
        close
    }

    /// 画在所有对话框之上的部分，例如窗口按钮。
    pub fn above_dialogs(&mut self, f: impl FnOnce(&mut Self)) {
        let layer = std::mem::replace(&mut self.layer, TOAST);
        f(self);
        self.layer = layer;
    }

    /// 带标题的卡片分组。`f` 从给定的 y 往下排，返回结束的 y。整体返回下一组的 y。
    pub fn group(
        &mut self,
        title: &str,
        at: Pos2,
        w: f32,
        f: impl FnOnce(&mut Self, &mut Rows),
    ) -> f32 {
        let key = self.key(("group", title));
        let known = self.heights.get(&key).copied().unwrap_or(0.0);
        let h = self
            .g
            .layout(title, font(13.0), w, false)
            .map_or(17.0, |t| t.h);
        // 一行都没留下的组整个不显示
        if known > 0.0 {
            self.text(
                pos2(at.x, at.y + h / 2.0),
                title,
                font(13.0),
                self.pal.text_muted,
                w,
            );
        }
        let top = at.y + h + 8.0;
        let card = Rect::from_min_size(pos2(at.x, top), vec2(w, known));
        if known > 0.0 {
            self.fill(card, 12.0, self.pal.card);
            self.stroke(card, 12.0, 1.0, self.pal.border);
        }
        let outer = match known > 0.0 || self.find.is_empty() {
            true => self.region(key, Role::Group, title, card),
            false => self.acc.current(),
        };
        let mut rows = Rows::new(pos2(at.x + 18.0, top + 4.0), w - 36.0);
        if !self.find.is_empty() {
            rows.group = Some(title.to_lowercase());
        }
        f(self, &mut rows);
        self.hide(false);
        self.acc.leave(outer);
        let real = if rows.first { 0.0 } else { rows.y + 4.0 - top };
        self.remember(key, real);
        if rows.first {
            return at.y;
        }
        top + real + 24.0
    }

    /// 后面的内容不画也不响应，或者恢复原样。
    fn hide(&mut self, on: bool) {
        if let Some(m) = self.hidden.take() {
            self.mute = m;
        }
        if on {
            self.hidden = Some(std::mem::replace(&mut self.mute, true));
        }
    }

    /// 刚排的这一行被搜索筛掉了。
    pub fn hidden(&self) -> bool {
        self.hidden.is_some()
    }

    /// 标题与说明在左、控件在右的一行；返回控件区右端中点。
    pub fn row(&mut self, rows: &mut Rows, title: &str, desc: &str, reserve: f32) -> Pos2 {
        let words = std::mem::take(&mut rows.words);
        if let Some(g) = &rows.group {
            let all = format!("{g} {title} {desc} {words}").to_lowercase();
            let miss = !self.find.iter().all(|w| all.contains(w.as_str()));
            self.hide(miss);
            if miss {
                rows.icon = None;
                return pos2(rows.x + rows.w, rows.y);
            }
        }
        self.name_next(title);
        let indent = if rows.icon.is_some() { 32.0 } else { 0.0 };
        if !std::mem::take(&mut rows.first) {
            if !self.mute {
                self.g
                    .hline(rows.x, rows.x + rows.w, rows.y, self.pal.divider);
            }
            rows.y += 1.0;
        }
        // 太窄时控件挪到标题下面，否则文字会被挤成一列
        let stack = reserve > 100.0 && rows.w - reserve < 126.0;
        let tw = if stack {
            rows.w
        } else {
            (rows.w - reserve - 16.0).max(96.0 + indent)
        } - indent;
        let t = self.g.layout(title, font(14.0), tw, true);
        let d = if desc.is_empty() {
            None
        } else {
            self.g.layout(desc, font(12.0), tw, true)
        };
        let th = t.as_ref().map_or(0.0, |t| t.h);
        let text_h = th + d.as_ref().map_or(0.0, |d| d.h + 3.0);
        let h = if stack {
            text_h + CTRL_H + 32.0
        } else {
            (text_h + 24.0).max(52.0)
        };
        let y = if stack {
            rows.y + 12.0
        } else {
            rows.y + (h - text_h) / 2.0
        };
        let x = rows.x + indent;
        if let Some(i) = rows.icon.take() {
            let c = self.pal.text_muted;
            self.icon(i, pos2(rows.x + 9.0, y + text_h / 2.0), 18.0, c);
        }
        if let Some(t) = t {
            self.draw(&t, pos2(x, y), self.pal.text);
        }
        if let Some(d) = d {
            self.draw(&d, pos2(x, y + th + 3.0), self.pal.text_hint);
        }
        let cy = if stack {
            rows.y + h - 12.0 - CTRL_H / 2.0
        } else {
            rows.y + h / 2.0
        };
        rows.y += h;
        pos2(rows.x + rows.w, cy)
    }

    pub fn switch_row(&mut self, rows: &mut Rows, title: &str, desc: &str, on: &mut bool) -> bool {
        let right = self.row(rows, title, desc, 48.0);
        self.switch(title, right, on, "")
    }

    /// 一条浮层通知，`action` 是可选的操作按钮。返回 (点了关闭, 点了操作)。
    pub fn toast(
        &mut self,
        key: u64,
        r: Rect,
        (ic, tint): (Icon, Color32),
        t: &Rc<Text>,
        tip: &str,
        action: Option<&str>,
    ) -> (bool, bool) {
        self.layer = TOAST;
        self.covers_next.push(r);
        let outer = self.region(id(("toast", key)), Role::Group, "", r);
        let floated = self.float(r, 10.0, SurfaceRole::Tooltip);
        if !floated {
            self.shadow(r, 10.0);
            self.fill(r, 10.0, self.pal.elevated);
            self.edge(r, 10.0);
        }
        let y = r.center().y - t.h / 2.0;
        self.icon(ic, pos2(r.min.x + 22.0, y + 9.0), 18.0, tint);
        self.draw(t, pos2(r.min.x + 40.0, y), self.pal.text);
        let b = Rect::from_center_size(pos2(r.max.x - 24.0, r.center().y), Vec2::splat(CTRL_H));
        let hit = self.icon_button(&format!("toast{key}"), b, Icon::Close, false, tip);
        let mut acted = false;
        if let Some(a) = action {
            let mut right = pos2(r.max.x - 44.0, r.center().y);
            acted = self.scoped(("toast", key), |ui| ui.button(&mut right, a, Look::Ghost, None));
        }
        self.land(floated);
        self.acc.leave(outer);
        self.layer = 0;
        (hit.clicked, acted)
    }

    pub fn title(&mut self, at: Pos2, s: &str) -> f32 {
        self.paragraph(at, s, strong(20.0), self.pal.text, 2000.0)
    }
}

/// 卡片里正在排的行。
pub struct Rows {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    first: bool,
    /// 下一行标题前的图标。
    icon: Option<Icon>,
    /// 正在搜索时是这一组的名字，小写。
    group: Option<String>,
    /// 下一行还能用这些词搜到。
    words: String,
}

impl Rows {
    pub fn new(at: Pos2, w: f32) -> Self {
        Self {
            x: at.x,
            y: at.y,
            w,
            first: true,
            icon: None,
            group: None,
            words: String::new(),
        }
    }
    /// 给下一行配图标。
    pub fn icon(&mut self, i: Icon) -> &mut Self {
        self.icon = Some(i);
        self
    }
    /// 下一行里可选的内容，搜索时也算。
    pub fn words(&mut self, w: &str) -> &mut Self {
        w.clone_into(&mut self.words);
        self
    }
    pub fn at(&self) -> Pos2 {
        pos2(self.x, self.y)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Primary,
    Secondary,
    Danger,
    Ghost,
    Disabled,
}

impl Popup {
    fn step(&mut self, down: bool) {
        let n = self.items.len();
        let mut i = self.hover.unwrap_or(if down { n - 1 } else { 0 });
        for _ in 0..n {
            i = if down { (i + 1) % n } else { (i + n - 1) % n };
            if self.items[i].selectable() {
                self.hover = Some(i);
                self.reveal = true;
                return;
            }
        }
    }
    /// 跳到下一个以 `c` 开头的项。
    fn jump(&mut self, c: char) {
        let n = self.items.len();
        let from = self.hover.map_or(0, |i| i + 1);
        let hit = (0..n).map(|k| (from + k) % n).find(|&i| {
            let t = &self.items[i];
            let first = t.text.chars().next();
            t.selectable() && first.is_some_and(|f| f.to_lowercase().eq(c.to_lowercase()))
        });
        if hit.is_some() {
            self.hover = hit;
            self.reveal = true;
        }
    }
}

/// 菜单放在锚点下方，放不下就放上方，并始终留在窗口内。
fn popup_rect(anchor: Rect, size: Vec2, window: Vec2) -> Rect {
    const GAP: f32 = 4.0;
    const EDGE: f32 = 8.0;
    let x = anchor.min.x.min(window.x - size.x - EDGE).max(EDGE);
    let below = anchor.max.y + GAP;
    let above = anchor.min.y - GAP - size.y;
    let y = if below + size.y <= window.y - EDGE {
        below
    } else if above >= EDGE {
        above
    } else {
        (window.y - size.y - EDGE).max(EDGE)
    };
    Rect::from_min_size(pos2(x, y), size)
}

#[cfg(test)]
pub(super) mod testing {
    use super::*;

    pub fn ui() -> Ui {
        super::super::theme::set_motion_enabled(false);
        let pal = Palette::resolve_with_opacity(false, false, 65);
        let mut u = Ui::new(Gfx::new().expect("Direct2D"), pal);
        // 测试不碰用户的剪贴板
        u.clipboard = (|| None, |_| true);
        u
    }
    pub fn click(ui: &mut Ui, at: Pos2, f: &mut impl FnMut(&mut Ui)) {
        ui.input.mouse = Some(at);
        ui.input.down = true;
        ui.input.pressed = true;
        ui.input.clicks = 1;
        ui.frame((800, 600), 1.0, &mut *f).unwrap();
        ui.input.down = false;
        ui.input.released = true;
        ui.frame((800, 600), 1.0, &mut *f).unwrap();
    }
    pub fn press(ui: &mut Ui, vk: u16, f: &mut impl FnMut(&mut Ui)) {
        ui.input.keys.push(KeyPress {
            vk,
            ..Default::default()
        });
        ui.frame((800, 600), 1.0, &mut *f).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn popup_stays_inside_the_window() {
        let win = vec2(800.0, 600.0);
        let size = vec2(200.0, 300.0);
        for y in [0.0, 100.0, 300.0, 560.0] {
            for x in [0.0, 700.0] {
                let a = Rect::from_min_size(pos2(x, y), vec2(100.0, 32.0));
                let r = popup_rect(a, size, win);
                assert!(r.min.x >= 8.0 && r.max.x <= 792.0, "{r:?}");
                assert!(r.min.y >= 8.0 && r.max.y <= 592.0, "{r:?}");
            }
        }
    }

    #[test]
    fn switch_reacts_to_mouse_and_keyboard() {
        let mut u = ui();
        let mut on = false;
        let mut f = |u: &mut Ui| {
            u.switch("a", pos2(100.0, 50.0), &mut on, "");
        };
        click(&mut u, pos2(80.0, 50.0), &mut f);
        press(&mut u, vk::TAB, &mut f);
        press(&mut u, vk::SPACE, &mut f);
        press(&mut u, vk::SPACE, &mut f);
        assert!(on);
    }

    #[test]
    fn floating_shadow_is_soft_and_falls_downward() {
        let r = Rect::from_min_size(pos2(200.0, 150.0), vec2(240.0, 200.0));
        for dark in [false, true] {
            let mut u = ui();
            u.pal = Palette::resolve_with_opacity(dark, false, 65);
            let bg = Color32::from_gray(200);
            u.frame((800, 600), 1.0, |u| {
                u.fill(Rect::from_min_size(Pos2::ZERO, u.size), 0.0, bg);
                u.shadow(r, 10.0);
                u.fill(r, 10.0, bg);
            })
            .unwrap();
            let px = u.g.pixels();
            let drop = |x: usize, y: usize| 200 - px[y * 800 + x][0] as i32;
            let below: Vec<i32> = (0..40).map(|i| drop(320, 350 + i)).collect();
            // 向外只减不增，没有突然的台阶，最后完全消失
            let step = if dark { 8 } else { 5 };
            assert!(below.windows(2).all(|w| (0..=step).contains(&(w[0] - w[1]))), "{below:?}");
            assert_eq!(below[36], 0);
            assert!(below[0] > 0 && below[0] <= if dark { 48 } else { 28 }, "{below:?}");
            // 上方明显比下方淡，8px 外几乎看不见
            assert!(drop(320, 145) * 2 < below[4], "{} {below:?}", drop(320, 145));
            assert!(drop(320, 141) <= if dark { 3 } else { 2 });
        }
    }

    /// 浮层分到自己的画布以后，主画面前后画的都要在，浮层的圆角也要照实传出去。
    #[test]
    fn overlays_go_to_their_own_panes() {
        for scale in [1.0, 1.5] {
            let mut u = ui();
            u.panes = Some(1.0);
            let bg = Color32::from_gray(200);
            let t = u.g.layout("已保存", font(14.0), 200.0, true).unwrap();
            let anchor = Rect::from_min_size(pos2(40.0, 40.0), vec2(120.0, 32.0));
            u.open_popup(id("m"), anchor, vec![MenuItem::new("a"), MenuItem::new("b")], None, 160.0);
            let last = Rect::from_min_size(pos2(0.0, 380.0), vec2(20.0, 20.0));
            let size = ((800.0 * scale) as i32, (400.0 * scale) as i32);
            u.frame(size, scale, |u| {
                u.fill(Rect::from_min_size(Pos2::ZERO, u.size), 0.0, bg);
                u.dialog("d", 300.0, ("标题", ""), "关闭", |_, _, _| 40.0);
                let r = Rect::from_min_size(pos2(500.0, 300.0), vec2(240.0, 48.0));
                u.toast(1, r, (Icon::Info, Color32::RED), &t, "关闭", None);
                u.tip_draw = Some((anchor, "提示".into()));
                u.fill(last, 0.0, Color32::BLACK);
            })
            .unwrap();
            let all: Vec<_> = u.g.panes().map(|p| (p.role, p.radius)).collect();
            assert_eq!(
                all,
                [
                    (SurfaceRole::Dialog, 12.0),
                    (SurfaceRole::Tooltip, 10.0),
                    (SurfaceRole::Menu, 10.0),
                    (SurfaceRole::Tooltip, SMALL_RADIUS),
                ]
            );
            for (i, p) in u.g.panes().enumerate() {
                let px = u.g.pane_pixels(i);
                let at = |x: i32, y: i32| px[(y * p.size.0 + x) as usize][3];
                assert_eq!(at(0, 0), 0, "圆角外透明");
                assert_eq!(at(p.size.0 / 2, 0), 0, "给描边让出一圈");
                assert!((29..=33).contains(&at(p.size.0 / 2, 4)), "只铺 12% 的底色");
            }
            let px = u.g.pixels();
            let at = |x: f32, y: f32| px[((y * scale) as i32 * size.0 + (x * scale) as i32) as usize];
            let shaded = (200.0 * (255.0 - 72.0) / 255.0_f32).round() as u8;
            assert!(at(400.0, 200.0)[0].abs_diff(shaded) <= 1, "主画面里没有对话框，只有压暗");
            assert_eq!(at(10.0, 390.0), [0, 0, 0, 255], "之后画的还在主画面上");
        }
    }

    #[test]
    fn a_second_dialog_shades_the_first() {
        let mut u = ui();
        u.panes = Some(1.0);
        let mut both = false;
        let mut face = |both: bool| {
            u.frame((800, 600), 1.0, |u| {
                u.dialog("one", 400.0, ("", ""), "关闭", |_, _, _| 200.0);
                if both {
                    u.dialog("two", 200.0, ("", ""), "关闭", |_, _, _| 40.0);
                }
            })
            .unwrap();
            let w = u.g.panes().next().unwrap().size.0;
            u.g.pane_pixels(0)[(20 * w + 20) as usize]
        };
        let before = face(both);
        both = true;
        let after = face(both);
        assert!(after[0] < before[0] && after[3] > before[3], "{before:?} {after:?}");
    }

    #[test]
    fn overlays_stay_in_place_without_glass() {
        let mut u = ui();
        u.frame((800, 600), 1.0, |u| {
            u.dialog("d", 300.0, ("", ""), "关闭", |_, _, _| 40.0);
        })
        .unwrap();
        assert_eq!(u.g.panes().count(), 0);
        assert_eq!(u.g.pixels()[300 * 800 + 400][3], 255);
    }

    #[test]
    fn dropdown_picks_by_mouse_and_ignores_clicks_behind() {
        let mut u = ui();
        let mut v = 0;
        let mut behind = 0;
        let mut f = |u: &mut Ui| {
            u.dropdown("d", pos2(300.0, 100.0), 200.0, &mut v, &[(0, "a"), (1, "b"), (2, "c")]);
            let r = Rect::from_min_size(pos2(0.0, 118.0), vec2(800.0, 400.0));
            if u.interact(id("behind"), r, false).clicked {
                behind += 1;
            }
        };
        click(&mut u, pos2(200.0, 100.0), &mut f);
        assert!(u.popup_open());
        // 第三行：弹层顶 120 + 内边距 4 + 两行 64 + 半行 16
        click(&mut u, pos2(200.0, 204.0), &mut f);
        assert!(!u.popup_open());
        click(&mut u, pos2(200.0, 100.0), &mut f);
        click(&mut u, pos2(600.0, 400.0), &mut f);
        assert!(!u.popup_open());
        assert_eq!((v, behind), (2, 0));
    }

    #[test]
    fn number_edits_commit_and_clamp() {
        let mut u = ui();
        let mut v = 10;
        let mut f = |u: &mut Ui| {
            u.number("n", &mut pos2(200.0, 50.0), &mut v, 3000, " ms");
        };
        click(&mut u, pos2(130.0, 50.0), &mut f);
        assert!(u.is_editing());
        u.input.type_text("99x99");
        press(&mut u, vk::RETURN, &mut f);
        assert!(!u.is_editing());
        assert_eq!(v, 3000);
    }

    #[test]
    fn number_edit_commits_when_clicking_elsewhere() {
        let mut u = ui();
        let mut v = 10;
        let mut f = |u: &mut Ui| {
            u.number("n", &mut pos2(200.0, 50.0), &mut v, 3000, " ms");
        };
        click(&mut u, pos2(130.0, 50.0), &mut f);
        u.input.type_text("250");
        u.frame((800, 600), 1.0, &mut f).unwrap();
        click(&mut u, pos2(600.0, 400.0), &mut f);
        assert_eq!(v, 250);
    }

    #[test]
    fn text_is_drawn_with_clean_alpha() {
        let mut u = ui();
        u.frame((300, 60), 1.5, |u| {
            u.text(pos2(10.0, 20.0), "监听中 Dction", font(14.0), Color32::WHITE, 180.0);
        })
        .unwrap();
        let px = u.g.pixels();
        assert!(px.iter().filter(|p| p[3] > 200).count() > 50, "没有画出文字");
        for p in px {
            assert!(p[0] == p[1] && p[1] == p[2] && p[0].abs_diff(p[3]) <= 1, "{p:?}");
        }
    }
}
