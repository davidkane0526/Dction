//! 文本框：单行与多行，支持选择、剪贴板、撤销和输入法内联组字。
//!
//! 文字由调用方持有；这里只记光标、选区与撤销步。下标一律是 UTF-8 字节，
//! 与排版打交道时再换算成 UTF-16。

use std::time::Instant;

use emath::{pos2, vec2, Pos2, Rect};

use super::access::{Remote, Role};
use super::gfx::font;
use super::icons::Icon;
use super::tr;
use super::ui::{id, vk, Cursor, Id, KeyPress, MenuItem, Ui, BLINK, CTRL_RADIUS};

const PAD: f32 = 12.0;
/// 单行不折行；给一个够大的排版宽度。
const WIDE: f32 = 100_000.0;
const MAX_UNDO: usize = 100;

/// 正在编辑的文本框。
pub(super) struct Field {
    pub(super) owner: Id,
    edit: Edit,
    /// 光标上次动过的时刻，闪烁由此起算。
    since: Instant,
    /// 单行文字向左滚了多少。
    shift: f32,
    /// 上下移动时想保持的横坐标。
    goal: Option<f32>,
    /// 光标刚动过，要露出来。
    reveal: bool,
    /// 数字框里还没写完的文字，以及开始编辑时的值。
    pub(super) draft: Option<(String, i64)>,
}

#[derive(Clone, Copy)]
pub struct TextOpt<'a> {
    pub hint: &'a str,
    pub multi: bool,
    pub enabled: bool,
    pub icon: Option<Icon>,
    /// 只收这些字符。
    pub accept: fn(char) -> bool,
    /// 右侧留白，例如放清除按钮。
    pub right: f32,
    /// 保密内容：遮住，不能复制，不留撤销记录，不经过输入法
    pub secret: bool,
    /// 保密内容暂时显示出来
    pub reveal: bool,
    /// 最多几个字
    pub max: usize,
}

impl Default for TextOpt<'_> {
    fn default() -> Self {
        Self {
            hint: "",
            multi: false,
            enabled: true,
            icon: None,
            accept: |_| true,
            right: 0.0,
            secret: false,
            reveal: false,
            max: usize::MAX,
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct TextResp {
    pub changed: bool,
    /// 单行里按了回车。
    pub submitted: bool,
    pub focused: bool,
}

/// 光标、选区与撤销，不涉及界面。
#[derive(Default)]
struct Edit {
    caret: usize,
    anchor: usize,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    /// 正在连续打字，合并为一步撤销。
    typing: bool,
    /// 不留改动前的内容。
    private: bool,
}

/// 这个字符总是附着在前一个字符上，光标不能停在它前面。
fn joins(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36F}' | '\u{200D}' | '\u{FE00}'..='\u{FE0F}' | '\u{1F3FB}'..='\u{1F3FF}')
}

fn next(s: &str, at: usize) -> usize {
    let mut it = s[at..].char_indices().peekable();
    let Some((_, mut prev)) = it.next() else {
        return s.len();
    };
    for (i, c) in it {
        if !(joins(c) || prev == '\u{200D}' || (prev == '\r' && c == '\n')) {
            return at + i;
        }
        prev = c;
    }
    s.len()
}

fn prev(s: &str, at: usize) -> usize {
    let mut i = at;
    while let Some(c) = s[..i].chars().next_back() {
        i -= c.len_utf8();
        let before = s[..i].chars().next_back();
        let inner = joins(c) || before == Some('\u{200D}') || (c == '\n' && before == Some('\r'));
        if !inner {
            break;
        }
    }
    i
}

/// 0 空白，1 文字，2 标点。
fn class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

fn word_left(s: &str, at: usize) -> usize {
    let t = s[..at].trim_end();
    let k = t.chars().next_back().map(class);
    t.trim_end_matches(|c| Some(class(c)) == k).len()
}

fn word_right(s: &str, at: usize) -> usize {
    let t = &s[at..];
    let k = t.chars().next().map(class);
    let rest = t.trim_start_matches(|c| Some(class(c)) == k && class(c) != 0);
    s.len() - rest.trim_start().len()
}

/// `at` 所在的词。
fn word_at(s: &str, at: usize) -> (usize, usize) {
    let k = s[at..].chars().next().or(s[..at].chars().next_back());
    let same = |c: char| k.map(class) == Some(class(c)) && c != '\n';
    let a = s[..at].trim_end_matches(same).len();
    let b = s.len() - s[at..].trim_start_matches(same).len();
    (a, b)
}

fn to_wide(s: &str, at: usize) -> usize {
    s[..at].chars().map(char::len_utf16).sum()
}

fn from_wide(s: &str, wide: usize) -> usize {
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n >= wide {
            return i;
        }
        n += c.len_utf16();
    }
    s.len()
}

impl Edit {
    fn range(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }
    fn set(&mut self, at: usize, extend: bool) {
        self.caret = at;
        if !extend {
            self.anchor = at;
        }
        self.typing = false;
    }
    /// 文字可能被外面改过，先把光标拉回合法位置。
    fn fit(&mut self, s: &str) {
        for v in [&mut self.caret, &mut self.anchor] {
            *v = (*v).min(s.len());
            while !s.is_char_boundary(*v) {
                *v -= 1;
            }
        }
    }
    fn checkpoint(&mut self, s: &str, typing: bool) {
        if !(typing && self.typing || self.private) {
            self.undo.push((s.to_owned(), self.caret));
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typing = typing;
    }
    /// 用 `with` 换掉 `a..b`。
    fn splice(&mut self, s: &mut String, (a, b): (usize, usize), with: &str, typing: bool) {
        if a == b && with.is_empty() {
            return;
        }
        self.checkpoint(s, typing);
        s.replace_range(a..b, with);
        self.caret = a + with.len();
        self.anchor = self.caret;
    }
    fn insert(&mut self, s: &mut String, with: &str, typing: bool) {
        let r = self.range();
        self.splice(s, r, with, typing && r.0 == r.1);
    }
    fn step(&mut self, s: &mut String, redo: bool) {
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some((text, caret)) = from.pop() {
            to.push((std::mem::replace(s, text), self.caret));
            self.caret = caret;
            self.anchor = caret;
            self.typing = false;
        }
    }
}

const COPY: u16 = b'C' as u16;
const CUT: u16 = b'X' as u16;
const PASTE: u16 = b'V' as u16;
const ALL: u16 = b'A' as u16;

impl Field {
    pub(super) fn new(owner: Id, now: Instant) -> Self {
        Self {
            owner,
            edit: Edit::default(),
            since: now,
            shift: 0.0,
            goal: None,
            reveal: true,
            draft: None,
        }
    }
    pub(super) fn select_all(&mut self, len: usize) {
        self.edit.anchor = 0;
        self.edit.caret = len;
    }
}

impl Ui {
    pub(super) fn take_field(&mut self, owner: Id) -> Option<Field> {
        let i = self.fields.iter().position(|f| f.owner == owner)?;
        Some(self.fields.swap_remove(i))
    }

    /// 下一次画到同一作用域里的文本框 `key` 时，把焦点给它并全选。
    pub fn focus_text(&mut self, key: &str) {
        self.want_focus = Some(self.key(("text", key)));
        self.redo();
    }

    /// 离开正在编辑的文本框。
    pub fn blur(&mut self) {
        self.focus = None;
        self.redo();
    }

    pub fn text_box(&mut self, key: &str, r: Rect, value: &mut String, opt: TextOpt) -> TextResp {
        let key = self.key(("text", key));
        let mark = self.acc.mark();
        let name = self.named(opt.hint);
        let out = self.text_box_in(key, r, value, opt);
        self.acc.drop_text(mark);
        if !self.acc.has(key, mark) {
            self.ghost(key, Role::Edit, r, "");
        }
        self.acc.set(key, |n| {
            n.role = Role::Edit;
            n.name = name;
            n.value = Some(if opt.secret { String::new() } else { value.clone() });
            n.secret = opt.secret;
        });
        out
    }

    fn text_box_in(&mut self, key: Id, r: Rect, value: &mut String, opt: TextOpt) -> TextResp {
        if !opt.enabled {
            self.fill(r, CTRL_RADIUS, self.pal.field.gamma_multiply(0.6));
        } else {
            let hot = self.pointer_in(r);
            let on = self.focus == Some(key);
            self.paint_field(r, key, hot, on);
        }
        let mut inner = r.shrink2(vec2(PAD, 0.0));
        inner.max.x -= opt.right;
        if let Some(ic) = opt.icon {
            self.icon(
                ic,
                pos2(inner.min.x + 6.0, r.center().y),
                16.0,
                self.pal.text_hint,
            );
            inner.min.x += 24.0;
        }
        if !opt.multi {
            let mut out = TextResp::default();
            self.with_clip(inner.expand2(vec2(2.0, 0.0)), |ui| {
                out = ui.text_core(
                    key,
                    r.with_max_x(r.max.x - opt.right),
                    inner,
                    0.0,
                    value,
                    &opt,
                );
            });
            return out;
        }
        // 由外层滚动区先把整个框露出来，再让里层滚动区跟着光标走
        if self.focus == Some(key) && std::mem::take(&mut self.reveal) {
            self.reveal_in(r, 24.0);
        }
        let mut out = TextResp::default();
        let view = r.shrink2(vec2(2.0, 6.0));
        self.scoped(key, |ui| {
            ui.scroll_box("body", view, |ui, top| {
                let at =
                    Rect::from_min_max(pos2(inner.min.x, top.y + 2.0), inner.max - vec2(4.0, 0.0));
                let mut h = 0.0;
                out = ui.text_core_h(key, view, at, view.height(), value, &opt, &mut h);
                h + 4.0
            });
        });
        out
    }

    pub(super) fn text_core(
        &mut self,
        key: Id,
        hit: Rect,
        inner: Rect,
        page: f32,
        value: &mut String,
        opt: &TextOpt,
    ) -> TextResp {
        self.text_core_h(key, hit, inner, page, value, opt, &mut 0.0)
    }

    /// `hit` 是可点的范围，`inner` 是文字的左上角与宽度（单行时还决定中线）。
    #[allow(clippy::too_many_arguments)]
    fn text_core_h(
        &mut self,
        key: Id,
        hit: Rect,
        inner: Rect,
        page: f32,
        value: &mut String,
        opt: &TextOpt,
        height: &mut f32,
    ) -> TextResp {
        let f = font(14.0);
        let mut out = TextResp::default();
        let width = if opt.multi { inner.width() } else { WIDE };
        if !opt.enabled {
            let s = if value.is_empty() { opt.hint } else { value };
            if opt.multi {
                *height = self.paragraph(inner.min, s, f, self.pal.disabled, width);
            } else {
                let at = pos2(inner.min.x, inner.center().y);
                self.text(at, s, f, self.pal.disabled, inner.width());
            }
            return out;
        }

        if self.want_focus == Some(key) {
            self.want_focus = None;
            self.focus = Some(key);
            self.focus_ring = false;
        }
        if let Some(Remote::Text(s)) = self.take_remote(key, |r| matches!(r, Remote::Text(_))) {
            *value = s
                .chars()
                .filter(|c| (opt.accept)(*c) && (opt.multi || !c.is_control()))
                .collect();
            self.take_field(key);
            self.carets.remove(&key);
            out.changed = true;
        }
        let by_key = self.focus == Some(key);
        let resp = self.interact(key, hit, true);
        if resp.hovered || self.active == Some(key) {
            self.cursor = Cursor::Text;
        }
        let masked = opt.secret && !opt.reveal;
        // 遮住时一个字画成一个点
        let wide = |s: &str, at: usize| match masked {
            true => s[..at].chars().count(),
            false => to_wide(s, at),
        };
        let narrow = |s: &str, at: usize| match masked {
            true => s.char_indices().nth(at).map_or(s.len(), |c| c.0),
            false => from_wide(s, at),
        };
        let mut field = self.take_field(key);
        if resp.focused && field.is_none() {
            let mut e = Field::new(key, self.now);
            if by_key {
                e.select_all(value.len());
            } else {
                e.edit
                    .set(self.carets.get(&key).copied().unwrap_or(value.len()), false);
            }
            field = Some(e);
        }

        // 右键菜单：没在编辑时先选中整个框
        let ctx = id((key, "context"));
        if resp.right {
            if field.is_none() {
                self.focus = Some(key);
                self.focus_ring = false;
                let mut e = Field::new(key, self.now);
                e.select_all(value.len());
                field = Some(e);
            }
            let (a, b) = field.as_ref().map_or((0, 0), |f| f.edit.range());
            let at = self.input.mouse.unwrap_or(hit.min);
            let zh = self.zh;
            let item = |t: &str, icon, note, on| MenuItem::new(t).icon(icon).note(note).enabled(on);
            let items = vec![
                item(tr(zh, "剪切", "Cut"), Icon::Cut, "Ctrl X", a < b && !opt.secret),
                item(tr(zh, "复制", "Copy"), Icon::Copy, "Ctrl C", a < b && !opt.secret),
                item(tr(zh, "粘贴", "Paste"), Icon::Paste, "Ctrl V", true),
                MenuItem::separator(),
                item(
                    tr(zh, "全选", "Select all"),
                    Icon::Check,
                    "Ctrl A",
                    !value.is_empty(),
                ),
            ];
            self.open_popup(
                ctx,
                Rect::from_min_size(at, vec2(0.0, 0.0)),
                items,
                None,
                180.0,
            );
        }
        let picked = self.take_pick(ctx);

        if let Some(e) = &mut field {
            e.edit.fit(value);
            e.edit.private = opt.secret;
            if let Some(i) = picked {
                let vk = [CUT, COPY, PASTE, 0, ALL][i];
                self.input.keys.push(KeyPress {
                    vk,
                    ctrl: true,
                    ..Default::default()
                });
            }
            if self.focus == Some(key) && !self.popup_open() {
                self.edit_keys(e, inner, width, page, value, opt, &mut out);
            }
        }

        // 组字中的文字临时插在光标处一起排版
        let compose = match (&field, &self.input.compose) {
            (Some(e), Some(c)) if self.focus == Some(key) && !opt.secret => Some((e.edit.range(), c.clone())),
            _ => None,
        };
        let shown = match &compose {
            Some(((a, b), c)) => [&value[..*a], &c.text, &value[*b..]].concat(),
            None if masked => "•".repeat(value.chars().count()),
            None => value.clone(),
        };
        let Some(t) = self.g.layout(&shown, f, width, opt.multi) else {
            self.fields.extend(field);
            return out;
        };
        *height = t.h;
        let shift = field.as_ref().map_or(0.0, |e| e.shift);
        let origin = if opt.multi {
            inner.min
        } else {
            pos2(inner.min.x - shift, inner.center().y - t.h / 2.0)
        };

        if let (Some(e), Some(m), None) = (&mut field, self.input.mouse, &compose) {
            let to = narrow(value, t.hit((m - origin).to_pos2()));
            if resp.pressed {
                match self.input.clicks {
                    0 | 1 => e.edit.set(to, self.input.shift),
                    2 if !opt.secret => {
                        let (a, b) = word_at(value, to);
                        e.edit.set(a, false);
                        e.edit.set(b, true);
                    }
                    _ => e.select_all(value.len()),
                }
                e.touch(self.now);
            } else if self.active == Some(key) && self.input.clicks < 2 && e.edit.caret != to {
                e.edit.set(to, true);
                e.touch(self.now);
            }
        }

        let pal = self.pal;
        if shown.is_empty() {
            let at = pos2(inner.min.x, origin.y);
            if opt.multi {
                self.paragraph(at, opt.hint, f, pal.text_hint, width);
            } else {
                let c = pos2(at.x, inner.center().y);
                self.text(c, opt.hint, f, pal.text_hint, inner.width());
            }
        }
        if let Some(e) = &mut field {
            let (a, b) = e.edit.range();
            if compose.is_none() && a < b {
                for q in t.range(wide(value, a), wide(value, b)) {
                    // 空行也要看得出被选中
                    let q = q.with_max_x(q.max.x.max(q.min.x + 4.0));
                    self.fill(q.translate(origin.to_vec2()), 0.0, pal.accent_soft);
                }
            }
            let at = match &compose {
                Some(((a, _), c)) => {
                    let from = to_wide(value, *a);
                    for q in t.range(from, from + c.text.encode_utf16().count()) {
                        let q = q.translate(origin.to_vec2());
                        let line = Rect::from_min_max(pos2(q.min.x, q.max.y - 1.0), q.max);
                        self.fill(line, 0.0, pal.text_muted);
                    }
                    from + c.caret
                }
                None => wide(value, e.edit.caret),
            };
            let (c, h) = t.caret(at);
            let mut c = c + origin.to_vec2();
            if e.reveal || compose.is_some() {
                e.reveal = false;
                if opt.multi {
                    let caret = Rect::from_min_size(c, vec2(1.0, h));
                    self.reveal_in(caret, 4.0);
                } else {
                    let room = inner.width() - 2.0;
                    let x = c.x - origin.x;
                    let new = shift
                        .clamp((x - room).max(0.0), x.max(0.0))
                        .min((t.w - room).max(0.0));
                    if new != shift {
                        e.shift = new;
                        c.x += shift - new;
                        self.redo();
                    }
                }
            }
            if self.focus == Some(key) {
                let caret = Rect::from_min_size(c, vec2(1.5, h));
                self.ime_at = (!opt.secret).then_some(caret);
                let on =
                    self.now.saturating_duration_since(e.since).as_millis() / BLINK.as_millis();
                if on % 2 == 0 || compose.is_some() {
                    self.fill(caret, 0.0, pal.accent);
                }
                self.wake_after(BLINK);
            }
            self.carets.insert(key, e.edit.caret);
        }
        self.draw(&t, origin, pal.text);
        out.focused = self.focus == Some(key);
        self.fields.extend(field);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn edit_keys(
        &mut self,
        e: &mut Field,
        inner: Rect,
        width: f32,
        page: f32,
        s: &mut String,
        opt: &TextOpt,
        out: &mut TextResp,
    ) {
        for k in std::mem::take(&mut self.input.keys) {
            let before = (e.edit.caret, e.edit.anchor, s.len());
            let mut changed = false;
            let sel = e.edit.range();
            let caret = e.edit.caret;
            let mut goal = None;
            match (k.vk, k.ch) {
                (_, Some(c)) if (opt.accept)(c) && (!k.ctrl || k.alt) => {
                    if s.chars().count() < opt.max || sel.0 < sel.1 {
                        e.edit.insert(s, c.encode_utf8(&mut [0; 4]), true);
                        changed = true;
                    }
                }
                (_, Some(_)) => {}
                (vk::LEFT, _) => {
                    let to = match (k.ctrl, k.shift, sel.0 < sel.1) {
                        (true, ..) => word_left(s, caret),
                        (_, false, true) => sel.0,
                        _ => prev(s, caret),
                    };
                    e.edit.set(to, k.shift);
                }
                (vk::RIGHT, _) => {
                    let to = match (k.ctrl, k.shift, sel.0 < sel.1) {
                        (true, ..) => word_right(s, caret),
                        (_, false, true) => sel.1,
                        _ => next(s, caret),
                    };
                    e.edit.set(to, k.shift);
                }
                (vk::UP | vk::DOWN | vk::PRIOR | vk::NEXT, _) if opt.multi => {
                    let rows = if matches!(k.vk, vk::PRIOR | vk::NEXT) {
                        (page / 20.0 - 1.0).max(1.0)
                    } else {
                        1.0
                    };
                    let down = matches!(k.vk, vk::DOWN | vk::NEXT);
                    if let Some(t) = self.g.layout(s, font(14.0), width, true) {
                        let (p, h) = t.caret(to_wide(s, caret));
                        let x = e.goal.unwrap_or(p.x);
                        let y = p.y + h / 2.0 + if down { h * rows } else { -h * rows };
                        let to = if y < 0.0 {
                            0
                        } else if y > t.h {
                            s.len()
                        } else {
                            line_hit(&t, s, pos2(x, y))
                        };
                        e.edit.set(to, k.shift);
                        goal = Some(x);
                    }
                }
                (vk::HOME | vk::END, _) => {
                    let end = k.vk == vk::END;
                    let edge = if end { s.len() } else { 0 };
                    let lines = opt.multi.then(|| self.g.layout(s, font(14.0), width, true));
                    let to = match lines.flatten() {
                        Some(t) if !k.ctrl => {
                            let (p, h) = t.caret(to_wide(s, caret));
                            let x = if end { WIDE } else { 0.0 };
                            line_hit(&t, s, pos2(x, p.y + h / 2.0))
                        }
                        _ => edge,
                    };
                    e.edit.set(to, k.shift);
                }
                (vk::BACK | vk::DELETE, _) => {
                    let del = k.vk == vk::DELETE;
                    let r = match (sel.0 < sel.1, del, k.ctrl) {
                        (true, ..) => sel,
                        (_, true, true) => (caret, word_right(s, caret)),
                        (_, true, false) => (caret, next(s, caret)),
                        (_, false, true) => (word_left(s, caret), caret),
                        (_, false, false) => (prev(s, caret), caret),
                    };
                    e.edit.splice(s, r, "", false);
                    changed = before.2 != s.len();
                }
                (vk::RETURN, _) if opt.multi && !k.ctrl => {
                    e.edit.insert(s, "\n", false);
                    changed = true;
                }
                (vk::RETURN, _) if !opt.multi => {
                    out.submitted = true;
                    self.focus = None;
                }
                (ALL, _) if k.ctrl => {
                    e.select_all(s.len());
                    e.edit.typing = false;
                }
                (COPY | CUT, _) if k.ctrl && opt.secret => {}
                (COPY | CUT, _) if k.ctrl && !k.shift => {
                    let copied = sel.0 < sel.1 && (self.clipboard.1)(&s[sel.0..sel.1]);
                    if copied && k.vk == CUT {
                        e.edit.splice(s, sel, "", false);
                        changed = true;
                    }
                }
                (PASTE, _) if k.ctrl => {
                    let mut t = (self.clipboard.0)()
                        .unwrap_or_default()
                        .replace("\r\n", "\n");
                    if !opt.multi {
                        t = t.trim().replace('\n', " ");
                    }
                    t.retain(opt.accept);
                    let room = opt.max.saturating_sub(s.chars().count());
                    if let Some((at, _)) = t.char_indices().nth(room) {
                        t.truncate(at);
                    }
                    if !t.is_empty() {
                        e.edit.insert(s, &t, false);
                        changed = true;
                    }
                }
                (0x5A | 0x59, _) if k.ctrl => {
                    e.edit.step(s, k.vk == 0x59 || k.shift);
                    changed = true;
                }
                // 其余按键留给外层；裸字母键由随后的字符负责
                _ => {
                    self.input.keys.push(k);
                    continue;
                }
            }
            out.changed |= changed;
            e.goal = goal;
            if changed || before != (e.edit.caret, e.edit.anchor, s.len()) {
                e.touch(self.now);
            }
        }
        let _ = inner;
    }
}

impl Field {
    fn touch(&mut self, now: Instant) {
        self.since = now;
        self.reveal = true;
    }
}

/// 某一视觉行内离 `p` 最近的光标位置，不会落到下一行开头。
fn line_hit(t: &super::gfx::Text, s: &str, p: Pos2) -> usize {
    let at = from_wide(s, t.hit(p));
    if at > 0 && t.caret(to_wide(s, at)).0.y > p.y {
        prev(s, at)
    } else {
        at
    }
}

#[cfg(test)]
mod tests {
    use super::super::ui::testing::{click, press, ui};
    use super::*;

    #[test]
    fn steps_never_split_a_visible_character() {
        let s = "a中👨\u{200D}👩\r\ne\u{301}";
        let mut at = 0;
        let mut stops = vec![0];
        while at < s.len() {
            at = next(s, at);
            stops.push(at);
        }
        assert_eq!(stops.len(), 6, "{stops:?}");
        let mut back = vec![s.len()];
        while at > 0 {
            at = prev(s, at);
            back.push(at);
        }
        back.reverse();
        assert_eq!(stops, back);
    }

    #[test]
    fn wide_offsets_round_trip() {
        let s = "a中𝄞b";
        for (i, _) in s.char_indices().chain([(s.len(), ' ')]) {
            assert_eq!(from_wide(s, to_wide(s, i)), i);
        }
    }

    #[test]
    fn words_split_on_class_changes() {
        let s = "foo_1 bar,  baz";
        assert_eq!(word_right(s, 0), 6);
        assert_eq!(word_right(s, 6), 9);
        assert_eq!(word_left(s, s.len()), 12);
        assert_eq!(word_left(s, 12), 9);
        assert_eq!(word_at(s, 7), (6, 9));
    }

    fn key(u: &mut Ui, vk: u16, ctrl: bool, shift: bool) {
        u.input.keys.push(KeyPress {
            vk,
            ctrl,
            shift,
            ..Default::default()
        });
    }

    #[test]
    fn typing_selecting_and_undo() {
        let mut u = ui();
        let mut s = String::from("你好");
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(300.0, 32.0));
        let mut out = TextResp::default();
        let mut f = |u: &mut Ui| {
            let o = u.text_box("t", r, &mut s, TextOpt::default());
            out.changed |= o.changed;
            out.submitted |= o.submitted;
        };
        click(&mut u, pos2(250.0, 26.0), &mut f);
        assert!(u.is_editing());
        u.input.type_text("世界𝄞");
        key(&mut u, vk::BACK, false, false);
        key(&mut u, vk::LEFT, false, true);
        u.input.type_text("!");
        u.frame((800, 600), 1.0, &mut f).unwrap();
        key(&mut u, b'Z' as u16, true, false);
        key(&mut u, b'Z' as u16, true, false);
        key(&mut u, b'Y' as u16, true, false);
        press(&mut u, vk::RETURN, &mut f);
        assert!(!u.is_editing());
        assert!(out.changed && out.submitted);
        assert_eq!(s, "你好世界");
    }

    #[test]
    fn secrets_edit_like_text_but_cannot_be_copied_or_undone() {
        let mut u = ui();
        u.acc.on = true;
        u.clipboard = (|| Some("345678".into()), |_| panic!("不能复制"));
        let mut s = String::new();
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(300.0, 32.0));
        let mut f = |u: &mut Ui| {
            let opt = TextOpt {
                secret: true,
                max: 6,
                ..Default::default()
            };
            u.text_box("t", r, &mut s, opt);
        };
        click(&mut u, pos2(50.0, 26.0), &mut f);
        u.input.type_text("中2x");
        key(&mut u, vk::BACK, false, false);
        key(&mut u, vk::HOME, false, false);
        u.input.type_text("1");
        key(&mut u, vk::END, false, false);
        key(&mut u, PASTE, true, false);
        u.input.type_text("9");
        key(&mut u, ALL, true, false);
        key(&mut u, COPY, true, false);
        key(&mut u, b'Z' as u16, true, false);
        u.frame((800, 600), 1.0, &mut f).unwrap();
        assert!(u.ime_rect().is_none());
        assert!(u.tree().nodes.iter().any(|n| n.secret && n.value.as_deref() == Some("")));
        assert_eq!(s, "1中2345", "最多 6 个字");
    }

    #[test]
    fn multiline_moves_by_visual_line() {
        let mut u = ui();
        let mut s = String::from("abc\ndefgh\ni");
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(300.0, 120.0));
        let mut f = |u: &mut Ui| {
            let opt = TextOpt {
                multi: true,
                ..Default::default()
            };
            u.text_box("t", r, &mut s, opt);
        };
        click(&mut u, pos2(250.0, 22.0), &mut f);
        // 第一行行尾 → 第二行同列 → 行尾 → 回车
        key(&mut u, vk::DOWN, false, false);
        u.input.type_text("X");
        key(&mut u, vk::END, false, false);
        u.input.type_text("Y");
        key(&mut u, vk::RETURN, false, false);
        key(&mut u, vk::HOME, true, false);
        u.input.type_text("Z");
        u.frame((800, 600), 1.0, &mut f).unwrap();
        assert!(s.starts_with("Zabc\ndef"), "{s:?}");
        assert!(s.contains("X") && s.contains("ghY\n\ni"), "{s:?}");
    }

    #[test]
    fn compose_text_is_not_committed_until_confirmed() {
        let mut u = ui();
        let mut s = String::new();
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(300.0, 32.0));
        let mut f = |u: &mut Ui| {
            u.text_box("t", r, &mut s, TextOpt::default());
        };
        click(&mut u, pos2(50.0, 26.0), &mut f);
        u.input.compose = Some(super::super::ui::Compose {
            text: "ni hao".into(),
            caret: 6,
        });
        u.frame((800, 600), 1.0, &mut f).unwrap();
        let at = u.ime_rect().unwrap();
        assert!(at.min.x > 40.0, "候选窗应跟着组字光标：{at:?}");
        u.input.compose = None;
        u.input.type_text("你好");
        u.frame((800, 600), 1.0, &mut f).unwrap();
        assert_eq!(s, "你好");
    }
}
