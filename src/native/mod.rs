//! Win32 + Direct2D 界面（迁移中，`--features native-ui`）。
//!
//! 不经过 egui、OpenGL 或 Direct3D：画面在内存位图里画好，由系统直接合成，
//! 收进后台时整个绘制层都会释放。
//! 与界面实现无关的模块直接共用 `src/ui` 里的同一份源码。

#[path = "../ui/first_frame.rs"]
pub mod first_frame;
#[path = "../ui/icons.rs"]
pub mod icons;
#[path = "../ui/material.rs"]
pub mod material;
#[path = "../ui/platform.rs"]
pub mod platform;
#[path = "../ui/state.rs"]
pub mod state;
#[path = "../ui/theme.rs"]
pub mod theme;
#[path = "../ui/tray.rs"]
pub mod tray;
#[path = "../ui/tray_menu.rs"]
mod tray_menu;
#[path = "../ui/transfer.rs"]
pub mod transfer;
#[path = "../ui/tree.rs"]
pub mod tree;
#[path = "../ui/validate.rs"]
pub mod validate;

mod actions;
mod app;
mod dialogs;
mod editor;
mod gfx;
mod ime;
mod kinds;
mod options;
mod pages;
mod popup;
mod text;
mod ui;
mod widgets;
mod window;

pub use state::load_ui_state;
pub use window::run;

use crate::storage::NoticeLevel;
use std::path::PathBuf;

/// 启动参数中影响界面的部分。
pub struct LaunchOptions {
    pub load_notice: Option<String>,
    pub load_notice_level: NoticeLevel,
    pub screenshot_path: Option<PathBuf>,
    pub updated: bool,
    /// 只看界面：不装钩子、不建托盘、不写自启动、不检查更新。
    pub preview: bool,
    pub theme: Option<theme::ThemeMode>,
    pub page: Option<String>,
    pub open_dialog: Option<String>,
}

/// 双语取词。
pub fn tr<'a>(zh: bool, cn: &'a str, en: &'a str) -> &'a str {
    if zh {
        cn
    } else {
        en
    }
}
