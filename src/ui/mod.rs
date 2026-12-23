//! Dction 主窗口：Din 风格侧边栏信息架构
//! （动作 / 例外规则 / 自定义修饰键 / 扩展剪贴板 / 日志 / 选项），
//! 顶部搜索与主要操作、动作树卡片、托盘驻留、DKMaterial v1.3.1 材质、内置更新与按需重绘。
//!
//! 空闲不重绘：删除旧版 120ms 强制 repaint。引擎事件/托盘事件由后台
//! 轮询线程唤醒（ctx.request_repaint），动画/捕获/录制/防抖保存时
//! 才 request_repaint_after。动作树借用渲染，不每帧克隆整棵树。

pub mod action_editor;
pub mod controls;
pub mod dialogs;
pub mod icons;
pub mod material;
pub mod platform;
pub mod theme;
pub mod tray;

use crate::model::{
    ActionKind, ActionNode, AppConfig, ExceptionScope, MenuPosition, Profile, UiLanguage,
};
use crate::storage::{self, NoticeLevel};
use crate::ui::action_editor::{show_action_editor, ActionEditorState};
use crate::ui::controls::*;
use crate::ui::dialogs::{
    render_appearance_section_with_status, render_delays_and_remapping_section,
    render_exception_editor, render_general_and_recording_section, render_modifiers_editor,
    show_about_dialog, show_confirm, show_exception_dialog, show_import_export_dialog,
    show_options_dialog, show_popup_menu, show_profile_dialog, show_user_modifiers_dialog,
    stop_modifier_capture,
    try_apply_options, validate_exception, validate_modifiers, AboutUpdateView,
    ExceptionDialogState, ImportExportDialogState, OptionsDialogState, PopupMenuState,
    ProfileDialogState, StatusKind, UiPrefs, UserModifiersDialogState,
};
use crate::ui::icons::{paint_action_icon, paint_icon, Icon};
use crate::ui::material::{MaterialKind, MaterialPrefs, MaterialSession};
use crate::ui::platform::{find_main_hwnd_raw, main_window_ready};
use crate::ui::theme::{apply_style, install_system_fonts, Palette, ThemeMode, DANGER};
use crate::ui::tray::{TrayCommand, TrayHandle};
use crate::updater::{self, CheckOutcome, UpdateInfo, UpdateProgress};
use crate::win_engine::{apply_startup_registry, EngineUiEvent, KeyManagerEngine};
use egui::{Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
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
        load_notice: Option<String>,
        load_notice_level: NoticeLevel,
        screenshot_path: Option<PathBuf>,
        open_dialog: Option<String>,
        ui_state: UiStateFile,
        updated: bool,
    ) -> Self {
        install_system_fonts(&cc.egui_ctx);
        config.validate_and_clamp();
        let prefs = ui_state.prefs();
        let dark = prefs.theme_mode.resolve_dark();
        let palette = Palette::resolve_with_opacity(dark, false, prefs.material.opacity);
        apply_style(&cc.egui_ctx, &palette);

        let zh = config.language == UiLanguage::Chinese;
        let is_screenshot = screenshot_path.is_some();
        let engine = KeyManagerEngine::new(config.clone(), !is_screenshot);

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
                NoticeLevel::Info => (ToastKind::Info, Some(Instant::now() + Duration::from_secs(6))),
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
        if config.options.launch_on_startup && !is_screenshot {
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
        if !is_screenshot {
            let wake_ctx = cc.egui_ctx.clone();
            engine.set_ui_wake(Arc::new(move || {
                wake_ctx.request_repaint();
            }));
        }

        let tray = if is_screenshot {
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
            update_checking: false,
            update_downloading: false,
            update_available: None,
            update_status: if zh {
                format!("当前版本 v{}", updater::CURRENT_VERSION)
            } else {
                format!("Current version v{}", updater::CURRENT_VERSION)
            },
            update_progress: None,
            update_auto_check_at: if prefs.auto_check_updates && !is_screenshot && cfg!(windows) {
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
            tray,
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
        if self.last_failed_material != Some(kind) {
            self.last_failed_material = None;
        }
        let want_translucent = kind.is_translucent()
            && self.screenshot_path.is_none()
            && cfg!(windows)
            && self.last_failed_material != Some(kind);

        let mut active = false;
        let mut ready = true;
        if cfg!(windows) && self.screenshot_path.is_none() {
            if main_window_ready() {
                let hwnd = find_main_hwnd_raw();
                if hwnd != 0 {
                    active = self.material_session.apply(hwnd, &self.prefs.material, dark);
                    ready = self.material_session.is_ready();
                    if want_translucent && !active {
                        if self.last_failed_material != Some(kind) {
                            self.last_failed_material = Some(kind);
                            let zh = self.zh();
                            self.info_toast(if zh {
                                "当前系统不支持所选材质，已回退纯色背景。".into()
                            } else {
                                "Selected material unavailable; using solid background.".into()
                            });
                        }
                    } else if active && !ready {
                        ctx.request_repaint_after(Duration::from_millis(32));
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

        let translucent = want_translucent && active && ready;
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
            if self.prefs.close_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.enter_tray_idle();
            } else {
                self.quitting = true;
                self.save_ui_state();
                let _ = storage::save_config(&self.config);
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
        let (inner, outer) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().outer_rect));
        if let Some(rect) = inner {
            let size = [rect.width(), rect.height()];
            if self.window_size.map_or(true, |s| {
                (s[0] - size[0]).abs() > 1.0 || (s[1] - size[1]).abs() > 1.0
            }) {
                self.window_size = Some(size);
                self.mark_ui_state_dirty();
            }
        }
        if let Some(rect) = outer {
            let pos = [rect.min.x, rect.min.y];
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
        let target_folder = self.selected_folder_id();

        if ctrl && key_z {
            self.undo();
        } else if ctrl && key_f {
            // 聚焦搜索框由搜索框自身处理；这里仅提示
            self.info_toast(if self.zh() {
                "在顶部搜索框输入即可筛选动作。".into()
            } else {
                "Type in the search box above to filter actions.".into()
            });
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
    // ------------------------------------------------------------ 侧边栏

    fn render_sidebar(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
            ui.painter().rect_filled(rect, 9.0, pal.accent);
            paint_icon(
                ui.painter(),
                Rect::from_center_size(rect.center(), Vec2::splat(22.0)),
                Icon::Keyboard,
                Color32::WHITE,
            );
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Dction")
                        .size(15.0)
                        .strong()
                        .color(pal.text),
                );
                ui.label(
                    RichText::new(if zh {
                        "键鼠重映射"
                    } else {
                        "Key & mouse remapper"
                    })
                    .size(11.5)
                    .color(pal.text_hint),
                );
            });
        });
        ui.add_space(18.0);

        let (folders, actions) = self.config.active_profile().count_stats();
        let clip_filled = self
            .config
            .extended_clipboard
            .iter()
            .filter(|s| !s.is_empty())
            .count();
        let items: [(Page, Icon, &str, Option<String>); 6] = [
            (
                Page::Actions,
                Icon::Actions,
                if zh { "动作" } else { "Actions" },
                Some(format!("{}", folders + actions)),
            ),
            (
                Page::Exceptions,
                Icon::Shield,
                if zh { "例外规则" } else { "Exceptions" },
                Some(format!("{}", self.config.exceptions.len())),
            ),
            (
                Page::Modifiers,
                Icon::ModifierKey,
                if zh {
                    "自定义修饰键"
                } else {
                    "Modifiers"
                },
                None,
            ),
            (
                Page::Clipboard,
                Icon::Clipboard,
                if zh { "扩展剪贴板" } else { "Clipboard" },
                Some(format!("{clip_filled}/10")),
            ),
            (
                Page::Logs,
                Icon::Logs,
                if zh { "日志" } else { "Logs" },
                None,
            ),
            (
                Page::Options,
                Icon::Sliders,
                if zh { "选项" } else { "Options" },
                None,
            ),
        ];
        for (page, icon, label, badge) in items {
            if nav_item(ui, &pal, icon, label, self.page == page, badge.as_deref()).clicked()
                && self.page != page
            {
                self.page = page;
                self.mark_ui_state_dirty();
                self.save_ui_state();
            }
            ui.add_space(4.0);
        }

        // 底部状态：监听状态 + 暂停开关（正常 top-down 计算间距，避免 bottom_up 撑高卡片）
        let (hook_active, hook_err) = self
            .engine
            .state
            .lock()
            .map(|s| (s.hook_active, s.hook_error.clone()))
            .unwrap_or((false, None));
        let card_h = if hook_err.is_some() { 84.0 } else { 48.0 };
        let gap = (ui.available_height() - card_h - 10.0).max(16.0);
        ui.add_space(gap);
        card_compact(ui, &pal, |ui| {
            ui.horizontal(|ui| {
                let (dot, text) = if self.config.paused {
                    (
                        crate::ui::theme::WARNING,
                        if zh { "已暂停" } else { "Paused" },
                    )
                } else if hook_err.is_some() {
                    (DANGER, if zh { "钩子异常" } else { "Hook error" })
                } else if hook_active {
                    (pal.success_text, if zh { "监听中" } else { "Listening" })
                } else {
                    (pal.text_hint, if zh { "就绪" } else { "Ready" })
                };
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.5, dot);
                ui.label(RichText::new(text).size(12.5).color(pal.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut running = !self.config.paused;
                    if switch(ui, &pal, &mut running).changed() {
                        self.config.paused = !running;
                        self.persist_and_sync();
                    }
                });
            });
            if let Some(err) = hook_err {
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(err).size(11.5).color(DANGER)).wrap());
            }
        });
    }

    // ------------------------------------------------------------ 页眉

    fn render_header(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let (title, desc) = match self.page {
            Page::Actions => (
                if zh { "动作" } else { "Actions" },
                if zh {
                    "触发键、菜单与自动化动作"
                } else {
                    "Triggers, menus and automation"
                },
            ),
            Page::Exceptions => (
                if zh { "例外规则" } else { "Exceptions" },
                if zh {
                    "限定动作在哪些程序中生效"
                } else {
                    "Limit where actions apply"
                },
            ),
            Page::Modifiers => (
                if zh {
                    "自定义修饰键"
                } else {
                    "Custom modifiers"
                },
                if zh {
                    "16 个槽位，把任意按键变成修饰键"
                } else {
                    "16 slots; turn any key into a modifier"
                },
            ),
            Page::Clipboard => (
                if zh {
                    "扩展剪贴板"
                } else {
                    "Extended clipboard"
                },
                if zh {
                    "10 个文本槽位（Windows 下本地 DPAPI 加密保存）"
                } else {
                    "10 text slots (DPAPI-encrypted on Windows)"
                },
            ),
            Page::Logs => (
                if zh { "日志" } else { "Logs" },
                if zh {
                    "最近的引擎活动"
                } else {
                    "Recent engine activity"
                },
            ),
            Page::Options => (
                if zh { "选项" } else { "Options" },
                if zh {
                    "外观、窗口行为与引擎参数"
                } else {
                    "Appearance, window behavior and engine settings"
                },
            ),
        };
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(20.0).strong().color(pal.text));
                ui.label(RichText::new(desc).size(12.5).color(pal.text_hint));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Din 风格 32×32 更多菜单按钮，与搜索框、新动作按钮水平基线对齐
                let menu_id = ui.make_persistent_id("header_more_menu");
                let is_open = ui.memory(|m| m.is_popup_open(menu_id));
                let more_resp = icon_button(
                    ui,
                    &pal,
                    Icon::More,
                    true,
                    is_open,
                    if zh { "更多操作" } else { "More" },
                );
                if more_resp.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(menu_id));
                }
                egui::popup_below_widget(
                    ui,
                    menu_id,
                    &more_resp,
                    egui::PopupCloseBehavior::CloseOnClickOutside,
                    |ui| {
                        ui.set_min_width(156.0);
                        let mut close_popup = false;
                        if ui
                            .button(if zh { "导入配置…" } else { "Import…" })
                            .clicked()
                        {
                            self.import_export_dialog =
                                Some(ImportExportDialogState::new(false, false));
                            close_popup = true;
                        }
                        if ui
                            .button(if zh { "导出配置…" } else { "Export…" })
                            .clicked()
                        {
                            self.import_export_dialog = Some(ImportExportDialogState::new(
                                true,
                                self.config.options.export_clipboard,
                            ));
                            close_popup = true;
                        }
                        ui.separator();
                        if ui
                            .button(if zh { "保存配置" } else { "Save config" })
                            .clicked()
                        {
                            if self.persist_and_sync() {
                                self.toast(
                                    ToastKind::Success,
                                    if zh {
                                        "配置已保存".into()
                                    } else {
                                        "Config saved".into()
                                    },
                                    false,
                                );
                            }
                            close_popup = true;
                        }
                        ui.separator();
                        if ui
                            .selectable_label(
                                self.config.language == UiLanguage::Chinese,
                                "简体中文",
                            )
                            .clicked()
                        {
                            self.config.language = UiLanguage::Chinese;
                            self.persist_and_sync();
                            close_popup = true;
                        }
                        if ui
                            .selectable_label(
                                self.config.language == UiLanguage::English,
                                "English",
                            )
                            .clicked()
                        {
                            self.config.language = UiLanguage::English;
                            self.persist_and_sync();
                            close_popup = true;
                        }
                        ui.separator();
                        if ui
                            .button(if zh {
                                "关于 Dction"
                            } else {
                                "About Dction"
                            })
                            .clicked()
                        {
                            self.show_about = true;
                            close_popup = true;
                        }
                        ui.separator();
                        if ui.button(if zh { "退出" } else { "Quit" }).clicked() {
                            let ctx = ui.ctx().clone();
                            self.quit(&ctx);
                            close_popup = true;
                        }
                        if close_popup {
                            ui.memory_mut(|m| m.close_popup());
                        }
                    },
                );
                ui.add_space(6.0);
                if self.page == Page::Actions {
                    if button(
                        ui,
                        &pal,
                        if zh { "+ 新动作" } else { "+ New action" },
                        BtnKind::Primary,
                    )
                    .clicked()
                    {
                        let target = self.selected_folder_id();
                        self.open_new_action(target, ActionKind::default_for_index(1));
                    }
                    ui.add_space(8.0);
                    let mut query = self.search_query.clone();
                    let resp = search_box(
                        ui,
                        &pal,
                        &mut query,
                        if zh {
                            "搜索动作、触发键…"
                        } else {
                            "Search actions, triggers…"
                        },
                        240.0,
                    );
                    if resp.changed() {
                        self.search_query = query;
                    }
                }
            });
        });
        ui.add_space(14.0);
    }

    // ------------------------------------------------------------ 动作页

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

    fn render_actions_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        self.rebuild_search_cache();

        // 配置文件行
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if zh { "配置文件" } else { "Profile" })
                    .size(12.5)
                    .strong()
                    .color(pal.text_muted),
            );
            let options: Vec<(usize, String)> = self
                .config
                .profiles
                .iter()
                .enumerate()
                .map(|(i, p)| (i, p.name.clone()))
                .collect();
            let mut sel = self.config.active_profile_idx;
            if dropdown(ui, &pal, "main_profile_combo", &mut sel, &options, 210.0)
                && sel != self.config.active_profile_idx
            {
                self.config.active_profile_idx = sel;
                self.selected_node_id = self.config.active_profile().items.first().map(|n| n.id);
                self.persist_and_sync();
            }
            if icon_button(
                ui,
                &pal,
                Icon::Plus,
                true,
                false,
                if zh {
                    "新建配置文件"
                } else {
                    "New profile"
                },
            )
            .clicked()
            {
                self.profile_dialog = Some(ProfileDialogState {
                    is_rename: false,
                    name: format!("Profile {}", self.config.profiles.len() + 1),
                    copy_current: false,
                    status_msg: None,
                });
            }
            if icon_button(
                ui,
                &pal,
                Icon::Pencil,
                true,
                false,
                if zh {
                    "重命名当前配置文件"
                } else {
                    "Rename profile"
                },
            )
            .clicked()
            {
                self.profile_dialog = Some(ProfileDialogState {
                    is_rename: true,
                    name: self.config.active_profile().name.clone(),
                    copy_current: false,
                    status_msg: None,
                });
            }
            if icon_button(
                ui,
                &pal,
                Icon::Trash,
                self.config.profiles.len() > 1,
                false,
                if zh {
                    "删除当前配置文件"
                } else {
                    "Delete profile"
                },
            )
            .clicked()
            {
                self.confirm = Some(ConfirmAction::DeleteProfile);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (folders, actions) = self.config.active_profile().count_stats();
                let mut text = if zh {
                    format!("{folders} 个文件夹 · {actions} 个动作")
                } else {
                    format!("{folders} folders · {actions} actions")
                };
                if let Some(cache) = &self.search_cache {
                    text = if zh {
                        format!("找到 {} 个匹配", cache.matched.len())
                    } else {
                        format!("{} matches", cache.matched.len())
                    };
                }
                ui.label(RichText::new(text).size(12.0).color(pal.text_hint));
            });
        });
        ui.add_space(10.0);

        // 工具栏行
        let target_folder = self.selected_folder_id();
        let has_sel = self.selected_node_id.is_some();
        let sel_is_separator = self.selected_node_id.map_or(false, |id| {
            find_node(&self.config.active_profile().items, id)
                .map_or(false, |n| n.kind.is_separator())
        });
        let has_items = !self.config.active_profile().items.is_empty();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if icon_button(
                ui,
                &pal,
                Icon::Plus,
                true,
                false,
                if zh {
                    "插入动作 (Insert)"
                } else {
                    "Insert action (Insert)"
                },
            )
            .clicked()
            {
                self.open_new_action(target_folder, ActionKind::default_for_index(1));
            }
            if icon_button(
                ui,
                &pal,
                Icon::FolderPlus,
                true,
                false,
                if zh {
                    "插入弹出菜单/文件夹 (Shift+Insert)"
                } else {
                    "Insert folder/menu (Shift+Insert)"
                },
            )
            .clicked()
            {
                self.open_new_action(
                    target_folder,
                    ActionKind::PopupMenu {
                        focus_menu: true,
                        position: MenuPosition::default(),
                    },
                );
            }
            if icon_button(
                ui,
                &pal,
                Icon::Separator,
                true,
                false,
                if zh {
                    "插入菜单分隔符 (Alt+Insert)"
                } else {
                    "Insert separator (Alt+Insert)"
                },
            )
            .clicked()
            {
                self.open_new_separator(target_folder);
            }
            toolbar_divider(ui, &pal);
            if icon_button(
                ui,
                &pal,
                Icon::Pencil,
                has_sel && !sel_is_separator,
                false,
                if zh {
                    "修改动作 (Enter)"
                } else {
                    "Edit action (Enter)"
                },
            )
            .clicked()
            {
                if let Some(id) = self.selected_node_id {
                    self.open_edit_action(id);
                }
            }
            if icon_button(
                ui,
                &pal,
                Icon::Play,
                has_sel && !sel_is_separator,
                false,
                if zh { "立即测试执行" } else { "Test run" },
            )
            .clicked()
            {
                if let Some(id) = self.selected_node_id {
                    self.test_run(id);
                }
            }
            toolbar_divider(ui, &pal);
            if icon_button(
                ui,
                &pal,
                Icon::Copy,
                has_sel,
                false,
                if zh {
                    "复制 (Ctrl+C)"
                } else {
                    "Copy (Ctrl+C)"
                },
            )
            .clicked()
            {
                if let Some(id) = self.selected_node_id {
                    if let Some(n) = find_node(&self.config.active_profile().items, id) {
                        self.clipboard_node = Some(n.clone());
                    }
                }
            }
            if icon_button(
                ui,
                &pal,
                Icon::Cut,
                has_sel,
                false,
                if zh {
                    "剪切 (Ctrl+X)"
                } else {
                    "Cut (Ctrl+X)"
                },
            )
            .clicked()
            {
                if let Some(id) = self.selected_node_id {
                    let name = find_node(&self.config.active_profile().items, id)
                        .map(|n| n.name.clone())
                        .unwrap_or_default();
                    self.push_undo(if zh {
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
            }
            if icon_button(
                ui,
                &pal,
                Icon::Paste,
                self.clipboard_node.is_some(),
                false,
                if zh {
                    "粘贴 (Ctrl+V)"
                } else {
                    "Paste (Ctrl+V)"
                },
            )
            .clicked()
            {
                self.paste_clipboard_node(target_folder);
            }
            toolbar_divider(ui, &pal);
            if icon_button(
                ui,
                &pal,
                Icon::ChevronDown,
                has_sel,
                false,
                if zh {
                    "下移 (Ctrl+↓)"
                } else {
                    "Move down (Ctrl+Down)"
                },
            )
            .clicked()
            {
                if let Some(id) = self.selected_node_id {
                    if move_node(&mut self.config.active_profile_mut().items, id, 1) {
                        self.persist_and_sync();
                    }
                }
            }
            if icon_button(
                ui,
                &pal,
                Icon::ChevronUp,
                has_sel,
                false,
                if zh {
                    "上移 (Ctrl+↑)"
                } else {
                    "Move up (Ctrl+Up)"
                },
            )
            .clicked()
            {
                if let Some(id) = self.selected_node_id {
                    if move_node(&mut self.config.active_profile_mut().items, id, -1) {
                        self.persist_and_sync();
                    }
                }
            }
            toolbar_divider(ui, &pal);
            if icon_button(
                ui,
                &pal,
                Icon::Trash,
                has_sel,
                false,
                if zh {
                    "删除选中项 (Del)"
                } else {
                    "Delete (Del)"
                },
            )
            .clicked()
            {
                if let Some(id) = self.selected_node_id {
                    self.delete_node(id);
                }
            }
            if icon_button(
                ui,
                &pal,
                Icon::Close,
                has_items,
                false,
                if zh {
                    "清空当前配置 (Ctrl+Del)"
                } else {
                    "Delete all (Ctrl+Del)"
                },
            )
            .clicked()
            {
                self.confirm = Some(ConfirmAction::DeleteAll);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let copy_label = if zh {
                    "复制配置为文件夹"
                } else {
                    "Copy profile as folder"
                };
                if ui.available_width() >= 150.0 {
                    if button(ui, &pal, copy_label, BtnKind::Ghost).clicked() {
                        self.copy_entire_profile_as_folder();
                    }
                } else if icon_button(ui, &pal, Icon::FolderPlus, true, false, copy_label).clicked()
                {
                    self.copy_entire_profile_as_folder();
                }
            });
        });
        ui.add_space(10.0);

        self.render_action_tree(ui);
    }

    fn test_run(&mut self, id: u64) {
        if let Some(node) = find_node(&self.config.active_profile().items, id).cloned() {
            let name = node.name.clone();
            self.engine.execute_node_async(node);
            let zh = self.zh();
            self.info_toast(if zh {
                format!("已测试执行：{name}")
            } else {
                format!("Executed: {name}")
            });
        }
    }

    fn render_action_tree(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let user_mod_names = self.config.user_mod_names();
        let mut cmds: Vec<TreeCommand> = Vec::new();
        let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
        let pointer_released = ui.ctx().input(|i| i.pointer.any_released());
        let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
        if esc {
            self.drag = None;
        }
        let drag_id = self.drag.as_ref().map(|d| d.id);
        let mut new_drop_target: Option<(u64, DropPos)> = None;

        card(ui, &pal, |ui| {
            let avail_h = ui.available_height();
            egui::ScrollArea::vertical()
                .id_salt("action_tree_scroll")
                .max_height(avail_h.max(180.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    padded_scroll_content(ui, 8.0, |ui| {
                        // 迭代展平可见行（借用渲染，不克隆树；深度上限防栈溢出）
                        let rows = flatten_visible(
                            &self.config.active_profile().items,
                            self.search_cache.as_ref(),
                        );
                        if rows.is_empty() {
                            ui.vertical_centered(|ui| {
                                ui.add_space(36.0);
                                ui.label(
                                    RichText::new(if self.search_cache.is_some() {
                                        if zh {
                                            "没有匹配的动作"
                                        } else {
                                            "No matching actions"
                                        }
                                    } else if zh {
                                        "暂无动作"
                                    } else {
                                        "No actions yet"
                                    })
                                    .size(15.0)
                                    .strong()
                                    .color(pal.text),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(if zh {
                                        "点击右上角“新动作”，或双击下方区域添加。"
                                    } else {
                                        "Click New action, or double-click below to add one."
                                    })
                                    .size(12.5)
                                    .color(pal.text_hint),
                                );
                                ui.add_space(28.0);
                            });
                        }
                        for (node, depth) in &rows {
                            let (cmd, drop) = render_tree_row(
                                ui,
                                node,
                                *depth,
                                self.selected_node_id,
                                &self.config,
                                &user_mod_names,
                                &pal,
                                zh,
                                drag_id,
                                pointer_pos,
                            );
                            cmds.extend(cmd);
                            if drop.is_some() {
                                new_drop_target = drop;
                            }
                        }
                        // 底部双击添加占位
                        ui.add_space(4.0);
                        let width = ui.available_width();
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::click());
                        if ui.is_rect_visible(rect) {
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, 8.0, pal.hover);
                            }
                            ui.painter().text(
                                Pos2::new(rect.left() + 14.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                if zh {
                                    "双击此处添加新动作"
                                } else {
                                    "Double-click to add an action"
                                },
                                FontId::proportional(12.5),
                                pal.text_hint,
                            );
                        }
                        if resp.double_clicked() {
                            cmds.push(TreeCommand::AddChildAction(u64::MAX));
                        }
                    });
                });
        });

        // 拖拽开始（行渲染时写入 egui 临时数据）
        if self.drag.is_none() {
            if let Some(id) = ui
                .ctx()
                .data_mut(|d| d.remove_temp::<u64>(egui::Id::new("km_drag_start")))
            {
                self.drag = Some(DragState { id, target: None });
            }
        }
        // 拖拽落点更新与释放应用
        if let Some(drag) = &mut self.drag {
            if new_drop_target.is_some() {
                drag.target = new_drop_target;
            }
        }
        if pointer_released {
            if let Some(drag) = self.drag.take() {
                if let Some((target_id, pos)) = drag.target {
                    if target_id != drag.id
                        && !is_descendant(&self.config.active_profile().items, drag.id, target_id)
                    {
                        if move_node_to(
                            &mut self.config.active_profile_mut().items,
                            drag.id,
                            target_id,
                            pos,
                        ) {
                            self.persist_and_sync();
                        }
                    }
                }
            }
        }

        for cmd in cmds {
            match cmd {
                TreeCommand::Select(id) => {
                    self.selected_node_id = Some(id);
                    self.mark_ui_state_dirty();
                }
                TreeCommand::ToggleExpand(id) => {
                    if let Some(n) = find_node_mut(&mut self.config.active_profile_mut().items, id)
                    {
                        n.expanded = !n.expanded;
                    }
                    self.config_version += 1;
                    self.persist_and_sync();
                }
                TreeCommand::ToggleEnabled(id, en) => {
                    if let Some(n) = find_node_mut(&mut self.config.active_profile_mut().items, id)
                    {
                        n.enabled = en;
                    }
                    self.persist_and_sync();
                }
                TreeCommand::Edit(id) => self.open_edit_action(id),
                TreeCommand::TestRun(id) => self.test_run(id),
                TreeCommand::MoveUp(id) => {
                    if move_node(&mut self.config.active_profile_mut().items, id, -1) {
                        self.persist_and_sync();
                    }
                }
                TreeCommand::MoveDown(id) => {
                    if move_node(&mut self.config.active_profile_mut().items, id, 1) {
                        self.persist_and_sync();
                    }
                }
                TreeCommand::Delete(id) => self.delete_node(id),
                TreeCommand::AddChildAction(pid) => {
                    if pid == u64::MAX {
                        self.open_new_action(None, ActionKind::default_for_index(1));
                    } else {
                        self.open_new_action(Some(pid), ActionKind::default_for_index(1));
                    }
                }
                TreeCommand::AddChildFolder(pid) => {
                    self.open_new_action(
                        Some(pid),
                        ActionKind::PopupMenu {
                            focus_menu: true,
                            position: MenuPosition::default(),
                        },
                    );
                }
                TreeCommand::AddChildSeparator(pid) => self.open_new_separator(Some(pid)),
                TreeCommand::Cut(id) => {
                    let name = find_node(&self.config.active_profile().items, id)
                        .map(|n| n.name.clone())
                        .unwrap_or_default();
                    self.push_undo(if zh {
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
                TreeCommand::Copy(id) => {
                    if let Some(n) = find_node(&self.config.active_profile().items, id) {
                        self.clipboard_node = Some(n.clone());
                    }
                }
                TreeCommand::PasteInto(pid) => self.paste_clipboard_node(pid),
            }
        }
    }

    // ------------------------------------------------------------ 其它页面

    fn render_exceptions_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        let avail_h = ui.available_height().max(300.0);
        let inner_card_h = (avail_h - 34.0).max(240.0);
        ui.horizontal_top(|ui| {
            // 左：规则列表
            ui.vertical(|ui| {
                ui.set_width(240.0);
                card(ui, &pal, |ui| {
                    ui.set_min_height(inner_card_h);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if zh { "全部规则" } else { "All rules" })
                                .size(12.5)
                                .strong()
                                .color(pal.text_muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(
                                ui,
                                &pal,
                                Icon::Plus,
                                true,
                                false,
                                if zh {
                                    "新建例外规则"
                                } else {
                                    "New exception"
                                },
                            )
                            .clicked()
                            {
                                let id = self.config.alloc_id();
                                self.exception_page = Some(ExceptionDialogState::new_rule(id));
                            }
                        });
                    });
                    ui.add_space(10.0);
                    egui::ScrollArea::vertical()
                        .id_salt("exceptions_list_scroll")
                        .max_height((inner_card_h - 46.0).max(160.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            padded_scroll_content(ui, 6.0, |ui| {
                                if self.config.exceptions.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(if zh {
                                                "暂无例外规则。新建一条，把动作限定到特定程序。"
                                            } else {
                                                "No exceptions yet. Create one to scope actions to specific apps."
                                            })
                                            .size(12.5)
                                            .color(pal.text_hint),
                                        )
                                        .wrap(),
                                    );
                                }
                                let editing_id = self.exception_page.as_ref().map(|s| s.rule.id);
                                for rule in self.config.exceptions.clone() {
                                    let selected = editing_id == Some(rule.id);
                                    let width = ui.available_width();
                                    let (rect, resp) =
                                        ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::click());
                                    if ui.is_rect_visible(rect) {
                                        if selected {
                                            ui.painter().rect_filled(rect, 9.0, pal.active_bg);
                                        } else if resp.hovered() {
                                            ui.painter().rect_filled(rect, 9.0, pal.hover);
                                        }
                                        paint_icon(
                                            ui.painter(),
                                            Rect::from_center_size(
                                                Pos2::new(rect.left() + 18.0, rect.center().y),
                                                Vec2::splat(18.0),
                                            ),
                                            Icon::Shield,
                                            if selected { pal.accent } else { pal.text_muted },
                                        );
                                        ui.painter().text(
                                            Pos2::new(rect.left() + 36.0, rect.center().y - 8.0),
                                            egui::Align2::LEFT_CENTER,
                                            &rule.name,
                                            FontId::proportional(13.0),
                                            pal.text,
                                        );
                                        ui.painter().text(
                                            Pos2::new(rect.left() + 36.0, rect.center().y + 10.0),
                                            egui::Align2::LEFT_CENTER,
                                            if zh {
                                                format!("{} 个条目", rule.entries.len())
                                            } else {
                                                format!("{} entries", rule.entries.len())
                                            },
                                            FontId::proportional(11.5),
                                            pal.text_hint,
                                        );
                                    }
                                    if resp.clicked() {
                                        self.exception_page =
                                            Some(ExceptionDialogState::edit_rule(rule.clone()));
                                    }
                                }
                            });
                        });
                });
            });
            ui.add_space(14.0);
            // 右：编辑器
            ui.vertical(|ui| {
                let width = ui.available_width();
                ui.set_width(width);
                if self.exception_page.is_none() {
                    if let Some(first) = self.config.exceptions.first().cloned() {
                        self.exception_page = Some(ExceptionDialogState::edit_rule(first));
                    }
                }
                if let Some(mut st) = self.exception_page.take() {
                    let is_existing = self.config.exceptions.iter().any(|e| e.id == st.rule.id);
                    card(ui, &pal, |ui| {
                        ui.set_min_height(inner_card_h);
                        egui::ScrollArea::vertical()
                            .id_salt("exception_editor_scroll")
                            .max_height((inner_card_h - 62.0).max(160.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                padded_scroll_content(ui, 10.0, |ui| {
                                    render_exception_editor(ui, &mut st, &pal, zh);
                                });
                            });
                        ui.add_space(12.0);
                        divider(ui, &pal);
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if is_existing
                                && button(
                                    ui,
                                    &pal,
                                    if zh { "删除规则" } else { "Delete rule" },
                                    BtnKind::Danger,
                                )
                                .clicked()
                            {
                                self.confirm = Some(ConfirmAction::DeleteException(st.rule.id));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if button(
                                        ui,
                                        &pal,
                                        if zh { "保存规则" } else { "Save rule" },
                                        BtnKind::Primary,
                                    )
                                    .clicked()
                                    {
                                        match validate_exception(&st, &self.config, zh) {
                                            Ok(()) => {
                                                if let Some(existing) = self
                                                    .config
                                                    .exceptions
                                                    .iter_mut()
                                                    .find(|e| e.id == st.rule.id)
                                                {
                                                    *existing = st.rule.clone();
                                                } else {
                                                    self.config.exceptions.push(st.rule.clone());
                                                }
                                                st.editing_id = Some(st.rule.id);
                                                st.status_msg = None;
                                                self.persist_and_sync();
                                                self.toast(
                                                    ToastKind::Success,
                                                    if zh {
                                                        "例外规则已保存".into()
                                                    } else {
                                                        "Exception saved".into()
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => st.status_msg = Some(e),
                                        }
                                    }
                                },
                            );
                        });
                    });
                    self.exception_page = Some(st);
                } else {
                    card(ui, &pal, |ui| {
                        ui.set_min_height(inner_card_h);
                        ui.vertical_centered(|ui| {
                            ui.add_space(30.0);
                            ui.label(
                                RichText::new(if zh {
                                    "选择左侧规则，或新建一条例外规则。"
                                } else {
                                    "Select a rule, or create a new exception."
                                })
                                .size(13.5)
                                .color(pal.text_muted),
                            );
                            ui.add_space(14.0);
                            if button(
                                ui,
                                &pal,
                                if zh {
                                    "+ 新建例外规则"
                                } else {
                                    "+ New exception"
                                },
                                BtnKind::Primary,
                            )
                            .clicked()
                            {
                                let id = self.config.alloc_id();
                                self.exception_page = Some(ExceptionDialogState::new_rule(id));
                            }
                            ui.add_space(30.0);
                        });
                    });
                }
            });
        });
    }

    fn render_modifiers_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        if self.modifiers_page.is_none() {
            self.modifiers_page = Some(UserModifiersDialogState::from_config(&self.config));
        }
        let mut st = self.modifiers_page.take().unwrap();
        egui::ScrollArea::vertical()
            .id_salt("modifiers_page_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                padded_scroll_content(ui, 10.0, |ui| {
                    card(ui, &pal, |ui| {
                        render_modifiers_editor(ui, &mut st, &self.engine, &pal, zh);
                        ui.add_space(14.0);
                        divider(ui, &pal);
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if button(
                                ui,
                                &pal,
                                if zh { "重置" } else { "Reset" },
                                BtnKind::Secondary,
                            )
                            .clicked()
                            {
                                stop_modifier_capture(&mut st, &self.engine);
                                st = UserModifiersDialogState::from_config(&self.config);
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if button(
                                        ui,
                                        &pal,
                                        if zh { "应用" } else { "Apply" },
                                        BtnKind::Primary,
                                    )
                                    .clicked()
                                    {
                                        match validate_modifiers(&st.slots, zh) {
                                            Ok(()) => {
                                                stop_modifier_capture(&mut st, &self.engine);
                                                self.config.user_modifiers = st.slots.clone();
                                                self.config.user_modifiers_auto_name = st.auto_name;
                                                st.status_msg = None;
                                                self.persist_and_sync();
                                                self.toast(
                                                    ToastKind::Success,
                                                    if zh {
                                                        "自定义修饰键已应用".into()
                                                    } else {
                                                        "Modifiers applied".into()
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => st.status_msg = Some(e),
                                        }
                                    }
                                },
                            );
                        });
                    });
                });
            });
        self.modifiers_page = Some(st);
    }

    fn render_clipboard_page(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let pal = self.palette;
        let zh = self.zh();
        // 防抖保存：停顿 800ms 后落盘，不每字符写盘
        if let Some(deadline) = self.clipboard_save_deadline {
            if Instant::now() >= deadline {
                self.clipboard_save_deadline = None;
                self.persist_and_sync();
            } else {
                ctx.request_repaint_after(deadline - Instant::now());
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("clipboard_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                padded_scroll_content(ui, 10.0, |ui| {
                    banner(
                        ui,
                        &pal,
                        BannerKind::Warn,
                        if zh {
                            "扩展剪贴板在 Windows 下使用 DPAPI 本地加密保存，导出时默认不包含；如主动开启导出剪贴板，备份文件将以明文写入。仍建议避免长期存放密码等敏感内容。"
                        } else {
                            "Clipboard slots are DPAPI-encrypted locally on Windows and excluded from export by default; enabling clipboard export writes them in plain text. Avoid storing passwords or secrets here."
                        },
                    );
                    ui.add_space(12.0);
                    card(ui, &pal, |ui| {
                        for i in 0..self.config.extended_clipboard.len() {
                            ui.horizontal(|ui| {
                                fixed_badge(
                                    ui,
                                    &pal,
                                    &format!("#{:02}", i + 1),
                                    pal.text_muted,
                                    pal.key_bg,
                                    40.0,
                                );
                                let mut text = self.config.extended_clipboard[i].clone();
                                let width = (ui.available_width() - 124.0).max(180.0);
                                let resp = text_input(
                                    ui,
                                    &pal,
                                    &mut text,
                                    if zh { "（空）" } else { "(empty)" },
                                    width,
                                );
                                if resp.changed() {
                                    self.config.extended_clipboard[i] = text;
                                    self.clipboard_save_deadline =
                                        Some(Instant::now() + Duration::from_millis(800));
                                }
                                if resp.lost_focus() && self.clipboard_save_deadline.is_some() {
                                    self.clipboard_save_deadline = None;
                                    self.persist_and_sync();
                                }
                                if icon_button(
                                    ui,
                                    &pal,
                                    Icon::Copy,
                                    !self.config.extended_clipboard[i].is_empty(),
                                    false,
                                    if zh {
                                        "复制到系统剪贴板"
                                    } else {
                                        "Copy to system clipboard"
                                    },
                                )
                                .clicked()
                                {
                                    let content = self.config.extended_clipboard[i].clone();
                                    if crate::win_engine::set_clipboard_text(&content) {
                                        self.info_toast(if zh {
                                            format!("槽位 #{} 已复制", i + 1)
                                        } else {
                                            format!("Slot #{} copied", i + 1)
                                        });
                                    } else {
                                        self.error_toast(if zh {
                                            "写入系统剪贴板失败。".into()
                                        } else {
                                            "Failed to write to the system clipboard.".into()
                                        });
                                    }
                                }
                                if icon_button(
                                    ui,
                                    &pal,
                                    Icon::Paste,
                                    true,
                                    false,
                                    if zh {
                                        "从系统剪贴板填入"
                                    } else {
                                        "Fill from system clipboard"
                                    },
                                )
                                .clicked()
                                {
                                    match crate::win_engine::get_clipboard_text() {
                                        Some(text) => {
                                            self.config.extended_clipboard[i] = text;
                                            self.persist_and_sync();
                                        }
                                        None => {
                                            self.error_toast(if zh {
                                                "系统剪贴板为空或无文本。".into()
                                            } else {
                                                "System clipboard has no text.".into()
                                            });
                                        }
                                    }
                                }
                                if icon_button(
                                    ui,
                                    &pal,
                                    Icon::Close,
                                    !self.config.extended_clipboard[i].is_empty(),
                                    false,
                                    if zh { "清空槽位" } else { "Clear slot" },
                                )
                                .clicked()
                                {
                                    self.config.extended_clipboard[i].clear();
                                    self.persist_and_sync();
                                }
                            });
                            if i + 1 < self.config.extended_clipboard.len() {
                                ui.add_space(4.0);
                                divider(ui, &pal);
                                ui.add_space(4.0);
                            }
                        }
                    });
                });
            });
    }

    fn render_logs_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        ui.horizontal(|ui| {
            if button(
                ui,
                &pal,
                if zh { "清空日志" } else { "Clear logs" },
                BtnKind::Secondary,
            )
            .clicked()
            {
                self.logs.clear();
                self.logs.shrink_to_fit();
            }
            if button_enabled(
                ui,
                &pal,
                if zh { "复制全部" } else { "Copy all" },
                BtnKind::Ghost,
                !self.logs.is_empty(),
            )
            .clicked()
            {
                let all = self
                    .logs
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                if crate::win_engine::set_clipboard_text(&all) {
                    self.info_toast(if zh {
                        "日志已复制".into()
                    } else {
                        "Logs copied".into()
                    });
                } else {
                    self.error_toast(if zh {
                        "写入系统剪贴板失败。".into()
                    } else {
                        "Failed to write to the system clipboard.".into()
                    });
                }
            }
        });
        ui.add_space(10.0);
        card(ui, &pal, |ui| {
            let avail_h = ui.available_height().max(180.0);
            egui::ScrollArea::vertical()
                .id_salt("logs_scroll")
                .max_height(avail_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    padded_scroll_content(ui, 10.0, |ui| {
                        if self.logs.is_empty() {
                            ui.label(
                                RichText::new(if zh {
                                    "暂无日志。"
                                } else {
                                    "No logs yet."
                                })
                                .size(13.0)
                                .color(pal.text_hint),
                            );
                        }
                        for line in &self.logs {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(line)
                                        .size(12.0)
                                        .monospace()
                                        .color(pal.text_muted),
                                )
                                .wrap(),
                            );
                            ui.add_space(2.0);
                        }
                    });
                });
        });
    }

    fn render_options_page(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        let zh = self.zh();
        if self.options_page.is_none() {
            self.options_page = Some(OptionsDialogState::from_config(&self.config));
        }
        let mut st = self.options_page.take().unwrap();
        let prefs_before = self.prefs;
        let footer_h = 56.0;
        let scroll_h = (ui.available_height() - footer_h - 10.0).max(160.0);

        egui::ScrollArea::vertical()
            .id_salt("options_page_scroll")
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                padded_scroll_content(ui, 10.0, |ui| {
                    if let Some(msg) = st.status_msg.clone() {
                        banner(ui, &pal, BannerKind::Error, &msg);
                        ui.add_space(10.0);
                    }
                    card(ui, &pal, |ui| {
                        section_title(ui, &pal, if zh { "语言" } else { "Language" });
                        let mut lang = self.config.language;
                        setting_row_min_ctrl(
                            ui,
                            &pal,
                            if zh {
                                "界面语言"
                            } else {
                                "Interface language"
                            },
                            None,
                            180.0,
                            |ui| {
                                segmented(
                                    ui,
                                    &pal,
                                    &mut lang,
                                    &[
                                        (UiLanguage::Chinese, "简体中文"),
                                        (UiLanguage::English, "English"),
                                    ],
                                );
                            },
                        );
                        if lang != self.config.language {
                            self.config.language = lang;
                            self.persist_and_sync();
                        }
                        divider(ui, &pal);
                        ui.add_space(8.0);
                        let mat_status = self.material_session.status_text(zh);
                        let supports_style = self.material_session.supports_glass_style();
                        render_appearance_section_with_status(
                            ui,
                            &mut self.prefs,
                            &pal,
                            zh,
                            &mat_status,
                            supports_style,
                        );
                    });
                    ui.add_space(12.0);
                    card(ui, &pal, |ui| {
                        render_general_and_recording_section(ui, &mut st, &pal, zh);
                    });
                    ui.add_space(12.0);
                    card(ui, &pal, |ui| {
                        render_delays_and_remapping_section(ui, &mut st, &pal, zh);
                    });
                    ui.add_space(12.0);
                    let mut req_check = false;
                    let mut req_install = false;
                    let mut open_url: Option<String> = None;
                    card(ui, &pal, |ui| {
                        section_title(ui, &pal, if zh { "软件更新" } else { "Software Updates" });
                        let version_desc = if zh {
                            format!(
                                "当前版本 v{} · 通道：{}",
                                updater::CURRENT_VERSION,
                                updater::GITHUB_REPO
                            )
                        } else {
                            format!(
                                "Current v{} · Channel: {}",
                                updater::CURRENT_VERSION,
                                updater::GITHUB_REPO
                            )
                        };
                        setting_row_min_ctrl(
                            ui,
                            &pal,
                            &self.update_status,
                            Some(&version_desc),
                            280.0,
                            |ui| {
                                if let Some(info) = &self.update_available {
                                    if !self.update_downloading {
                                        if button(
                                            ui,
                                            &pal,
                                            if zh { "立即更新" } else { "Update now" },
                                            BtnKind::Primary,
                                        )
                                        .clicked()
                                        {
                                            req_install = true;
                                        }
                                        ui.add_space(6.0);
                                        if button(
                                            ui,
                                            &pal,
                                            if zh { "查看发布页" } else { "Release page" },
                                            BtnKind::Secondary,
                                        )
                                        .clicked()
                                        {
                                            open_url = Some(info.release_url.clone());
                                        }
                                    }
                                } else {
                                    let label = if self.update_checking {
                                        if zh { "正在检查…" } else { "Checking…" }
                                    } else if zh {
                                        "检查更新"
                                    } else {
                                        "Check updates"
                                    };
                                    if ui
                                        .add_enabled_ui(
                                            !self.update_checking && !self.update_downloading,
                                            |ui| button(ui, &pal, label, BtnKind::Secondary),
                                        )
                                        .inner
                                        .clicked()
                                    {
                                        req_check = true;
                                    }
                                }
                            },
                        );
                        if let Some(p) = &self.update_progress {
                            ui.add_space(6.0);
                            let frac = p
                                .total
                                .filter(|&t| t > 0)
                                .map(|t| (p.downloaded as f32 / t as f32).clamp(0.0, 1.0))
                                .unwrap_or(0.0);
                            let mut bar = egui::ProgressBar::new(frac).desired_width(ui.available_width());
                            if p.total.is_none() || p.total == Some(0) {
                                bar = bar.animate(true);
                            }
                            ui.add(bar);
                        }
                        if let Some(info) = &self.update_available {
                            let notes = info.notes.trim();
                            if !notes.is_empty() {
                                ui.add_space(6.0);
                                let preview: String = notes.chars().take(240).collect();
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(preview).size(12.0).color(pal.text_hint),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                        divider(ui, &pal);
                        let mut auto_check = self.prefs.auto_check_updates;
                        switch_row(
                            ui,
                            &pal,
                            if zh {
                                "启动时自动检查更新"
                            } else {
                                "Check for updates on startup"
                            },
                            Some(if zh {
                                "启动后静默检查 GitHub Releases，发现新版本时提示"
                            } else {
                                "Silently checks GitHub Releases after launch"
                            }),
                            &mut auto_check,
                        );
                        self.prefs.auto_check_updates = auto_check;
                    });
                    if req_check {
                        let ctx = ui.ctx().clone();
                        self.start_update_check(&ctx, false);
                    }
                    if req_install {
                        let ctx = ui.ctx().clone();
                        self.start_update_download(&ctx);
                    }
                    if let Some(url) = open_url {
                        updater::open_release_page(&url);
                    }
                });
            });

        ui.add_space(10.0);
        card_compact(ui, &pal, |ui| {
            ui.horizontal(|ui| {
                if button(
                    ui,
                    &pal,
                    if zh { "导入配置…" } else { "Import…" },
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    self.import_export_dialog = Some(ImportExportDialogState::new(false, false));
                }
                if button(
                    ui,
                    &pal,
                    if zh { "导出配置…" } else { "Export…" },
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    self.import_export_dialog = Some(ImportExportDialogState::new(
                        true,
                        self.config.options.export_clipboard,
                    ));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(
                        ui,
                        &pal,
                        if zh { "保存选项" } else { "Save options" },
                        BtnKind::Primary,
                    )
                    .clicked()
                    {
                        if try_apply_options(&mut st, zh) {
                            self.config.options = st.opts.clone();
                            if self.persist_and_sync() {
                                self.toast(
                                    ToastKind::Success,
                                    if zh {
                                        "选项已保存".into()
                                    } else {
                                        "Options saved".into()
                                    },
                                    false,
                                );
                            }
                        }
                    }
                    ui.add_space(8.0);
                    if button(
                        ui,
                        &pal,
                        if zh { "重置" } else { "Reset" },
                        BtnKind::Secondary,
                    )
                    .clicked()
                    {
                        st = OptionsDialogState::from_config(&self.config);
                    }
                });
            });
        });

        if self.prefs != prefs_before {
            self.mark_ui_state_dirty();
            self.save_ui_state();
        }
        self.options_page = Some(st);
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
            match show_popup_menu(ctx, &mut menu, &pal, zh) {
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
        self.drain_tray(ctx);
        self.drain_engine_events(ctx);
        self.poll_updater(ctx);
        self.handle_close_request(ctx);
        self.refresh_palette(ctx);
        self.track_window_geometry(ctx);
        self.handle_main_shortcuts(ctx);

        let pal = self.palette;
        egui::SidePanel::left("sidebar")
            .exact_width(224.0)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(pal.sidebar)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0)),
            )
            .show(ctx, |ui| {
                self.render_sidebar(ui);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(pal.canvas)
                    .inner_margin(egui::Margin::symmetric(24.0, 18.0)),
            )
            .show(ctx, |ui| {
                self.render_header(ui);
                match self.page {
                    Page::Actions => self.render_actions_page(ui),
                    Page::Exceptions => self.render_exceptions_page(ui),
                    Page::Modifiers => self.render_modifiers_page(ui),
                    Page::Clipboard => self.render_clipboard_page(ui, ctx),
                    Page::Logs => self.render_logs_page(ui),
                    Page::Options => self.render_options_page(ui),
                }
            });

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

fn toolbar_divider(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(9.0, 24.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(rect.center().x, rect.top() + 3.0),
            Pos2::new(rect.center().x, rect.bottom() - 3.0),
        ],
        Stroke::new(1.0_f32, pal.divider),
    );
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

#[allow(clippy::too_many_arguments)]
fn render_tree_row(
    ui: &mut Ui,
    node: &ActionNode,
    depth: usize,
    selected_id: Option<u64>,
    cfg: &AppConfig,
    user_mod_names: &[String],
    pal: &Palette,
    zh: bool,
    drag_id: Option<u64>,
    pointer_pos: Option<Pos2>,
) -> (Vec<TreeCommand>, Option<(u64, DropPos)>) {
    let mut cmds = Vec::new();
    let mut drop_target = None;
    let is_selected = selected_id == Some(node.id);
    let is_separator = node.kind.is_separator();
    let row_h = if is_separator { 20.0 } else { 38.0 };
    let width = ui.available_width();
    let sense = if is_separator {
        Sense::click()
    } else {
        Sense::click_and_drag()
    };
    let (row_rect, row_resp) = ui.allocate_exact_size(Vec2::new(width, row_h), sense);

    // 拖拽落点判定（指针在行内时按上/中/下分区）
    if let (Some(dragging), Some(pos)) = (drag_id, pointer_pos) {
        if dragging != node.id && row_rect.contains(pos) {
            let rel = (pos.y - row_rect.top()) / row_rect.height();
            let pos_kind = if node.kind.is_folder() && (0.3..0.7).contains(&rel) {
                DropPos::Into
            } else if rel < 0.5 {
                DropPos::Before
            } else {
                DropPos::After
            };
            drop_target = Some((node.id, pos_kind));
            if ui.is_rect_visible(row_rect) {
                match pos_kind {
                    DropPos::Before => {
                        ui.painter().line_segment(
                            [row_rect.left_top(), row_rect.right_top()],
                            Stroke::new(2.0_f32, pal.accent),
                        );
                    }
                    DropPos::After => {
                        ui.painter().line_segment(
                            [row_rect.left_bottom(), row_rect.right_bottom()],
                            Stroke::new(2.0_f32, pal.accent),
                        );
                    }
                    DropPos::Into => {
                        ui.painter()
                            .rect_stroke(row_rect, 8.0, Stroke::new(1.5_f32, pal.accent));
                    }
                }
            }
        }
    }

    if ui.is_rect_visible(row_rect) {
        if is_selected {
            ui.painter().rect_filled(row_rect, 9.0, pal.active_bg);
        } else if row_resp.hovered() {
            ui.painter().rect_filled(row_rect, 9.0, pal.hover);
        }
        if drag_id == Some(node.id) {
            ui.painter().rect_filled(row_rect, 9.0, pal.hover);
        }
    }

    let indent = 8.0 + depth as f32 * 20.0;
    if is_separator {
        let line_y = row_rect.center().y;
        ui.painter().line_segment(
            [
                Pos2::new(row_rect.left() + indent + 44.0, line_y),
                Pos2::new(row_rect.right() - 14.0, line_y),
            ],
            Stroke::new(1.0_f32, pal.divider),
        );
    } else {
        // 展开箭头
        let mut x = row_rect.left() + indent;
        if node.kind.is_folder() {
            let chev_rect =
                Rect::from_center_size(Pos2::new(x + 10.0, row_rect.center().y), Vec2::splat(20.0));
            let cresp = ui.interact(chev_rect, ui.id().with(("chev", node.id)), Sense::click());
            if ui.is_rect_visible(chev_rect) {
                paint_icon(
                    ui.painter(),
                    Rect::from_center_size(chev_rect.center(), Vec2::splat(15.0)),
                    if node.expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    pal.text_hint,
                );
            }
            if cresp.clicked() {
                cmds.push(TreeCommand::ToggleExpand(node.id));
            }
        }
        x += 22.0;
        // 启用复选
        let check_rect =
            Rect::from_center_size(Pos2::new(x + 9.0, row_rect.center().y), Vec2::splat(20.0));
        let kresp = ui.interact(
            check_rect,
            ui.id().with(("enable", node.id)),
            Sense::click(),
        );
        if ui.is_rect_visible(check_rect) {
            let box_rect = Rect::from_center_size(check_rect.center(), Vec2::splat(16.0));
            if node.enabled {
                ui.painter().rect_filled(box_rect, 5.0, pal.accent);
                paint_icon(
                    ui.painter(),
                    Rect::from_center_size(box_rect.center(), Vec2::splat(12.0)),
                    Icon::Check,
                    Color32::WHITE,
                );
            } else {
                ui.painter().rect(
                    box_rect,
                    5.0,
                    pal.input,
                    Stroke::new(1.0_f32, pal.control_border),
                );
            }
        }
        if kresp.clicked() {
            cmds.push(TreeCommand::ToggleEnabled(node.id, !node.enabled));
        }
        x += 26.0;
        // 图标 + 名称
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    Pos2::new(x, row_rect.top()),
                    Pos2::new(row_rect.right() - 8.0, row_rect.bottom()),
                ))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        paint_action_icon(&mut child, &node.kind, node.enabled, pal);
        child.add_space(4.0);
        let badge_font = FontId::proportional(11.5);
        let mut right_reserve = 8.0;
        if row_resp.hovered() || is_selected {
            right_reserve += 32.0 * 2.0 + 16.0;
        }
        if node.trigger.key.is_some() {
            let trig = node.trigger.display_summary(user_mod_names);
            let w = ui
                .painter()
                .layout_no_wrap(trig, badge_font.clone(), pal.text_muted)
                .size()
                .x
                + 16.0;
            right_reserve += w + 12.0;
        }
        if node.condition.scope != ExceptionScope::Everywhere {
            let ex_name = cfg.exception_name(&node.condition.scope, zh);
            let w = ui
                .painter()
                .layout_no_wrap(ex_name, badge_font, pal.text_muted)
                .size()
                .x
                + 16.0;
            right_reserve += w + 12.0;
        }
        let max_name_w = (child.available_width() - right_reserve).max(40.0);
        let name_color = if !node.enabled {
            pal.icon_disabled
        } else {
            pal.text
        };
        let mut name_rt = RichText::new(&node.name).size(13.5).color(name_color);
        if node.kind.is_folder() {
            name_rt = name_rt.strong();
        }
        child.allocate_ui_with_layout(
            Vec2::new(max_name_w, row_rect.height()),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_max_width(max_name_w);
                ui.add(egui::Label::new(name_rt).truncate());
            },
        );
        // 右侧：范围徽章 + 触发键胶囊 + 悬停操作
        child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if row_resp.hovered() || is_selected {
                if icon_button(
                    ui,
                    pal,
                    Icon::Pencil,
                    true,
                    false,
                    if zh { "修改" } else { "Edit" },
                )
                .clicked()
                {
                    cmds.push(TreeCommand::Edit(node.id));
                }
                if icon_button(
                    ui,
                    pal,
                    Icon::Play,
                    true,
                    false,
                    if zh { "测试执行" } else { "Test run" },
                )
                .clicked()
                {
                    cmds.push(TreeCommand::TestRun(node.id));
                }
            }
            if node.trigger.key.is_some() {
                key_chip(
                    ui,
                    pal,
                    &node.trigger.display_summary(user_mod_names),
                    node.enabled,
                );
                ui.add_space(6.0);
            }
            if node.condition.scope != ExceptionScope::Everywhere {
                let dangling = matches!(node.condition.scope, ExceptionScope::Exception(id)
                    if !cfg.exceptions.iter().any(|e| e.id == id));
                badge(
                    ui,
                    pal,
                    &cfg.exception_name(&node.condition.scope, zh),
                    if dangling { DANGER } else { pal.text_muted },
                    if dangling {
                        pal.danger_soft
                    } else {
                        pal.key_bg
                    },
                );
                ui.add_space(6.0);
            }
        });
    }

    if row_resp.clicked() {
        cmds.push(TreeCommand::Select(node.id));
    }
    if row_resp.double_clicked() && !is_separator {
        cmds.push(TreeCommand::Edit(node.id));
    }
    if row_resp.drag_started() && !is_separator {
        // 拖拽开始由主渲染循环通过 drag 状态跟踪；这里借 Select 通道外
        // 直接写入 egui 内存标记，mod 主体在下一帧读取。
        ui.ctx().data_mut(|d| {
            d.insert_temp(egui::Id::new("km_drag_start"), node.id);
        });
        cmds.push(TreeCommand::Select(node.id));
    }

    row_resp.context_menu(|ui| {
        if !is_separator {
            if ui
                .button(if zh {
                    "修改动作 (Enter)"
                } else {
                    "Edit action (Enter)"
                })
                .clicked()
            {
                cmds.push(TreeCommand::Edit(node.id));
                ui.close_menu();
            }
            if ui
                .button(if zh { "立即测试执行" } else { "Test run" })
                .clicked()
            {
                cmds.push(TreeCommand::TestRun(node.id));
                ui.close_menu();
            }
            ui.separator();
        }
        if node.kind.is_folder() {
            if ui
                .button(if zh {
                    "在此文件夹内插入动作"
                } else {
                    "Insert action inside"
                })
                .clicked()
            {
                cmds.push(TreeCommand::AddChildAction(node.id));
                ui.close_menu();
            }
            if ui
                .button(if zh {
                    "插入子菜单/文件夹"
                } else {
                    "Insert sub-folder/menu"
                })
                .clicked()
            {
                cmds.push(TreeCommand::AddChildFolder(node.id));
                ui.close_menu();
            }
            if ui
                .button(if zh {
                    "插入菜单分隔符"
                } else {
                    "Insert separator"
                })
                .clicked()
            {
                cmds.push(TreeCommand::AddChildSeparator(node.id));
                ui.close_menu();
            }
            ui.separator();
        }
        if ui
            .button(if zh {
                "上移 (Ctrl+↑)"
            } else {
                "Move up (Ctrl+Up)"
            })
            .clicked()
        {
            cmds.push(TreeCommand::MoveUp(node.id));
            ui.close_menu();
        }
        if ui
            .button(if zh {
                "下移 (Ctrl+↓)"
            } else {
                "Move down (Ctrl+Down)"
            })
            .clicked()
        {
            cmds.push(TreeCommand::MoveDown(node.id));
            ui.close_menu();
        }
        ui.separator();
        if ui
            .button(if zh {
                "剪切 (Ctrl+X)"
            } else {
                "Cut (Ctrl+X)"
            })
            .clicked()
        {
            cmds.push(TreeCommand::Cut(node.id));
            ui.close_menu();
        }
        if ui
            .button(if zh {
                "复制 (Ctrl+C)"
            } else {
                "Copy (Ctrl+C)"
            })
            .clicked()
        {
            cmds.push(TreeCommand::Copy(node.id));
            ui.close_menu();
        }
        if ui
            .button(if zh {
                "粘贴 (Ctrl+V)"
            } else {
                "Paste (Ctrl+V)"
            })
            .clicked()
        {
            cmds.push(TreeCommand::PasteInto(if node.kind.is_folder() {
                Some(node.id)
            } else {
                None
            }));
            ui.close_menu();
        }
        ui.separator();
        if ui
            .button(if zh { "删除 (Del)" } else { "Delete (Del)" })
            .clicked()
        {
            cmds.push(TreeCommand::Delete(node.id));
            ui.close_menu();
        }
    });

    (cmds, drop_target)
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
