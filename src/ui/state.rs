//! 界面偏好与 `ui_state.json`：与具体界面实现无关，两套界面共用。

use super::material::{MaterialKind, MaterialPrefs};
use super::theme::ThemeMode;
use crate::storage;
use crate::updater::UpdateChannel;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// UI 偏好（存 ui_state.json，不进 model）：外观、材质、更新与窗口行为。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiPrefs {
    pub theme_mode: ThemeMode,
    /// DKMaterial 材质与参数。
    pub material: crate::ui::material::MaterialPrefs,
    /// 关闭窗口隐藏到托盘（false = 关闭即退出）。
    pub close_to_tray: bool,
    /// 在通知区域显示托盘图标。
    pub show_tray_icon: bool,
    /// 启动时自动检查 GitHub Releases 更新。
    pub auto_check_updates: bool,
    /// 收稳定版还是测试版。
    pub update_channel: UpdateChannel,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            material: crate::ui::material::MaterialPrefs::default(),
            close_to_tray: true,
            show_tray_icon: true,
            auto_check_updates: true,
            update_channel: UpdateChannel::from_key(""),
        }
    }
}

/// 侧边栏页面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Actions,
    Exceptions,
    Modifiers,
    Clipboard,
    Secrets,
    Params,
    Snap,
    Logs,
    Options,
}

impl Page {
    pub fn from_key(key: &str) -> Self {
        match key {
            "exceptions" => Page::Exceptions,
            "modifiers" => Page::Modifiers,
            "clipboard" => Page::Clipboard,
            "secrets" => Page::Secrets,
            "params" => Page::Params,
            "snap" => Page::Snap,
            "logs" => Page::Logs,
            "options" => Page::Options,
            _ => Page::Actions,
        }
    }
    pub fn as_key(self) -> &'static str {
        match self {
            Page::Actions => "actions",
            Page::Exceptions => "exceptions",
            Page::Modifiers => "modifiers",
            Page::Clipboard => "clipboard",
            Page::Secrets => "secrets",
            Page::Params => "params",
            Page::Snap => "snap",
            Page::Logs => "logs",
            Page::Options => "options",
        }
    }
    pub fn title(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Page::Actions, true) => "触发器",
            (Page::Actions, false) => "Triggers",
            (Page::Exceptions, true) => "例外规则",
            (Page::Exceptions, false) => "Exceptions",
            (Page::Modifiers, true) => "自定义修饰键",
            (Page::Modifiers, false) => "Modifiers",
            (Page::Clipboard, true) => "扩展剪贴板",
            (Page::Clipboard, false) => "Clipboard",
            (Page::Secrets, true) => "保密内容",
            (Page::Secrets, false) => "Secrets",
            (Page::Params, true) => "参数",
            (Page::Params, false) => "Parameters",
            (Page::Snap, true) => "窗口吸附",
            (Page::Snap, false) => "Window snapping",
            (Page::Logs, true) => "日志",
            (Page::Logs, false) => "Logs",
            (Page::Options, true) => "选项",
            (Page::Options, false) => "Options",
        }
    }
}

/// UI 状态文件（config_dir/ui_state.json）：主题/材质/更新偏好/关窗行为/窗口几何/
/// 当前页面/选中节点。与 storage 配置契约独立，互不冲突。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiStateFile {
    #[serde(default)]
    pub theme_mode: String,
    /// 旧版布尔材质开关（仅在 `material_kind` 为空时用于迁移）。
    #[serde(default = "default_true")]
    pub material: bool,
    #[serde(default)]
    pub material_kind: String,
    #[serde(default = "default_true")]
    pub material_style_new: bool,
    #[serde(default = "default_material_thickness")]
    pub material_thickness: f32,
    #[serde(default = "default_material_blur")]
    pub material_blur: f32,
    #[serde(default = "default_material_opacity")]
    pub material_opacity: u8,
    #[serde(default = "default_material_edge")]
    pub material_edge: f32,
    #[serde(default = "default_material_tone")]
    pub material_tone: f32,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub update_channel: String,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
    #[serde(default)]
    pub page: String,
    #[serde(default)]
    pub selected_node_id: Option<u64>,
    #[serde(default)]
    pub window_pos: Option<[f32; 2]>,
    #[serde(default)]
    pub window_size: Option<[f32; 2]>,
    /// 主界面四栏各占多宽（比例），没拖动过时自动安排
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<[f32; 4]>,
}

fn default_true() -> bool {
    true
}
fn default_material_thickness() -> f32 {
    0.45
}
fn default_material_blur() -> f32 {
    26.0
}
fn default_material_opacity() -> u8 {
    65
}
fn default_material_edge() -> f32 {
    100.0
}
fn default_material_tone() -> f32 {
    0.35
}

impl Default for UiStateFile {
    fn default() -> Self {
        let def_mat = MaterialPrefs::default();
        Self {
            theme_mode: "system".into(),
            material: true,
            material_kind: def_mat.kind.as_key().to_string(),
            material_style_new: def_mat.style_new,
            material_thickness: def_mat.thickness,
            material_blur: def_mat.blur,
            material_opacity: def_mat.opacity,
            material_edge: def_mat.edge,
            material_tone: def_mat.tone,
            auto_check_updates: true,
            update_channel: String::new(),
            close_to_tray: true,
            show_tray_icon: true,
            page: "actions".into(),
            selected_node_id: None,
            window_pos: None,
            window_size: None,
            columns: None,
        }
    }
}

impl UiStateFile {
    pub fn prefs(&self) -> UiPrefs {
        let kind = if self.material_kind.trim().is_empty() {
            if self.material {
                MaterialKind::DesktopAcrylic
            } else {
                MaterialKind::Solid
            }
        } else {
            MaterialKind::from_key(&self.material_kind)
        };
        UiPrefs {
            theme_mode: ThemeMode::from_key(&self.theme_mode),
            material: MaterialPrefs {
                kind,
                style_new: self.material_style_new,
                thickness: self.material_thickness,
                blur: self.material_blur,
                opacity: self.material_opacity,
                edge: self.material_edge,
                tone: self.material_tone,
            }
            .clamped(),
            close_to_tray: self.close_to_tray,
            show_tray_icon: self.show_tray_icon,
            auto_check_updates: self.auto_check_updates,
            update_channel: UpdateChannel::from_key(&self.update_channel),
        }
    }
}

pub fn ui_state_path() -> PathBuf {
    storage::config_dir().join("ui_state.json")
}

pub fn load_ui_state() -> UiStateFile {
    let path = ui_state_path();
    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(state) = crate::storage::read_json::<UiStateFile>(&bytes) {
            return state;
        }
    }
    UiStateFile::default()
}
