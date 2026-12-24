//! 由基础控件拼成的常用部件：数字框、按键框、键帽、勾选、提示条等。

use std::hash::Hash;

use ecolor::Color32;
use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::access::{Remote, Role};
use super::apps::Pic;
use super::gfx::{font, strong};
use super::icons::Icon;
use super::text::{Field, TextOpt};
use super::theme::mix;
use super::tr;
use super::ui::{id, vk, Id, Look, MenuItem, Resp, Ui, CTRL_H, CTRL_RADIUS, SMALL_RADIUS};
use super::validate::{split_keys, KeyPart};
use crate::keys::{all_selectable_keys, InputKey};

const CAP_H: f32 = 22.0;
const CAP_GAP: f32 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Note {
    Info,
    Success,
    Warning,
    Error,
}

impl Ui {
    /// 数字框，右端贴在 `right`；`right` 随之左移。
    pub fn number(
        &mut self,
        key: &str,
        right: &mut Pos2,
        value: &mut u32,
        max: u32,
        unit: &str,
    ) -> bool {
        let mut v = *value as i64;
        let changed = self.integer(key, right, &mut v, (0, max as i64), unit);
        *value = v as u32;
        changed
    }

    fn integer_width(&mut self, (lo, hi): (i64, i64), unit: &str) -> f32 {
        let widest = [lo, hi].map(|v| self.g.text_width(&format!("{v}{unit}"), font(14.0)));
        (widest[0].max(widest[1]) + 56.0).max(88.0).ceil()
    }

    /// 带范围的整数框。输入的值随打随生效，按 Esc 恢复原值。
    pub fn integer(
        &mut self,
        key: &str,
        right: &mut Pos2,
        value: &mut i64,
        (lo, hi): (i64, i64),
        unit: &str,
    ) -> bool {
        let w = self.integer_width((lo, hi), unit);
        let r = Rect::from_min_size(pos2(right.x - w, right.y - CTRL_H / 2.0), vec2(w, CTRL_H));
        right.x -= w + 12.0;
        let before = *value;
        let name = self.named(key);
        let key = self.key(("number", key));
        if let Some(Remote::Text(s)) = self.take_remote(key, |r| matches!(r, Remote::Text(_))) {
            let s = s.trim().trim_end_matches(unit.trim()).trim();
            *value = s.parse().map_or(*value, |v: i64| v.clamp(lo, hi));
            self.take_field(key);
        }

        // 上下步进先于整框登记，点在它们上面时不进入编辑
        let mut steps = Vec::new();
        for (i, (ic, d)) in [(Icon::ChevronUp, 1), (Icon::ChevronDown, -1)]
            .into_iter()
            .enumerate()
        {
            let at = pos2(r.max.x - 26.0, r.min.y + 2.0 + 14.0 * i as f32);
            let b = Rect::from_min_size(at, vec2(24.0, 14.0));
            let s = self.interact(id((key, i)), b, false);
            let t = if d > 0 { tr(self.zh, "增加", "Increase") } else { tr(self.zh, "减少", "Decrease") };
            self.acc.set(s.id, |n| n.name = t.to_owned());
            if s.clicked {
                *value = (*value + d).clamp(lo, hi);
                self.take_field(key);
            }
            steps.push((s, b, ic));
        }

        let body = r.with_max_x(r.max.x - 27.0);
        let editing = self.focus == Some(key);
        let hot = self.pointer_in(body);
        self.paint_field(r, key, hot, editing);
        for (s, b, ic) in steps {
            let h = self.hover(&s);
            self.fill(b, 4.0, mix(Color32::TRANSPARENT, self.pal.press, h));
            self.icon(
                ic,
                b.center(),
                11.0,
                mix(self.pal.text_hint, self.pal.text, h),
            );
        }

        let inner = body.shrink2(vec2(12.0, 0.0));
        let mut field = self.take_field(key);
        if editing && field.is_none() {
            let mut f = Field::new(key, self.now);
            let text = value.to_string();
            f.select_all(text.len());
            f.draft = Some((text, *value));
            field = Some(f);
        }
        let Some(mut f) = field.filter(|_| editing) else {
            // 焦点不在这里：只画，并登记一次点击
            let resp = self.interact(key, body, true);
            if resp.focused {
                self.redo();
            }
            let s = format!("{value}{unit}");
            self.text(
                pos2(inner.min.x, r.center().y),
                &s,
                font(14.0),
                self.pal.text,
                w - 40.0,
            );
            self.describe_edit(key, name, &value.to_string());
            return *value != before;
        };
        let (mut text, orig) = f.draft.take().unwrap_or((value.to_string(), *value));
        self.fields.push(f);
        while self.input.take_if(|k| k.vk == vk::UP).is_some() {
            *value = (*value + 1).min(hi);
            text = value.to_string();
        }
        while self.input.take_if(|k| k.vk == vk::DOWN).is_some() {
            *value = (*value - 1).max(lo);
            text = value.to_string();
        }
        let opt = TextOpt {
            accept: |c| c.is_ascii_digit() || c == '-',
            ..Default::default()
        };
        let mark = self.acc.mark();
        let out = self.with_clip(body, |ui| {
            ui.text_core(key, body, inner, 0.0, &mut text, &opt)
        });
        self.acc.drop_text(mark);
        self.describe_edit(key, name, &text);
        // 数字框不需要输入法
        self.ime_at = None;
        if out.changed {
            if let Ok(v) = text.parse::<i64>() {
                *value = v.clamp(lo, hi);
            }
        }
        if !out.submitted && self.input.take_if(|k| k.vk == vk::ESCAPE).is_some() {
            *value = orig;
            self.blur();
        }
        if let Some(f) = self.fields.iter_mut().find(|f| f.owner == key) {
            f.draft = Some((text, orig));
        }
        *value != before
    }

    // ------------------------------------------------------------ 按键

    fn part_width(&mut self, p: &KeyPart) -> f32 {
        match p {
            KeyPart::Cap(s) => (self.g.text_width(s, font(11.0)) + 14.0).max(CAP_H).ceil(),
            KeyPart::Then => 12.0,
            KeyPart::Note(s) => (self.g.text_width(s, font(11.0)) + 4.0).ceil(),
        }
    }

    pub fn keycaps_width(&mut self, summary: &str) -> f32 {
        let parts = split_keys(summary);
        let n = parts.len().saturating_sub(1) as f32;
        parts.iter().map(|p| self.part_width(p)).sum::<f32>() + n * CAP_GAP
    }

    /// 从 `left` 起、以 `left.y` 为中线的一组键帽。
    pub fn keycaps(&mut self, left: Pos2, summary: &str, enabled: bool) {
        let pal = self.pal;
        let dim = if enabled { 1.0 } else { 0.55 };
        let mut x = left.x;
        for p in split_keys(summary) {
            let w = self.part_width(&p);
            let r = Rect::from_min_size(pos2(x, left.y - CAP_H / 2.0), vec2(w, CAP_H));
            match &p {
                KeyPart::Cap(s) => {
                    let face = r.with_max_y(r.max.y - 2.0);
                    self.fill(r, 5.0, pal.key_side.gamma_multiply(dim));
                    self.fill(face, 5.0, pal.raised);
                    self.stroke(face, 5.0, 1.0, pal.border);
                    let fg = if enabled { pal.text } else { pal.text_hint };
                    self.text_center(face.center(), s, font(11.0), fg);
                }
                KeyPart::Then => self.icon(Icon::ChevronRight, r.center(), 12.0, pal.text_hint),
                KeyPart::Note(s) => {
                    self.text(pos2(r.min.x + 2.0, left.y), s, font(11.0), pal.text_hint, w);
                }
            }
            x += w + CAP_GAP;
        }
    }

    /// 按键捕获框：平时显示键帽，监听时显示提示并描边。
    pub fn key_field(
        &mut self,
        key: &str,
        r: Rect,
        summary: &str,
        hint: &str,
        listening: Option<&str>,
    ) -> Resp {
        let resp = self.interact(self.key(("key", key)), r, true);
        self.paint_field(r, resp.id, resp.hovered, listening.is_some());
        let name = self.named(hint);
        self.acc.set(resp.id, |n| {
            n.name = name;
            n.value = Some(listening.unwrap_or(summary).to_owned());
        });
        let left = pos2(r.min.x + 12.0, r.center().y);
        let w = r.width() - 24.0;
        if let Some(l) = listening {
            self.text(left, l, font(14.0), self.pal.accent, w);
        } else if summary.is_empty() {
            self.text(left, hint, font(14.0), self.pal.text_hint, w);
        } else {
            self.with_clip(r.shrink(2.0), |ui| ui.keycaps(left, summary, true));
        }
        self.ring(&resp, r, CTRL_RADIUS);
        resp
    }

    // ------------------------------------------------------------ 勾选与单选

    /// 左端中点在 `left` 的勾选框；返回 (是否改变, 占用宽度)。
    pub fn checkbox_width(&mut self, label: &str) -> f32 {
        self.g.text_width(label, font(14.0)) + 28.0
    }

    pub fn checkbox(&mut self, left: Pos2, on: &mut bool, label: &str) -> (bool, f32) {
        let tw = self.g.text_width(label, font(14.0)) + 10.0;
        let r = Rect::from_min_size(pos2(left.x, left.y - CTRL_H / 2.0), vec2(18.0 + tw, CTRL_H));
        let resp = self.interact(self.key(("check", label)), r, true);
        if resp.clicked {
            *on = !*on;
        }
        self.acc.set(resp.id, |n| {
            n.role = Role::CheckBox;
            n.name = label.to_owned();
            n.toggled = Some(*on);
        });
        let b = Rect::from_center_size(pos2(r.min.x + 9.0, r.center().y), Vec2::splat(18.0));
        let h = self.hover(&resp);
        let t = self.anim_bool(id((resp.id, "on")), *on);
        let pal = self.pal;
        let fill = mix(pal.accent_fill, pal.accent_fill_hover, h);
        self.fill(b, 5.0, mix(mix(pal.field, pal.field_hover, h), fill, t));
        self.stroke(b, 5.0, 1.0, mix(pal.control_border, fill, t));
        if t > 0.0 {
            self.icon(
                Icon::Check,
                b.center(),
                12.0,
                Color32::WHITE.gamma_multiply(t),
            );
        }
        self.ring(&resp, b, 5.0);
        self.text(
            pos2(r.min.x + 28.0, left.y),
            label,
            font(14.0),
            pal.text,
            tw,
        );
        (resp.clicked, 28.0 + tw)
    }

    /// 整行可点的单选项；有 `desc` 时分两行。
    pub fn radio<T: PartialEq + Copy>(
        &mut self,
        r: Rect,
        value: &mut T,
        option: T,
        label: &str,
        desc: &str,
    ) -> bool {
        let resp = self.interact(self.key(("radio", label)), r, true);
        let on = *value == option;
        self.acc.set(resp.id, |n| {
            n.role = Role::Radio;
            n.name = label.to_owned();
            n.selected = Some(on || resp.clicked);
        });
        let h = self.hover(&resp);
        let pal = self.pal;
        self.fill(r, CTRL_RADIUS, mix(Color32::TRANSPARENT, pal.hover, h));
        let c = pos2(r.min.x + 17.0, r.center().y);
        if on {
            self.circle(c, 9.0, pal.accent_fill);
            self.circle(c, 3.5, Color32::WHITE);
        } else {
            let b = Rect::from_center_size(c, Vec2::splat(18.0));
            self.circle(c, 9.0, pal.field);
            self.stroke(b, 9.0, 1.0, pal.control_border);
        }
        let (x, w) = (r.min.x + 36.0, r.width() - 44.0);
        let dy = if desc.is_empty() { 0.0 } else { 9.0 };
        self.text(pos2(x, c.y - dy), label, font(14.0), pal.text, w);
        if !desc.is_empty() {
            self.text(pos2(x, c.y + 10.0), desc, font(12.0), pal.text_hint, w);
        }
        self.ring(&resp, r.shrink(3.0), CTRL_RADIUS - 3.0);
        if resp.clicked && !on {
            *value = option;
            return true;
        }
        false
    }

    pub fn chip_width(&mut self, label: &str) -> f32 {
        (self.g.text_width(label, font(12.0)) + 20.0)
            .max(36.0)
            .ceil()
    }

    /// 可切换的小片，左上角在 `at`。
    pub fn chip(&mut self, key: &str, at: Pos2, label: &str, on: bool) -> bool {
        let r = Rect::from_min_size(at, vec2(self.chip_width(label), 28.0));
        let resp = self.interact(self.key(("chip", key)), r, true);
        self.acc.set(resp.id, |n| {
            n.role = Role::CheckBox;
            n.name = label.to_owned();
            n.toggled = Some(on);
        });
        let h = self.hover(&resp);
        let pal = self.pal;
        let fg = if on {
            self.fill(r, SMALL_RADIUS, pal.accent_soft);
            self.stroke(r, SMALL_RADIUS, 1.0, pal.accent.gamma_multiply(0.55));
            pal.accent
        } else {
            self.fill(r, SMALL_RADIUS, mix(pal.field, pal.field_hover, h));
            mix(pal.text_muted, pal.text, h)
        };
        self.text_center(r.center(), label, font(12.0), fg);
        self.ring(&resp, r, SMALL_RADIUS);
        resp.clicked
    }

    /// 自动折行的一组小片。返回 (被点的下标, 高度)。
    pub fn chips(
        &mut self,
        key: &str,
        at: Pos2,
        w: f32,
        items: &[(&str, bool)],
    ) -> (Option<usize>, f32) {
        let mut hit = None;
        let mut p = at;
        for (i, (label, on)) in items.iter().enumerate() {
            let cw = self.chip_width(label);
            if p.x > at.x && p.x + cw > at.x + w {
                p = pos2(at.x, p.y + 34.0);
            }
            if self.chip(&format!("{key}{i}"), p, label, *on) {
                hit = Some(i);
            }
            p.x += cw + 6.0;
        }
        (hit, p.y + 28.0 - at.y)
    }

    // ------------------------------------------------------------ 说明与状态

    pub fn hint(&mut self, at: Pos2, w: f32, s: &str) -> f32 {
        self.paragraph(at, s, font(12.0), self.pal.text_hint, w)
    }

    /// 字段上方的小标题，返回高度（含与控件的间距）。
    pub fn label(&mut self, at: Pos2, s: &str) -> f32 {
        self.name_next(s);
        self.paragraph(at, s, font(13.0), self.pal.text_muted, 600.0) + 6.0
    }

    pub fn banner_height(&mut self, w: f32, s: &str) -> f32 {
        self.g
            .layout(s, font(13.0), w - 52.0, true)
            .map_or(0.0, |t| t.h + 20.0)
    }

    /// 带底色的提示条，返回高度。
    pub fn banner(&mut self, at: Pos2, w: f32, note: Note, s: &str) -> f32 {
        let pal = self.pal;
        let (icon, tint, bg) = match note {
            Note::Info => (Icon::Info, pal.text_muted, pal.field),
            Note::Success => (Icon::Success, pal.success, pal.field),
            Note::Warning => (Icon::Warning, pal.warning, pal.warning_soft),
            Note::Error => (Icon::Error, pal.danger, pal.danger_soft),
        };
        let Some(t) = self.g.layout(s, font(13.0), w - 52.0, true) else {
            return 0.0;
        };
        let r = Rect::from_min_size(at, vec2(w, t.h + 20.0));
        self.fill(r, CTRL_RADIUS, bg);
        self.icon(icon, pos2(r.min.x + 20.0, r.min.y + 10.0 + 8.5), 16.0, tint);
        self.draw(&t, r.min + vec2(38.0, 10.0), pal.text);
        r.height()
    }

    /// 居中的空状态，返回是否点了按钮。
    pub fn empty(
        &mut self,
        c: Pos2,
        ic: Icon,
        title: &str,
        desc: &str,
        action: Option<&str>,
    ) -> bool {
        let pal = self.pal;
        self.icon(ic, c - vec2(0.0, 44.0), 32.0, pal.text_hint);
        self.text_center(c, title, strong(16.0), pal.text);
        self.text_center(c + vec2(0.0, 24.0), desc, font(13.0), pal.text_muted);
        let Some(a) = action else { return false };
        let w = self.button_width(a, true);
        let r = Rect::from_center_size(c + vec2(0.0, 64.0), vec2(w, CTRL_H));
        self.button_in(r, a, Look::Primary, Some(Icon::Plus))
    }

    /// 小标签，右端中点在 `right`；返回宽度。
    pub fn badge(&mut self, right: Pos2, label: &str, danger: bool) -> f32 {
        let pal = self.pal;
        let w = (self.g.text_width(label, font(11.0)) + 14.0).ceil();
        let r = Rect::from_min_size(pos2(right.x - w, right.y - 10.0), vec2(w, 20.0));
        let (bg, fg) = if danger {
            (pal.danger_soft, pal.danger)
        } else {
            (pal.field, pal.text_muted)
        };
        self.fill(r, SMALL_RADIUS, bg);
        self.text_center(r.center(), label, font(11.0), fg);
        w
    }

    /// 不可用时只画、不响应的图标按钮。
    pub fn tool(&mut self, key: &str, r: Rect, ic: Icon, enabled: bool, tip: &str) -> bool {
        if !enabled {
            self.icon(ic, r.center(), 18.0, self.pal.disabled);
            self.ghost(self.key(("icon", key)), Role::Button, r, tip);
            return false;
        }
        self.icon_button(key, r, ic, false, tip).clicked
    }
}

impl Ui {
    fn describe_edit(&mut self, key: Id, name: String, value: &str) {
        self.acc.set(key, |n| {
            n.role = Role::Edit;
            n.name = name;
            n.value = Some(value.to_owned());
        });
    }

    // ------------------------------------------------------------ 成组排布

    /// 页眉：标题与说明，返回正文起点的 y。右侧 `reserve` 留给按钮。
    pub fn header(&mut self, area: Rect, title: &str, desc: &str, reserve: f32) -> f32 {
        let h = self.title(area.min, title);
        let at = area.min + vec2(0.0, h + 11.0);
        let w = (area.width() - reserve - 16.0).max(80.0);
        self.text(at, desc, font(13.0), self.pal.text_muted, w);
        area.min.y + 70.0
    }

    /// 页面底部的保存条。`Some(true)` 保存，`Some(false)` 放弃。
    pub fn save_bar(&mut self, r: Rect, save: &str) -> Option<bool> {
        let zh = self.zh;
        if !self.mute {
            self.g.hline(r.min.x, r.max.x, r.min.y, self.pal.divider);
        }
        let cy = r.min.y + 28.0;
        let t = tr(zh, "有未保存的更改", "Unsaved changes");
        self.text(pos2(r.min.x, cy), t, font(12.0), self.pal.text_muted, 200.0);
        let mut right = pos2(r.max.x, cy);
        let mut out = None;
        if self.button(&mut right, save, Look::Primary, None) {
            out = Some(true);
        }
        let t = tr(zh, "放弃更改", "Discard");
        if self.button(&mut right, t, Look::Secondary, None) {
            out = Some(false);
        }
        out
    }

    /// 对话框底部右对齐的“取消 / 确定”，以 `at` 为左上角。
    pub fn footer(&mut self, at: Pos2, w: f32, ok: &str, look: Look) -> Option<bool> {
        let mut right = at + vec2(w, CTRL_H / 2.0);
        let mut out = None;
        if self.button(&mut right, ok, look, None) {
            out = Some(true);
        }
        let t = tr(self.zh, "取消", "Cancel");
        if self.button(&mut right, t, Look::Secondary, None) {
            out = Some(false);
        }
        out
    }

    /// 外观像下拉框的按钮，点开什么由调用方决定。
    pub fn drop_button(&mut self, key: &str, r: Rect, label: &str) -> Resp {
        let resp = self.interact(self.key(("drop", key)), r, true);
        let open = self.is_open(resp.id);
        let name = self.named(label);
        self.acc.set(resp.id, |n| {
            n.role = Role::Combo;
            n.name = name;
            n.value = Some(label.to_owned());
            n.expanded = Some(open);
        });
        self.paint_field(r, resp.id, resp.hovered || open, false);
        let cy = r.center().y;
        let c = self.pal.text;
        self.text(
            pos2(r.min.x + 12.0, cy),
            label,
            font(14.0),
            c,
            r.width() - 40.0,
        );
        let c = self.pal.text_muted;
        self.icon(Icon::ChevronDown, pos2(r.max.x - 16.0, cy), 14.0, c);
        self.ring(&resp, r, CTRL_RADIUS);
        resp
    }

    /// 从完整按键表里选（键盘上没有这个键时）。
    pub fn key_picker(
        &mut self,
        key: &str,
        r: Rect,
        label: &str,
        value: &mut Option<InputKey>,
    ) -> bool {
        let resp = self.drop_button(key, r, label);
        let now = *value;
        let checked = resp
            .clicked
            .then(|| all_selectable_keys().iter().position(|k| Some(*k) == now))
            .flatten();
        let items = || {
            all_selectable_keys()
                .iter()
                .map(|k| MenuItem::new(k.display_name()))
                .collect()
        };
        let Some(i) = self.menu(&resp, r, items, checked, 208.0) else {
            return false;
        };
        *value = all_selectable_keys().get(i).copied();
        *value != now
    }

    /// 左端中点在 `left` 的整数框；`left` 随之右移。
    pub fn int<T: Copy + TryInto<i64> + TryFrom<i64>>(
        &mut self,
        key: &str,
        left: &mut Pos2,
        value: &mut T,
        range: (i64, i64),
        unit: &str,
    ) -> bool {
        let mut v = (*value).try_into().unwrap_or(range.0);
        let w = self.integer_width(range, unit);
        let changed = self.integer(key, &mut (*left + vec2(w, 0.0)), &mut v, range, unit);
        left.x += w + 12.0;
        if let Ok(v) = T::try_from(v) {
            *value = v;
        }
        changed
    }

    /// 前面带说明的整数框。
    pub fn labeled_int<T: Copy + TryInto<i64> + TryFrom<i64>>(
        &mut self,
        label: &str,
        left: &mut Pos2,
        value: &mut T,
        range: (i64, i64),
        unit: &str,
    ) -> bool {
        left.x += self.text(*left, label, font(12.0), self.pal.text_muted, 120.0) + 8.0;
        self.name_next(label);
        self.int(label, left, value, range, unit)
    }

    /// 右端是数字框、左边是滑杆的百分比。
    pub fn percent(&mut self, key: &str, mut right: Pos2, value: &mut u8) {
        let mut v = *value as u32;
        self.number(key, &mut right, &mut v, 100, " %");
        let r = Rect::from_min_size(pos2(right.x - 144.0, right.y - 12.0), vec2(144.0, 24.0));
        let mut f = v as f32;
        if self.slider(key, r, &mut f, 0.0, 100.0, 1.0) {
            v = f.round() as u32;
        }
        *value = v.min(100) as u8;
    }

    /// 列表里的一项，占据 `r`；有 `sub` 时分两行。
    pub fn list_item(
        &mut self,
        key: impl Hash,
        r: Rect,
        pic: Option<Pic>,
        text: &str,
        sub: &str,
        on: bool,
    ) -> Resp {
        let resp = self.interact(self.key(("item", key)), r, true);
        self.acc.set(resp.id, |n| {
            n.role = Role::ListItem;
            n.name = text.to_owned();
            n.help = sub.to_owned();
            n.selected = Some(on);
        });
        let h = self.hover(&resp);
        let pal = self.pal;
        let bg = if on {
            pal.selected
        } else {
            mix(Color32::TRANSPARENT, pal.hover, h)
        };
        self.fill(r, CTRL_RADIUS, bg);
        let mut x = r.min.x + 12.0;
        let cy = r.center().y;
        if let Some(p) = pic {
            let c = if on { pal.accent } else { pal.text_muted };
            // 两行的项放得下大一些的图标
            let size = if sub.is_empty() { 20.0 } else { 24.0 };
            self.pic(p, pos2(x + size / 2.0 - 2.0, cy), size, c);
            x += size + 8.0;
        }
        let w = r.max.x - 12.0 - x;
        let dy = if sub.is_empty() { 0.0 } else { 9.0 };
        self.text(pos2(x, cy - dy), text, font(14.0), pal.text, w);
        if !sub.is_empty() {
            self.text(pos2(x, cy + 10.0), sub, font(12.0), pal.text_hint, w);
        }
        self.ring(&resp, r.shrink(3.0), CTRL_RADIUS - 3.0);
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::super::ui::testing::{click, press, ui};
    use super::*;

    #[test]
    fn integer_takes_negative_values_and_escape_restores() {
        let mut u = ui();
        let mut v = 5;
        let mut f = |u: &mut Ui| {
            u.integer("n", &mut pos2(200.0, 50.0), &mut v, (-100, 100), "");
        };
        click(&mut u, pos2(130.0, 50.0), &mut f);
        u.input.type_text("-42");
        press(&mut u, vk::RETURN, &mut f);
        click(&mut u, pos2(130.0, 50.0), &mut f);
        u.input.type_text("77");
        press(&mut u, vk::ESCAPE, &mut f);
        assert!(!u.is_editing());
        assert_eq!(v, -42);
    }

    #[test]
    fn stepping_does_not_open_the_editor() {
        let mut u = ui();
        let mut v = 5;
        let mut f = |u: &mut Ui| {
            u.integer("n", &mut pos2(200.0, 50.0), &mut v, (0, 6), "");
        };
        for _ in 0..3 {
            click(&mut u, pos2(186.0, 42.0), &mut f);
        }
        assert!(!u.is_editing());
        assert_eq!(v, 6);
    }
}
