//! Dction 主窗口：应用状态、引擎/托盘/更新事件、材质会话、快捷键与对话框调度。
//! 外壳（标题栏、侧边栏）在 `shell`，各页面在 `pages`。
//!
//! 空闲不重绘：引擎与托盘事件由后台唤醒（ctx.request_repaint），
//! 动画/捕获/录制/防抖保存时才 request_repaint_after。

pub mod action_editor;
pub mod controls;
pub mod dialogs;
pub mod first_frame;
pub mod icons;
pub mod material;
mod pages;
pub mod platform;
mod shell;
pub mod theme;
pub mod tray;
#[cfg(windows)]
mod tray_menu;

use crate::model::{
    ActionKind, ActionNode, AppConfig, ExceptionScope, MenuPosition, Profile, UiLanguage,
};
use crate::storage::{self, NoticeLevel};
use crate::ui::action_editor::{show_action_editor, ActionEditorState};
use crate::ui::controls::*;
use crate::ui::dialogs::{
    show_about_dialog, show_confirm, show_exception_dialog, show_import_export_dialog,
    show_options_dialog, show_popup_menu, show_profile_dialog, show_user_modifiers_dialog,
    stop_modifier_capture, AboutUpdateView, ExceptionDialogState, ImportExportDialogState,
    OptionsDialogState, PopupMenuState, ProfileDialogState, StatusKind, UiPrefs,
    UserModifiersDialogState,
};
use crate::ui::material::{MaterialKind, MaterialPrefs, MaterialSession};
use crate::ui::platform::{
    find_main_hwnd_raw, hide_main_window, main_window_ready, round_window_corners,
};
use crate::ui::theme::{
    apply_style, install_system_fonts, set_motion_enabled, system_animations_enabled, Palette,
    ThemeMode,
};
use crate::ui::tray::{TrayCommand, TrayHandle};
use crate::updater::{self, CheckOutcome, UpdateInfo, UpdateProgress};
use crate::win_engine::{apply_startup_registry, EngineUiEvent, KeyManagerEngine};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_UI_LOGS: usize = 150;
const MAX_UNDO_STEPS: usize = 10;

enum UpdateEvent {
    Progress(UpdateProgress),
    Done(Result<(), String>),
}

/// 侧边栏页面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Actions,
    Exceptions,
    Modifiers,
    Clipboard,
    Logs,
    Options,
}

impl Page {
    fn from_key(key: &str) -> Self {
        match key {
            "exceptions" => Page::Exceptions,
            "modifiers" => Page::Modifiers,
            "clipboard" => Page::Clipboard,
            "logs" => Page::Logs,
            "options" => Page::Options,
            _ => Page::Actions,
        }
    }
    fn as_key(self) -> &'static str {
        match self {
            Page::Actions => "actions",
            Page::Exceptions => "exceptions",
            Page::Modifiers => "modifiers",
            Page::Clipboard => "clipboard",
            Page::Logs => "logs",
            Page::Options => "options",
        }
    }
    fn title(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Page::Actions, true) => "动作",
            (Page::Actions, false) => "Actions",
            (Page::Exceptions, true) => "例外规则",
            (Page::Exceptions, false) => "Exceptions",
            (Page::Modifiers, true) => "自定义修饰键",
            (Page::Modifiers, false) => "Modifiers",
            (Page::Clipboard, true) => "扩展剪贴板",
            (Page::Clipboard, false) => "Clipboard",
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
            close_to_tray: true,
            show_tray_icon: true,
            page: "actions".into(),
            selected_node_id: None,
            window_pos: None,
            window_size: None,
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
        }
    }
}

pub fn ui_state_path() -> PathBuf {
    storage::config_dir().join("ui_state.json")
}

pub fn load_ui_state() -> UiStateFile {
    let path = ui_state_path();
    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(state) = serde_json::from_slice::<UiStateFile>(&bytes) {
            return state;
        }
    }
    UiStateFile::default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropPos {
    Before,
    After,
    Into,
}

struct DragState {
    id: u64,
    target: Option<(u64, DropPos)>,
}

enum TreeCommand {
    ClearSearch,
    Select(u64),
    ToggleExpand(u64),
    ToggleEnabled(u64, bool),
    Edit(u64),
    TestRun(u64),
    MoveUp(u64),
    MoveDown(u64),
    Delete(u64),
    AddChildAction(u64),
    AddChildFolder(u64),
    AddChildSeparator(u64),
    Cut(u64),
    Copy(u64),
    PasteInto(Option<u64>),
}

enum ConfirmAction {
    DeleteNode(u64),
    DeleteAll,
    DeleteProfile,
    DeleteException(u64),
}

struct SearchCache {
    query: String,
    config_version: u64,
    visible: HashSet<u64>,
    matched: HashSet<u64>,
}

/// 界面整体比例：所有尺寸和字号同乘。
pub const UI_SCALE: f32 = 1.0;

/// 启动参数中影响界面的部分。
pub struct LaunchOptions {
    pub load_notice: Option<String>,
    pub load_notice_level: NoticeLevel,
    pub screenshot_path: Option<PathBuf>,
    pub open_dialog: Option<String>,
    pub updated: bool,
    /// 只看界面：不装钩子、不建托盘、不写自启动、不检查更新。
    pub preview: bool,
    pub theme: Option<ThemeMode>,
}

pub struct KeyManagerApp {
    pub config: AppConfig,
    pub engine: KeyManagerEngine,
    prefs: UiPrefs,
    palette: Palette,
    palette_key: (bool, bool, u8),
    material_session: MaterialSession,
    last_failed_material: Option<MaterialKind>,
    backdrop_frames: u32,
    last_synced_size: Option<[i32; 2]>,
    /// 上次设置窗口圆角时的 (窗口, 是否最大化)。
    corners_for: Option<(usize, bool)>,

    // 更新状态
    update_checking: bool,
    update_downloading: bool,
    update_available: Option<UpdateInfo>,
    update_status: String,
    update_progress: Option<UpdateProgress>,
    update_auto_check_at: Option<Instant>,
    update_check_rx: Option<Receiver<Result<CheckOutcome, String>>>,
    update_download_rx: Option<Receiver<UpdateEvent>>,
    update_check_silent: bool,

    page: Page,
    selected_node_id: Option<u64>,
    clipboard_node: Option<ActionNode>,
    search_query: String,
    search_cache: Option<SearchCache>,
    config_version: u64,
    logs: VecDeque<String>,
    toasts: Vec<Toast>,
    next_toast_id: u64,
    undo_stack: Vec<(String, AppConfig)>,
    drag: Option<DragState>,
    /// 下一帧把焦点交给搜索框（Ctrl+F）。
    focus_search: bool,
    /// 下一帧滚动到选中行（键盘浏览后）。
    scroll_to_selected: bool,

    // 页面内编辑器状态
    exception_page: Option<ExceptionDialogState>,
    modifiers_page: Option<UserModifiersDialogState>,
    options_page: Option<OptionsDialogState>,
    clipboard_save_deadline: Option<Instant>,

    // 模态对话框
    action_editor: Option<ActionEditorState>,
    exception_dialog: Option<ExceptionDialogState>,
    user_mods_dialog: Option<UserModifiersDialogState>,
    options_dialog: Option<OptionsDialogState>,
    profile_dialog: Option<ProfileDialogState>,
    import_export_dialog: Option<ImportExportDialogState>,
    popup_menu: Option<PopupMenuState>,
    show_about: bool,
    confirm: Option<ConfirmAction>,

    tray: Option<TrayHandle>,
    /// 托盘图标创建失败过，不再每帧重试。
    tray_failed: bool,
    /// 截图或预览模式：不碰托盘。
    inert: bool,
    tray_paused_label: Option<bool>,
    tray_lang: Option<bool>,
    window_hidden: bool,
    quitting: bool,
    window_pos: Option<[f32; 2]>,
    window_size: Option<[f32; 2]>,
    ui_state_dirty: bool,
    ui_state_last_save: Instant,

    screenshot_path: Option<PathBuf>,
    screenshot_frames: u32,
    screenshot_requested: bool,
    screenshot_started: Instant,
}

impl KeyManagerApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        mut config: AppConfig,
        ui_state: UiStateFile,
        launch: LaunchOptions,
    ) -> Self {
        let LaunchOptions {
            load_notice,
            load_notice_level,
            screenshot_path,
            open_dialog,
            updated,
            preview,
            theme,
        } = launch;
        install_system_fonts(&cc.egui_ctx);
        config.validate_and_clamp();
        let mut prefs = ui_state.prefs();
        if let Some(t) = theme {
            prefs.theme_mode = t;
        }
        set_motion_enabled(screenshot_path.is_none() && system_animations_enabled());
        let dark = prefs.theme_mode.resolve_dark();
        let palette = Palette::resolve_with_opacity(dark, false, prefs.material.opacity);
        apply_style(&cc.egui_ctx, &palette);

        let zh = config.language == UiLanguage::Chinese;
        // 截图与预览都不接触系统：无钩子、托盘、注册表与网络
        let inert = screenshot_path.is_some() || preview;
        let engine = KeyManagerEngine::new(config.clone(), !inert);

        let mut toasts = Vec::new();
        let mut logs = VecDeque::new();
        logs.push_front(if zh {
            "Dction 已就绪。".to_string()
        } else {
            "Dction ready.".to_string()
        });
        if updated {
            let msg = if zh {
                format!("已成功更新至 Dction v{}。", updater::CURRENT_VERSION)
            } else {
                format!("Updated to Dction v{}.", updater::CURRENT_VERSION)
            };
            logs.push_front(msg.clone());
            toasts.push(Toast {
                id: 3,
                kind: ToastKind::Success,
                text: msg,
                expires: Some(Instant::now() + Duration::from_secs(6)),
                undo: false,
            });
        }
        if let Some(notice) = load_notice {
            logs.push_front(notice.clone());
            let (kind, expires) = match load_notice_level {
                NoticeLevel::Info => (
                    ToastKind::Info,
                    Some(Instant::now() + Duration::from_secs(6)),
                ),
                NoticeLevel::Warning => (
                    ToastKind::Warning,
                    Some(Instant::now() + Duration::from_secs(8)),
                ),
                NoticeLevel::Error => (ToastKind::Error, None),
            };
            toasts.push(Toast {
                id: 1,
                kind,
                text: notice,
                expires,
                undo: false,
            });
        }
        // 启动时按配置修复自启动注册表路径（exe 移动后自愈），失败如实提示。
        if config.options.launch_on_startup && !inert {
            if let Err(e) = apply_startup_registry(true) {
                let msg = if zh {
                    format!("自启动注册表修复失败：{e}")
                } else {
                    format!("Failed to repair startup entry: {e}")
                };
                logs.push_front(msg.clone());
                toasts.push(Toast {
                    id: 2,
                    kind: ToastKind::Error,
                    text: msg,
                    expires: None,
                    undo: false,
                });
            }
        }

        // 事件驱动唤醒：引擎状态变化时直接 request_repaint，不再起 60ms 空转轮询线程。
        if !inert {
            let wake_ctx = cc.egui_ctx.clone();
            engine.set_ui_wake(Arc::new(move || {
                wake_ctx.request_repaint();
            }));
        }

        let tray = if inert || !prefs.show_tray_icon {
            None
        } else {
            TrayHandle::new(
                cc.egui_ctx.clone(),
                zh,
                config.paused,
                engine.pause_toggler(),
            )
        };

        let page = Page::from_key(&ui_state.page);
        let selected_node_id = ui_state
            .selected_node_id
            .filter(|id| find_node(&config.active_profile().items, *id).is_some())
            .or_else(|| config.active_profile().items.first().map(|n| n.id));

        let mut app = Self {
            config,
            engine,
            prefs,
            palette,
            palette_key: (dark, false, prefs.material.opacity),
            material_session: MaterialSession::new(),
            last_failed_material: None,
            backdrop_frames: 0,
            last_synced_size: None,
            corners_for: None,
            update_checking: false,
            update_downloading: false,
            update_available: None,
            update_status: if zh {
                format!("当前版本 v{}", updater::CURRENT_VERSION)
            } else {
                format!("Current version v{}", updater::CURRENT_VERSION)
            },
            update_progress: None,
            update_auto_check_at: if prefs.auto_check_updates && !inert && cfg!(windows) {
                Some(Instant::now() + Duration::from_secs(3))
            } else {
                None
            },
            update_check_rx: None,
            update_download_rx: None,
            update_check_silent: false,
            page,
            selected_node_id,
            clipboard_node: None,
            search_query: String::new(),
            search_cache: None,
            config_version: 0,
            logs,
            toasts,
            next_toast_id: 100,
            undo_stack: Vec::new(),
            drag: None,
            focus_search: false,
            scroll_to_selected: false,
            exception_page: None,
            modifiers_page: None,
            options_page: None,
            clipboard_save_deadline: None,
            action_editor: None,
            exception_dialog: None,
            user_mods_dialog: None,
            options_dialog: None,
            profile_dialog: None,
            import_export_dialog: None,
            popup_menu: None,
            show_about: false,
            confirm: None,
            tray_failed: !inert && prefs.show_tray_icon && tray.is_none(),
            tray,
            inert,
            tray_paused_label: None,
            tray_lang: None,
            window_hidden: false,
            quitting: false,
            window_pos: ui_state.window_pos,
            window_size: ui_state.window_size,
            ui_state_dirty: false,
            ui_state_last_save: Instant::now(),
            screenshot_path,
            screenshot_frames: 0,
            screenshot_requested: false,
            screenshot_started: Instant::now(),
        };

        if let Some(dlg) = open_dialog.as_deref() {
            match dlg {
                "editor" => {
                    let target = app
                        .config
                        .active_profile()
                        .items
                        .iter()
                        .find(|n| matches!(n.kind, ActionKind::ExtendedClipboard { .. }))
                        .or_else(|| app.config.active_profile().items.first())
                        .cloned();
                    if let Some(node) = target {
                        let in_menu = node_has_parent(&app.config.active_profile().items, node.id);
                        app.action_editor = Some(ActionEditorState::edit_node(node, in_menu));
                    }
                }
                "options" => {
                    app.options_dialog = Some(OptionsDialogState::from_config(&app.config));
                }
                "modifiers" => {
                    app.user_mods_dialog = Some(UserModifiersDialogState::from_config(&app.config));
                }
                "exception" => {
                    let id = app.config.alloc_id();
                    app.exception_dialog = Some(ExceptionDialogState::new_rule(id));
                }
                "import" => {
                    app.import_export_dialog = Some(ImportExportDialogState::new(false, false));
                }
                "export" => {
                    app.import_export_dialog = Some(ImportExportDialogState::new(
                        true,
                        app.config.options.export_clipboard,
                    ));
                }
                "about" => app.show_about = true,
                _ => {}
            }
        }
        app
    }

    fn zh(&self) -> bool {
        self.config.language == UiLanguage::Chinese
    }

    fn toast(&mut self, kind: ToastKind, text: String, undo: bool) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        let expires = match kind {
            ToastKind::Error => None,
            _ => Some(Instant::now() + Duration::from_secs(5)),
        };
        self.toasts.push(Toast {
            id,
            kind,
            text,
            expires,
            undo,
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    fn info_toast(&mut self, text: String) {
        self.toast(ToastKind::Info, text, false);
    }

    fn error_toast(&mut self, text: String) {
        self.toast(ToastKind::Error, text, false);
    }

    /// 保存并同步引擎；失败弹常驻错误 Toast（不会被后续“已保存”覆盖）。
    fn persist_and_sync(&mut self) -> bool {
        self.config_version += 1;
        self.engine.sync_config(&self.config);
        match storage::save_config(&self.config) {
            Ok(()) => true,
            Err(e) => {
                let zh = self.zh();
                self.error_toast(if zh {
                    format!("保存配置失败：{e}")
                } else {
                    format!("Failed to save config: {e}")
                });
                false
            }
        }
    }

    fn push_undo(&mut self, label: String) {
        self.undo_stack.push((label, self.config.clone()));
        while self.undo_stack.len() > MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
    }

    fn undo(&mut self) {
        if let Some((label, cfg)) = self.undo_stack.pop() {
            self.config = cfg;
            self.selected_node_id = self
                .selected_node_id
                .filter(|id| find_node(&self.config.active_profile().items, *id).is_some());
            self.exception_page = None;
            self.modifiers_page = None;
            self.options_page = None;
            self.persist_and_sync();
            let zh = self.zh();
            self.info_toast(if zh {
                format!("已撤销：{label}")
            } else {
                format!("Undid: {label}")
            });
        }
    }

    fn save_ui_state(&mut self) {
        let state = UiStateFile {
            theme_mode: self.prefs.theme_mode.as_key().to_string(),
            material: self.prefs.material.kind.is_translucent(),
            material_kind: self.prefs.material.kind.as_key().to_string(),
            material_style_new: self.prefs.material.style_new,
            material_thickness: self.prefs.material.thickness,
            material_blur: self.prefs.material.blur,
            material_opacity: self.prefs.material.opacity,
            material_edge: self.prefs.material.edge,
            material_tone: self.prefs.material.tone,
            auto_check_updates: self.prefs.auto_check_updates,
            close_to_tray: self.prefs.close_to_tray,
            show_tray_icon: self.prefs.show_tray_icon,
            page: self.page.as_key().to_string(),
            selected_node_id: self.selected_node_id,
            window_pos: self.window_pos,
            window_size: self.window_size,
        };
        let dir = storage::config_dir();
        if std::fs::create_dir_all(&dir).is_ok() {
            if let Ok(json) = serde_json::to_string_pretty(&state) {
                let _ = std::fs::write(ui_state_path(), json);
            }
        }
        self.ui_state_dirty = false;
        self.ui_state_last_save = Instant::now();
    }

    fn mark_ui_state_dirty(&mut self) {
        self.ui_state_dirty = true;
    }

    /// 主题/材质变化时刷新调色板与 DKMaterial/DWM 材质会话。
    fn refresh_palette(&mut self, ctx: &egui::Context) {
        if self.window_hidden {
            if crate::ui::platform::is_main_window_visible() {
                self.window_hidden = false;
            } else {
                return;
            }
        }
        let dark = self.prefs.theme_mode.resolve_dark();
        let kind = self.prefs.material.kind;
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if self.last_failed_material != Some(kind) {
            self.last_failed_material = None;
        }
        let want_translucent = kind.is_translucent()
            && self.screenshot_path.is_none()
            && cfg!(windows)
            && self.last_failed_material != Some(kind);

        let mut active = false;
        let mut ready = true;
        let mut waiting = false;
        if cfg!(windows) && self.screenshot_path.is_none() {
            if main_window_ready() {
                let hwnd = find_main_hwnd_raw();
                if hwnd != 0 {
                    if self.corners_for != Some((hwnd, maximized)) {
                        self.corners_for = Some((hwnd, maximized));
                        round_window_corners(hwnd, !maximized);
                    }
                    // 窗口每次出现都先等材质就绪，避免先看到没有材质的样子
                    first_frame::watch(hwnd, want_translucent);
                    first_frame::frame(hwnd);
                    active =
                        self.material_session
                            .apply(hwnd, &self.prefs.material, dark, maximized);
                    ready = self.material_session.is_ready();
                    let retry = want_translucent && !active && self.material_session.wants_retry();
                    if active {
                        first_frame::attached(hwnd);
                    } else if !retry {
                        first_frame::detached(hwnd);
                    }
                    waiting = first_frame::is_waiting(hwnd);
                    if retry {
                        ctx.request_repaint_after(Duration::from_millis(80));
                    } else if want_translucent && !active {
                        if self.last_failed_material != Some(kind) {
                            self.last_failed_material = Some(kind);
                            let zh = self.zh();
                            self.info_toast(if zh {
                                "当前系统不支持所选材质，已回退纯色背景。".into()
                            } else {
                                "Selected material unavailable; using solid background.".into()
                            });
                        }
                    } else if active && (!ready || waiting) {
                        ctx.request_repaint_after(Duration::from_millis(16));
                    }
                    // 窗口尺寸变化时同步 DKMaterial 伴生层
                    let sz = ctx.screen_rect().size();
                    let ppp = ctx.pixels_per_point();
                    let px = [(sz.x * ppp).round() as i32, (sz.y * ppp).round() as i32];
                    if self.last_synced_size != Some(px) {
                        self.last_synced_size = Some(px);
                        self.material_session.sync();
                    }
                }
            } else if want_translucent {
                self.backdrop_frames += 1;
                if self.backdrop_frames > 300 {
                    self.last_failed_material = Some(kind);
                } else {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
            }
        }

        let translucent = want_translucent && active && (ready || waiting);
        let opacity = self.prefs.material.opacity.clamp(30, 100);
        if self.palette_key != (dark, translucent, opacity) {
            self.palette = Palette::resolve_with_opacity(dark, translucent, opacity);
            self.palette_key = (dark, translucent, opacity);
            apply_style(ctx, &self.palette);
        }
    }

    fn start_update_check(&mut self, ctx: &egui::Context, silent: bool) {
        if self.update_checking || self.update_downloading {
            return;
        }
        let zh = self.zh();
        self.update_checking = true;
        self.update_check_silent = silent;
        self.update_auto_check_at = None;
        if !silent {
            self.update_status = if zh {
                "正在检查更新…".into()
            } else {
                "Checking for updates…".into()
            };
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_check_rx = Some(rx);
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let res = updater::check_for_updates();
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    fn start_update_download(&mut self, ctx: &egui::Context) {
        let Some(info) = self.update_available.clone() else {
            return;
        };
        if self.update_downloading {
            return;
        }
        let zh = self.zh();
        self.update_downloading = true;
        self.update_progress = Some(UpdateProgress {
            downloaded: 0,
            total: None,
            phase: if zh {
                "准备下载".into()
            } else {
                "Preparing".into()
            },
        });
        self.update_status = if zh {
            format!("正在下载 v{}…", info.version)
        } else {
            format!("Downloading v{}…", info.version)
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_download_rx = Some(rx);
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let tx_prog = tx.clone();
            let ctx_prog = ctx_clone.clone();
            let res = updater::download_and_install(&info, move |p| {
                let _ = tx_prog.send(UpdateEvent::Progress(p));
                ctx_prog.request_repaint();
            });
            let _ = tx.send(UpdateEvent::Done(res));
            ctx_clone.request_repaint();
        });
    }

    fn poll_updater(&mut self, ctx: &egui::Context) {
        if let Some(at) = self.update_auto_check_at {
            let now = Instant::now();
            if now >= at {
                self.update_auto_check_at = None;
                self.start_update_check(ctx, true);
            } else {
                ctx.request_repaint_after(at - now);
            }
        }

        let mut check_done = None;
        if let Some(rx) = &self.update_check_rx {
            if let Ok(res) = rx.try_recv() {
                check_done = Some(res);
            }
        }
        if let Some(res) = check_done {
            self.update_check_rx = None;
            self.update_checking = false;
            let silent = self.update_check_silent;
            let zh = self.zh();
            match res {
                Ok(CheckOutcome::Available(info)) => {
                    let msg = if zh {
                        format!(
                            "发现新版本 v{}（当前 v{}）",
                            info.version,
                            updater::CURRENT_VERSION
                        )
                    } else {
                        format!(
                            "Update available: v{} (current v{})",
                            info.version,
                            updater::CURRENT_VERSION
                        )
                    };
                    self.update_status = msg.clone();
                    self.update_available = Some(info);
                    self.info_toast(msg);
                }
                Ok(CheckOutcome::UpToDate) => {
                    self.update_available = None;
                    let msg = if zh {
                        format!("已是最新版本（v{}）", updater::CURRENT_VERSION)
                    } else {
                        format!("Up to date (v{})", updater::CURRENT_VERSION)
                    };
                    self.update_status = msg.clone();
                    if !silent {
                        self.info_toast(msg);
                    }
                }
                Err(e) => {
                    let msg = if zh {
                        format!("检查更新失败：{e}")
                    } else {
                        format!("Update check failed: {e}")
                    };
                    self.update_status = msg.clone();
                    if !silent {
                        self.error_toast(msg);
                    }
                }
            }
        }

        let mut done_ev = None;
        if let Some(rx) = &self.update_download_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    UpdateEvent::Progress(p) => {
                        let zh = self.zh();
                        let pct = p
                            .total
                            .filter(|&t| t > 0)
                            .map(|t| format!(" {:.0}%", (p.downloaded as f64 / t as f64) * 100.0))
                            .unwrap_or_default();
                        self.update_status = if zh {
                            format!("{}{pct}", p.phase)
                        } else {
                            format!("Updating…{pct}")
                        };
                        self.update_progress = Some(p);
                    }
                    UpdateEvent::Done(res) => {
                        done_ev = Some(res);
                    }
                }
            }
        }
        if let Some(res) = done_ev {
            self.update_download_rx = None;
            self.update_downloading = false;
            self.update_progress = None;
            let zh = self.zh();
            match res {
                Ok(()) => {
                    self.update_status = if zh {
                        "校验通过，正在重启并应用更新…".into()
                    } else {
                        "Verified; restarting to apply update…".into()
                    };
                    self.quit(ctx);
                }
                Err(e) => {
                    let msg = if zh {
                        format!("更新失败：{e}")
                    } else {
                        format!("Update failed: {e}")
                    };
                    self.update_status = msg.clone();
                    self.error_toast(msg);
                }
            }
        }
    }

    fn drain_engine_events(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Ok(mut st) = self.engine.state.lock() {
            while let Some(ev) = st.ui_events.pop_front() {
                events.push(ev);
            }
        }
        let mut changed = false;
        for ev in events {
            match ev {
                EngineUiEvent::SetPaused(p) => {
                    self.config.paused = p;
                    changed = true;
                }
                EngineUiEvent::SelectProfileIdx(idx) => {
                    if idx < self.config.profiles.len() {
                        self.config.active_profile_idx = idx;
                        self.selected_node_id =
                            self.config.active_profile().items.first().map(|n| n.id);
                        changed = true;
                    }
                }
                EngineUiEvent::UpdateClipboardSlot { slot, content } => {
                    if slot < self.config.extended_clipboard.len() {
                        self.config.extended_clipboard[slot] = content;
                        changed = true;
                    }
                }
                EngineUiEvent::OpenPopupMenu(menu) => {
                    self.popup_menu = Some(PopupMenuState::new(menu));
                    ctx.request_repaint();
                }
                EngineUiEvent::Log(line) => {
                    self.logs.push_front(line);
                    while self.logs.len() > MAX_UI_LOGS {
                        self.logs.pop_back();
                    }
                }
            }
        }
        if changed {
            self.persist_and_sync();
        }
    }

    /// 按偏好创建或移除托盘图标，并把当前外观交给托盘菜单。
    fn sync_tray(&mut self, ctx: &egui::Context) {
        if self.inert || self.quitting {
            return;
        }
        if !self.prefs.show_tray_icon {
            self.tray = None;
            self.tray_failed = false;
        } else if self.tray.is_none() && !self.tray_failed {
            self.tray = TrayHandle::new(
                ctx.clone(),
                self.zh(),
                self.config.paused,
                self.engine.pause_toggler(),
            );
            self.tray_failed = self.tray.is_none();
            self.tray_paused_label = None;
        }
        #[cfg(windows)]
        tray_menu::set_look(self.prefs.theme_mode, self.prefs.material);
    }

    fn drain_tray(&mut self, ctx: &egui::Context) {
        let mut commands = Vec::new();
        if let Some(tray) = &self.tray {
            while let Ok(cmd) = tray.commands.try_recv() {
                commands.push(cmd);
            }
        }
        for cmd in commands {
            match cmd {
                TrayCommand::ShowWindow => {
                    self.window_hidden = false;
                    // 托盘 Timer 可能在隐藏期间直接切换了引擎暂停状态
                    let engine_paused = self.engine.is_paused();
                    if self.config.paused != engine_paused {
                        self.config.paused = engine_paused;
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayCommand::TogglePause => {
                    self.config.paused = !self.config.paused;
                    self.persist_and_sync();
                }
                TrayCommand::Quit => self.quit(ctx),
            }
        }
        let zh = self.zh();
        if self.tray_paused_label != Some(self.config.paused) || self.tray_lang != Some(zh) {
            self.tray_paused_label = Some(self.config.paused);
            self.tray_lang = Some(zh);
            if let Some(tray) = &self.tray {
                tray.set_paused_label(zh, self.config.paused);
                tray.set_tooltip(if self.config.paused {
                    if zh {
                        "Dction（已暂停）"
                    } else {
                        "Dction (paused)"
                    }
                } else {
                    "Dction"
                });
            }
        }
    }

    fn enter_tray_idle(&mut self) {
        self.window_hidden = true;
        self.material_session.detach();
        first_frame::detached(find_main_hwnd_raw());
        self.last_synced_size = None;
        self.palette_key = (self.palette.dark, false, self.prefs.material.opacity);
        self.search_cache = None;
        self.options_page = None;
        self.exception_page = None;
        self.modifiers_page = None;
        self.logs.shrink_to_fit();
        self.undo_stack.shrink_to_fit();
        self.save_ui_state();
        let _ = storage::save_config(&self.config);
        crate::ui::platform::trim_working_set();
    }

    fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        self.save_ui_state();
        let _ = storage::save_config(&self.config);
        hide_main_window();
        self.material_session.detach();
        self.engine.shutdown();
        self.tray = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        // egui-winit 0.29 的 ViewportCommand::Close 需下一帧才置 integration.close = true
        ctx.request_repaint();
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if self.quitting || self.screenshot_path.is_some() {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.prefs.close_to_tray && (self.tray.is_some() || !self.prefs.show_tray_icon) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.enter_tray_idle();
            } else {
                self.quitting = true;
                self.save_ui_state();
                let _ = storage::save_config(&self.config);
                hide_main_window();
                self.material_session.detach();
                self.engine.shutdown();
                self.tray = None;
            }
        }
    }

    fn track_window_geometry(&mut self, ctx: &egui::Context) {
        if self.window_hidden {
            return;
        }
        // 最大化/最小化的几何不作为下次启动的窗口大小
        if ctx.input(|i| {
            let v = i.viewport();
            v.maximized == Some(true) || v.minimized == Some(true)
        }) {
            return;
        }
        let (inner, outer) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().outer_rect));
        // 建窗时整体缩放尚未生效，几何按未缩放的逻辑像素保存，否则每次启动窗口都会变大
        let zoom = ctx.zoom_factor();
        if let Some(rect) = inner {
            let size = [rect.width() * zoom, rect.height() * zoom];
            if self.window_size.map_or(true, |s| {
                (s[0] - size[0]).abs() > 1.0 || (s[1] - size[1]).abs() > 1.0
            }) {
                self.window_size = Some(size);
                self.mark_ui_state_dirty();
            }
        }
        if let Some(rect) = outer {
            let pos = [rect.min.x * zoom, rect.min.y * zoom];
            if self.window_pos.map_or(true, |p| {
                (p[0] - pos[0]).abs() > 1.0 || (p[1] - pos[1]).abs() > 1.0
            }) {
                self.window_pos = Some(pos);
                self.mark_ui_state_dirty();
            }
        }
        if self.ui_state_dirty && self.ui_state_last_save.elapsed() > Duration::from_millis(800) {
            self.save_ui_state();
        } else if self.ui_state_dirty {
            ctx.request_repaint_after(Duration::from_millis(850));
        }
    }

    fn open_new_action(&mut self, parent_folder_id: Option<u64>, kind: ActionKind) {
        let id = self.config.alloc_id();
        self.action_editor = Some(ActionEditorState::new_action(id, parent_folder_id, kind));
    }

    fn open_edit_action(&mut self, id: u64) {
        if let Some(node) = find_node(&self.config.active_profile().items, id).cloned() {
            if node.kind.is_separator() {
                return;
            }
            let in_menu = node_has_parent(&self.config.active_profile().items, id);
            self.action_editor = Some(ActionEditorState::edit_node(node, in_menu));
        }
    }

    fn open_new_separator(&mut self, parent_folder_id: Option<u64>) {
        let id = self.config.alloc_id();
        let node = ActionNode {
            id,
            enabled: true,
            name: "──────────".into(),
            auto_name: true,
            trigger: Default::default(),
            condition: Default::default(),
            kind: ActionKind::MenuSeparator,
            children: Vec::new(),
            expanded: false,
        };
        let inserted = if let Some(pid) = parent_folder_id {
            insert_child_node(&mut self.config.active_profile_mut().items, pid, node)
        } else {
            self.config.active_profile_mut().items.push(node);
            true
        };
        if inserted {
            self.selected_node_id = Some(id);
            self.persist_and_sync();
        } else {
            let zh = self.zh();
            self.error_toast(if zh {
                "目标文件夹不存在，分隔符未添加。".into()
            } else {
                "Target folder no longer exists; separator not added.".into()
            });
        }
    }

    fn copy_entire_profile_as_folder(&mut self) {
        let id = self.config.alloc_id();
        let prof = self.config.active_profile().clone();
        let mut children = prof.items;
        reassign_ids(&mut children, &mut self.config);
        self.clipboard_node = Some(ActionNode {
            id,
            enabled: true,
            name: prof.name,
            auto_name: false,
            trigger: Default::default(),
            condition: Default::default(),
            kind: ActionKind::PopupMenu {
                focus_menu: true,
                position: MenuPosition::default(),
            },
            children,
            expanded: true,
        });
        let zh = self.zh();
        self.info_toast(if zh {
            "已将当前配置复制为文件夹（Ctrl+V 粘贴）".into()
        } else {
            "Copied profile as folder (Ctrl+V to paste)".into()
        });
    }

    fn delete_node(&mut self, id: u64) {
        let Some(node) = find_node(&self.config.active_profile().items, id).cloned() else {
            return;
        };
        if node.kind.is_folder() && !node.children.is_empty() {
            self.confirm = Some(ConfirmAction::DeleteNode(id));
            return;
        }
        self.do_delete_node(id);
    }

    fn do_delete_node(&mut self, id: u64) {
        let name = find_node(&self.config.active_profile().items, id)
            .map(|n| n.name.clone())
            .unwrap_or_default();
        self.push_undo(if self.zh() {
            format!("删除“{name}”")
        } else {
            format!("Delete \"{name}\"")
        });
        remove_node(&mut self.config.active_profile_mut().items, id);
        if self.selected_node_id == Some(id) {
            self.selected_node_id = None;
        }
        self.persist_and_sync();
        let zh = self.zh();
        self.toast(
            ToastKind::Info,
            if zh {
                format!("已删除“{name}”")
            } else {
                format!("Deleted \"{name}\"")
            },
            true,
        );
    }

    fn selected_folder_id(&self) -> Option<u64> {
        let id = self.selected_node_id?;
        let n = find_node(&self.config.active_profile().items, id)?;
        if n.kind.is_folder() {
            Some(id)
        } else {
            None
        }
    }

    fn any_modal_open(&self) -> bool {
        self.action_editor.is_some()
            || self.exception_dialog.is_some()
            || self.user_mods_dialog.is_some()
            || self.options_dialog.is_some()
            || self.profile_dialog.is_some()
            || self.import_export_dialog.is_some()
            || self.popup_menu.is_some()
            || self.confirm.is_some()
            || self.show_about
    }

    fn handle_main_shortcuts(&mut self, ctx: &egui::Context) {
        if self.page != Page::Actions || self.any_modal_open() || ctx.wants_keyboard_input() {
            // 全局撤销在任意页可用（非输入状态）
            if !self.any_modal_open()
                && !ctx.wants_keyboard_input()
                && ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Z))
            {
                self.undo();
            }
            return;
        }
        let input = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Insert),
                i.modifiers.shift,
                i.modifiers.alt,
                i.modifiers.ctrl,
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Delete),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::P),
                i.key_pressed(egui::Key::O),
                i.key_pressed(egui::Key::C),
                i.key_pressed(egui::Key::X),
                i.key_pressed(egui::Key::V),
                i.key_pressed(egui::Key::Z),
                i.key_pressed(egui::Key::F),
            )
        });
        let (
            ins,
            shift,
            alt,
            ctrl,
            enter,
            del,
            up,
            down,
            key_p,
            key_o,
            key_c,
            key_x,
            key_v,
            key_z,
            key_f,
        ) = input;
        // 焦点在某个按钮上时，Enter 归按钮
        let enter = enter && ctx.memory(|m| m.focused().is_none());
        let target_folder = self.selected_folder_id();

        if ctrl && key_z {
            self.undo();
        } else if ctrl && key_f {
            self.focus_search = true;
        } else if ins {
            if shift {
                self.open_new_action(
                    target_folder,
                    ActionKind::PopupMenu {
                        focus_menu: true,
                        position: MenuPosition::default(),
                    },
                );
            } else if alt {
                self.open_new_separator(target_folder);
            } else {
                self.open_new_action(target_folder, ActionKind::default_for_index(1));
            }
        } else if ctrl && up {
            if let Some(id) = self.selected_node_id {
                if move_node(&mut self.config.active_profile_mut().items, id, -1) {
                    self.persist_and_sync();
                }
            }
        } else if ctrl && down {
            if let Some(id) = self.selected_node_id {
                if move_node(&mut self.config.active_profile_mut().items, id, 1) {
                    self.persist_and_sync();
                }
            }
        } else if enter {
            if let Some(id) = self.selected_node_id {
                self.open_edit_action(id);
            }
        } else if del {
            if ctrl {
                self.confirm = Some(ConfirmAction::DeleteAll);
            } else if let Some(id) = self.selected_node_id {
                self.delete_node(id);
            }
        } else if ctrl && key_p {
            self.config.paused = !self.config.paused;
            self.persist_and_sync();
        } else if ctrl && key_o {
            self.options_dialog = Some(OptionsDialogState::from_config(&self.config));
        } else if ctrl && shift && key_c {
            self.copy_entire_profile_as_folder();
        } else if ctrl && key_c {
            if let Some(id) = self.selected_node_id {
                if let Some(n) = find_node(&self.config.active_profile().items, id) {
                    self.clipboard_node = Some(n.clone());
                    let zh = self.zh();
                    self.info_toast(if zh {
                        "已复制动作".into()
                    } else {
                        "Action copied".into()
                    });
                }
            }
        } else if ctrl && key_x {
            if let Some(id) = self.selected_node_id {
                let name = find_node(&self.config.active_profile().items, id)
                    .map(|n| n.name.clone())
                    .unwrap_or_default();
                self.push_undo(if self.zh() {
                    format!("剪切“{name}”")
                } else {
                    format!("Cut \"{name}\"")
                });
                if let Some(n) = remove_node(&mut self.config.active_profile_mut().items, id) {
                    self.clipboard_node = Some(n);
                    self.selected_node_id = None;
                    self.persist_and_sync();
                }
            }
        } else if ctrl && key_v {
            self.paste_clipboard_node(target_folder);
        } else {
            self.handle_tree_keys(ctx);
        }
    }

    fn paste_clipboard_node(&mut self, target_folder: Option<u64>) {
        let Some(mut node) = self.clipboard_node.clone() else {
            return;
        };
        reassign_single_and_children(&mut node, &mut self.config);
        let new_id = node.id;
        let inserted = if let Some(fid) = target_folder {
            insert_child_node(&mut self.config.active_profile_mut().items, fid, node)
        } else {
            self.config.active_profile_mut().items.push(node);
            true
        };
        if inserted {
            self.selected_node_id = Some(new_id);
            self.persist_and_sync();
        } else {
            let zh = self.zh();
            self.error_toast(if zh {
                "目标文件夹不存在，粘贴失败。".into()
            } else {
                "Target folder no longer exists; paste failed.".into()
            });
        }
    }
}

impl KeyManagerApp {
    fn rebuild_search_cache(&mut self) {
        let query = self.search_query.trim().to_lowercase();
        let stale = self.search_cache.as_ref().map_or(true, |c| {
            c.query != query || c.config_version != self.config_version
        });
        if !stale {
            return;
        }
        if query.is_empty() {
            self.search_cache = None;
            return;
        }
        let user_mod_names = self.config.user_mod_names();
        let mut matched = HashSet::new();
        let mut visible = HashSet::new();
        // 迭代 DFS 记录路径，深层匹配自动展开祖先路径
        let mut stack: Vec<(&ActionNode, Vec<u64>)> = self
            .config
            .active_profile()
            .items
            .iter()
            .map(|n| (n, Vec::new()))
            .collect();
        while let Some((node, path)) = stack.pop() {
            let trig = node.trigger.display_summary(&user_mod_names).to_lowercase();
            let hit = node.name.to_lowercase().contains(&query)
                || trig.contains(&query)
                || ActionKind::type_name_by_index(node.kind.type_index(), true)
                    .to_lowercase()
                    .contains(&query)
                || ActionKind::type_name_by_index(node.kind.type_index(), false)
                    .to_lowercase()
                    .contains(&query);
            if hit {
                matched.insert(node.id);
                visible.insert(node.id);
                for ancestor in &path {
                    visible.insert(*ancestor);
                }
            }
            let mut child_path = path;
            child_path.push(node.id);
            for child in &node.children {
                stack.push((child, child_path.clone()));
            }
        }
        self.search_cache = Some(SearchCache {
            query,
            config_version: self.config_version,
            visible,
            matched,
        });
    }

    // ------------------------------------------------------------ 模态

    fn render_modals(&mut self, ctx: &egui::Context) {
        let pal = self.palette;
        let zh = self.zh();

        if let Some(mut ed) = self.action_editor.take() {
            let outcome = show_action_editor(ctx, &mut ed, &self.config, &self.engine, &pal, zh);

            if ed.request_add_exception {
                ed.request_add_exception = false;
                let id = self.config.alloc_id();
                self.exception_dialog = Some(ExceptionDialogState::new_rule(id));
            }
            if let Some(ex_id) = ed.request_edit_exception.take() {
                if let Some(rule) = self
                    .config
                    .exceptions
                    .iter()
                    .find(|e| e.id == ex_id)
                    .cloned()
                {
                    self.exception_dialog = Some(ExceptionDialogState::edit_rule(rule));
                }
            }
            if let Some(ex_id) = ed.request_delete_exception.take() {
                // 删除例外需确认（可能被多个动作引用）
                self.confirm = Some(ConfirmAction::DeleteException(ex_id));
                self.action_editor = Some(ed);
                self.render_confirm(ctx);
                return;
            }

            match outcome {
                None => self.action_editor = Some(ed),
                Some(None) => {
                    ed.cleanup(&self.engine);
                }
                Some(Some(saved_node)) => {
                    let nid = saved_node.id;
                    let mut saved_ok = true;
                    if ed.is_new {
                        if let Some(pid) = ed.parent_folder_id {
                            if !insert_child_node(
                                &mut self.config.active_profile_mut().items,
                                pid,
                                saved_node.clone(),
                            ) {
                                saved_ok = false;
                            }
                        } else {
                            self.config
                                .active_profile_mut()
                                .items
                                .push(saved_node.clone());
                        }
                    } else if !replace_node(
                        &mut self.config.active_profile_mut().items,
                        saved_node.clone(),
                    ) {
                        saved_ok = false;
                    }
                    if saved_ok {
                        self.selected_node_id = Some(nid);
                        self.persist_and_sync();
                    } else {
                        // 父文件夹已不存在：不静默丢失，报错并重开编辑器保留内容
                        self.error_toast(if zh {
                            "保存失败：目标位置已不存在，动作内容已保留在编辑器中。".into()
                        } else {
                            "Save failed: target no longer exists. Your edits are kept in the editor.".into()
                        });
                        let mut reopened = ActionEditorState::edit_node(saved_node, false);
                        reopened.is_new = true;
                        reopened.parent_folder_id = None;
                        self.action_editor = Some(reopened);
                    }
                }
            }
        }

        if let Some(mut ex_st) = self.exception_dialog.take() {
            match show_exception_dialog(ctx, &mut ex_st, &self.config, &pal, zh) {
                None => self.exception_dialog = Some(ex_st),
                Some(None) => {}
                Some(Some(rule)) => {
                    let rid = rule.id;
                    if let Some(existing) = self.config.exceptions.iter_mut().find(|e| e.id == rid)
                    {
                        *existing = rule;
                    } else {
                        self.config.exceptions.push(rule);
                    }
                    if let Some(ed) = &mut self.action_editor {
                        ed.node.condition.scope = ExceptionScope::Exception(rid);
                    }
                    self.persist_and_sync();
                }
            }
        }

        if let Some(mut um_st) = self.user_mods_dialog.take() {
            let (close, apply) =
                show_user_modifiers_dialog(ctx, &mut um_st, &self.engine, &pal, zh);
            if apply {
                self.config.user_modifiers = um_st.slots.clone();
                self.config.user_modifiers_auto_name = um_st.auto_name;
                self.modifiers_page = None;
                self.persist_and_sync();
            }
            if !close {
                self.user_mods_dialog = Some(um_st);
            }
        }

        if let Some(mut opt_st) = self.options_dialog.take() {
            let prefs_before = self.prefs;
            match show_options_dialog(ctx, &mut opt_st, &mut self.prefs, &pal, zh) {
                None => self.options_dialog = Some(opt_st),
                Some(None) => {}
                Some(Some(opts)) => {
                    self.config.options = opts;
                    self.options_page = None;
                    self.persist_and_sync();
                }
            }
            if self.prefs != prefs_before {
                self.mark_ui_state_dirty();
                self.save_ui_state();
            }
        }

        if let Some(mut pf_st) = self.profile_dialog.take() {
            let existing_names: Vec<String> = self
                .config
                .profiles
                .iter()
                .enumerate()
                .filter(|(i, _)| !(pf_st.is_rename && *i == self.config.active_profile_idx))
                .map(|(_, p)| p.name.clone())
                .collect();
            match show_profile_dialog(ctx, &mut pf_st, &existing_names, &pal, zh) {
                None => self.profile_dialog = Some(pf_st),
                Some(None) => {}
                Some(Some((name, copy_current))) => {
                    if pf_st.is_rename {
                        self.config.active_profile_mut().name = name;
                    } else {
                        let id = self.config.alloc_id();
                        let mut items = if copy_current {
                            self.config.active_profile().items.clone()
                        } else {
                            Vec::new()
                        };
                        reassign_ids(&mut items, &mut self.config);
                        self.config.profiles.push(Profile { id, name, items });
                        self.config.active_profile_idx = self.config.profiles.len() - 1;
                        self.selected_node_id = None;
                    }
                    self.persist_and_sync();
                }
            }
        }

        if let Some(mut ie_st) = self.import_export_dialog.take() {
            let (close, imported) =
                show_import_export_dialog(ctx, &mut ie_st, &self.config, &pal, zh);
            if ie_st.is_export && self.config.options.export_clipboard != ie_st.include_clipboard {
                self.config.options.export_clipboard = ie_st.include_clipboard;
                self.persist_and_sync();
            }
            if let Some(mut outcome) = imported {
                if outcome.status_kind != StatusKind::Info {
                    self.push_undo(if zh {
                        "导入配置".into()
                    } else {
                        "Import config".into()
                    });
                }
                let prev_selected = self.selected_node_id;
                outcome.config.validate_and_clamp();
                self.config = outcome.config;
                self.selected_node_id = prev_selected
                    .filter(|id| find_node(&self.config.active_profile().items, *id).is_some())
                    .or_else(|| self.config.active_profile().items.first().map(|n| n.id));
                self.exception_page = None;
                self.modifiers_page = None;
                self.options_page = None;
                self.exception_dialog = None;
                self.user_mods_dialog = None;
                self.options_dialog = None;
                self.search_cache = None;
                if self.persist_and_sync() {
                    let kind = match outcome.status_kind {
                        StatusKind::Success => ToastKind::Success,
                        StatusKind::Warning => ToastKind::Warning,
                        StatusKind::Info => ToastKind::Info,
                        StatusKind::Error => ToastKind::Error,
                    };
                    let undo = matches!(
                        outcome.status_kind,
                        StatusKind::Success | StatusKind::Warning
                    );
                    self.toast(kind, outcome.toast_summary, undo);
                }
            }
            if !close {
                self.import_export_dialog = Some(ie_st);
            }
        }

        if let Some(mut menu) = self.popup_menu.take() {
            match show_popup_menu(ctx, &mut menu, &pal, &self.prefs.material, zh) {
                None => self.popup_menu = Some(menu),
                Some(None) => {}
                Some(Some(chosen)) => {
                    self.engine.execute_node_async(chosen);
                }
            }
        }

        self.render_confirm(ctx);

        if self.show_about {
            let progress = self.update_progress.as_ref().and_then(|p| {
                p.total
                    .filter(|&t| t > 0)
                    .map(|t| (p.downloaded as f32 / t as f32).clamp(0.0, 1.0))
            });
            let out = show_about_dialog(
                ctx,
                &pal,
                zh,
                AboutUpdateView {
                    status: &self.update_status,
                    checking: self.update_checking,
                    downloading: self.update_downloading,
                    has_update: self.update_available.is_some(),
                    has_release_url: self.update_available.is_some(),
                    progress,
                },
            );
            if out.check_updates {
                self.start_update_check(ctx, false);
            }
            if out.install_update {
                self.start_update_download(ctx);
            }
            if out.open_release {
                if let Some(info) = &self.update_available {
                    updater::open_release_page(&info.release_url);
                }
            }
            if out.close {
                self.show_about = false;
            }
        }
    }

    fn render_confirm(&mut self, ctx: &egui::Context) {
        let pal = self.palette;
        let zh = self.zh();
        let Some(action) = &self.confirm else {
            return;
        };
        let (title, body, confirm_label) = match action {
            ConfirmAction::DeleteNode(id) => {
                let node = find_node(&self.config.active_profile().items, *id);
                let (name, children) = node
                    .map(|n| (n.name.clone(), count_descendants(n)))
                    .unwrap_or_default();
                (
                    if zh {
                        "删除文件夹"
                    } else {
                        "Delete folder"
                    },
                    if zh {
                        format!("确定删除文件夹“{name}”及其全部 {children} 个子项吗？删除后可通过 Ctrl+Z 撤销。")
                    } else {
                        format!("Delete folder \"{name}\" and all {children} item(s) inside? Ctrl+Z undoes this.")
                    },
                    if zh { "删除" } else { "Delete" },
                )
            }
            ConfirmAction::DeleteAll => (
                if zh {
                    "清空当前配置"
                } else {
                    "Delete all"
                },
                if zh {
                    format!(
                        "确定删除配置文件“{}”中的全部动作与文件夹吗？删除后可通过 Ctrl+Z 撤销。",
                        self.config.active_profile().name
                    )
                } else {
                    format!(
                        "Delete all actions in profile \"{}\"? Ctrl+Z undoes this.",
                        self.config.active_profile().name
                    )
                },
                if zh { "全部删除" } else { "Delete all" },
            ),
            ConfirmAction::DeleteProfile => (
                if zh {
                    "删除配置文件"
                } else {
                    "Delete profile"
                },
                if zh {
                    format!(
                        "确定删除配置文件“{}”及其全部动作吗？删除后可通过 Ctrl+Z 撤销。",
                        self.config.active_profile().name
                    )
                } else {
                    format!(
                        "Delete profile \"{}\" and all its actions? Ctrl+Z undoes this.",
                        self.config.active_profile().name
                    )
                },
                if zh { "删除" } else { "Delete" },
            ),
            ConfirmAction::DeleteException(id) => {
                let name = self
                    .config
                    .exceptions
                    .iter()
                    .find(|e| e.id == *id)
                    .map(|e| e.name.clone())
                    .unwrap_or_default();
                let refs = count_exception_refs(&self.config, *id);
                (
                    if zh {
                        "删除例外规则"
                    } else {
                        "Delete exception"
                    },
                    if zh {
                        format!(
                            "确定删除例外规则“{name}”吗？有 {refs} 个动作引用它，删除后这些动作将改为在所有程序中生效。可通过 Ctrl+Z 撤销。"
                        )
                    } else {
                        format!(
                            "Delete exception \"{name}\"? {refs} action(s) reference it and will apply everywhere afterwards. Ctrl+Z undoes this."
                        )
                    },
                    if zh { "删除" } else { "Delete" },
                )
            }
        };
        let id_str = match action {
            ConfirmAction::DeleteNode(_) => "confirm_delete_node",
            ConfirmAction::DeleteAll => "confirm_delete_all",
            ConfirmAction::DeleteProfile => "confirm_delete_profile",
            ConfirmAction::DeleteException(_) => "confirm_delete_exception",
        };
        if let Some(confirmed) =
            show_confirm(ctx, &pal, id_str, title, &body, confirm_label, true, zh)
        {
            let action = self.confirm.take().unwrap();
            if confirmed {
                match action {
                    ConfirmAction::DeleteNode(id) => self.do_delete_node(id),
                    ConfirmAction::DeleteAll => {
                        self.push_undo(if zh {
                            "清空当前配置".into()
                        } else {
                            "Delete all".into()
                        });
                        self.config.active_profile_mut().items.clear();
                        self.selected_node_id = None;
                        self.persist_and_sync();
                        self.toast(
                            ToastKind::Info,
                            if zh {
                                "已清空当前配置".into()
                            } else {
                                "Profile cleared".into()
                            },
                            true,
                        );
                    }
                    ConfirmAction::DeleteProfile => {
                        if self.config.profiles.len() > 1 {
                            let name = self.config.active_profile().name.clone();
                            self.push_undo(if zh {
                                format!("删除配置文件“{name}”")
                            } else {
                                format!("Delete profile \"{name}\"")
                            });
                            let idx = self.config.active_profile_idx;
                            self.config.profiles.remove(idx);
                            if self.config.active_profile_idx >= self.config.profiles.len() {
                                self.config.active_profile_idx = self.config.profiles.len() - 1;
                            }
                            self.selected_node_id = None;
                            self.persist_and_sync();
                            self.toast(
                                ToastKind::Info,
                                if zh {
                                    format!("已删除配置文件“{name}”")
                                } else {
                                    format!("Deleted profile \"{name}\"")
                                },
                                true,
                            );
                        }
                    }
                    ConfirmAction::DeleteException(id) => {
                        let name = self
                            .config
                            .exceptions
                            .iter()
                            .find(|e| e.id == id)
                            .map(|e| e.name.clone())
                            .unwrap_or_default();
                        self.push_undo(if zh {
                            format!("删除例外规则“{name}”")
                        } else {
                            format!("Delete exception \"{name}\"")
                        });
                        self.config.exceptions.retain(|e| e.id != id);
                        reset_exception_refs(&mut self.config, id);
                        if let Some(ed) = &mut self.action_editor {
                            if ed.node.condition.scope == ExceptionScope::Exception(id) {
                                ed.node.condition.scope = ExceptionScope::Everywhere;
                            }
                        }
                        if self
                            .exception_page
                            .as_ref()
                            .map_or(false, |s| s.rule.id == id)
                        {
                            self.exception_page = None;
                        }
                        self.persist_and_sync();
                        self.toast(
                            ToastKind::Info,
                            if zh {
                                format!("已删除例外规则“{name}”")
                            } else {
                                format!("Deleted exception \"{name}\"")
                            },
                            true,
                        );
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ 截图模式

    fn handle_screenshot_lifecycle(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot_path.clone() else {
            return;
        };
        let shot_img = ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Screenshot { image, .. } = ev {
                    return Some(image.clone());
                }
            }
            None
        });
        if let Some(color_img) = shot_img {
            let [w, h] = color_img.size;
            let mut raw = Vec::with_capacity(w * h * 4);
            for c in &color_img.pixels {
                raw.extend_from_slice(&c.to_array());
            }
            let result = image::RgbaImage::from_raw(w as u32, h as u32, raw)
                .ok_or_else(|| "invalid screenshot buffer".to_string())
                .and_then(|img| {
                    if let Some(parent) = path.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent)
                                .map_err(|e| format!("create screenshot dir: {e}"))?;
                        }
                    }
                    img.save(&path)
                        .map_err(|e| format!("save screenshot {}: {e}", path.display()))
                });
            match result {
                Ok(()) => {
                    eprintln!("Dction: screenshot saved to {}", path.display());
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("Dction: screenshot failed: {e}");
                    std::process::exit(1);
                }
            }
        }
        self.screenshot_frames += 1;
        ctx.request_repaint();
        if self.screenshot_started.elapsed() > Duration::from_secs(15) {
            eprintln!("Dction: screenshot timed out after 15s");
            std::process::exit(1);
        }
        if (self.screenshot_frames == 60 && !self.screenshot_requested)
            || self.screenshot_frames == 150
        {
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
        }
    }
}

impl eframe::App for KeyManagerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_tray(ctx);
        self.drain_tray(ctx);
        self.drain_engine_events(ctx);
        self.poll_updater(ctx);
        self.handle_close_request(ctx);
        self.refresh_palette(ctx);
        self.track_window_geometry(ctx);
        self.handle_main_shortcuts(ctx);

        let pal = self.palette;
        self.render_shell(ctx);

        self.render_modals(ctx);

        // Toast 过期清理 + 按需重绘
        let now = Instant::now();
        let mut next_expiry: Option<Duration> = None;
        self.toasts.retain(|t| match t.expires {
            Some(exp) if exp <= now => false,
            Some(exp) => {
                let d = exp - now;
                next_expiry = Some(next_expiry.map_or(d, |cur| cur.min(d)));
                true
            }
            None => true,
        });
        if let Some(d) = next_expiry {
            ctx.request_repaint_after(d);
        }
        let (close_id, undo_id) =
            show_toasts(ctx, &pal, &self.toasts, self.zh(), self.any_modal_open());
        if let Some(id) = close_id {
            self.toasts.retain(|t| t.id != id);
        }
        if let Some(id) = undo_id {
            self.toasts.retain(|t| t.id != id);
            self.undo();
        }

        self.handle_window_edges(ctx);
        self.handle_screenshot_lifecycle(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.quitting {
            self.config.paused = self.engine.is_paused();
        }
        self.save_ui_state();
        let _ = storage::save_config(&self.config);
        if let Some(ed) = &mut self.action_editor {
            ed.cleanup(&self.engine);
        }
        if let Some(st) = &mut self.user_mods_dialog {
            stop_modifier_capture(st, &self.engine);
        }
        if let Some(st) = &mut self.modifiers_page {
            stop_modifier_capture(st, &self.engine);
        }
        self.material_session.detach();
        self.engine.shutdown();
        self.tray = None;
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.palette.translucent {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            let c = self.palette.canvas;
            [
                c.r() as f32 / 255.0,
                c.g() as f32 / 255.0,
                c.b() as f32 / 255.0,
                1.0,
            ]
        }
    }
}

/// 迭代展平可见行；搜索时仅显示匹配+祖先路径并自动展开。
fn flatten_visible<'a>(
    items: &'a [ActionNode],
    search: Option<&SearchCache>,
) -> Vec<(&'a ActionNode, usize)> {
    const MAX_DEPTH: usize = 64;
    let mut rows = Vec::new();
    let mut stack: Vec<(&ActionNode, usize)> = items.iter().rev().map(|n| (n, 0)).collect();
    while let Some((node, depth)) = stack.pop() {
        if let Some(cache) = search {
            if !cache.visible.contains(&node.id) {
                continue;
            }
        }
        rows.push((node, depth));
        let expanded = if search.is_some() {
            true
        } else {
            node.expanded
        };
        if node.kind.is_folder() && expanded && depth < MAX_DEPTH {
            for child in node.children.iter().rev() {
                stack.push((child, depth + 1));
            }
        }
    }
    rows
}

// ================================================================ 树工具（深度受限递归）

const MAX_TREE_DEPTH: usize = 256;

fn find_node(nodes: &[ActionNode], id: u64) -> Option<&ActionNode> {
    let mut stack: Vec<&ActionNode> = nodes.iter().collect();
    while let Some(n) = stack.pop() {
        if n.id == id {
            return Some(n);
        }
        stack.extend(n.children.iter());
    }
    None
}

fn node_has_parent(nodes: &[ActionNode], id: u64) -> bool {
    let mut stack: Vec<(&ActionNode, bool)> = nodes.iter().map(|n| (n, false)).collect();
    while let Some((n, has_parent)) = stack.pop() {
        if n.id == id {
            return has_parent;
        }
        stack.extend(n.children.iter().map(|c| (c, true)));
    }
    false
}

fn count_descendants(node: &ActionNode) -> usize {
    let mut count = 0;
    let mut stack: Vec<&ActionNode> = node.children.iter().collect();
    while let Some(n) = stack.pop() {
        count += 1;
        stack.extend(n.children.iter());
    }
    count
}

fn is_descendant(nodes: &[ActionNode], ancestor_id: u64, id: u64) -> bool {
    let Some(ancestor) = find_node(nodes, ancestor_id) else {
        return false;
    };
    find_node(&ancestor.children, id).is_some()
}

fn count_exception_refs(cfg: &AppConfig, exception_id: u64) -> usize {
    let mut count = 0;
    for profile in &cfg.profiles {
        let mut stack: Vec<&ActionNode> = profile.items.iter().collect();
        while let Some(n) = stack.pop() {
            if n.condition.scope == ExceptionScope::Exception(exception_id) {
                count += 1;
            }
            stack.extend(n.children.iter());
        }
    }
    count
}

fn reset_exception_refs(cfg: &mut AppConfig, exception_id: u64) {
    fn walk(nodes: &mut [ActionNode], exception_id: u64, depth: usize) {
        if depth > MAX_TREE_DEPTH {
            return;
        }
        for n in nodes.iter_mut() {
            if n.condition.scope == ExceptionScope::Exception(exception_id) {
                n.condition.scope = ExceptionScope::Everywhere;
            }
            walk(&mut n.children, exception_id, depth + 1);
        }
    }
    for profile in cfg.profiles.iter_mut() {
        walk(&mut profile.items, exception_id, 0);
    }
}

fn find_node_mut(nodes: &mut [ActionNode], id: u64) -> Option<&mut ActionNode> {
    fn walk<'a>(nodes: &'a mut [ActionNode], id: u64, depth: usize) -> Option<&'a mut ActionNode> {
        if depth > MAX_TREE_DEPTH {
            return None;
        }
        for n in nodes.iter_mut() {
            if n.id == id {
                return Some(n);
            }
            if let Some(found) = walk(&mut n.children, id, depth + 1) {
                return Some(found);
            }
        }
        None
    }
    walk(nodes, id, 0)
}

/// 替换节点；文件夹改普通动作时子项移到上一级（紧跟该节点之后），不删除。
fn replace_node(nodes: &mut Vec<ActionNode>, updated: ActionNode) -> bool {
    fn walk(nodes: &mut Vec<ActionNode>, updated: &ActionNode, depth: usize) -> bool {
        if depth > MAX_TREE_DEPTH {
            return false;
        }
        for i in 0..nodes.len() {
            if nodes[i].id == updated.id {
                let old_children = std::mem::take(&mut nodes[i].children);
                let was_folder = nodes[i].kind.is_folder();
                nodes[i] = updated.clone();
                if nodes[i].kind.is_folder() {
                    if nodes[i].children.is_empty() {
                        nodes[i].children = old_children;
                    }
                } else if was_folder && !old_children.is_empty() {
                    // 子项移到上一级
                    let mut tail: Vec<ActionNode> = nodes.drain(i + 1..).collect();
                    nodes.extend(old_children);
                    nodes.append(&mut tail);
                }
                return true;
            }
            if walk(&mut nodes[i].children, updated, depth + 1) {
                return true;
            }
        }
        false
    }
    walk(nodes, &updated, 0)
}

fn insert_child_node(nodes: &mut [ActionNode], parent_id: u64, child: ActionNode) -> bool {
    if let Some(parent) = find_node_mut(nodes, parent_id) {
        if parent.kind.is_folder() {
            parent.expanded = true;
            parent.children.push(child);
            return true;
        }
    }
    false
}

fn remove_node(nodes: &mut Vec<ActionNode>, id: u64) -> Option<ActionNode> {
    fn walk(nodes: &mut Vec<ActionNode>, id: u64, depth: usize) -> Option<ActionNode> {
        if depth > MAX_TREE_DEPTH {
            return None;
        }
        if let Some(pos) = nodes.iter().position(|n| n.id == id) {
            return Some(nodes.remove(pos));
        }
        for n in nodes.iter_mut() {
            if let Some(removed) = walk(&mut n.children, id, depth + 1) {
                return Some(removed);
            }
        }
        None
    }
    walk(nodes, id, 0)
}

fn move_node(nodes: &mut Vec<ActionNode>, id: u64, delta: i32) -> bool {
    fn walk(nodes: &mut Vec<ActionNode>, id: u64, delta: i32, depth: usize) -> bool {
        if depth > MAX_TREE_DEPTH {
            return false;
        }
        if let Some(pos) = nodes.iter().position(|n| n.id == id) {
            let new_pos =
                (pos as i32 + delta).clamp(0, nodes.len().saturating_sub(1) as i32) as usize;
            if new_pos != pos {
                nodes.swap(pos, new_pos);
                return true;
            }
            return false;
        }
        for n in nodes.iter_mut() {
            if walk(&mut n.children, id, delta, depth + 1) {
                return true;
            }
        }
        false
    }
    walk(nodes, id, delta, 0)
}

/// 拖拽移动：把 src 移到 target 前/后/内部（文件夹）。
fn move_node_to(nodes: &mut Vec<ActionNode>, src_id: u64, target_id: u64, pos: DropPos) -> bool {
    let Some(node) = remove_node(nodes, src_id) else {
        return false;
    };
    fn insert_relative(
        nodes: &mut Vec<ActionNode>,
        target_id: u64,
        pos: DropPos,
        node: &mut Option<ActionNode>,
        depth: usize,
    ) -> bool {
        if depth > MAX_TREE_DEPTH {
            return false;
        }
        for i in 0..nodes.len() {
            if nodes[i].id == target_id {
                match pos {
                    DropPos::Before => {
                        nodes.insert(i, node.take().unwrap());
                    }
                    DropPos::After => {
                        nodes.insert(i + 1, node.take().unwrap());
                    }
                    DropPos::Into => {
                        if nodes[i].kind.is_folder() {
                            nodes[i].expanded = true;
                            nodes[i].children.push(node.take().unwrap());
                        } else {
                            nodes.insert(i + 1, node.take().unwrap());
                        }
                    }
                }
                return true;
            }
            if insert_relative(&mut nodes[i].children, target_id, pos, node, depth + 1) {
                return true;
            }
        }
        false
    }
    let mut slot = Some(node);
    if insert_relative(nodes, target_id, pos, &mut slot, 0) {
        true
    } else {
        // 目标消失时放回根级末尾，绝不丢失节点
        if let Some(node) = slot.take() {
            nodes.push(node);
        }
        false
    }
}

fn reassign_ids(nodes: &mut [ActionNode], cfg: &mut AppConfig) {
    for n in nodes.iter_mut() {
        reassign_single_and_children(n, cfg);
    }
}

fn reassign_single_and_children(node: &mut ActionNode, cfg: &mut AppConfig) {
    // 迭代重分配 id，防深层树递归溢出
    let mut stack: Vec<&mut ActionNode> = vec![node];
    while let Some(n) = stack.pop() {
        n.id = cfg.alloc_id();
        for c in n.children.iter_mut() {
            stack.push(c);
        }
    }
}
