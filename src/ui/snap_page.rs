//! 窗口吸附页：开关、修饰键、预设布局，以及可以直接拖动的区域编辑图。改动立即生效。

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::App;
use super::gfx::font;
use super::icons::Icon;
use super::state::Page;
use super::tr;
use super::ui::{id, Look, Ui, CTRL_H, SMALL_RADIUS};
use crate::model::{Area, Placement, SnapKey, SnapOptions, MAX_SNAP_AREAS};

/// 拖动时对齐到这么细的格子，三分和四分都落在格子上。
const GRID: f32 = 1.0 / 24.0;

#[derive(Default)]
pub struct SnapEdit {
    selected: usize,
    /// 正在拖：是否改大小、按下的位置、拖动前的区域。
    drag: Option<(bool, Pos2, Area)>,
}

fn presets() -> [Vec<Area>; 4] {
    use Placement::*;
    let of = |p: &[Placement]| p.iter().filter_map(|p| p.area()).collect::<Vec<_>>();
    let quarter = |x, w| Area {
        x,
        y: 0,
        w,
        h: 1000,
    };
    [
        of(&[LeftHalf, RightHalf]),
        of(&[LeftThird, CenterThird, RightThird]),
        vec![quarter(0, 250), quarter(250, 500), quarter(750, 250)],
        of(&[TopLeft, TopRight, BottomLeft, BottomRight]),
    ]
}

/// 把拖动的距离加到区域上，对齐格子，不出屏幕。
fn dragged(from: Area, resize: bool, by: Vec2) -> Area {
    let snap = |v: f32| ((v / 1000.0 / GRID).round() * GRID * 1000.0).round();
    let min = Area::MIN as f32;
    let (x, y, w, h) = (from.x as f32, from.y as f32, from.w as f32, from.h as f32);
    let to = if resize {
        let right = snap(x + w + by.x).clamp(x + min, 1000.0);
        let bottom = snap(y + h + by.y).clamp(y + min, 1000.0);
        (x, y, right - x, bottom - y)
    } else {
        (
            snap(x + by.x).clamp(0.0, 1000.0 - w),
            snap(y + by.y).clamp(0.0, 1000.0 - h),
            w,
            h,
        )
    };
    Area {
        x: to.0 as u16,
        y: to.1 as u16,
        w: to.2 as u16,
        h: to.3 as u16,
    }
    .clamped()
}

impl App {
    pub(super) fn snap_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let d = tr(
            zh,
            "拖动窗口时显示分区，松手后窗口填满那一块",
            "Drop a dragged window on an area to make it fill that part of the screen",
        );
        let top = ui.header(area, Page::Snap.title(zh), d, 0.0);
        let view = Rect::from_min_max(
            pos2(area.min.x - 4.0, top),
            pos2(area.max.x + 4.0, area.max.y),
        );
        let w = area.width();
        let mut snap = self.config.options.snap.clone();
        ui.scroll("snap", view, |ui, top| {
            let mut at = top + vec2(4.0, 0.0);
            at.y = ui.group(tr(zh, "开关", "Behavior"), at, w, |ui, rows| {
                ui.switch_row(
                    rows,
                    tr(zh, "拖动窗口时吸附", "Snap dragged windows"),
                    tr(
                        zh,
                        "区域和下面的布局一致，光标在哪块就填满哪块",
                        "Areas follow the layout below; the one under the cursor is filled",
                    ),
                    &mut snap.enabled,
                );
                let t = tr(zh, "什么时候显示分区", "Show the areas");
                let right = ui.row(rows, t, "", 208.0);
                let keys = [
                    (SnapKey::Shift, tr(zh, "按住 Shift 时", "While holding Shift")),
                    (SnapKey::Ctrl, tr(zh, "按住 Ctrl 时", "While holding Ctrl")),
                    (SnapKey::Alt, tr(zh, "按住 Alt 时", "While holding Alt")),
                    (SnapKey::Always, tr(zh, "一拖动就显示", "On every drag")),
                ];
                ui.dropdown("snap-key", right, 200.0, &mut snap.key, &keys);
            });
            at.y = ui.group(tr(zh, "布局", "Layout"), at, w, |ui, rows| {
                let names = [
                    tr(zh, "左右两分", "Halves"),
                    tr(zh, "三等分", "Thirds"),
                    tr(zh, "中间宽两侧窄", "Wide center"),
                    tr(zh, "四宫格", "Quarters"),
                ];
                let all = presets();
                rows.y += 12.0;
                let chips: Vec<_> = names
                    .iter()
                    .zip(&all)
                    .map(|(n, a)| (*n, *a == snap.areas))
                    .collect();
                let (hit, h) = ui.chips("preset", rows.at(), rows.w, &chips);
                rows.y += h + 14.0;
                if let Some(i) = hit {
                    snap.areas = all[i].clone();
                    self.snap.selected = 0;
                    ui.redo();
                }
                // 跟着窗口变大，但一屏里要放得下
                let cw = rows.w.min(((view.height() - 400.0) * 2.0).max(560.0));
                let left = ((rows.w - cw) / 2.0).round();
                let screen = Rect::from_min_size(rows.at() + vec2(left, 0.0), vec2(cw, (cw * 0.5).round()));
                self.canvas(ui, screen, &mut snap);
                rows.y = screen.max.y + 12.0;
                self.area_controls(ui, rows.at(), &mut snap, zh);
                rows.y += CTRL_H + 12.0;
                let t = tr(
                    zh,
                    "拖动区域移动位置，拖右下角改大小。每块屏幕都用同一套布局。",
                    "Drag an area to move it, or its lower right corner to resize. Every display uses this layout.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t) + 14.0;
            });
            let t = tr(
                zh,
                "想用按键或鼠标手势摆放窗口：新建触发器，动作选“系统命令”里的“摆到屏幕的某一块”。",
                "To place windows with a key or gesture, create a trigger and choose System command, then Snap to part of the screen.",
            );
            at.y += ui.hint(at, w, t);
            at.y - top.y + 16.0
        });
        if snap != self.config.options.snap {
            self.config.options.snap = snap;
            if self.snap.drag.is_none() {
                self.persist_and_sync();
            } else {
                self.snap_moved();
            }
            ui.redo();
        }
        if self.snap.drag.is_some() && !ui.input.down {
            self.snap.drag = None;
            self.persist_and_sync();
        }
    }

    fn canvas(&mut self, ui: &mut Ui, screen: Rect, snap: &mut SnapOptions) {
        let pal = ui.pal;
        ui.fill(screen, 10.0, pal.field);
        self.snap.selected = self.snap.selected.min(snap.areas.len().saturating_sub(1));
        let place = |a: Area| {
            let (l, t, r, b) = a.to_px((0, 0, screen.width() as i32, screen.height() as i32));
            Rect::from_min_max(
                screen.min + vec2(l as f32, t as f32),
                screen.min + vec2(r as f32, b as f32),
            )
            .shrink(3.0)
        };
        // 选中的画在最上面，也最先接住鼠标
        let sel = self.snap.selected;
        let mut order: Vec<usize> = (0..snap.areas.len()).filter(|i| *i != sel).collect();
        order.push(sel);
        let corner = |r: Rect| Rect::from_center_size(r.max - vec2(9.0, 9.0), Vec2::splat(20.0));
        let hit = order.iter().rev().copied().find(|i| {
            snap.areas
                .get(*i)
                .is_some_and(|a| ui.input.mouse.is_some_and(|m| place(*a).contains(m)))
        });
        if let Some(i) = hit {
            let r = place(snap.areas[i]);
            let resp = ui.interact(id(("snap-area", i)), r, false);
            if resp.pressed {
                let resize = ui.input.mouse.is_some_and(|m| corner(r).contains(m));
                self.snap.selected = i;
                self.snap.drag = ui.input.mouse.map(|m| (resize, m, snap.areas[i]));
                ui.redo();
            }
        }
        if let (Some((resize, from, was)), Some(m)) = (self.snap.drag, ui.input.mouse) {
            let by = (m - from) / screen.size() * 1000.0;
            if by.length() > 4.0 {
                if let Some(a) = snap.areas.get_mut(self.snap.selected) {
                    *a = dragged(was, resize, by);
                }
            }
        }
        for i in order {
            let Some(a) = snap.areas.get(i) else { continue };
            let r = place(*a);
            let on = i == self.snap.selected;
            ui.fill(
                r,
                SMALL_RADIUS,
                if on { pal.accent_soft } else { pal.raised },
            );
            let c = if on { pal.accent } else { pal.control_border };
            ui.stroke(r, SMALL_RADIUS, if on { 1.5 } else { 1.0 }, c);
            let c = if on { pal.accent } else { pal.text_muted };
            ui.text_center(r.center(), &(i + 1).to_string(), font(16.0), c);
            if on {
                ui.circle(r.max - vec2(9.0, 9.0), 4.0, pal.accent);
            }
        }
    }

    fn area_controls(&mut self, ui: &mut Ui, at: Pos2, snap: &mut SnapOptions, zh: bool) {
        let mut left = at + vec2(0.0, CTRL_H / 2.0);
        let look = if snap.areas.len() < MAX_SNAP_AREAS {
            Look::Secondary
        } else {
            Look::Disabled
        };
        let t = tr(zh, "添加区域", "Add area");
        if ui.button_left(&mut left, t, look, Some(Icon::Plus)) {
            snap.areas.push(Area {
                x: 250,
                y: 250,
                w: 500,
                h: 500,
            });
            self.snap.selected = snap.areas.len() - 1;
            ui.redo();
        }
        // 至少留一块，不然开着也没有用
        let look = if snap.areas.len() > 1 {
            Look::Ghost
        } else {
            Look::Disabled
        };
        let t = tr(zh, "删除选中的区域", "Delete selected area");
        if ui.button_left(&mut left, t, look, Some(Icon::Trash)) && snap.areas.len() > 1 {
            snap.areas.remove(self.snap.selected);
            ui.redo();
        }
    }

    /// 拖动途中只更新画面，不落盘。
    fn snap_moved(&mut self) {
        self.options.opts.snap = self.config.options.snap.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_snaps_to_the_grid_and_stays_on_screen() {
        let a = Area {
            x: 0,
            y: 0,
            w: 500,
            h: 1000,
        };
        assert_eq!(dragged(a, false, vec2(330.0, 0.0)).x, 333);
        let far = dragged(a, false, vec2(900.0, -50.0));
        assert_eq!((far.x, far.y), (500, 0));
        assert_eq!(dragged(a, true, vec2(-255.0, 0.0)).w, 250);
        assert_eq!(dragged(a, true, vec2(-900.0, -2000.0)).w, Area::MIN);
    }

    #[test]
    fn presets_cover_the_screen() {
        for p in presets() {
            let total: u32 = p.iter().map(|a| a.w as u32 * a.h as u32).sum();
            assert_eq!(total, 1_000_000);
        }
    }
}
