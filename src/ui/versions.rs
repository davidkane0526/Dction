//! 版本历史：左边选一份，右边看恢复后会有哪些不同。

use chrono::{DateTime, Local};
use emath::{pos2, vec2, Rect, Vec2};

use super::app::{App, Dialog, Tone};
use super::gfx::{font, strong};
use super::icons::Icon;
use super::text::TextOpt;
use super::tr;
use super::ui::{Look, Ui, CTRL_H};
use crate::history::{self, Changes, Version};
#[cfg(test)]
use crate::model::AppConfig;
use crate::storage;

pub struct Versions {
    all: Vec<Version>,
    at: usize,
    note: String,
    /// 点过一次“删除”，再点才真的删
    sure: bool,
    /// 选中的那份和现在比；连同是第几份、配置改过几次
    diff: Option<(usize, u64, Changes)>,
}

#[cfg(test)]
impl Version {
    pub(super) fn sample(config: AppConfig, note: &str, hours: i64) -> Self {
        Self::fake(Local::now() - chrono::TimeDelta::hours(hours), note, config)
    }
}

impl Versions {
    pub(super) fn new(all: Vec<Version>) -> Self {
        Self {
            all,
            at: 0,
            note: String::new(),
            sure: false,
            diff: None,
        }
    }
}

fn when(at: DateTime<Local>, now: DateTime<Local>, zh: bool) -> String {
    let days = (now.date_naive() - at.date_naive()).num_days();
    let time = at.format("%H:%M");
    match days {
        0 => format!("{} {time}", tr(zh, "今天", "Today")),
        1 => format!("{} {time}", tr(zh, "昨天", "Yesterday")),
        _ => at.format("%Y-%m-%d %H:%M").to_string(),
    }
}

impl App {
    fn saved_versions(&self) -> Vec<Version> {
        // 测试不读用户的配置目录
        if cfg!(test) {
            return Vec::new();
        }
        history::list(&storage::config_dir())
    }

    pub(super) fn open_versions(&mut self) {
        self.flush_edits();
        self.dialog = Some(Dialog::Versions(Versions::new(self.saved_versions())));
    }

    pub(super) fn restore_version(&mut self, v: &Version) {
        let zh = self.zh();
        if !cfg!(test) {
            history::before_restore(&storage::config_dir(), &self.config);
        }
        self.push_undo(tr(zh, "恢复旧版本", "Restore version").into());
        self.cancel_capture();
        self.config = history::restored(&self.config, &v.config);
        self.reset_pages();
        self.select_first();
        if self.persist_and_sync() {
            let t = when(v.at, Local::now(), zh);
            self.toast_undo(match zh {
                true => format!("已恢复到{t}的版本"),
                false => format!("Restored the version from {t}"),
            });
        }
    }

    pub(super) fn versions_dialog(&mut self, ui: &mut Ui, st: &mut Versions) -> bool {
        const ROW: f32 = 52.0;
        let zh = self.zh();
        let now = Local::now();
        let room = (ui.size.y - 280.0).clamp(200.0, 520.0);
        let width = (ui.size.x * 0.6).clamp(640.0, 860.0);
        let (mut keep, mut back, mut remove) = (false, false, false);
        let title = tr(zh, "版本历史", "Version history");
        let sub = tr(
            zh,
            "改动之前的样子会自动记下来，隔几分钟一份",
            "The state before your changes is saved automatically every few minutes",
        );
        let close = ui.dialog(
            "versions",
            width,
            (title, sub),
            tr(zh, "关闭", "Close"),
            |ui, at, w| {
                let pal = ui.pal;
                let left = (w * 0.4).round();
                let list = Rect::from_min_size(at - vec2(4.0, 0.0), vec2(left, room));
                let side =
                    Rect::from_min_max(pos2(list.max.x + 16.0, at.y), pos2(at.x + w, list.max.y));
                if st.all.is_empty() {
                    let c = Rect::from_min_size(at, vec2(w, room)).center();
                    let t = tr(zh, "还没有历史版本", "No saved versions yet");
                    let d = tr(
                        zh,
                        "下次改动时会自动记下改动前的样子，也可以现在存一份",
                        "Your next change saves one automatically, or save one now",
                    );
                    ui.empty(c, Icon::History, t, d, None);
                }
                ui.scroll_box("versions", list, |ui, top| {
                    for (i, v) in st.all.iter().enumerate() {
                        let r = Rect::from_min_size(
                            top + vec2(0.0, i as f32 * ROW),
                            vec2(left - 12.0, ROW - 2.0),
                        );
                        if !list.intersects(r) && !ui.acc.on {
                            continue;
                        }
                        let t = when(v.at, now, zh);
                        let sub = match (v.kept, v.note.as_str()) {
                            (false, _) => tr(zh, "自动记下的", "Automatic"),
                            (true, "") => tr(zh, "自己存的", "Saved by you"),
                            (true, n) => n,
                        };
                        let icon = if v.kept { Icon::Save } else { Icon::History };
                        if ui
                            .list_item(("version", i), r, Some(icon.into()), &t, sub, i == st.at)
                            .clicked
                        {
                            (st.at, st.sure) = (i, false);
                            ui.redo();
                        }
                    }
                    st.all.len() as f32 * ROW
                });
                if let Some(v) = st.all.get(st.at) {
                    if st
                        .diff
                        .as_ref()
                        .is_none_or(|d| (d.0, d.1) != (st.at, self.version))
                    {
                        st.diff =
                            Some((st.at, self.version, Changes::new(&self.config, &v.config)));
                        ui.scroll_home("changes");
                    }
                    let d = &st.diff.as_ref().expect("刚放进去").2;
                    ui.fill(side, 8.0, pal.field);
                    ui.scroll_box("changes", side.shrink(6.0), |ui, top| {
                        changes(ui, d, top + Vec2::splat(8.0), side.width() - 40.0, zh) + 16.0
                    });
                }

                let y = at.y + room + 16.0;
                let cy = y + CTRL_H / 2.0;
                let same = st.diff.as_ref().is_none_or(|d| d.2.is_empty());
                let mut right = pos2(at.x + w, cy);
                if !st.all.is_empty() {
                    let look = if same { Look::Disabled } else { Look::Primary };
                    back = ui.button(&mut right, tr(zh, "恢复这个版本", "Restore"), look, None)
                        && !same;
                    let t = match st.sure {
                        true => tr(zh, "再点一次就删除", "Click again to delete"),
                        false => tr(zh, "删除", "Delete"),
                    };
                    if ui.button(
                        &mut right,
                        t,
                        if st.sure { Look::Danger } else { Look::Ghost },
                        None,
                    ) {
                        remove = std::mem::replace(&mut st.sure, true);
                        ui.redo();
                    }
                }
                let label = tr(zh, "存下现在的", "Save current");
                let bw = ui.button_width(label, false);
                let r = Rect::from_min_max(
                    pos2(at.x, y),
                    pos2((right.x - bw - 24.0).min(at.x + 240.0), y + CTRL_H),
                );
                let opt = TextOpt {
                    hint: tr(zh, "起个名字，可不填", "Name (optional)"),
                    max: 60,
                    ..Default::default()
                };
                keep = ui.text_box("version-note", r, &mut st.note, opt).submitted;
                let mut next = pos2(r.max.x + 8.0, cy);
                keep |= ui.button_left(&mut next, label, Look::Secondary, None);
                y + CTRL_H - at.y
            },
        );
        if keep {
            match history::keep(&storage::config_dir(), &self.config, &st.note) {
                Ok(()) => *st = Versions::new(self.saved_versions()),
                Err(e) => self.toast(Tone::Error, e),
            }
            ui.redo();
        }
        if remove {
            let at = st.at;
            match history::remove(&st.all[at]) {
                Ok(()) => {
                    st.all.remove(at);
                    (st.at, st.diff, st.sure) =
                        (at.min(st.all.len().saturating_sub(1)), None, false);
                }
                Err(e) => self.toast(Tone::Error, e),
            }
            ui.redo();
        }
        if back {
            self.restore_version(&st.all[st.at]);
        }
        close || back
    }
}

/// 列出恢复后的不同，返回高度。
fn changes(ui: &mut Ui, d: &Changes, at: emath::Pos2, w: f32, zh: bool) -> f32 {
    /// 每一类最多列出几个名字。
    const MAX: usize = 30;
    let pal = ui.pal;
    let mut y = at.y;
    if d.is_empty() {
        let t = tr(zh, "和现在的一样", "Same as now");
        return ui.paragraph(at, t, font(13.0), pal.text_hint, w);
    }
    y += ui.paragraph(
        pos2(at.x, y),
        tr(zh, "恢复后：", "After restoring:"),
        font(13.0),
        pal.text_muted,
        w,
    ) + 8.0;
    for (names, icon, c, cn, en) in [
        (
            &d.back,
            Icon::Plus,
            pal.success,
            "会回来的触发器",
            "Triggers that come back",
        ),
        (
            &d.other,
            Icon::Pencil,
            pal.accent,
            "会变回去的触发器",
            "Triggers that change back",
        ),
        (
            &d.gone,
            Icon::Trash,
            pal.danger,
            "会去掉的触发器",
            "Triggers that go away",
        ),
    ] {
        if names.is_empty() {
            continue;
        }
        let t = format!("{} {}", tr(zh, cn, en), names.len());
        ui.icon(icon, pos2(at.x + 8.0, y + 10.0), 15.0, c);
        ui.text(
            pos2(at.x + 24.0, y + 10.0),
            &t,
            strong(13.0),
            pal.text,
            w - 24.0,
        );
        y += 24.0;
        for n in names.iter().take(MAX) {
            ui.text(
                pos2(at.x + 24.0, y + 10.0),
                n,
                font(13.0),
                pal.text_muted,
                w - 24.0,
            );
            y += 22.0;
        }
        if names.len() > MAX {
            ui.text(
                pos2(at.x + 24.0, y + 10.0),
                "…",
                font(13.0),
                pal.text_hint,
                w,
            );
            y += 22.0;
        }
        y += 8.0;
    }
    for (on, cn, en) in [
        (d.rules, "例外规则会变回去", "Exceptions change back"),
        (d.modifiers, "自定义修饰键会变回去", "Modifiers change back"),
        (d.params, "参数会变回去", "Parameters change back"),
    ] {
        if on {
            ui.icon(Icon::Pencil, pos2(at.x + 8.0, y + 10.0), 15.0, pal.accent);
            ui.text(
                pos2(at.x + 24.0, y + 10.0),
                tr(zh, cn, en),
                font(13.0),
                pal.text,
                w - 24.0,
            );
            y += 26.0;
        }
    }
    y - at.y
}
