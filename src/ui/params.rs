//! “参数”页：把好几处都要用的内容放在一起，改一次，用到的动作都跟着变。

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::{App, Confirm, Tone};
use super::gfx::font;
use super::icons::Icon;
use super::state::Page;
use super::text::TextOpt;
use super::tr;
use super::ui::{Look, Ui, CTRL_H};
use super::widgets::Note;
use crate::flow::valid_name;
use crate::model::{Param, MAX_PARAMS, MAX_PARAM_CHARS};

/// 正在填的一项；`old` 是改之前的名称，新加的为空。
#[derive(Default)]
pub struct ParamDraft {
    old: Option<String>,
    name: String,
    value: String,
    error: Option<String>,
}

impl App {
    /// 用到这个参数的地方有几处。
    pub(super) fn param_uses(&self, name: &str) -> usize {
        let mut n = 0;
        for root in self.config.profiles.iter().flat_map(|p| &p.items) {
            root.each(&mut |a| {
                let mut one = a.clone();
                one.children.clear();
                n += one.rename_var(name, "");
            });
        }
        n
    }

    pub(super) fn delete_param(&mut self, name: &str) {
        let zh = self.zh();
        let label = match zh {
            true => format!("删除参数“{name}”"),
            false => format!("Delete parameter \"{name}\""),
        };
        self.push_undo(label);
        self.config.params.retain(|p| p.name != name);
        self.persist_and_sync();
        self.toast_undo(match zh {
            true => format!("已删除参数“{name}”"),
            false => format!("Deleted \"{name}\""),
        });
    }

    /// 保存正在填的参数；改了名称时，用到它的地方一起改。
    fn save_param(&mut self) -> Result<usize, String> {
        let zh = self.zh();
        let d = &self.param;
        let (old, new) = (
            d.old.clone(),
            Param {
                name: d.name.trim().to_owned(),
                value: d.value.clone(),
            },
        );
        let all = &self.config.params;
        if all
            .iter()
            .any(|p| p.name == new.name && Some(&p.name) != old.as_ref())
        {
            return Err(tr(zh, "已经有同名的参数了", "That name is already used").into());
        }
        if old.is_none() && all.len() >= MAX_PARAMS {
            return Err(tr(zh, "参数太多了", "Too many parameters").into());
        }
        self.push_undo(match zh {
            true => format!("修改参数“{}”", new.name),
            false => format!("Edit parameter \"{}\"", new.name),
        });
        let mut moved = 0;
        match old {
            None => self.config.params.push(new),
            Some(old) => {
                if old != new.name {
                    for n in self.config.profiles.iter_mut().flat_map(|p| &mut p.items) {
                        n.each_mut(&mut |n| moved += n.rename_var(&old, &new.name));
                    }
                }
                if let Some(p) = self.config.params.iter_mut().find(|p| p.name == old) {
                    *p = new;
                }
            }
        }
        self.param = ParamDraft::default();
        self.persist_and_sync();
        Ok(moved)
    }

    pub(super) fn params_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let d = tr(
            zh,
            "地址、网址这类好几处要用的内容放在这里，改一次，处处生效",
            "Keep values used in several places here and change them once",
        );
        let top = ui.header(area, Page::Params.title(zh), d, 0.0);
        let view = Rect::from_min_max(
            pos2(area.min.x - 4.0, top),
            pos2(area.max.x + 4.0, area.max.y),
        );
        let w = area.width();
        ui.scroll("params", view, |ui, top| {
            let mut at = top + vec2(4.0, 0.0);
            at.y += ui.panel("draft", at, w, vec2(16.0, 14.0), |ui, at, w| self.param_form(ui, at, w));
            at.y += 14.0;
            if !self.config.params.is_empty() {
                at.y += ui.panel("saved", at, w, vec2(16.0, 6.0), |ui, at, w| {
                    let mut y = at.y;
                    for (i, p) in self.config.params.clone().iter().enumerate() {
                        if i > 0 && !ui.mute {
                            ui.g.hline(at.x, at.x + w, y, ui.pal.divider);
                        }
                        self.param_row(ui, p, pos2(at.x, y), w);
                        y += 52.0;
                    }
                    y - at.y
                });
                at.y += 14.0;
            }
            let t = tr(
                zh,
                "编辑文本时点“插入模板”就能选用，写法是 %km_var{名称}。动作给同名变量赋了值，就先用那个值，直到退出 Dction。参数会随配置导出，也会原样存在配置文件里，密码请放到“保密内容”。",
                "Pick one from Insert template when editing text; it is written as %km_var{name}. If an action sets a variable with the same name, that value is used until Dction quits. Parameters are stored as plain text and exported with your settings, so keep passwords on the Secrets page.",
            );
            at.y += ui.hint(at, w, t);
            at.y + 24.0 - top.y
        });
    }

    fn param_form(&mut self, ui: &mut Ui, at: Pos2, w: f32) -> f32 {
        let zh = self.zh();
        let d = &mut self.param;
        let left = (w * 0.3).round();
        let h = ui.label(at, tr(zh, "名称", "Name"));
        let r = Rect::from_min_size(at + vec2(0.0, h), vec2(left, CTRL_H));
        let opt = TextOpt {
            hint: tr(zh, "例如 收货地址", "e.g. Address"),
            max: 64,
            ..Default::default()
        };
        ui.name_next(tr(zh, "名称", "Name"));
        let mut save = ui.text_box("param-name", r, &mut d.name, opt).submitted;
        let b = at + vec2(left + 12.0, 0.0);
        ui.label(b, tr(zh, "内容", "Value"));
        let r = Rect::from_min_size(b + vec2(0.0, h), vec2(w - left - 12.0, CTRL_H));
        let opt = TextOpt {
            max: MAX_PARAM_CHARS,
            ..Default::default()
        };
        ui.name_next(tr(zh, "内容", "Value"));
        save |= ui.text_box("param-value", r, &mut d.value, opt).submitted;
        let mut y = r.max.y + 12.0;
        let ready = valid_name(&d.name);
        let odd = (!ready && !d.name.trim().is_empty())
            .then(|| tr(zh, "名称里不能有 { } =", "Names cannot contain { } =").to_owned());
        if let Some(e) = d.error.clone().or(odd) {
            y += ui.banner(pos2(at.x, y), w, Note::Error, &e) + 12.0;
        }
        let editing = d.old.is_some();
        let label = match editing {
            true => tr(zh, "保存修改", "Save changes"),
            false => tr(zh, "添加参数", "Add parameter"),
        };
        let look = if ready { Look::Primary } else { Look::Disabled };
        let mut end = pos2(at.x + w, y + CTRL_H / 2.0);
        save |= ui.button(&mut end, label, look, None);
        if editing && ui.button(&mut end, tr(zh, "取消", "Cancel"), Look::Secondary, None) {
            self.param = ParamDraft::default();
            ui.redo();
        } else if save && ready {
            match self.save_param() {
                Ok(0) => self.toast(
                    Tone::Success,
                    tr(zh, "参数已保存", "Parameter saved").into(),
                ),
                Ok(n) => self.toast(
                    Tone::Success,
                    match zh {
                        true => format!("参数已保存，用到它的 {n} 处也改了名称"),
                        false => format!("Saved. Updated {n} place(s) that use it"),
                    },
                ),
                Err(e) => self.param.error = Some(e),
            }
            ui.redo();
        }
        y + CTRL_H - at.y
    }

    fn param_row(&mut self, ui: &mut Ui, p: &Param, at: Pos2, w: f32) {
        let zh = self.zh();
        let cy = at.y + 26.0;
        let pal = ui.pal;
        ui.icon(Icon::Variable, pos2(at.x + 9.0, cy), 16.0, pal.text_muted);
        let room = w - 28.0 - CTRL_H * 2.0 - 20.0;
        let n = self.param_uses(&p.name);
        let used = match (n, zh) {
            (0, true) => "还没有用到".to_owned(),
            (0, false) => "Not used yet".to_owned(),
            (n, true) => format!("用在 {n} 处"),
            (n, false) => format!("Used in {n} place(s)"),
        };
        let x = at.x + 28.0;
        let t = ui.text(pos2(x, cy - 9.0), &p.name, font(14.0), pal.text, room * 0.6);
        ui.text(
            pos2(x + t + 12.0, cy - 9.0),
            &used,
            font(12.0),
            pal.text_hint,
            room * 0.4,
        );
        let (value, c) = match p.value.trim().is_empty() {
            true => (tr(zh, "空的", "Empty").to_owned(), pal.text_hint),
            false => (p.value.replace(['\r', '\n'], " "), pal.text_muted),
        };
        ui.text(pos2(x, cy + 11.0), &value, font(12.0), c, room);
        for (k, icon, tip) in [
            (0, Icon::Trash, tr(zh, "删除", "Delete")),
            (1, Icon::Pencil, tr(zh, "修改", "Edit")),
        ] {
            let x = at.x + w - CTRL_H - 34.0 * k as f32;
            let b = Rect::from_min_size(pos2(x, cy - CTRL_H / 2.0), Vec2::splat(CTRL_H));
            if !ui.tool(&format!("{}-{k}", p.name), b, icon, true, tip) {
                continue;
            }
            match (k, n) {
                (0, 0) => self.delete_param(&p.name),
                (0, _) => self.confirm = Some(Confirm::DeleteParam(p.name.clone())),
                _ => {
                    self.param = ParamDraft {
                        old: Some(p.name.clone()),
                        name: p.name.clone(),
                        value: p.value.clone(),
                        error: None,
                    };
                    ui.scroll_home("params");
                    ui.focus_text("param-value");
                }
            }
            ui.redo();
        }
    }

    #[cfg(test)]
    pub(super) fn try_param(
        &mut self,
        old: Option<&str>,
        name: &str,
        value: &str,
    ) -> Result<usize, String> {
        self.param = ParamDraft {
            old: old.map(str::to_owned),
            name: name.into(),
            value: value.into(),
            error: None,
        };
        self.save_param()
    }
}
