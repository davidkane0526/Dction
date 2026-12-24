//! “保密内容”页：用户自己填好密码、卡号之类，动作里只写名字。
//! 存好以后只能换掉或删除，不再显示出来。

use emath::{pos2, vec2, Rect, Vec2};

use super::app::{App, Confirm, Tone};
use super::gfx::font;
use super::icons::Icon;
use super::state::Page;
use super::text::TextOpt;
use super::tr;
use super::ui::{Look, Ui, CTRL_H};
use super::widgets::Note;
use crate::flow::valid_name;
use crate::vault::{self, wipe, MAX_CHARS};

const FORM_W: f32 = 640.0;

/// 正在填的一项。
#[derive(Default)]
pub struct Draft {
    name: String,
    value: String,
    reveal: bool,
    error: Option<String>,
}

impl Draft {
    /// 填了一半就离开时不留在内存里。
    pub(super) fn clear(&mut self) {
        wipe(&mut self.value);
        *self = Self::default();
    }
}

impl App {
    pub(super) fn secrets_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let d = tr(
            zh,
            "密码、卡号之类存在这里，动作里只写名字",
            "Keep passwords and numbers here; actions refer to them by name",
        );
        let top = ui.header(area, Page::Secrets.title(zh), d, 0.0);
        let view = Rect::from_min_max(
            pos2(area.min.x - 4.0, top),
            pos2(area.max.x + 4.0, area.max.y),
        );
        let w = area.width().min(FORM_W);
        ui.scroll("secrets", view, |ui, top| {
            let mut at = top + vec2(4.0, 0.0);
            at.y += ui.panel("draft", at, w, vec2(16.0, 14.0), |ui, at, w| {
                self.secret_form(ui, at, w)
            });
            at.y += 14.0;
            let all = vault::entries();
            if !all.is_empty() {
                at.y += ui.panel("saved", at, w, vec2(16.0, 6.0), |ui, at, w| {
                    let mut y = at.y;
                    for (i, e) in all.iter().enumerate() {
                        if i > 0 && !ui.mute {
                            ui.g.hline(at.x, at.x + w, y, ui.pal.divider);
                        }
                        self.secret_row(ui, e, pos2(at.x, y), w);
                        y += 48.0;
                    }
                    y - at.y
                });
                at.y += 14.0;
            }
            let t = tr(
                zh,
                "在“填写控件”或“模拟输入文本”里点“插入模板”就能选用，写法是 %km_secret{名称}。内容用 Windows DPAPI 加密，只有这台电脑上的这个账户能打开；不随配置导出，也不会出现在日志、变量和脚本里。以这个账户运行的其他程序仍有办法解开，卡片安全码这类内容建议改用“询问”动作，每次现填。",
                "Pick one from Insert template in Fill in a control or Type text; it is written as %km_secret{name}. Values are encrypted with Windows DPAPI for your account on this PC, are never exported, and stay out of logs, variables and scripts. Other programs running under your account could still decrypt them, so for things like card security codes use the Ask me action instead.",
            );
            at.y += ui.hint(at, w, t);
            at.y + 24.0 - top.y
        });
    }

    fn secret_form(&mut self, ui: &mut Ui, at: emath::Pos2, w: f32) -> f32 {
        let zh = self.zh();
        let d = &mut self.secret;
        let left = (w * 0.36).round();
        let right = w - left - 12.0;
        let h = ui.label(at, tr(zh, "名称", "Name"));
        let r = Rect::from_min_size(at + vec2(0.0, h), vec2(left, CTRL_H));
        let hint = tr(zh, "例如 会员密码", "e.g. Member password");
        let opt = TextOpt {
            hint,
            max: 64,
            ..Default::default()
        };
        let mut save = ui.text_box("secret-name", r, &mut d.name, opt).submitted;
        let b = at + vec2(left + 12.0, 0.0);
        ui.label(b, tr(zh, "内容", "Value"));
        let r = Rect::from_min_size(b + vec2(0.0, h), vec2(right, CTRL_H));
        if d.value.capacity() == 0 {
            // 一次留够地方，免得边打边搬家，在内存里留下好几份
            d.value.reserve(MAX_CHARS * 3);
        }
        let opt = TextOpt {
            secret: true,
            reveal: d.reveal,
            right: 32.0,
            max: MAX_CHARS,
            ..Default::default()
        };
        save |= ui.text_box("secret-value", r, &mut d.value, opt).submitted;
        let eye = Rect::from_center_size(pos2(r.max.x - 16.0, r.center().y), Vec2::splat(26.0));
        let (icon, tip) = match d.reveal {
            true => (Icon::EyeOff, tr(zh, "遮住", "Hide")),
            false => (Icon::Eye, tr(zh, "显示出来", "Show")),
        };
        if ui.icon_button("reveal", eye, icon, false, tip).clicked {
            d.reveal = !d.reveal;
            ui.redo();
        }
        let mut y = r.max.y + 12.0;
        if let Some(e) = &d.error {
            y += ui.banner(pos2(at.x, y), w, Note::Error, e) + 12.0;
        }
        let ready = valid_name(&d.name) && !d.value.is_empty();
        let known = vault::entries().iter().any(|e| e.name == d.name.trim());
        let label = match known {
            true => tr(zh, "换成新内容", "Replace"),
            false => tr(zh, "保存", "Save"),
        };
        let look = if ready { Look::Primary } else { Look::Disabled };
        let mut end = pos2(at.x + w, y + CTRL_H / 2.0);
        save |= ui.button(&mut end, label, look, None);
        if save && ready {
            match vault::save(&d.name, &d.value) {
                Ok(()) => {
                    d.clear();
                    let t = tr(zh, "已加密保存", "Saved and encrypted");
                    self.toast(Tone::Success, t.into());
                }
                Err(e) => d.error = Some(e),
            }
            ui.redo();
        }
        y + CTRL_H - at.y
    }

    fn secret_row(&mut self, ui: &mut Ui, e: &vault::Entry, at: emath::Pos2, w: f32) {
        let zh = self.zh();
        let cy = at.y + 24.0;
        let pal = ui.pal;
        ui.icon(Icon::Lock, pos2(at.x + 9.0, cy), 16.0, pal.text_muted);
        let used = ui.text(
            pos2(at.x + 28.0, cy),
            &e.name,
            font(14.0),
            pal.text,
            w * 0.5,
        );
        let (t, c) = match e.ok {
            true => ("••••••", pal.text_hint),
            false => (
                tr(
                    zh,
                    "在这台电脑上打不开，请重新填写",
                    "Cannot be opened here; enter it again",
                ),
                pal.warning,
            ),
        };
        let x = at.x + 28.0 + used + 14.0;
        ui.text(pos2(x, cy), t, font(12.0), c, at.x + w - 80.0 - x);
        for (k, icon, tip) in [
            (0, Icon::Trash, tr(zh, "删除", "Delete")),
            (1, Icon::Pencil, tr(zh, "换成新内容", "Replace")),
        ] {
            let x = at.x + w - CTRL_H - 34.0 * k as f32;
            let b = Rect::from_min_size(pos2(x, cy - CTRL_H / 2.0), Vec2::splat(CTRL_H));
            if !ui.tool(&format!("{}-{k}", e.name), b, icon, true, tip) {
                continue;
            }
            if k == 0 {
                self.confirm = Some(Confirm::DeleteSecret(e.name.clone()));
            } else {
                self.secret.clear();
                self.secret.name = e.name.clone();
                ui.focus_text("secret-value");
            }
            ui.redo();
        }
    }
}
