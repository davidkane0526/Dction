//! 例外规则、自定义修饰键、扩展剪贴板与日志页。

use std::time::{Duration, Instant};

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::{App, Confirm, Tone};
use super::apps::Pic;
use super::dialogs::RuleState;
use crate::logs::{self, Level};
use super::gfx::font;
use super::icons::Icon;
use super::options::SAVE_BAR_H;
use super::state::Page;
use super::text::TextOpt;
use super::tr;
use super::ui::{id, Look, MenuItem, Ui, CTRL_H};
use super::validate::{validate_exception, validate_modifiers};
use super::widgets::Note;
use crate::model::{AppConfig, UserModifier, USER_MODIFIER_SLOTS};
use crate::win_engine::CapturedInput;

/// 停顿这么久才把剪贴板槽位写盘，不必每个字都写。
const CLIP_DELAY: Duration = Duration::from_millis(800);

/// 修饰键页的草稿。
#[derive(Clone)]
pub struct Mods {
    slots: Vec<UserModifier>,
    auto: bool,
    pub capture: Option<usize>,
    error: Option<String>,
}

impl Mods {
    pub fn new(cfg: &AppConfig) -> Self {
        let mut slots = cfg.user_modifiers.clone();
        slots.resize_with(USER_MODIFIER_SLOTS, Default::default);
        let mut out = Self {
            slots,
            auto: cfg.user_modifiers_auto_name,
            capture: None,
            error: None,
        };
        out.name_from_keys();
        out
    }

    fn name_from_keys(&mut self) {
        if self.auto {
            for s in &mut self.slots {
                s.name = s.key.map(|k| k.display_name()).unwrap_or_default();
            }
        }
    }

    pub fn captured(&mut self, cap: CapturedInput) {
        if let Some(i) = self.capture.take() {
            self.slots[i].key = Some(cap.key);
            self.slots[i].extended = cap.extended;
            self.name_from_keys();
            self.error = None;
        }
    }

    fn same(&self, o: &Self) -> bool {
        self.auto == o.auto && self.slots == o.slots
    }
}

impl App {
    // ------------------------------------------------------------ 例外规则

    fn new_rule(&mut self) {
        let i = self.config.alloc_id();
        self.rule = Some(RuleState::new(i));
    }

    pub(super) fn exceptions_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let new = tr(zh, "新建规则", "New rule");
        let d = tr(
            zh,
            "让动作只在某些程序里生效，或避开某些程序",
            "Limit actions to certain programs, or keep them out of others",
        );
        let top = ui.header(area, Page::Exceptions.title(zh), d, 130.0);
        let mut right = pos2(area.max.x, area.min.y + 28.0);
        if ui.button(&mut right, new, Look::Primary, Some(Icon::Plus)) {
            self.new_rule();
            ui.scroll_home("rule");
            ui.redo();
        }
        if self.rule.is_none() {
            self.rule = self.config.exceptions.first().cloned().map(RuleState::edit);
        }
        let Some(mut st) = self.rule.take() else {
            let c = pos2(area.center().x, top + (area.max.y - top) * 0.4);
            let t = tr(zh, "还没有例外规则", "No exception rules yet");
            let d = tr(
                zh,
                "建一条规则选好程序，再到动作的“生效范围”里使用它",
                "Create a rule, pick its programs, then choose it as an action's scope",
            );
            ui.scoped("empty", |ui| {
                if ui.empty(c, Icon::Shield, t, d, Some(new)) {
                    self.new_rule();
                    ui.redo();
                }
            });
            return;
        };

        let list_w = (area.width() * 0.26).clamp(224.0, 360.0);
        let list = Rect::from_min_max(
            pos2(area.min.x, top),
            pos2(area.min.x + list_w, area.max.y - 16.0),
        );
        let line = Rect::from_min_size(pos2(list.max.x + 12.0, top), vec2(1.0, list.height()));
        ui.fill(line, 0.0, ui.pal.divider);
        let saved = self
            .config
            .exceptions
            .iter()
            .find(|e| e.id == st.rule.id)
            .cloned();
        let mut open = None;
        ui.scroll_box("rules", list, |ui, top| {
            let row = |i: usize| {
                Rect::from_min_size(top + vec2(0.0, i as f32 * 54.0), vec2(list_w - 8.0, 52.0))
            };
            let n = self.config.exceptions.len();
            for (i, r) in self.config.exceptions.iter().enumerate() {
                let c = r.entries.len();
                let sub = if zh {
                    format!("{c} 个条目")
                } else {
                    format!("{c} entries")
                };
                let on = r.id == st.rule.id;
                if ui
                    .list_item(("rule", r.id), row(i), Some(Pic::of_rule(r)), &r.label(zh), &sub, on)
                    .clicked
                    && !on
                {
                    open = Some(r.clone());
                }
            }
            if saved.is_none() {
                let (t, s) = (
                    tr(zh, "新规则", "New rule"),
                    tr(zh, "尚未保存", "Not saved yet"),
                );
                ui.list_item("draft", row(n), Some(Icon::Plus.into()), t, s, true);
            }
            (n + usize::from(saved.is_none())) as f32 * 54.0
        });
        if let Some(r) = open {
            self.rule = Some(RuleState::edit(r));
            ui.scroll_home("rule");
            ui.redo();
            return;
        }

        let dirty = unsaved(&self.config, &st);
        self.bar = if dirty { SAVE_BAR_H } else { 0.0 };
        let x = list.max.x + 25.0;
        let view = Rect::from_min_max(
            pos2(x - 4.0, top),
            pos2(area.max.x + 4.0, area.max.y - self.bar),
        );
        let w = view.width() - 8.0;
        let mut pick = None;
        ui.scroll("rule", view, |ui, top| {
            let at = top + vec2(4.0, 0.0);
            // 换一条规则就换一套控件状态
            let mut h = ui.scoped(st.rule.id, |ui| st.show(ui, at, w, zh, &mut pick));
            if saved.is_some() {
                h += 20.0;
                let mut left = at + vec2(0.0, h + CTRL_H / 2.0);
                let t = tr(zh, "删除这条规则", "Delete this rule");
                if ui.button_left(&mut left, t, Look::Ghost, Some(Icon::Trash)) {
                    self.confirm = Some(Confirm::DeleteRule(st.rule.id));
                }
                h += CTRL_H;
            }
            h + 16.0
        });
        st.picker(ui, zh, &mut pick);
        if let Some(p) = pick {
            self.pick(p);
        }
        if dirty {
            let r = Rect::from_min_max(pos2(x, area.max.y - self.bar), area.max);
            match ui.save_bar(r, tr(zh, "保存规则", "Save rule")) {
                Some(true) => match validate_exception(&st.rule, &self.config, zh) {
                    Ok(()) => {
                        self.put_rule(st.rule.clone());
                        st.is_new = false;
                        st.status = None;
                        if self.persist_and_sync() {
                            self.toast(
                                Tone::Success,
                                tr(zh, "例外规则已保存", "Rule saved").into(),
                            );
                        }
                        ui.redo();
                    }
                    Err(e) => {
                        st.status = Some((Note::Error, e));
                        ui.scroll_home("rule");
                        ui.redo();
                    }
                },
                Some(false) => {
                    ui.redo();
                    match saved {
                        Some(r) => st = RuleState::edit(r),
                        None => return,
                    }
                }
                None => {}
            }
        }
        if unsaved(&self.config, &st) != dirty {
            ui.redo();
        }
        self.rule = Some(st);
    }

    // ------------------------------------------------------------ 自定义修饰键

    pub(super) fn modifiers_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let d = tr(
            zh,
            "把任意按键或鼠标键变成修饰键，再与其他按键组合成热键。Esc 取消绑定。",
            "Turn any key or mouse button into a modifier for your hotkeys. Esc cancels binding.",
        );
        let top = ui.header(area, Page::Modifiers.title(zh), d, 0.0);
        let fresh = Mods::new(&self.config);
        let mut st = self.mods.take().unwrap_or_else(|| fresh.clone());
        let dirty = !st.same(&fresh);
        self.bar = if dirty { SAVE_BAR_H } else { 0.0 };
        let view = Rect::from_min_max(
            pos2(area.min.x - 4.0, top),
            pos2(area.max.x + 4.0, area.max.y - self.bar),
        );
        let w = area.width();
        ui.scroll("modifiers", view, |ui, top| {
            let mut at = top + vec2(4.0, 0.0);
            if let Some(e) = &st.error {
                at.y += ui.banner(at, w, Note::Error, e) + 12.0;
            }
            at.y += ui.panel("slots", at, w, vec2(16.0, 8.0), |ui, at, w| {
                let cols = ((w / 300.0) as usize).clamp(1, 4);
                let per = USER_MODIFIER_SLOTS.div_ceil(cols);
                let cw = (w - 32.0 * (cols - 1) as f32) / cols as f32;
                for i in 0..USER_MODIFIER_SLOTS {
                    let p = at + vec2((i / per) as f32 * (cw + 32.0), (i % per) as f32 * 44.0);
                    self.slot(ui, &mut st, i, p, cw);
                }
                per as f32 * 44.0
            });
            at.y += 8.0;
            let t = tr(zh, "用按键名自动命名", "Name after the key");
            if ui.checkbox(at + vec2(0.0, CTRL_H / 2.0), &mut st.auto, t).0 {
                st.name_from_keys();
                ui.redo();
            }
            at.y + CTRL_H + 16.0 - top.y
        });
        if dirty {
            let r = Rect::from_min_max(pos2(area.min.x, area.max.y - self.bar), area.max);
            match ui.save_bar(r, tr(zh, "保存修饰键", "Save modifiers")) {
                Some(true) => match validate_modifiers(&st.slots, zh) {
                    Ok(()) => {
                        if st.capture.take().is_some() {
                            self.engine.cancel_capture();
                        }
                        self.config.user_modifiers = st.slots.clone();
                        self.config.user_modifiers_auto_name = st.auto;
                        st.error = None;
                        if self.persist_and_sync() {
                            let t = tr(zh, "自定义修饰键已保存", "Modifiers saved");
                            self.toast(Tone::Success, t.into());
                        }
                        ui.redo();
                    }
                    Err(e) => {
                        st.error = Some(e);
                        ui.scroll_home("modifiers");
                        ui.redo();
                    }
                },
                Some(false) => {
                    if st.capture.is_some() {
                        self.engine.cancel_capture();
                    }
                    st = fresh.clone();
                    ui.redo();
                }
                None => {}
            }
        }
        if st.same(&Mods::new(&self.config)) == dirty {
            ui.redo();
        }
        self.mods = Some(st);
    }

    fn slot(&self, ui: &mut Ui, st: &mut Mods, i: usize, at: Pos2, w: f32) {
        let zh = self.zh();
        let cy = at.y + 22.0;
        let c = ui.pal.text_hint;
        ui.text(
            pos2(at.x, cy),
            &format!("{:02}", i + 1),
            font(12.0),
            c,
            24.0,
        );
        let room = w - 28.0 - 8.0 - 36.0;
        let kw = (room * 0.52).max(112.0);
        let r = Rect::from_min_size(pos2(at.x + 28.0, cy - 16.0), vec2(kw, CTRL_H));
        let on = st.capture == Some(i);
        let summary = st.slots[i]
            .key
            .map(|k| k.display_name())
            .unwrap_or_default();
        let listening = on.then(|| tr(zh, "按下按键…", "Press a key…"));
        let hint = tr(zh, "点击绑定", "Click to bind");
        if ui
            .key_field(&format!("slot{i}"), r, &summary, hint, listening)
            .clicked
        {
            if on {
                st.capture = None;
                self.engine.cancel_capture();
            } else {
                st.capture = Some(i);
                self.engine.start_capture();
            }
            ui.redo();
        }
        let n = Rect::from_min_size(
            pos2(r.max.x + 8.0, r.min.y),
            vec2((room - kw).max(64.0), CTRL_H),
        );
        let opt = TextOpt {
            hint: tr(zh, "名称", "Name"),
            enabled: !st.auto,
            ..Default::default()
        };
        if ui
            .text_box(&format!("name{i}"), n, &mut st.slots[i].name, opt)
            .changed
        {
            ui.redo();
        }
        if st.slots[i].key.is_some() {
            let b = Rect::from_min_size(pos2(n.max.x + 4.0, r.min.y), Vec2::splat(CTRL_H));
            let tip = tr(zh, "清除绑定", "Clear binding");
            if ui
                .icon_button(&format!("clear{i}"), b, Icon::Close, false, tip)
                .clicked
            {
                st.slots[i].key = None;
                st.slots[i].extended = false;
                st.name_from_keys();
                ui.redo();
            }
        }
    }

    // ------------------------------------------------------------ 扩展剪贴板

    pub(super) fn clipboard_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let d = tr(
            zh,
            "10 个文本槽位，用“扩展剪贴板”动作存取",
            "Ten text slots used by Extended clipboard actions",
        );
        let top = ui.header(area, Page::Clipboard.title(zh), d, 0.0);
        let view = Rect::from_min_max(
            pos2(area.min.x - 4.0, top),
            pos2(area.max.x + 4.0, area.max.y),
        );
        let w = area.width();
        ui.scroll("clipboard", view, |ui, top| {
            let mut at = top + vec2(4.0, 0.0);
            at.y += ui.panel("slots", at, w, vec2(16.0, 6.0), |ui, at, w| {
                let mut y = at.y;
                for i in 0..self.config.extended_clipboard.len() {
                    if i > 0 && !ui.mute {
                        ui.g.hline(at.x, at.x + w, y, ui.pal.divider);
                    }
                    y += self.clip_row(ui, i, pos2(at.x, y), w);
                }
                y - at.y
            });
            at.y += 14.0;
            let t = tr(
                zh,
                "内容在本机用 Windows DPAPI 加密保存，默认不随配置导出；若导出时选择包含，备份文件中将是明文。请不要长期存放密码。",
                "Slots are encrypted on this PC with Windows DPAPI and left out of exports by default. If you include them, the backup holds plain text. Avoid keeping passwords here.",
            );
            at.y += ui.hint(at, w, t);
            at.y + 24.0 - top.y
        });
    }

    fn clip_row(&mut self, ui: &mut Ui, i: usize, at: Pos2, w: f32) -> f32 {
        let zh = self.zh();
        // 有换行的内容用高一些的框，才看得到后面几行
        let multi = self.config.extended_clipboard[i].contains('\n');
        let h = if multi { 72.0 } else { CTRL_H };
        let cy = at.y + 8.0 + h / 2.0;
        let c = ui.pal.text_hint;
        ui.text(pos2(at.x, cy), &(i + 1).to_string(), font(12.0), c, 24.0);
        let tw = w - 28.0 - 3.0 * 34.0 - 6.0;
        let r = Rect::from_min_size(pos2(at.x + 28.0, at.y + 8.0), vec2(tw, h));
        let opt = TextOpt {
            hint: tr(zh, "空", "Empty"),
            multi,
            ..Default::default()
        };
        let out = ui.text_box(
            &format!("clip{i}"),
            r,
            &mut self.config.extended_clipboard[i],
            opt,
        );
        if out.changed {
            self.clip_at = Some((i, Instant::now() + CLIP_DELAY));
            ui.redo();
        } else if !out.focused && self.clip_at.is_some_and(|c| c.0 == i) {
            self.flush_clipboard();
        }

        let filled = !self.config.extended_clipboard[i].is_empty();
        let mut hit = None;
        for (k, (icon, on, tip)) in [
            (
                Icon::Copy,
                filled,
                tr(zh, "复制到系统剪贴板", "Copy to the system clipboard"),
            ),
            (
                Icon::Paste,
                true,
                tr(zh, "用系统剪贴板内容填入", "Fill from the system clipboard"),
            ),
            (Icon::Close, filled, tr(zh, "清空槽位", "Clear slot")),
        ]
        .into_iter()
        .enumerate()
        {
            let x = r.max.x + 6.0 + 34.0 * k as f32;
            let b = Rect::from_min_size(pos2(x, cy - 16.0), Vec2::splat(CTRL_H));
            if ui.tool(&format!("clip{i}-{k}"), b, icon, on, tip) {
                hit = Some(k);
            }
        }
        let n = i + 1;
        match hit {
            Some(0) => {
                let ok = (ui.clipboard.1)(&self.config.extended_clipboard[i]);
                self.copied(
                    ok,
                    if zh {
                        format!("已复制槽位 {n}")
                    } else {
                        format!("Copied slot {n}")
                    },
                );
            }
            Some(1) => match (ui.clipboard.0)() {
                Some(t) => {
                    self.config.extended_clipboard[i] = t;
                    self.persist_and_sync();
                }
                None => {
                    let t = tr(
                        zh,
                        "系统剪贴板里没有文本",
                        "The system clipboard has no text",
                    );
                    self.toast(Tone::Error, t.into());
                }
            },
            Some(_) => {
                self.push_undo(if zh {
                    format!("清空槽位 {n}")
                } else {
                    format!("Clear slot {n}")
                });
                self.config.extended_clipboard[i].clear();
                self.persist_and_sync();
                self.toast_undo(if zh {
                    format!("已清空槽位 {n}")
                } else {
                    format!("Cleared slot {n}")
                });
            }
            None => {}
        }
        if hit.is_some() {
            ui.redo();
        }
        h + 16.0
    }

    /// 把还没写盘的剪贴板槽位写下去。
    pub(super) fn flush_clipboard(&mut self) {
        if self.clip_at.take().is_some() {
            self.persist_and_sync();
        }
    }

    fn copied(&mut self, ok: bool, done: String) {
        if ok {
            return self.toast(Tone::Info, done);
        }
        let t = tr(
            self.zh(),
            "写入系统剪贴板失败，可能正被其他程序占用，请重试",
            "Could not write to the system clipboard. Another program may be using it; try again",
        );
        self.toast(Tone::Error, t.into());
    }

    // ------------------------------------------------------------ 日志

    pub(super) fn logs_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let d = tr(
            zh,
            "触发、执行和出错的记录，最新的在最上面；打的字和保密内容不会记下来",
            "Typed text and secrets are never recorded",
        );
        let lines = logs::recent(self.problems_only);
        let top = ui.header(area, Page::Logs.title(zh), d, 460.0);
        let mut right = pos2(area.max.x, area.min.y + 28.0);
        let t = tr(zh, "打开日志文件夹", "Open log folder");
        if ui.button(&mut right, t, Look::Secondary, Some(Icon::Folder)) && !self.inert {
            let dir = logs::dir();
            let _ = std::fs::create_dir_all(&dir);
            if let Err(e) = std::process::Command::new("explorer").arg(dir).spawn() {
                self.toast(Tone::Error, format!("{t}: {e}"));
            }
        }
        let t = tr(zh, "只看问题", "Problems only");
        let w = ui.checkbox_width(t);
        right.x -= w;
        if ui.checkbox(right, &mut self.problems_only, t).0 {
            ui.redo();
        }
        right.x -= 12.0;
        if lines.is_empty() {
            let c = pos2(area.center().x, top + (area.max.y - top) * 0.4);
            let (t, d) = if self.problems_only {
                (tr(zh, "没有警告或错误", "No warnings or errors"), "")
            } else {
                (
                    tr(zh, "还没有记录", "Nothing logged yet"),
                    tr(zh, "触发动作后，执行结果会显示在这里", "Results appear here once an action runs"),
                )
            };
            ui.empty(c, Icon::Logs, t, d, None);
            return;
        }
        if ui.button(
            &mut right,
            tr(zh, "复制全部", "Copy all"),
            Look::Secondary,
            Some(Icon::Copy),
        ) {
            let all: Vec<String> = lines.iter().map(logs::Line::full).collect();
            let ok = (ui.clipboard.1)(&all.join("\n"));
            self.copied(ok, tr(zh, "日志已复制", "Logs copied").into());
        }
        if ui.button(&mut right, tr(zh, "清空", "Clear"), Look::Ghost, None) {
            logs::clear();
            ui.redo();
        }
        let card = Rect::from_min_max(pos2(area.min.x, top), area.max - vec2(0.0, 16.0));
        ui.fill(card, 12.0, ui.pal.card);
        ui.stroke(card, 12.0, 1.0, ui.pal.border);
        let owner = id("log-menu");
        ui.scroll_box("logs", card.shrink2(vec2(4.0, 8.0)), |ui, top| {
            let w = card.width() - 32.0;
            let mut y = top.y;
            for (i, line) in lines.iter().enumerate() {
                let c = match line.level {
                    Level::Info => ui.pal.text_muted,
                    Level::Warn => ui.pal.warning,
                    Level::Error => ui.pal.danger,
                };
                let time = line.at.format("%m-%d %H:%M:%S").to_string();
                ui.text(pos2(top.x + 12.0, y + 8.0), &time, font(12.0), ui.pal.text_hint, 104.0);
                let at = pos2(top.x + 12.0, y);
                let h = ui.paragraph(at + vec2(108.0, 0.0), &line.text, font(12.0), c, w - 108.0);
                let r = Rect::from_min_size(at, vec2(w, h)).expand2(vec2(6.0, 3.0));
                if ui.interact(id(("log", i)), r, false).right {
                    self.log_menu = Some(line.full());
                    let m = ui.input.mouse.unwrap_or(at);
                    let item =
                        MenuItem::new(tr(zh, "复制这一条", "Copy this entry")).icon(Icon::Copy);
                    ui.open_popup(
                        owner,
                        Rect::from_min_size(m, Vec2::ZERO),
                        vec![item],
                        None,
                        160.0,
                    );
                }
                y += h + 6.0;
            }
            y - top.y
        });
        if ui.take_pick(owner).is_some() {
            if let Some(s) = self.log_menu.take() {
                let ok = (ui.clipboard.1)(&s);
                self.copied(ok, tr(zh, "已复制", "Copied").into());
            }
        }
    }
}

/// 自动名称可能与存下的不同（条目改过名、语言换过），按现在的写法重算后再比较。
fn unsaved(cfg: &AppConfig, st: &RuleState) -> bool {
    let saved = cfg.exceptions.iter().find(|e| e.id == st.rule.id);
    saved.is_none_or(|r| RuleState::edit(r.clone()).rule != st.rule)
}
