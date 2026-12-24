//! 编辑“窗口里的哪个控件”：在屏幕上选取，选完还能改。

use emath::{pos2, vec2, Rect};

use super::access::Role;
use super::app::{App, AppSlot, Cmd, Tone};
use super::editor::{app_box, Ask, Ctx, Editor};
use super::gfx::font;
use super::icons::Icon;
use super::text::TextOpt;
use super::tr;
use super::ui::{Look, Rows, Ui, CTRL_H, CTRL_RADIUS};
use crate::model::{ActionKind, FindBy, UiTarget, MAX_WAIT_S};
use crate::picker::Picked;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Want {
    /// 能按的控件，也可以只有位置。
    Click,
    Control,
    /// 要往里填的，只能是真正的控件。
    Input,
    Window,
}

impl Ctx<'_> {
    pub(super) fn target(
        &self,
        ui: &mut Ui,
        rows: &mut Rows,
        ed: &mut Editor,
        t: &mut UiTarget,
        want: Want,
    ) {
        let zh = self.zh;
        let window = want == Want::Window;
        let label = if window {
            tr(zh, "哪个窗口", "Window")
        } else {
            tr(zh, "哪个控件", "Control")
        };
        let set = if window {
            t.has_window()
        } else {
            t.is_ready(want == Want::Click)
        };
        let now = match (set, window) {
            (false, _) => tr(zh, "在屏幕上选取", "Pick on screen").to_owned(),
            (true, true) => t.window_label(zh),
            (true, false) => t.label(zh),
        };
        rows.y += ui.label(rows.at(), label);
        let r = Rect::from_min_size(rows.at(), vec2(rows.w, 40.0));
        let resp = ui.interact(ui.key("pick-target"), r, true);
        ui.acc.set(resp.id, |n| {
            n.role = Role::Button;
            n.name = tr(zh, "在屏幕上选取", "Pick on screen").to_owned();
            n.value = set.then(|| now.clone());
        });
        ui.paint_field(r, resp.id, resp.hovered, false);
        let cy = r.center().y;
        let c = ui.pal.text_muted;
        ui.icon(Icon::Crosshair, pos2(r.min.x + 20.0, cy), 18.0, c);
        let room = if set { rows.w - 130.0 } else { rows.w - 56.0 };
        ui.text(
            pos2(r.min.x + 38.0, cy),
            &now,
            font(14.0),
            ui.pal.text,
            room,
        );
        if set {
            let again = tr(zh, "重新选取", "Pick again");
            ui.text_right(
                pos2(r.max.x - 14.0, cy),
                again,
                font(12.0),
                ui.pal.text_hint,
            );
        }
        ui.ring(&resp, r, CTRL_RADIUS);
        if resp.clicked {
            ed.asks.push(Ask::PickTarget(want == Want::Click));
        }
        rows.y += 40.0 + 8.0;
        if set && t.has_window() {
            let mut left = pos2(rows.x, rows.y + CTRL_H / 2.0);
            let b = tr(zh, "看看找不找得到", "Test the match");
            if ui.button_left(&mut left, b, Look::Secondary, Some(Icon::Search)) {
                ed.asks.push(Ask::FindTarget(t.clone(), window));
            }
            rows.y += CTRL_H + 8.0;
        }
        if !set {
            let d = tr(
                zh,
                "Dction 会先让开。把光标移到目标上，按 Ctrl 或回车选中，按 Esc 取消。也可以在下面直接填写。",
                "Dction steps aside. Point at the target and press Ctrl or Enter to pick it, or Esc to cancel. You can also fill in the fields below.",
            );
            rows.y += ui.hint(rows.at(), rows.w, d) + 8.0;
        }

        if matches!(want, Want::Click | Want::Control) {
            let mut ways = vec![
                (
                    FindBy::Control,
                    tr(zh, "按控件名称找", "Find by control name"),
                ),
                (
                    FindBy::Text,
                    tr(zh, "按画面上的文字找", "Find by on-screen text"),
                ),
            ];
            // 没选取过就没有位置可用
            if want == Want::Click && ((t.x, t.y) != (0, 0) || t.by == FindBy::Point) {
                ways.push((FindBy::Point, tr(zh, "按固定位置点", "Click a fixed point")));
            }
            let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
            ui.name_next(tr(zh, "怎么找", "Find by"));
            if ui.select("find-by", r, &mut t.by, &ways) {
                ui.redo();
            }
            rows.y += CTRL_H + 8.0;
            let d = match t.by {
                FindBy::Control => "",
                FindBy::Text => tr(
                    zh,
                    "给认不出控件的软件用。在本机识别窗口画面，比按名称找慢，字太小可能认错。",
                    "For apps that do not expose controls. Reads the window image on this PC; slower, and tiny text may be misread.",
                ),
                FindBy::Point => tr(zh, "窗口大小或内容变了可能点错。", "May miss if the window layout changes."),
            };
            if !d.is_empty() {
                rows.y += ui.hint(rows.at(), rows.w, d) + 8.0;
            }
        }
        if !window && t.by != FindBy::Point {
            let hint = tr(zh, "写一部分也行", "Part of the name is enough");
            let name = match t.by {
                FindBy::Text => tr(zh, "画面上的文字", "On-screen text"),
                _ => tr(zh, "控件名称", "Control name"),
            };
            line(ui, rows, name, &mut t.name, hint);
        }
        // 有名称时用不着；没名称的控件靠它认
        if !window
            && t.by == FindBy::Control
            && t.role != 0
            && (t.name.trim().is_empty() || !t.near.is_empty())
        {
            let hint = tr(
                zh,
                "例如输入框左边的“用户名”",
                "e.g. the label left of a text box",
            );
            line(
                ui,
                rows,
                tr(zh, "旁边的文字", "Text beside it"),
                &mut t.near,
                hint,
            );
        }
        let half = (rows.w - 8.0) / 2.0;
        let y = rows.y;
        let mut bottom = y;
        let any = if window {
            ""
        } else {
            tr(zh, "留空为当前窗口", "Blank: current window")
        };
        let app = if window {
            tr(zh, "例如 chrome.exe", "e.g. chrome.exe")
        } else {
            any
        };
        for (i, name, value, hint) in [
            (0, tr(zh, "程序", "App"), &mut t.app, app),
            (
                1,
                tr(zh, "窗口标题含有", "Window title contains"),
                &mut t.title,
                tr(zh, "不限", "Any"),
            ),
        ] {
            let mut col = Rows::new(pos2(rows.x + (half + 8.0) * i as f32, y), half);
            if i == 0 {
                col.y += ui.label(col.at(), name);
                let r = Rect::from_min_size(col.at(), vec2(col.w, CTRL_H));
                ui.name_next(name);
                if app_box(ui, r, name, value, hint, zh) {
                    ed.asks.push(Ask::PickApp(AppSlot::Target));
                }
                col.y += CTRL_H + 12.0;
            } else {
                line(ui, &mut col, name, value, hint);
            }
            bottom = bottom.max(col.y);
        }
        rows.y = bottom;

        let mut sub = Rows::new(rows.at(), rows.w);
        let by_near = t.by == FindBy::Control && !t.near.trim().is_empty();
        if !window && t.by != FindBy::Point && t.nth > 0 && !by_near {
            let d = tr(zh, "窗口里有多个同样的目标", "Several targets match");
            let mut right = ui.row(&mut sub, tr(zh, "第几个", "Which one"), d, 140.0);
            let mut n = t.nth + 1;
            if ui.number("nth", &mut right, &mut n, 1_000, "") {
                t.nth = n.max(1) - 1;
            }
        }
        rows.y = sub.y;
    }

    /// 最多等多久，没做成怎么办。
    pub(super) fn patience(
        &self,
        ui: &mut Ui,
        rows: &mut Rows,
        secs: Option<&mut u32>,
        go_on: &mut bool,
    ) {
        let zh = self.zh;
        let mut sub = Rows::new(rows.at(), rows.w);
        if let Some(s) = secs {
            let d = tr(
                zh,
                "到时间还没有就算没做成；等待期间其他动作会排队",
                "It fails after this long. Other actions wait meanwhile",
            );
            let mut right = ui.row(&mut sub, tr(zh, "最多等", "Wait up to"), d, 140.0);
            ui.number("wait-s", &mut right, s, MAX_WAIT_S, tr(zh, " 秒", " s"));
        }
        let t = tr(zh, "没做成也继续", "Continue if it fails");
        let d = tr(
            zh,
            "关着时，后面的动作不再执行",
            "When off, the remaining steps are skipped",
        );
        if ui.switch_row(&mut sub, t, d, go_on) {
            ui.redo();
        }
        rows.y = sub.y;
    }
}

fn line(ui: &mut Ui, rows: &mut Rows, name: &str, value: &mut String, hint: &str) {
    rows.y += ui.label(rows.at(), name);
    let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
    let opt = TextOpt {
        hint,
        ..Default::default()
    };
    ui.name_next(name);
    ui.text_box(name, r, value, opt);
    rows.y += CTRL_H + 12.0;
}

impl App {
    pub(super) fn pick_target(&mut self, clicking: bool) {
        // 预览和截图不碰用户的屏幕
        if self.inert || self.picking.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (wake, zh) = (self.wake.clone(), self.zh());
        self.cancel_capture();
        self.picking = Some(rx);
        self.cmds.push(Cmd::Minimize);
        std::thread::spawn(move || {
            // 等窗口收下去，免得第一眼看到的是自己
            std::thread::sleep(std::time::Duration::from_millis(250));
            let _ = tx.send(crate::picker::run(clicking, zh));
            wake();
        });
    }

    pub(super) fn poll_target(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some(rx) = &self.picking else { return };
        let got = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
            Ok(t) => Some(t),
        };
        self.picking = None;
        self.cmds.push(Cmd::Raise);
        let zh = self.zh();
        match got {
            Some(Picked::Got(t)) => {
                let what = t.label(zh);
                self.picked_target(*t);
                self.toast(
                    Tone::Success,
                    format!("{}{what}", tr(zh, "已选取：", "Picked: ")),
                );
            }
            Some(Picked::Cancelled) => {
                self.toast(Tone::Info, tr(zh, "已取消选取", "Picking cancelled").into())
            }
            Some(Picked::Late) => self.toast(
                Tone::Warning,
                tr(
                    zh,
                    "两分钟没有选中东西，选取已结束，可以重新选取",
                    "Nothing was picked for two minutes. Try again",
                )
                .into(),
            ),
            None => self.toast(
                Tone::Error,
                tr(
                    zh,
                    "选取中途出错，详情见日志",
                    "Picking failed. See the log",
                )
                .into(),
            ),
        }
    }

    /// 找一遍，把找到的框在屏幕上，不点也不改。
    pub(super) fn find_target(&mut self, t: UiTarget, window: bool) {
        if self.inert || self.finding.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (wake, zh) = (self.wake.clone(), self.zh());
        self.finding = Some(rx);
        std::thread::spawn(move || {
            use crate::element::Miss;
            let (tone, text, all) = match crate::element::preview(&t, window) {
                Ok((all, at)) => {
                    let s = match (all.len(), zh) {
                        (1, true) => "找到了，已经框出来".to_owned(),
                        (1, false) => "Found and outlined".to_owned(),
                        (n, true) => format!("找到 {n} 个同样的，会用粗框的第 {} 个", at + 1),
                        (n, false) => {
                            format!("{n} matches; number {} (thick outline) is used", at + 1)
                        }
                    };
                    (Tone::Success, s, Some((all, at)))
                }
                Err(Miss::Failed(e)) => (Tone::Error, e, None),
                Err(_) => {
                    let s = tr(
                        zh,
                        "现在找不到。确认目标窗口开着；页面改过的话，重新选取一次",
                        "Not found. Check that the window is open, or pick it again if the page changed",
                    );
                    (Tone::Warning, s.to_owned(), None)
                }
            };
            let _ = tx.send((tone, text.clone()));
            wake();
            if let Some((all, at)) = all {
                crate::picker::flash(&all, at, &text);
            }
        });
    }

    pub(super) fn poll_found(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some(rx) = &self.finding else { return };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
            Ok((tone, text)) => self.toast(tone, text),
        }
        self.finding = None;
    }

    pub(super) fn picked_target(&mut self, new: UiTarget) {
        let Some(kind) = self.front_editor().map(|e| &mut e.node.kind) else {
            return;
        };
        let window = match kind {
            ActionKind::ActivateWindow { .. } => true,
            ActionKind::WaitFor { what, .. } => what.is_window(),
            _ => false,
        };
        let Some(t) = kind.target_mut() else { return };
        *t = if window {
            UiTarget {
                app: new.app,
                title: new.title,
                ..Default::default()
            }
        } else {
            new
        };
    }
}
