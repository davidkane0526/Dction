//! 窗口外壳：自绘标题栏、侧边导航、内容面板与窗口边缘缩放。
//!
//! 标题栏和侧边栏直接落在 DKMaterial 材质上，内容放在一整块浮起的面板里。

use super::controls::*;
use super::dialogs::{paint_app_mark, tr, ImportExportDialogState};
use super::icons::{paint_icon, Icon};
use super::theme::{font, font_semibold, mix, motion, Palette};
use super::{KeyManagerApp, Page, ToastKind};
use crate::model::UiLanguage;
use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, Rect, ResizeDirection, Sense, Ui, Vec2,
    ViewportCommand,
};

const SIDEBAR_W: f32 = 216.0;
const SHEET_GAP: f32 = 8.0;
const CAPTION_W: f32 = 46.0;
const EDGE: f32 = 5.0;

fn is_maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false))
}

fn fill_frame(pal: &Palette) -> egui::Frame {
    egui::Frame::none().fill(pal.canvas)
}

impl KeyManagerApp {
    pub(super) fn render_shell(&mut self, ctx: &egui::Context) {
        let pal = self.palette;
        if TITLEBAR_H > 0.0 {
            egui::TopBottomPanel::top("titlebar")
                .exact_height(TITLEBAR_H)
                .show_separator_line(false)
                .frame(fill_frame(&pal))
                .show(ctx, |ui| self.render_titlebar(ui));
        }
        egui::SidePanel::left("sidebar")
            .exact_width(SIDEBAR_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(fill_frame(&pal).inner_margin(egui::Margin {
                left: 12.0,
                right: 12.0,
                top: if TITLEBAR_H > 0.0 { 4.0 } else { 12.0 },
                bottom: 12.0,
            }))
            .show(ctx, |ui| self.render_sidebar(ui));
        egui::CentralPanel::default()
            .frame(fill_frame(&pal))
            .show(ctx, |ui| {
                let mut rect = ui.max_rect();
                rect.max -= Vec2::splat(SHEET_GAP);
                if TITLEBAR_H == 0.0 {
                    rect.min.y += SHEET_GAP;
                }
                ui.painter().rect(
                    rect,
                    CARD_RADIUS,
                    pal.sheet,
                    egui::Stroke::new(1.0_f32, pal.border),
                );
                let mut inner = rect.shrink2(vec2(24.0, 20.0));
                if self.page != Page::Actions && self.page != Page::Logs {
                    // 滚动页一直铺到面板底边，不在半空截断
                    inner.max.y = rect.bottom() - 4.0;
                }
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("sheet")
                        .max_rect(inner),
                );
                self.render_page(&mut child);
            });
    }

    // ------------------------------------------------------------ 标题栏

    fn render_titlebar(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let ctx = ui.ctx().clone();
        let bar = ui.max_rect();
        let maximized = is_maximized(&ctx);

        let drag = ui.interact(
            bar,
            ui.id().with("drag"),
            Sense {
                click: true,
                drag: true,
                focusable: false,
            },
        );
        if drag.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        let cy = bar.center().y;
        paint_app_mark(
            ui.painter(),
            &pal,
            Rect::from_center_size(pos2(bar.left() + 26.0, cy), Vec2::splat(20.0)),
        );
        ui.painter().text(
            pos2(bar.left() + 44.0, cy),
            Align2::LEFT_CENTER,
            "Dction",
            font_semibold(13.0),
            pal.text,
        );

        let mut x = bar.right();
        let mut caption = |ui: &mut Ui, icon: Icon, tip: &str, close: bool| {
            let r = Rect::from_min_size(pos2(x - CAPTION_W, bar.top()), vec2(CAPTION_W, 32.0));
            x -= CAPTION_W;
            let resp = ui.interact(
                r,
                ui.id().with(tip),
                Sense {
                    click: true,
                    drag: false,
                    focusable: false,
                },
            );
            let h = ctx.animate_bool_with_time(resp.id.with("hover"), resp.hovered(), motion());
            let bg = if close { pal.danger_fill } else { pal.press };
            ui.painter()
                .rect_filled(r, 0.0, mix(Color32::TRANSPARENT, bg, h));
            let fg = if close {
                mix(pal.text_muted, Color32::WHITE, h)
            } else {
                mix(pal.text_muted, pal.text, h)
            };
            paint_icon(
                ui.painter(),
                Rect::from_center_size(r.center(), Vec2::splat(14.0)),
                icon,
                fg,
            );
            resp.on_hover_text(tip).clicked()
        };
        if caption(ui, Icon::Close, tr(zh, "关闭", "Close"), true) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let (icon, tip) = if maximized {
            (Icon::Restore, tr(zh, "还原", "Restore"))
        } else {
            (Icon::Maximize, tr(zh, "最大化", "Maximize"))
        };
        if caption(ui, icon, tip, false) {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
        if caption(ui, Icon::Minimize, tr(zh, "最小化", "Minimize"), false) {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
    }

    /// 无边框窗口的边缘缩放。放在每帧最后，光标形状才不会被控件覆盖。
    pub(super) fn handle_window_edges(&self, ctx: &egui::Context) {
        if TITLEBAR_H == 0.0 || is_maximized(ctx) {
            return;
        }
        let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        // 拖动控件时划过边缘不算
        if ctx.input(|i| i.pointer.any_down() && !i.pointer.any_pressed()) {
            return;
        }
        let r = ctx.screen_rect();
        // 四角的命中区放宽，便于抓取
        let near = |d: f32, corner: bool| d <= if corner { EDGE * 2.0 } else { EDGE };
        let (l, rt, t, b) = (
            p.x - r.left(),
            r.right() - p.x,
            p.y - r.top(),
            r.bottom() - p.y,
        );
        let edge = l.min(rt).min(t).min(b) <= EDGE;
        if !edge {
            return;
        }
        let (w, e, n, s) = (near(l, true), near(rt, true), near(t, true), near(b, true));
        let dir = match (n, s, w, e) {
            (true, _, true, _) => ResizeDirection::NorthWest,
            (true, _, _, true) => ResizeDirection::NorthEast,
            (_, true, true, _) => ResizeDirection::SouthWest,
            (_, true, _, true) => ResizeDirection::SouthEast,
            _ if near(l, false) => ResizeDirection::West,
            _ if near(rt, false) => ResizeDirection::East,
            _ if near(t, false) => ResizeDirection::North,
            _ => ResizeDirection::South,
        };
        ctx.set_cursor_icon(match dir {
            ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
            ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
            ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
            ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        });
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
    }

    // ------------------------------------------------------------ 侧边栏

    fn render_sidebar(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        ui.spacing_mut().item_spacing.y = 2.0;

        let (folders, actions) = self.config.active_profile().count_stats();
        let clip = self
            .config
            .extended_clipboard
            .iter()
            .filter(|s| !s.is_empty())
            .count();
        for (page, icon, count) in [
            (Page::Actions, Icon::Actions, folders + actions),
            (
                Page::Exceptions,
                Icon::Shield,
                self.config.exceptions.len(),
            ),
            (Page::Modifiers, Icon::ModifierKey, 0),
            (Page::Clipboard, Icon::Clipboard, clip),
            (Page::Logs, Icon::Logs, 0),
            (Page::Options, Icon::Sliders, 0),
        ] {
            let count = (count > 0).then(|| count.to_string());
            let title = page.title(zh);
            if nav_item(ui, &pal, icon, title, self.page == page, count.as_deref()).clicked()
                && self.page != page
            {
                self.page = page;
                self.mark_ui_state_dirty();
                self.save_ui_state();
            }
        }

        // 底部：应用菜单与监听状态
        let (hook_active, hook_err) = self
            .engine
            .state
            .lock()
            .map(|s| (s.hook_active, s.hook_error.clone()))
            .unwrap_or((false, None));
        let area = ui.max_rect();
        let err = hook_err.as_ref().map(|e| {
            ui.painter()
                .layout(e.clone(), font(12.0), pal.danger, area.width() - 16.0)
        });
        let err_h = err.as_ref().map_or(0.0, |g| g.size().y + 8.0);
        let top = area.bottom() - 40.0 - err_h;
        if let Some(g) = err {
            ui.painter()
                .galley(pos2(area.left() + 8.0, top), g, pal.danger);
        }
        let row = Rect::from_min_max(pos2(area.left(), area.bottom() - 40.0), area.max);
        let mut bar = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("status")
                .max_rect(row)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let ui = &mut bar;
        ui.spacing_mut().item_spacing.x = 4.0;
        self.app_menu(ui);
        let (dot, text) = if self.config.paused {
            (pal.warning, tr(zh, "已暂停", "Paused"))
        } else if hook_err.is_some() {
            (pal.danger, tr(zh, "监听出错", "Hook error"))
        } else if hook_active {
            (pal.success, tr(zh, "监听中", "Listening"))
        } else {
            (pal.text_hint, tr(zh, "未监听", "Not listening"))
        };
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut running = !self.config.paused;
            let tip = tr(zh, "暂停或恢复全部映射", "Pause or resume all remapping");
            if switch(ui, &pal, &mut running).on_hover_text(tip).changed() {
                self.config.paused = !running;
                self.persist_and_sync();
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(12.0, 16.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.5, dot);
                label(ui, text, 12.0, pal.text);
            });
        });
    }

    fn app_menu(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let id = ui.id().with("app_menu");
        let open = ui.memory(|m| m.is_popup_open(id));
        let more = icon_button(ui, &pal, Icon::More, true, open, tr(zh, "菜单", "Menu"));
        if more.clicked() {
            toggle_popup(ui.ctx(), id);
        }
        popup(ui, &pal, id, more.rect, false, 216.0, |ui| {
            let mut picked = false;
            let t = tr(zh, "导入配置", "Import settings");
            if menu_item(ui, &pal, Some(Icon::Import), t, "", true, false) {
                self.import_export_dialog = Some(ImportExportDialogState::new(false, false));
                picked = true;
            }
            let t = tr(zh, "导出配置", "Export settings");
            if menu_item(ui, &pal, Some(Icon::Export), t, "", true, false) {
                self.open_export();
                picked = true;
            }
            let t = tr(zh, "立即保存", "Save now");
            if menu_item(ui, &pal, Some(Icon::Save), t, "", true, false) {
                if self.persist_and_sync() {
                    let t = tr(zh, "配置已保存", "Settings saved").to_owned();
                    self.toast(ToastKind::Success, t, false);
                }
                picked = true;
            }
            menu_separator(ui, &pal);
            let (next, name) = match self.config.language {
                UiLanguage::Chinese => (UiLanguage::English, "English"),
                _ => (UiLanguage::Chinese, "简体中文"),
            };
            if menu_item(ui, &pal, Some(Icon::Language), name, "", true, false) {
                self.config.language = next;
                self.persist_and_sync();
                picked = true;
            }
            let t = tr(zh, "关于 Dction", "About Dction");
            if menu_item(ui, &pal, Some(Icon::Info), t, "", true, false) {
                self.show_about = true;
                picked = true;
            }
            menu_separator(ui, &pal);
            let t = tr(zh, "退出", "Quit");
            if menu_item(ui, &pal, Some(Icon::Quit), t, "", true, false) {
                let ctx = ui.ctx().clone();
                self.quit(&ctx);
                picked = true;
            }
            if picked {
                close_popup(ui.ctx());
            }
        });
    }

    pub(super) fn open_export(&mut self) {
        self.import_export_dialog = Some(ImportExportDialogState::new(
            true,
            self.config.options.export_clipboard,
        ));
    }
}
