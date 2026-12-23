//! Din 风格线性图标：全部用 egui Painter 以 1.6px 圆头描边绘制，
//! 覆盖导航、工具栏与 13 类动作 + 分隔符。图标在 24×24 设计网格上定义，
//! 绘制时按目标矩形缩放。

use crate::model::ActionKind;
use egui::{pos2, Color32, Painter, Pos2, Rect, Stroke, Ui, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Icon {
    // 导航
    Actions,
    Shield,
    ModifierKey,
    Clipboard,
    Logs,
    Sliders,
    // 工具栏 / 通用
    Plus,
    FolderPlus,
    Separator,
    Pencil,
    Trash,
    Copy,
    Cut,
    Paste,
    Play,
    Pause,
    Search,
    ChevronRight,
    ChevronDown,
    ChevronUp,
    Check,
    Close,
    Import,
    Export,
    Profile,
    More,
    Refresh,
    Folder,
    Keyboard,
    // 13 类动作
    PopupMenu,
    KeyCombo,
    Block,
    Sequence,
    TypeText,
    PasteText,
    Launch,
    Web,
    Mail,
    Screenshot,
    System,
    Control,
    ExtClipboard,
    SeparatorLine,
}

impl Icon {
    pub fn for_action(kind: &ActionKind) -> Icon {
        match kind {
            ActionKind::PopupMenu { .. } => Icon::PopupMenu,
            ActionKind::MenuSeparator => Icon::SeparatorLine,
            ActionKind::KeyCombination { .. } => Icon::KeyCombo,
            ActionKind::KeyBlocking { .. } => Icon::Block,
            ActionKind::KeySequence { .. } => Icon::Sequence,
            ActionKind::TypeText { .. } => Icon::TypeText,
            ActionKind::PasteText { .. } => Icon::PasteText,
            ActionKind::LaunchProgram { .. } => Icon::Launch,
            ActionKind::OpenWebPage { .. } => Icon::Web,
            ActionKind::CreateEmail { .. } => Icon::Mail,
            ActionKind::MakeScreenshot { .. } => Icon::Screenshot,
            ActionKind::SystemCommand { .. } => Icon::System,
            ActionKind::KeyManagerControl { .. } => Icon::Control,
            ActionKind::ExtendedClipboard { .. } => Icon::ExtClipboard,
        }
    }
}

/// 在 ui 中分配 `size` 方块并绘制图标。
pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_icon(ui.painter(), rect, icon, color);
    }
}

/// 在给定矩形内绘制图标（24 网格坐标映射）。
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height()) / 24.0;
    let origin = pos2(rect.center().x - 12.0 * s, rect.center().y - 12.0 * s);
    let p = |x: f32, y: f32| pos2(origin.x + x * s, origin.y + y * s);
    let stroke = Stroke::new((1.6 * s).max(1.0), color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([p(a.0, a.1), p(b.0, b.1)], stroke);
    };
    let poly = |pts: &[(f32, f32)]| {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(egui::Shape::line(v, stroke));
    };
    let closed = |pts: &[(f32, f32)]| {
        let mut v: Vec<Pos2> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        if let Some(first) = v.first().copied() {
            v.push(first);
        }
        painter.add(egui::Shape::line(v, stroke));
    };
    let rrect = |x: f32, y: f32, w: f32, h: f32, r: f32| {
        let rr = Rect::from_min_size(p(x, y), Vec2::new(w * s, h * s));
        painter.rect_stroke(rr, r * s, stroke);
    };
    let circle = |x: f32, y: f32, r: f32| {
        painter.circle_stroke(p(x, y), r * s, stroke);
    };
    let dot = |x: f32, y: f32, r: f32| {
        painter.circle_filled(p(x, y), r * s, color);
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| {
        let steps = 24;
        let pts: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * (i as f32 / steps as f32);
                p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        painter.add(egui::Shape::line(pts, stroke));
    };

    match icon {
        Icon::Actions | Icon::Keyboard => {
            rrect(2.5, 6.0, 19.0, 12.0, 2.5);
            for (x, y) in [
                (6.0, 9.5),
                (10.0, 9.5),
                (14.0, 9.5),
                (18.0, 9.5),
                (6.0, 13.0),
                (18.0, 13.0),
            ] {
                dot(x, y, 0.9);
            }
            line((9.0, 15.2), (15.0, 15.2));
        }
        Icon::Shield => {
            poly(&[(12.0, 3.0), (19.0, 5.5), (19.0, 11.0)]);
            arc(12.0, 11.0, 7.0, 0.0, std::f32::consts::PI * 0.55);
            poly(&[(12.0, 3.0), (5.0, 5.5), (5.0, 11.0)]);
            arc(
                12.0,
                11.0,
                7.0,
                std::f32::consts::PI,
                std::f32::consts::PI * 0.45,
            );
            poly(&[(9.0, 11.5), (11.2, 13.7), (15.2, 9.3)]);
        }
        Icon::ModifierKey | Icon::KeyCombo => {
            rrect(3.0, 7.0, 18.0, 10.0, 2.5);
            line((7.0, 10.5), (7.0, 13.5));
            line((7.0, 10.5), (10.5, 10.5));
            line((10.5, 10.5), (10.5, 13.5));
            line((14.0, 13.5), (17.5, 13.5));
        }
        Icon::Clipboard | Icon::Paste | Icon::ExtClipboard => {
            rrect(6.0, 4.5, 12.0, 16.5, 2.0);
            rrect(9.0, 2.5, 6.0, 4.0, 1.2);
            line((9.5, 11.0), (14.5, 11.0));
            line((9.5, 14.5), (14.5, 14.5));
            line((9.5, 18.0), (12.5, 18.0));
        }
        Icon::Logs => {
            rrect(3.5, 4.0, 17.0, 16.0, 2.5);
            poly(&[(7.0, 9.0), (10.0, 11.5), (7.0, 14.0)]);
            line((12.0, 15.5), (17.0, 15.5));
        }
        Icon::Sliders | Icon::System => {
            line((4.0, 7.0), (20.0, 7.0));
            line((4.0, 12.0), (20.0, 12.0));
            line((4.0, 17.0), (20.0, 17.0));
            circle(9.0, 7.0, 2.2);
            circle(15.0, 12.0, 2.2);
            circle(7.0, 17.0, 2.2);
        }
        Icon::Plus => {
            line((12.0, 5.0), (12.0, 19.0));
            line((5.0, 12.0), (19.0, 12.0));
        }
        Icon::Folder | Icon::FolderPlus | Icon::PopupMenu => {
            poly(&[
                (3.0, 19.0),
                (3.0, 6.5),
                (9.5, 6.5),
                (12.0, 9.0),
                (21.0, 9.0),
                (21.0, 19.0),
                (3.0, 19.0),
            ]);
            if icon == Icon::FolderPlus {
                line((12.0, 12.0), (12.0, 16.5));
                line((9.75, 14.25), (14.25, 14.25));
            } else if icon == Icon::PopupMenu {
                line((7.0, 13.0), (17.0, 13.0));
                line((7.0, 16.0), (13.0, 16.0));
            }
        }
        Icon::Separator | Icon::SeparatorLine => {
            line((4.0, 9.0), (20.0, 9.0));
            line((4.0, 15.0), (20.0, 15.0));
            dot(12.0, 12.0, 1.1);
        }
        Icon::Pencil => {
            poly(&[
                (4.0, 20.0),
                (5.2, 15.8),
                (16.5, 4.5),
                (19.5, 7.5),
                (8.2, 18.8),
                (4.0, 20.0),
            ]);
            line((14.5, 6.5), (17.5, 9.5));
        }
        Icon::Trash => {
            line((4.0, 6.5), (20.0, 6.5));
            poly(&[(6.0, 6.5), (7.0, 20.0), (17.0, 20.0), (18.0, 6.5)]);
            poly(&[(9.5, 6.5), (9.5, 4.0), (14.5, 4.0), (14.5, 6.5)]);
            line((10.0, 10.0), (10.3, 16.5));
            line((14.0, 10.0), (13.7, 16.5));
        }
        Icon::Copy => {
            rrect(9.0, 9.0, 11.0, 11.0, 2.0);
            poly(&[
                (5.0, 15.0),
                (4.0, 15.0),
                (4.0, 4.0),
                (15.0, 4.0),
                (15.0, 5.0),
            ]);
        }
        Icon::Cut => {
            circle(6.5, 6.5, 2.8);
            circle(6.5, 17.5, 2.8);
            line((8.6, 8.4), (20.0, 19.0));
            line((8.6, 15.6), (20.0, 5.0));
        }
        Icon::Play => {
            poly(&[(8.0, 5.0), (19.0, 12.0), (8.0, 19.0), (8.0, 5.0)]);
        }
        Icon::Pause => {
            line((8.5, 5.0), (8.5, 19.0));
            line((15.5, 5.0), (15.5, 19.0));
        }
        Icon::Search => {
            circle(10.5, 10.5, 6.5);
            line((15.3, 15.3), (20.5, 20.5));
        }
        Icon::ChevronRight => {
            poly(&[(9.0, 5.0), (16.0, 12.0), (9.0, 19.0)]);
        }
        Icon::ChevronDown => {
            poly(&[(5.0, 9.0), (12.0, 16.0), (19.0, 9.0)]);
        }
        Icon::ChevronUp => {
            poly(&[(5.0, 15.0), (12.0, 8.0), (19.0, 15.0)]);
        }
        Icon::Check => {
            poly(&[(4.5, 12.5), (9.5, 17.5), (19.5, 6.5)]);
        }
        Icon::Close => {
            line((6.0, 6.0), (18.0, 18.0));
            line((18.0, 6.0), (6.0, 18.0));
        }
        Icon::Import => {
            line((12.0, 3.5), (12.0, 14.0));
            poly(&[(7.5, 10.0), (12.0, 14.5), (16.5, 10.0)]);
            poly(&[(4.0, 16.0), (4.0, 20.5), (20.0, 20.5), (20.0, 16.0)]);
        }
        Icon::Export => {
            line((12.0, 14.5), (12.0, 4.0));
            poly(&[(7.5, 8.0), (12.0, 3.5), (16.5, 8.0)]);
            poly(&[(4.0, 16.0), (4.0, 20.5), (20.0, 20.5), (20.0, 16.0)]);
        }
        Icon::Profile => {
            circle(12.0, 8.0, 3.8);
            arc(12.0, 20.5, 6.5, std::f32::consts::PI, std::f32::consts::TAU);
        }
        Icon::More => {
            dot(5.0, 12.0, 1.4);
            dot(12.0, 12.0, 1.4);
            dot(19.0, 12.0, 1.4);
        }
        Icon::Refresh => {
            arc(
                12.0,
                12.0,
                7.5,
                -std::f32::consts::FRAC_PI_2,
                std::f32::consts::PI * 1.15,
            );
            poly(&[(19.5, 4.0), (19.2, 8.6), (14.8, 7.4)]);
        }
        Icon::Block => {
            circle(12.0, 12.0, 8.5);
            line((6.0, 6.0), (18.0, 18.0));
        }
        Icon::Sequence => {
            rrect(3.5, 4.0, 7.0, 7.0, 1.8);
            rrect(13.5, 13.0, 7.0, 7.0, 1.8);
            poly(&[(10.5, 7.5), (17.0, 7.5), (17.0, 13.0)]);
            poly(&[(14.8, 10.8), (17.0, 13.2), (19.2, 10.8)]);
        }
        Icon::TypeText => {
            line((5.0, 5.5), (19.0, 5.5));
            line((12.0, 5.5), (12.0, 18.5));
            line((8.5, 18.5), (15.5, 18.5));
        }
        Icon::PasteText => {
            rrect(6.0, 4.5, 12.0, 16.5, 2.0);
            rrect(9.0, 2.5, 6.0, 4.0, 1.2);
            line((9.0, 11.0), (15.0, 11.0));
            line((12.0, 11.0), (12.0, 16.5));
            line((10.0, 16.5), (14.0, 16.5));
        }
        Icon::Launch => {
            poly(&[(5.0, 19.0), (5.0, 5.0), (12.0, 5.0)]);
            poly(&[(12.0, 3.5), (20.5, 3.5), (20.5, 12.0)]);
            line((20.0, 4.0), (11.0, 13.0));
            poly(&[(19.0, 13.0), (19.0, 19.0), (5.0, 19.0)]);
        }
        Icon::Web => {
            circle(12.0, 12.0, 8.8);
            line((3.2, 12.0), (20.8, 12.0));
            // 经线椭圆（两段弧近似）
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = std::f32::consts::TAU * i as f32 / 24.0;
                    p(12.0 + 4.2 * a.cos(), 12.0 + 8.8 * a.sin())
                })
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
        }
        Icon::Mail => {
            rrect(3.0, 5.5, 18.0, 13.0, 2.0);
            poly(&[(3.5, 7.0), (12.0, 13.5), (20.5, 7.0)]);
        }
        Icon::Screenshot => {
            poly(&[(8.5, 4.0), (4.0, 4.0), (4.0, 8.5)]);
            poly(&[(15.5, 4.0), (20.0, 4.0), (20.0, 8.5)]);
            poly(&[(20.0, 15.5), (20.0, 20.0), (15.5, 20.0)]);
            poly(&[(8.5, 20.0), (4.0, 20.0), (4.0, 15.5)]);
            circle(12.0, 12.0, 3.4);
        }
        Icon::Control => {
            circle(12.0, 12.0, 8.8);
            line((8.5, 9.0), (8.5, 15.0));
            line((15.5, 9.0), (15.5, 15.0));
        }
    }
    let _ = closed;
}

/// 动作树行内的小图标（带启用/禁用色）。
pub fn paint_action_icon(
    ui: &mut Ui,
    kind: &ActionKind,
    enabled: bool,
    pal: &super::theme::Palette,
) {
    let color = if enabled {
        pal.text_muted
    } else {
        pal.icon_disabled
    };
    icon(ui, Icon::for_action(kind), 18.0, color);
}
