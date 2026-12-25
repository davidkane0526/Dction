//! 线性图标：路径数据取自 Lucide（ISC License，24×24 网格），运行时解析一次并缓存为折线，
//! 再以统一线宽 + 圆头线帽描边。不引入 SVG 渲染依赖。

use crate::model::{ActionKind, Special};
use emath::{pos2, vec2, Pos2, Vec2};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    // 导航
    Actions,
    Shield,
    ModifierKey,
    Clipboard,
    Logs,
    Sliders,
    Snap,
    // 触发器种类
    Mouse,
    Gesture,
    Expand,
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
    Search,
    ChevronRight,
    ChevronDown,
    ChevronUp,
    ArrowUp,
    ArrowDown,
    Check,
    Close,
    Import,
    Export,
    More,
    Folder,
    Keyboard,
    Duplicate,
    Eraser,
    Save,
    Quit,
    Language,
    // 状态
    Info,
    Success,
    Warning,
    Error,
    // 窗口按钮
    Minimize,
    Maximize,
    Restore,
    // 13 类动作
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
    // 宏步骤
    Cursor,
    Clock,
    // 应用与选项
    Apps,
    Window,
    Theme,
    Layers,
    Droplet,
    Gem,
    Ruler,
    Blend,
    Contrast,
    Edge,
    Rocket,
    Taskbar,
    Tray,
    Record,
    Stop,
    Archive,
    Beta,
    Refresh,
    Steps,
    Browse,
    Keep,
    // 脚本、流程与触发方式
    Terminal,
    Variable,
    Branch,
    Otherwise,
    Repeat,
    BlockEnd,
    Touchpad,
    Corner,
    Abbrev,
    Link,
    // 操作窗口里的控件
    Crosshair,
    ClickAt,
    ReadText,
    Hourglass,
    // 询问、核对与保密内容
    Ask,
    Verify,
    Lock,
    Group,
    FoldAll,
    UnfoldAll,
    History,
    Replace,
    Eye,
    EyeOff,
    Assistant,
}

impl Icon {
    pub fn for_special(s: &Special) -> Icon {
        match s {
            Special::DoubleTap { .. } => Icon::ModifierKey,
            Special::Corner { .. } => Icon::Corner,
            Special::HoldWheel { .. } => Icon::Mouse,
            Special::Typed { .. } => Icon::Abbrev,
            Special::Touch { .. } => Icon::Touchpad,
            Special::External => Icon::Link,
        }
    }

    pub fn for_action(kind: &ActionKind) -> Icon {
        match kind {
            ActionKind::PopupMenu { .. } => Icon::Folder,
            ActionKind::MenuSeparator => Icon::Separator,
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
            ActionKind::RunScript { .. } => Icon::Terminal,
            ActionKind::SetVariable { .. } => Icon::Variable,
            ActionKind::If { .. } => Icon::Branch,
            ActionKind::Else => Icon::Otherwise,
            ActionKind::Repeat { .. } => Icon::Repeat,
            ActionKind::End => Icon::BlockEnd,
            ActionKind::ClickElement { .. } => Icon::ClickAt,
            ActionKind::FillElement { .. } => Icon::Abbrev,
            ActionKind::ReadElement { .. } => Icon::ReadText,
            ActionKind::WaitFor { .. } => Icon::Hourglass,
            ActionKind::ActivateWindow { .. } => Icon::Window,
            ActionKind::Ask { .. } => Icon::Ask,
            ActionKind::Check { .. } => Icon::Verify,
            ActionKind::Group { .. } => Icon::Group,
        }
    }
}

/// SVG path data（`d` 属性），多个子路径以空格相连。
#[rustfmt::skip]
fn path_data(icon: Icon) -> &'static str {
    match icon {
        // lucide: crosshair
        Icon::Crosshair => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M22 12h-4 M6 12H2 M12 6V2 M12 22v-4"
        }
        // lucide: mouse-pointer-click
        Icon::ClickAt => {
            "M14 4.1L12 6 M5.1 8l-2.9-.8 M6 12l-1.9 2 M7.2 2.2L8 5.1 M9.037 9.69a.498.498 0 0 1 .653-.653l11 4.5a.5.5 0 0 1-.074.949l-4.349 1.041a1 1 0 0 0-.74.739l-1.04 4.35a.5.5 0 0 1-.95.074z"
        }
        // lucide: scan-text
        Icon::ReadText => {
            "M3 7V5a2 2 0 0 1 2-2h2 M17 3h2a2 2 0 0 1 2 2v2 M21 17v2a2 2 0 0 1-2 2h-2 M7 21H5a2 2 0 0 1-2-2v-2 M7 8h8 M7 12h10 M7 16h6"
        }
        // lucide: hourglass
        Icon::Hourglass => {
            "M5 22h14 M5 2h14 M17 22v-4.172a2 2 0 0 0-.586-1.414L12 12l-4.414 4.414A2 2 0 0 0 7 17.828V22 M7 2v4.172a2 2 0 0 0 .586 1.414L12 12l4.414-4.414A2 2 0 0 0 17 6.172V2"
        }
        // lucide: circle-help
        Icon::Ask => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3 M12 17h.01"
        }
        // lucide: list-checks
        Icon::Verify => {
            "M3 17l2 2l4-4 M3 7l2 2l4-4 M13 6h8 M13 12h8 M13 18h8"
        }
        // lucide: lock
        Icon::Lock => {
            "M5 11h14a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2z M7 11V7a5 5 0 0 1 10 0v4"
        }
        // lucide: history
        Icon::History => {
            "M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8 M3 3v5h5 M12 7v5l4 2"
        }
        // lucide: text-search
        Icon::Replace => {
            "M21 6H3 M10 12H3 M10 18H3 M14 15a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z M21 19l-1.9-1.9"
        }
        // lucide: eye
        Icon::Eye => {
            "M2.062 12.348a1 1 0 0 1 0-.696a10.75 10.75 0 0 1 19.876 0a1 1 0 0 1 0 .696a10.75 10.75 0 0 1-19.876 0z M9 12a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z"
        }
        Icon::EyeOff => {
            "M2.062 12.348a1 1 0 0 1 0-.696a10.75 10.75 0 0 1 19.876 0a1 1 0 0 1 0 .696a10.75 10.75 0 0 1-19.876 0z M9 12a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z M4 20L20 4"
        }
        // lucide: terminal
        Icon::Terminal => {
            "M12 19h8 M4 17l6-6-6-6"
        }
        // lucide: tag
        Icon::Variable => {
            "M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z M7.5 7.5h.01"
        }
        // lucide: group
        Icon::Group => {
            "M3 7V5c0-1.1.9-2 2-2h2 M17 3h2c1.1 0 2 .9 2 2v2 M21 17v2c0 1.1-.9 2-2 2h-2 M7 21H5c-1.1 0-2-.9-2-2v-2 M8 7h5a1 1 0 0 1 1 1v3a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1z M11 12h5a1 1 0 0 1 1 1v3a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1z"
        }
        // lucide: chevrons-down-up
        Icon::FoldAll => "M7 20l5-5 5 5 M7 4l5 5 5-5",
        // lucide: chevrons-up-down
        Icon::UnfoldAll => "M7 15l5 5 5-5 M7 9l5-5 5 5",
        // lucide: git-branch
        Icon::Branch => {
            "M15 6a9 9 0 0 0-9 9V3 M15 6a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z M3 18a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z"
        }
        // lucide: corner-down-right
        Icon::Otherwise => {
            "M15 10l5 5-5 5 M4 4v7a4 4 0 0 0 4 4h12"
        }
        // lucide: repeat
        Icon::Repeat => {
            "M17 2l4 4-4 4 M3 11v-1a4 4 0 0 1 4-4h14 M7 22l-4-4 4-4 M21 13v1a4 4 0 0 1-4 4H3"
        }
        // lucide: corner-down-left
        Icon::BlockEnd => {
            "M20 4v7a4 4 0 0 1-4 4H4 M9 10l-5 5 5 5"
        }
        // lucide: touchpad
        Icon::Touchpad => {
            "M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1 -2 2h-16a2 2 0 0 1 -2 -2v-12a2 2 0 0 1 2 -2z M2 14h20 M12 20v-6"
        }
        // lucide: square-arrow-up-left
        Icon::Corner => {
            "M15 15 9 9 M9 15V9h6 M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z"
        }
        // lucide: text-cursor-input
        Icon::Abbrev => {
            "M12 20h-1a2 2 0 0 1-2-2 2 2 0 0 1-2 2H6 M13 8h7a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2h-7 M5 16H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2h1 M6 4h1a2 2 0 0 1 2 2 2 2 0 0 1 2-2h1 M9 6v12"
        }
        // lucide: link
        Icon::Link => {
            "M11 6l1.5-1.5a5 5 0 0 1 8.415 3.51A5 5 0 0 1 19.5 11.5L18 13 M13 18l-1.5 1.5a5 5 0 0 1-8.415-3.51A5 5 0 0 1 4.5 12.5L6 11 M9 15l6-6"
        }
        // lucide: layout-grid
        Icon::Apps => {
            "M4 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1 -1 1h-5a1 1 0 0 1 -1 -1v-5a1 1 0 0 1 1 -1z M15 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1 -1 1h-5a1 1 0 0 1 -1 -1v-5a1 1 0 0 1 1 -1z M15 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1 -1 1h-5a1 1 0 0 1 -1 -1v-5a1 1 0 0 1 1 -1z M4 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1 -1 1h-5a1 1 0 0 1 -1 -1v-5a1 1 0 0 1 1 -1z"
        }
        // lucide: app-window
        Icon::Window => {
            "M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1 -2 2h-16a2 2 0 0 1 -2 -2v-12a2 2 0 0 1 2 -2z M14 4v4 M18 4v4 M2 8h20"
        }
        // lucide: sun-moon
        Icon::Theme => {
            "M12 2v2 M14.837 16.385a6 6 0 1 1-7.223-7.222c.624-.147.97.66.715 1.248a4 4 0 0 0 5.26 5.259c.589-.255 1.396.09 1.248.715 M16 12a4 4 0 0 0-4-4 M19 5l-1.256 1.256 M20 12h2"
        }
        // lucide: layers
        Icon::Layers => {
            "M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12 M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17"
        }
        // lucide: droplet
        Icon::Droplet => {
            "M12 22a7 7 0 0 0 7-7c0-2-1-3.9-3-5.5s-3.5-4-4-6.5c-.5 2.5-2 4.9-4 6.5S5 13 5 15a7 7 0 0 0 7 7"
        }
        // lucide: gem
        Icon::Gem => {
            "M10.5 3 8 9l4 13 4-13-2.5-6 M17 3a2 2 0 0 1 1.6.8l3 4a2 2 0 0 1 .013 2.382l-7.99 10.986a2 2 0 0 1-3.247 0l-7.99-10.986A2 2 0 0 1 2.4 7.8l2.998-3.997A2 2 0 0 1 7 3z M2 9h20"
        }
        // lucide: ruler
        Icon::Ruler => {
            "M21.3 15.3a2.4 2.4 0 0 1 0 3.4l-2.6 2.6a2.4 2.4 0 0 1-3.4 0L2.7 8.7a2.41 2.41 0 0 1 0-3.4l2.6-2.6a2.41 2.41 0 0 1 3.4 0Z M14.5 12.5l2-2 M11.5 9.5l2-2 M8.5 6.5l2-2 M17.5 15.5l2-2"
        }
        // lucide: blend
        Icon::Blend => {
            "M8 9a7 7 0 1 1 14 0a7 7 0 1 1 -14 0z M2 15a7 7 0 1 1 14 0a7 7 0 1 1 -14 0z"
        }
        // lucide: contrast
        Icon::Contrast => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M12 18a6 6 0 0 0 0-12z"
        }
        // lucide: square-dashed
        Icon::Edge => {
            "M5 3a2 2 0 0 0-2 2 M19 3a2 2 0 0 1 2 2 M21 19a2 2 0 0 1-2 2 M5 21a2 2 0 0 1-2-2 M9 3h1 M9 21h1 M14 3h1 M14 21h1 M3 9v1 M21 9v1 M3 14v1 M21 14v1"
        }
        // lucide: rocket
        Icon::Rocket => {
            "M12 15v5s3.03-.55 4-2c1.08-1.62 0-5 0-5 M4.5 16.5c-1.5 1.26-2 5-2 5s3.74-.5 5-2c.71-.84.7-2.13-.09-2.91a2.18 2.18 0 0 0-2.91-.09 M9 12a22 22 0 0 1 2-3.95A12.88 12.88 0 0 1 22 2c0 2.72-.78 7.5-6 11a22.4 22.4 0 0 1-4 2z M9 12H4s.55-3.03 2-4c1.62-1.08 5 .05 5 .05"
        }
        // lucide: panel-bottom
        Icon::Taskbar => {
            "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z M3 15h18"
        }
        // lucide: square-chevron-up
        Icon::Tray => {
            "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z M8 14l4-4 4 4"
        }
        // lucide: circle-dot
        Icon::Record => {
            "M11 12a1 1 0 1 1 2 0a1 1 0 1 1 -2 0z M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z"
        }
        // lucide: circle-stop
        Icon::Stop => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M10 9h4a1 1 0 0 1 1 1v4a1 1 0 0 1 -1 1h-4a1 1 0 0 1 -1 -1v-4a1 1 0 0 1 1 -1z"
        }
        // lucide: archive
        Icon::Archive => {
            "M3 3h18a1 1 0 0 1 1 1v3a1 1 0 0 1 -1 1h-18a1 1 0 0 1 -1 -1v-3a1 1 0 0 1 1 -1z M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8 M10 12h4"
        }
        // lucide: flask-conical
        Icon::Beta => {
            "M14 2v6a2 2 0 0 0 .245.96l5.51 10.08A2 2 0 0 1 18 22H6a2 2 0 0 1-1.755-2.96l5.51-10.08A2 2 0 0 0 10 8V2 M6.453 15h11.094 M8.5 2h7"
        }
        // lucide: refresh-cw
        Icon::Refresh => {
            "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8 M21 3v5h-5 M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16 M8 16H3v5"
        }
        // lucide: list-ordered
        Icon::Steps => {
            "M11 5h10 M11 12h10 M11 19h10 M4 4h1v5 M4 9h2 M6.5 20H3.4c0-1 2.6-1.925 2.6-3.5a1.5 1.5 0 0 0-2.6-1.02"
        }
        // lucide: folder-search
        Icon::Browse => {
            "M10.7 20H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v4.1 M21 21l-1.9-1.9 M14 17a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z"
        }
        // lucide: hourglass
        Icon::Keep => {
            "M5 22h14 M5 2h14 M17 22v-4.172a2 2 0 0 0-.586-1.414L12 12l-4.414 4.414A2 2 0 0 0 7 17.828V22 M7 2v4.172a2 2 0 0 0 .586 1.414L12 12l4.414-4.414A2 2 0 0 0 17 6.172V2"
        }
        // lucide: zap
        Icon::Actions => {
            "M15.914 4a1.5 1.5 0 0 0-2.474-1.561l-9 9A1.5 1.5 0 0 0 5.5 14h4.002a.5.5 0 0 1 .471.666L8.086 20a1.5 1.5 0 0 0 2.475 1.56l9-9A1.5 1.5 0 0 0 18.5 10h-3.997a.5.5 0 0 1-.472-.667z"
        }
        // lucide: columns-3
        Icon::Snap => {
            "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z M9 3v18 M15 3v18"
        }
        // lucide: mouse
        Icon::Mouse => "M12 2a7 7 0 0 1 7 7v6a7 7 0 0 1-14 0V9a7 7 0 0 1 7-7z M12 6v4",
        // lucide: corner-down-right
        Icon::Gesture => "M4 4v7a4 4 0 0 0 4 4h12 M15 10l5 5-5 5",
        // lucide: maximize-2
        Icon::Expand => "M15 3h6v6 M21 3l-7 7 M3 21l7-7 M9 21H3v-6",
        // lucide: shield-check
        Icon::Shield => {
            "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z M9 12l2 2 4-4"
        }
        // lucide: command
        Icon::ModifierKey => {
            "M15 6v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3V6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3"
        }
        // lucide: clipboard-list
        Icon::Clipboard => {
            "M9 2h6a1 1 0 0 1 1 1v2a1 1 0 0 1 -1 1h-6a1 1 0 0 1 -1 -1v-2a1 1 0 0 1 1 -1z M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2 M12 11h4 M12 16h4 M8 11h.01 M8 16h.01"
        }
        // lucide: scroll-text
        Icon::Logs => {
            "M15 12h-5 M15 8h-5 M19 17V5a2 2 0 0 0-2-2H4 M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3"
        }
        // lucide: settings-2
        Icon::Sliders => {
            "M14 17H5 M19 7h-9 M14 17a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z M4 7a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z"
        }
        // lucide: plus
        Icon::Plus => {
            "M5 12h14 M12 5v14"
        }
        // lucide: folder-plus
        Icon::FolderPlus => {
            "M12 10v6 M9 13h6 M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"
        }
        // lucide: separator-horizontal
        Icon::Separator => {
            "M16 16l-4 4-4-4 M3 12h18 M8 8l4-4 4 4"
        }
        // lucide: pencil
        Icon::Pencil => {
            "M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z M15 5l4 4"
        }
        // lucide: trash-2
        Icon::Trash => {
            "M10 11v6 M14 11v6 M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6 M3 6h18 M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"
        }
        // lucide: copy
        Icon::Copy | Icon::Restore => {
            "M10 8h10a2 2 0 0 1 2 2v10a2 2 0 0 1 -2 2h-10a2 2 0 0 1 -2 -2v-10a2 2 0 0 1 2 -2z M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"
        }
        // lucide: bot
        Icon::Assistant => {
            "M12 8V4H8 M6 8h12a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2z M2 14h2 M20 14h2 M15 13v2 M9 13v2"
        }
        // lucide: scissors
        Icon::Cut => {
            "M3 6a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z M8.12 8.12 12 12 M20 4 8.12 15.88 M3 18a3 3 0 1 1 6 0a3 3 0 1 1 -6 0z M14.8 14.8 20 20"
        }
        // lucide: clipboard-paste
        Icon::Paste => {
            "M12 14h8 M16 4h2a2 2 0 0 1 2 2v2.37 M17 17l3-3-3-3 M8 4H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-.37 M9 2h6a1 1 0 0 1 1 1v2a1 1 0 0 1 -1 1h-6a1 1 0 0 1 -1 -1v-2a1 1 0 0 1 1 -1z"
        }
        // lucide: play
        Icon::Play => {
            "M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z"
        }
        // lucide: search
        Icon::Search => {
            "M21 21l-4.34-4.34 M3 11a8 8 0 1 1 16 0a8 8 0 1 1 -16 0z"
        }
        // lucide: chevron-right
        Icon::ChevronRight => {
            "M9 18l6-6-6-6"
        }
        // lucide: chevron-down
        Icon::ChevronDown => {
            "M6 9l6 6 6-6"
        }
        // lucide: chevron-up
        Icon::ChevronUp => {
            "M18 15l-6-6-6 6"
        }
        // lucide: arrow-up
        Icon::ArrowUp => {
            "M5 12l7-7 7 7 M12 19V5"
        }
        // lucide: arrow-down
        Icon::ArrowDown => {
            "M12 5v14 M19 12l-7 7-7-7"
        }
        // lucide: check
        Icon::Check => {
            "M20 6 9 17l-5-5"
        }
        // lucide: x
        Icon::Close => {
            "M18 6 6 18 M6 6l12 12"
        }
        // lucide: folder-input
        Icon::Import => {
            "M2 13h8 M2 9V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-1 M7 16l3-3-3-3"
        }
        // lucide: upload
        Icon::Export => {
            "M12 3v12 M17 8l-5-5-5 5 M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"
        }
        // lucide: ellipsis
        Icon::More => {
            "M11 12a1 1 0 1 1 2 0a1 1 0 1 1 -2 0z M18 12a1 1 0 1 1 2 0a1 1 0 1 1 -2 0z M4 12a1 1 0 1 1 2 0a1 1 0 1 1 -2 0z"
        }
        // lucide: folder
        Icon::Folder => {
            "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"
        }
        // lucide: keyboard
        Icon::Keyboard | Icon::KeyCombo => {
            "M10 8h.01 M12 12h.01 M14 8h.01 M16 12h.01 M18 8h.01 M6 8h.01 M7 16h10 M8 12h.01 M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1 -2 2h-16a2 2 0 0 1 -2 -2v-12a2 2 0 0 1 2 -2z"
        }
        // lucide: copy-plus
        Icon::Duplicate => {
            "M15 12L15 18 M12 15L18 15 M10 8h10a2 2 0 0 1 2 2v10a2 2 0 0 1 -2 2h-10a2 2 0 0 1 -2 -2v-10a2 2 0 0 1 2 -2z M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"
        }
        // lucide: eraser
        Icon::Eraser => {
            "M21 21H8a2 2 0 0 1-1.42-.587l-3.994-3.999a2 2 0 0 1 0-2.828l10-10a2 2 0 0 1 2.829 0l5.999 6a2 2 0 0 1 0 2.828L12.834 21 M5.082 11.09l8.828 8.828"
        }
        // lucide: save
        Icon::Save => {
            "M15.2 3a2 2 0 0 1 1.4.6l3.8 3.8a2 2 0 0 1 .6 1.4V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z M17 21v-7a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v7 M7 3v4a1 1 0 0 0 1 1h7"
        }
        // lucide: log-out
        Icon::Quit => {
            "M16 17l5-5-5-5 M21 12H9 M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"
        }
        // lucide: languages
        Icon::Language => {
            "M5 8l6 6 M4 14l6-6 2-3 M2 5h12 M7 2h1 M22 22l-5-10-5 10 M14 18h6"
        }
        // lucide: info
        Icon::Info => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M12 16v-4 M12 8h.01"
        }
        // lucide: circle-check
        Icon::Success => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M16 9l-5.5 5.5L8 12"
        }
        // lucide: triangle-alert
        Icon::Warning => {
            "M21.73 18l-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3 M12 9v4 M12 17h.01"
        }
        // lucide: circle-x
        Icon::Error => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M15 9l-6 6 M9 9l6 6"
        }
        // lucide: minus
        Icon::Minimize => {
            "M5 12h14"
        }
        // lucide: square
        Icon::Maximize => {
            "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z"
        }
        // lucide: ban
        Icon::Block => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M4.929 4.929 19.07 19.071"
        }
        // lucide: list-ordered
        Icon::Sequence => {
            "M11 5h10 M11 12h10 M11 19h10 M4 4h1v5 M4 9h2 M6.5 20H3.4c0-1 2.6-1.925 2.6-3.5a1.5 1.5 0 0 0-2.6-1.02"
        }
        // lucide: type
        Icon::TypeText => {
            "M12 4v16 M4 7V5a1 1 0 0 1 1-1h14a1 1 0 0 1 1 1v2 M9 20h6"
        }
        // lucide: clipboard-type
        Icon::PasteText => {
            "M9 2h6a1 1 0 0 1 1 1v2a1 1 0 0 1 -1 1h-6a1 1 0 0 1 -1 -1v-2a1 1 0 0 1 1 -1z M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2 M9 12v-1h6v1 M11 17h2 M12 11v6"
        }
        // lucide: app-window
        Icon::Launch => {
            "M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1 -2 2h-16a2 2 0 0 1 -2 -2v-12a2 2 0 0 1 2 -2z M14 4v4 M18 4v4 M2 8h20"
        }
        // lucide: globe
        Icon::Web => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20 M2 12h20"
        }
        // lucide: mail
        Icon::Mail => {
            "M22 7l-8.991 5.727a2 2 0 0 1-2.009 0L2 7 M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1 -2 2h-16a2 2 0 0 1 -2 -2v-12a2 2 0 0 1 2 -2z"
        }
        // lucide: scan
        Icon::Screenshot => {
            "M3 7V5a2 2 0 0 1 2-2h2 M17 3h2a2 2 0 0 1 2 2v2 M21 17v2a2 2 0 0 1-2 2h-2 M7 21H5a2 2 0 0 1-2-2v-2"
        }
        // lucide: monitor
        Icon::System => {
            "M4 3h16a2 2 0 0 1 2 2v10a2 2 0 0 1 -2 2h-16a2 2 0 0 1 -2 -2v-10a2 2 0 0 1 2 -2z M8 21L16 21 M12 17L12 21"
        }
        // lucide: power
        Icon::Control => {
            "M12 2v10 M18.4 6.6a9 9 0 1 1-12.77.04"
        }
        // lucide: layers
        Icon::ExtClipboard => {
            "M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12 M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17"
        }
        // lucide: mouse-pointer-2
        Icon::Cursor => {
            "M13.97 15.76a3 3 0 0 1 1.8-1.8l5.71-2.08a1 1 0 0 0-.1-1.8l-17-7a1 1 0 0 0-1.3 1.3l7 17a1 1 0 0 0 1.86-.04z"
        }
        // lucide: clock
        Icon::Clock => {
            "M2 12a10 10 0 1 1 20 0a10 10 0 1 1 -20 0z M12 6v6l4 2"
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct SubPath {
    pub(super) points: Vec<Pos2>,
    pub(super) closed: bool,
}

pub(super) fn outline(icon: Icon) -> Arc<Vec<SubPath>> {
    static CACHE: OnceLock<Mutex<HashMap<Icon, Arc<Vec<SubPath>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(icon)
        .or_insert_with(|| Arc::new(parse_path(path_data(icon))))
        .clone()
}

/// 逐字符扫描 path data：命令字母、数字、弧线标志位。
struct Scanner<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Scanner<'_> {
    fn skip_separators(&mut self) {
        while self
            .bytes
            .get(self.at)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b',')
        {
            self.at += 1;
        }
    }

    fn command(&mut self) -> Option<u8> {
        self.skip_separators();
        let b = *self.bytes.get(self.at)?;
        b.is_ascii_alphabetic().then(|| {
            self.at += 1;
            b
        })
    }

    fn number(&mut self) -> Option<f32> {
        self.skip_separators();
        let start = self.at;
        let mut seen_dot = false;
        while let Some(&b) = self.bytes.get(self.at) {
            let ok = match b {
                b'0'..=b'9' => true,
                b'-' | b'+' => self.at == start,
                b'.' if !seen_dot => {
                    seen_dot = true;
                    true
                }
                _ => false,
            };
            if !ok {
                break;
            }
            self.at += 1;
        }
        std::str::from_utf8(&self.bytes[start..self.at])
            .ok()?
            .parse()
            .ok()
    }

    /// 弧线标志位是单个 0/1，后面可以不带分隔符。
    fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let b = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(b == b'1')
    }

    fn vec(&mut self) -> Option<Vec2> {
        Some(vec2(self.number()?, self.number()?))
    }
}

fn parse_path(data: &str) -> Vec<SubPath> {
    let mut sc = Scanner {
        bytes: data.as_bytes(),
        at: 0,
    };
    let mut paths: Vec<SubPath> = Vec::new();
    let mut cur = Pos2::ZERO;
    let mut start = Pos2::ZERO;
    let mut cmd = b'M';
    // 上一段曲线的后一个控制点，供 S 命令取对称点
    let mut ctrl: Option<Pos2> = None;
    loop {
        if let Some(c) = sc.command() {
            cmd = c;
        } else {
            sc.skip_separators();
            if sc.at >= sc.bytes.len() {
                break;
            }
        }
        let base = if cmd.is_ascii_lowercase() {
            cur.to_vec2()
        } else {
            Vec2::ZERO
        };
        let step = (|| -> Option<()> {
            match cmd.to_ascii_uppercase() {
                b'M' => {
                    cur = (base + sc.vec()?).to_pos2();
                    start = cur;
                    paths.push(SubPath {
                        points: vec![cur],
                        closed: false,
                    });
                    // 后续隐式坐标按 L/l 处理
                    cmd = if cmd == b'm' { b'l' } else { b'L' };
                }
                b'Z' => {
                    if let Some(p) = paths.last_mut() {
                        p.closed = true;
                        if p.points.len() > 2 && p.points[0].distance(cur) < 0.01 {
                            p.points.pop();
                        }
                    }
                    cur = start;
                }
                other => {
                    let from = cur;
                    let mut pts = Vec::new();
                    let before = ctrl.take();
                    match other {
                        b'L' => pts.push((base + sc.vec()?).to_pos2()),
                        b'H' => pts.push(pos2(base.x + sc.number()?, cur.y)),
                        b'V' => pts.push(pos2(cur.x, base.y + sc.number()?)),
                        b'C' => {
                            let c1 = (base + sc.vec()?).to_pos2();
                            let c2 = (base + sc.vec()?).to_pos2();
                            let to = (base + sc.vec()?).to_pos2();
                            cubic(from, c1, c2, to, &mut pts);
                            ctrl = Some(c2);
                        }
                        b'S' => {
                            let c1 = before.map_or(from, |c| from + (from - c));
                            let c2 = (base + sc.vec()?).to_pos2();
                            let to = (base + sc.vec()?).to_pos2();
                            cubic(from, c1, c2, to, &mut pts);
                            ctrl = Some(c2);
                        }
                        b'A' => {
                            let r = sc.vec()?;
                            let _rotation = sc.number()?;
                            let large = sc.flag()?;
                            let sweep = sc.flag()?;
                            let to = (base + sc.vec()?).to_pos2();
                            arc(from, r, large, sweep, to, &mut pts);
                        }
                        _ => return None,
                    }
                    cur = *pts.last()?;
                    paths.last_mut()?.points.extend(pts);
                }
            }
            Some(())
        })();
        if step.is_none() {
            debug_assert!(false, "unsupported icon path near byte {}: {data}", sc.at);
            break;
        }
    }
    paths
}

fn cubic(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, out: &mut Vec<Pos2>) {
    const STEPS: usize = 10;
    for i in 1..=STEPS {
        let t = i as f32 / STEPS as f32;
        let u = 1.0 - t;
        out.push(
            (p0.to_vec2() * (u * u * u)
                + p1.to_vec2() * (3.0 * u * u * t)
                + p2.to_vec2() * (3.0 * u * t * t)
                + p3.to_vec2() * (t * t * t))
                .to_pos2(),
        );
    }
}

/// SVG 端点参数化弧线 → 圆心参数化后采样（不支持 x 轴旋转，本图标集不使用）。
fn arc(from: Pos2, r: Vec2, large: bool, sweep: bool, to: Pos2, out: &mut Vec<Pos2>) {
    use std::f32::consts::TAU;
    let half = (from - to) / 2.0;
    let (mut rx, mut ry) = (r.x.abs(), r.y.abs());
    if rx < 1e-4 || ry < 1e-4 || half.length() < 1e-5 {
        out.push(to);
        return;
    }
    let lambda = (half.x / rx).powi(2) + (half.y / ry).powi(2);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let den = (rx * half.y).powi(2) + (ry * half.x).powi(2);
    let mut k = (((rx * ry).powi(2) - den) / den).max(0.0).sqrt();
    if large == sweep {
        k = -k;
    }
    let c1 = vec2(k * rx * half.y / ry, -k * ry * half.x / rx);
    let center = c1 + (from.to_vec2() + to.to_vec2()) / 2.0;
    let a0 = ((half.y - c1.y) / ry).atan2((half.x - c1.x) / rx);
    let a1 = ((-half.y - c1.y) / ry).atan2((-half.x - c1.x) / rx);
    let mut delta = a1 - a0;
    if sweep && delta < 0.0 {
        delta += TAU;
    } else if !sweep && delta > 0.0 {
        delta -= TAU;
    }
    // 大半径多采样，小圆角 4 段即可
    let steps = ((delta.abs() * rx.max(ry).sqrt() * 2.4).ceil() as usize).clamp(4, 40);
    for i in 1..steps {
        let a = a0 + delta * i as f32 / steps as f32;
        out.push((center + vec2(rx * a.cos(), ry * a.sin())).to_pos2());
    }
    out.push(to);
}

/// 图标覆盖率（`size`×`size`，0..1），供托盘菜单这类原生窗口使用。
#[cfg_attr(not(windows), allow(dead_code))]
pub fn coverage(icon: Icon, size: usize) -> Vec<f32> {
    let s = size as f32 / 24.0;
    let half = (size as f32 * 0.082).clamp(1.2, 2.4) / 2.0;
    let mut out = vec![0.0f32; size * size];
    for sub in outline(icon).iter() {
        let n = sub.points.len();
        let segments = if sub.closed { n } else { n.max(2) - 1 };
        for i in 0..segments {
            let a = sub.points[i].to_vec2() * s;
            let b = sub.points[(i + 1) % n].to_vec2() * s;
            let ab = b - a;
            for (k, v) in out.iter_mut().enumerate() {
                let p = vec2((k % size) as f32 + 0.5, (k / size) as f32 + 0.5);
                let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
                let d = (p - a - ab * t).length();
                *v = v.max((half + 0.5 - d).clamp(0.0, 1.0));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use emath::Rect;

    fn bounds(icon: Icon) -> Rect {
        let mut r = Rect::NOTHING;
        for sub in parse_path(path_data(icon)) {
            for p in sub.points {
                r.extend_with(p);
            }
        }
        r
    }

    #[test]
    fn every_action_icon_parses_inside_the_grid() {
        let kinds = (0..ActionKind::COUNT).map(|i| Icon::for_action(&ActionKind::default_for_index(i)));
        for icon in kinds.chain([Icon::Corner, Icon::Abbrev, Icon::Touchpad, Icon::Link, Icon::Crosshair]) {
            let b = bounds(icon);
            assert!(b.min.x >= 0.9 && b.min.y >= 0.9, "{icon:?} {b:?}");
            assert!(b.max.x <= 23.1 && b.max.y <= 23.1, "{icon:?} {b:?}");
            assert!(b.width() > 10.0, "{icon:?} {b:?}");
        }
    }

    #[test]
    fn app_and_option_icons_parse_inside_the_grid() {
        for icon in [
            Icon::Apps,
            Icon::Window,
            Icon::Theme,
            Icon::Layers,
            Icon::Droplet,
            Icon::Gem,
            Icon::Ruler,
            Icon::Blend,
            Icon::Contrast,
            Icon::Edge,
            Icon::Rocket,
            Icon::Taskbar,
            Icon::Tray,
            Icon::Record,
            Icon::Stop,
            Icon::Archive,
            Icon::Beta,
            Icon::Refresh,
            Icon::Steps,
            Icon::Browse,
            Icon::Keep,
        ] {
            let b = bounds(icon);
            assert!(b.min.x >= 0.9 && b.min.y >= 0.9, "{icon:?} {b:?}");
            assert!(b.max.x <= 23.1 && b.max.y <= 23.1, "{icon:?} {b:?}");
            assert!(b.width() > 10.0, "{icon:?} {b:?}");
        }
    }

    #[test]
    fn arcs_close_into_circles() {
        // info：圆 + 两段线；圆半径 10，圆心 12,12
        let paths = parse_path(path_data(Icon::Info));
        assert_eq!(paths.len(), 3);
        assert!(paths[0].closed);
        for p in &paths[0].points {
            assert!((p.distance(pos2(12.0, 12.0)) - 10.0).abs() < 0.05);
        }
    }

    #[test]
    fn compact_numbers_and_flags_parse() {
        let p = parse_path("M10 8h.01 m5-.5.5-3a2 2 0 011-1");
        assert_eq!(p.len(), 2);
        assert!((p[1].points[1].x - 15.51).abs() < 1e-3);
    }
}
