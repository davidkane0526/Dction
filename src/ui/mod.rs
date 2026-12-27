//! Win32 + Direct2D 界面。
//!
//! 不经过 OpenGL 或 Direct3D：画面在内存位图里画好，由系统直接合成，
//! 收进后台时整个绘制层都会释放。

pub mod first_frame;
pub mod icons;
pub mod mark;
pub mod material;
mod panes;
pub mod platform;
pub mod state;
pub mod theme;
pub mod transfer;
pub mod tray;
mod tray_menu;
pub mod tree;
pub mod validate;

mod access;
mod actions;
mod ai;
mod app;
mod apps;
mod ask;
mod board;
mod dialogs;
mod editor;
mod gfx;
mod ghost;
mod ime;
mod kind_picker;
mod kinds;
mod options;
mod params;
mod pages;
mod popup;
mod replace;
mod secrets;
mod versions;
mod snap_page;
mod steps;
mod target;
mod text;
mod ui;
mod widgets;
mod window;

pub use apps::program_of;
pub use kind_picker::kind_note;
pub use state::load_ui_state;
pub use window::run;

use crate::storage::NoticeLevel;
use std::path::PathBuf;

/// 启动参数中影响界面的部分。
pub struct LaunchOptions {
    pub load_notice: Option<String>,
    pub load_notice_level: NoticeLevel,
    /// 上次运行时崩溃过
    pub crashed: bool,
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
