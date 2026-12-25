//! 批量替换动作里填的文字：先列出每一处，勾选后一起改。

use std::collections::BTreeSet;
use std::ops::Range;

use emath::{pos2, vec2, Rect};

use super::app::{App, Dialog, Tone};
use super::gfx::font;
use super::icons::Icon;
use super::text::TextOpt;
use super::tr;
use super::ui::{Look, Ui, CTRL_H};
use crate::model::{ActionKind, ActionNode, AppConfig};

/// 一次最多列出这么多处。
const MAX_HITS: usize = 500;
const ROW: f32 = 52.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reach {
    /// 选中的触发器和它里面的
    Trigger,
    #[default]
    Profile,
    Everything,
}

/// 找到的一段文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    node: u64,
    /// 第几个动作里的第几段文字
    step: usize,
    /// 给用户看的第几步
    number: usize,
    field: usize,
    title: String,
    kind: ActionKind,
    text: String,
    spans: Vec<Range<usize>>,
}

#[derive(Default)]
pub struct ReplaceState {
    find: String,
    with: String,
    case: bool,
    reach: Reach,
    hits: Vec<Hit>,
    /// 不想改的
    off: BTreeSet<usize>,
    /// 这份结果是按什么找的
    known: Option<(String, bool, Reach, u64)>,
    opened: bool,
}

/// `what` 在 `text` 里出现在哪些位置，互不重叠。
fn spans(text: &str, what: &str, case: bool) -> Vec<Range<usize>> {
    let same = |a: char, b: char| a == b || !case && a.to_lowercase().eq(b.to_lowercase());
    let mut out = Vec::new();
    let mut from = 0;
    while !what.is_empty() && from < text.len() {
        let mut rest = text[from..].chars();
        let fits = what
            .chars()
            .all(|w| rest.next().is_some_and(|c| same(c, w)));
        if fits {
            let end = text.len() - rest.as_str().len();
            out.push(from..end);
            from = end;
        } else {
            from += text[from..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

fn swapped(text: &str, spans: &[Range<usize>], with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for s in spans {
        out.push_str(&text[from..s.start]);
        out.push_str(with);
        from = s.end;
    }
    out.push_str(&text[from..]);
    out
}

fn roots(cfg: &AppConfig, reach: Reach, selected: Option<u64>) -> Vec<&ActionNode> {
    match reach {
        Reach::Everything => cfg.profiles.iter().flat_map(|p| &p.items).collect(),
        Reach::Profile => cfg.active_profile().items.iter().collect(),
        Reach::Trigger => selected
            .and_then(|i| super::tree::find_node(&cfg.active_profile().items, i))
            .into_iter()
            .collect(),
    }
}

fn find(cfg: &AppConfig, what: &str, case: bool, reach: Reach, selected: Option<u64>) -> Vec<Hit> {
    let mut out = Vec::new();
    if what.is_empty() {
        return out;
    }
    for root in roots(cfg, reach, selected) {
        root.each(&mut |n| {
            let kinds = super::steps::step_kinds(n);
            for (step, k) in kinds.iter().copied().enumerate() {
                for (field, t) in k.clone().texts_mut().into_iter().enumerate() {
                    let spans = spans(t, what, case);
                    if !spans.is_empty() && out.len() < MAX_HITS {
                        out.push(Hit {
                            node: n.id,
                            step,
                            number: crate::flow::step_number(&kinds, step).0,
                            field,
                            title: n.name.clone(),
                            kind: k.clone(),
                            text: t.clone(),
                            spans,
                        });
                    }
                }
            }
        });
    }
    out
}

/// 照着找到的结果改，返回改了几处。
fn apply(cfg: &mut AppConfig, hits: &[&Hit], with: &str, zh: bool) -> usize {
    let mods = cfg.user_mod_names();
    let mut count = 0;
    for root in cfg.profiles.iter_mut().flat_map(|p| &mut p.items) {
        root.each_mut(&mut |n| {
            let mine: Vec<_> = hits.iter().filter(|h| h.node == n.id).collect();
            if mine.is_empty() {
                return;
            }
            for (step, k) in n.kinds_mut().enumerate() {
                for (field, t) in k.texts_mut().into_iter().enumerate() {
                    let hit = mine
                        .iter()
                        .find(|h| (h.step, h.field) == (step, field) && h.text == *t);
                    if let Some(h) = hit {
                        *t = swapped(t, &h.spans, with);
                        count += h.spans.len();
                    }
                }
            }
            if n.auto_name {
                n.name = n.kind.auto_name(&mods, zh);
            }
        });
    }
    count
}

/// 找到的那一段连同前后几个字。
fn around(h: &Hit) -> (String, String, String) {
    const MARGIN: usize = 14;
    let s = &h.spans[0];
    let clean = |t: String| t.replace(['\r', '\n', '\t'], " ");
    let head = &h.text[..s.start];
    let skip = head.chars().count().saturating_sub(MARGIN);
    let mut before: String = head.chars().skip(skip).collect();
    if skip > 0 {
        before.insert(0, '…');
    }
    let after = h.text[s.end..].chars().take(80).collect();
    (
        clean(before),
        clean(h.text[s.clone()].to_owned()),
        clean(after),
    )
}

impl App {
    pub(super) fn open_replace(&mut self) {
        self.flush_edits();
        self.dialog = Some(Dialog::Replace(ReplaceState::default()));
    }

    pub(super) fn replace_dialog(&mut self, ui: &mut Ui, st: &mut ReplaceState) -> bool {
        let zh = self.zh();
        let selected = self.actions.selected;
        let many = self.config.profiles.len() > 1;
        let room = (ui.size.y - 400.0).clamp(ROW * 2.0, ROW * 9.0);
        let width = (ui.size.x * 0.5).clamp(580.0, 780.0);
        let mut go = None;
        let title = tr(zh, "批量替换文本", "Replace text");
        let sub = tr(
            zh,
            "在动作里填的文字、网址、路径、脚本和控件名称里查找",
            "Searches text, links, paths, scripts and control names used in actions",
        );
        let close = ui.dialog(
            "replace",
            width,
            (title, sub),
            tr(zh, "关闭", "Close"),
            |ui, at, w| {
                if !std::mem::replace(&mut st.opened, true) {
                    ui.focus_text("find");
                }
                let half = (w - 12.0) / 2.0;
                let mut y = at.y + ui.label(at, tr(zh, "查找", "Find"));
                ui.label(
                    at + vec2(half + 12.0, 0.0),
                    tr(zh, "替换为", "Replace with"),
                );
                let r = Rect::from_min_size(pos2(at.x, y), vec2(half, CTRL_H));
                ui.name_next(tr(zh, "查找", "Find"));
                ui.text_box(
                    "find",
                    r,
                    &mut st.find,
                    TextOpt {
                        icon: Some(Icon::Search),
                        ..Default::default()
                    },
                );
                let r = r.translate(vec2(half + 12.0, 0.0));
                let hint = tr(zh, "留空就是删掉", "Blank removes it");
                ui.name_next(tr(zh, "替换为", "Replace with"));
                ui.text_box(
                    "with",
                    r,
                    &mut st.with,
                    TextOpt {
                        hint,
                        ..Default::default()
                    },
                );
                y += CTRL_H + 14.0;

                let cy = y + CTRL_H / 2.0;
                let mut places = Vec::new();
                if selected.is_some() {
                    places.push((Reach::Trigger, tr(zh, "选中的触发器", "Selected trigger")));
                }
                places.push((Reach::Profile, tr(zh, "当前配置", "This profile")));
                if many {
                    places.push((Reach::Everything, tr(zh, "所有配置", "All profiles")));
                }
                if places.len() > 1 {
                    ui.name_next(tr(zh, "在哪里找", "Search in"));
                    ui.segmented_left("reach", pos2(at.x, cy), &mut st.reach, &places, &[]);
                }
                let t = tr(zh, "区分大小写", "Match case");
                let cw = ui.checkbox_width(t);
                ui.checkbox(pos2(at.x + w - cw - 10.0, cy), &mut st.case, t);
                y += CTRL_H + 10.0;

                let key = (st.find.clone(), st.case, st.reach, self.version);
                if st.known.as_ref() != Some(&key) {
                    st.hits = find(&self.config, &st.find, st.case, st.reach, selected);
                    st.off.clear();
                    st.known = Some(key);
                    ui.scroll_home("hits");
                    ui.redo();
                }

                let view = Rect::from_min_size(pos2(at.x - 4.0, y), vec2(w + 8.0, room));
                ui.fill(view, 8.0, ui.pal.field);
                if st.hits.is_empty() {
                    let t = match st.find.is_empty() {
                        true => tr(zh, "输入要找的文字", "Type what to look for"),
                        false => tr(zh, "没有找到", "Nothing found"),
                    };
                    ui.text_center(view.center(), t, font(13.0), ui.pal.text_hint);
                }
                ui.scroll_box("hits", view.shrink(4.0), |ui, top| {
                    for (i, h) in st.hits.iter().enumerate() {
                        let r = Rect::from_min_size(
                            top + vec2(0.0, i as f32 * ROW),
                            vec2(w - 14.0, ROW - 2.0),
                        );
                        if !view.intersects(r) && !ui.acc.on {
                            continue;
                        }
                        let (before, hit, after) = around(h);
                        let kind = ActionKind::type_name_by_index(h.kind.type_index(), zh);
                        let mut place = match zh {
                            true => format!("{} · 第 {} 步 {kind}", h.title, h.number),
                            false => format!("{} · Step {} {kind}", h.title, h.number),
                        };
                        if h.spans.len() > 1 {
                            place += &match zh {
                                true => format!(" · {} 处", h.spans.len()),
                                false => format!(" · {} matches", h.spans.len()),
                            };
                        }
                        let on = !st.off.contains(&i);
                        let whole = [before.as_str(), &hit, &after].concat();
                        let resp = ui.list_item(
                            ("hit", i),
                            r,
                            Some(Icon::for_action(&h.kind).into()),
                            "",
                            "",
                            false,
                        );
                        ui.acc.set(resp.id, |n| {
                            (n.name, n.help, n.selected) = (whole, place.clone(), Some(on));
                        });
                        let pal = ui.pal;
                        let (x, end) = (r.min.x + 42.0, r.max.x - 40.0);
                        let (y, f) = (r.center().y - 10.0, font(14.0));
                        let mut at = x;
                        for (t, c) in [(&before, pal.text), (&hit, pal.accent), (&after, pal.text)]
                        {
                            if at < end - 4.0 {
                                at += ui.text(pos2(at, y), t, f, c, end - at);
                            }
                        }
                        ui.text(
                            pos2(x, r.center().y + 10.0),
                            &place,
                            font(12.0),
                            pal.text_hint,
                            end - x,
                        );
                        if on {
                            ui.icon(
                                Icon::Check,
                                pos2(r.max.x - 20.0, r.center().y),
                                16.0,
                                pal.accent,
                            );
                        }
                        if resp.clicked {
                            if on {
                                st.off.insert(i);
                            } else {
                                st.off.remove(&i);
                            }
                            ui.redo();
                        }
                    }
                    st.hits.len() as f32 * ROW
                });
                y = view.max.y + 16.0;
                let on = st
                    .hits
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !st.off.contains(i));
                let n: usize = on.map(|h| h.1.spans.len()).sum();
                let ok = match (n, zh) {
                    (0, true) => "替换".to_owned(),
                    (0, false) => "Replace".to_owned(),
                    (_, true) => format!("替换 {n} 处"),
                    (_, false) => format!("Replace {n}"),
                };
                let look = if n > 0 { Look::Primary } else { Look::Disabled };
                go = ui
                    .footer(pos2(at.x, y), w, &ok, look)
                    .filter(|yes| !yes || n > 0);
                y + CTRL_H - at.y
            },
        );
        if go == Some(true) {
            self.push_undo(tr(zh, "批量替换文本", "Replace text").into());
            let on = st
                .hits
                .iter()
                .enumerate()
                .filter(|(i, _)| !st.off.contains(i));
            let picked: Vec<&Hit> = on.map(|h| h.1).collect();
            let n = apply(&mut self.config, &picked, &st.with, zh);
            if self.persist_and_sync() {
                self.toast_undo(match zh {
                    true => format!("已替换 {n} 处"),
                    false => format!("Replaced {n}"),
                });
            } else {
                self.toast(
                    Tone::Warning,
                    tr(zh, "已替换，但还没有存盘", "Replaced, but not saved yet").into(),
                );
            }
        }
        close || go.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ActionStep, Param};

    fn text(t: &str) -> ActionKind {
        ActionKind::TypeText { text: t.into() }
    }

    fn config() -> AppConfig {
        let mut c = AppConfig::default();
        let child = ActionNode {
            id: 3,
            auto_name: true,
            kind: text("abc@Old.com"),
            ..Default::default()
        };
        c.profiles[0].items = vec![
            ActionNode {
                id: 2,
                kind: text("old，OLD，new"),
                extra: vec![ActionStep {
                    kind: ActionKind::OpenWebPage {
                        url: "https://old.com/%km_var{城市}".into(),
                        show_mode: Default::default(),
                    },
                    ..Default::default()
                }],
                children: vec![child],
                ..Default::default()
            },
            ActionNode {
                id: 4,
                kind: text("别的"),
                ..Default::default()
            },
        ];
        c
    }

    #[test]
    fn matches_respect_case_and_wide_letters() {
        assert_eq!(spans("aAa", "a", true), [0..1, 2..3]);
        assert_eq!(spans("aAa", "aa", false), [0..2]);
        assert_eq!(spans("東京东京", "东京", false), [6..12]);
        assert_eq!(spans("İi", "i", false), [2..3]);
        assert!(spans("abc", "", false).is_empty());
    }

    #[test]
    fn only_chosen_places_change() {
        let mut c = config();
        let hits = find(&c, "old", false, Reach::Profile, None);
        let at: Vec<_> = hits
            .iter()
            .map(|h| (h.node, h.step, h.spans.len()))
            .collect();
        assert_eq!(at, [(2, 0, 2), (2, 1, 1), (3, 0, 1)]);
        assert_eq!(find(&c, "old", true, Reach::Profile, None).len(), 2);
        assert!(find(&c, "old", false, Reach::Trigger, Some(4)).is_empty());
        let picked = [&hits[0], &hits[2]];
        assert_eq!(apply(&mut c, &picked, "新", true), 3);
        let n = &c.profiles[0].items[0];
        assert_eq!(n.kind, text("新，新，new"));
        assert!(
            matches!(&n.extra[0].kind, ActionKind::OpenWebPage { url, .. } if url.contains("old.com"))
        );
        assert_eq!(n.children[0].kind, text("abc@新.com"));
        assert!(n.children[0].name.contains('新'), "自动起的名字跟着变");
    }

    #[test]
    fn renaming_a_parameter_follows_every_use() {
        let mut c = config();
        c.params = vec![Param {
            name: "城市".into(),
            value: "东京".into(),
        }];
        let set = ActionKind::SetVariable {
            name: "城市".into(),
            op: Default::default(),
            value: "%km_var{城市}都".into(),
        };
        c.profiles[0].items[1].extra.push(ActionStep {
            kind: set,
            ..Default::default()
        });
        let n: usize = c.profiles[0]
            .items
            .iter_mut()
            .map(|n| n.rename_var("城市", "都市"))
            .sum();
        assert_eq!(n, 3);
        let left: usize = c.profiles[0]
            .items
            .iter_mut()
            .map(|n| n.rename_var("城市", "x"))
            .sum();
        assert_eq!(left, 0);
    }
}
