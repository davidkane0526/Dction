//! 应用状态与外壳绘制：引擎、托盘、更新事件，以及标题栏、侧栏和通知。
//! 不直接碰窗口；需要窗口做的事放进 `cmds`，由 `window` 在绘制结束后执行。

use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::params::ParamDraft;
use super::replace::ReplaceState;
use super::secrets::Draft;
use super::versions::Versions;
use super::actions::{Act, ActionsState};
use super::board::Inspect;
use super::dialogs::{AppPicker, ProfileState, RuleState, TransferState};
use super::editor::Editor;
use super::gfx::font;
use super::icons::Icon;
use super::kind_picker::KindPicker;
use super::material::{Look, MaterialPrefs};
use super::options::{OptTab, OptView, OptionsState};
use super::pages::Mods;
use super::snap_page::SnapEdit;
use super::state::{ui_state_path, Page, UiPrefs, UiStateFile};
use super::tray::{TrayCommand, TrayHandle};
use super::tree::{find_node, node_has_parent};
use super::ui::{MenuItem, Ui};
use super::{tr, tray_menu, LaunchOptions};
use crate::ask::Question;
use crate::keys::{InputKey, ModifierFlags};
use crate::logs;
use crate::model::{ActionKind, AppConfig, ExceptionEntry, UiLanguage, UiTarget};
use crate::storage::{self, NoticeLevel};
use crate::updater::{self, CheckOutcome, UpdateChannel, UpdateInfo, UpdateProgress};
use crate::win_engine::{
    apply_startup_registry, CapturedInput, EngineUiEvent, Failure, KeyManagerEngine, PendingPopupMenu,
};
use ecolor::Color32;

pub const TITLEBAR_H: f32 = 40.0;
pub const CAPTION_W: f32 = 46.0;
pub const CAPTION_H: f32 = 32.0;
const SIDEBAR_W: f32 = 216.0;
const SAVE_DELAY: Duration = Duration::from_millis(800);
const TOAST_TIME: Duration = Duration::from_secs(5);
const MAX_UNDO: usize = 10;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Minimize,
    ToggleMaximize,
    Close,
    Quit,
    /// 打开系统的文件对话框，结果交给 `App::picked`。
    Pick(Pick),
    /// 打开系统的颜色对话框，给深色或浅色选窗口背景。
    PickColor { dark: bool, now: u32 },
    /// 选取控件时让开过，现在回来。
    Raise,
}

/// 选来的软件填在动作的哪里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppSlot {
    /// 要启动的
    Launch,
    /// 目标窗口属于哪个程序
    Target,
    /// 判断里比较的内容
    Value,
}

/// 选来的文件或文件夹用在哪里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    LaunchFile,
    LaunchFolder,
    AppFile(AppSlot),
    ShotFolder,
    RuleExe,
    RuleFolder,
    TransferFile,
    TransferFolder,
    FlowFile,
}

/// 等待确认的操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    DeleteNode(u64),
    DeleteAll,
    DeleteProfile,
    DeleteRule(u64),
    /// 按名称
    DeleteSecret(String),
    DeleteParam(String),
}

/// 编辑器之外的对话框，同时只开一个；例外规则可以叠在编辑器上。
pub enum Dialog {
    Profile(ProfileState),
    Rule(RuleState),
    Transfer(TransferState),
    /// 选动作类型。
    Kinds(KindPicker),
    /// 给动作选软件。
    Apps(AppPicker, AppSlot),
    /// 批量替换文字
    Replace(ReplaceState),
    /// 配置的历史版本
    Versions(Versions),
    /// 亚克力参数
    Glass(GlassEdit),
    About,
}

/// 正在调的亚克力参数：直接改在 `prefs` 上预览，取消时换回 `old`。
pub struct GlassEdit {
    pub dark: bool,
    pub old: Look,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

struct Toast {
    id: u64,
    tone: Tone,
    text: String,
    /// `None` 表示一直留到手动关闭。
    until: Option<Instant>,
    undo: bool,
}

enum UpdateEvent {
    Progress(UpdateProgress),
    Done(Result<(), String>),
}

#[derive(Default)]
pub struct Updates {
    pub checking: bool,
    pub downloading: bool,
    pub available: Option<UpdateInfo>,
    pub status: String,
    pub progress: Option<UpdateProgress>,
    silent: bool,
    auto_at: Option<Instant>,
    check_rx: Option<Receiver<Result<CheckOutcome, String>>>,
    download_rx: Option<Receiver<UpdateEvent>>,
}

pub struct App {
    pub config: AppConfig,
    pub engine: KeyManagerEngine,
    pub prefs: UiPrefs,
    pub updates: Updates,
    pub options: OptionsState,
    pub opt_view: OptView,
    pub page: Page,
    pub material_status: String,
    pub maximized: bool,
    pub cmds: Vec<Cmd>,
    /// 预览或截图：不接触系统。
    pub inert: bool,
    pub quitting: bool,
    pub tray: Option<TrayHandle>,
    tray_failed: bool,
    tray_shown: Option<(bool, bool)>,
    toasts: Vec<Toast>,
    next_toast: u64,
    pub(super) wake: Wake,
    /// 上次落盘的界面状态；窗口位置直接改在这里。
    pub state: UiStateFile,
    dirty_since: Option<Instant>,

    pub(super) actions: ActionsState,
    /// 配置每次改动加一，搜索结果据此失效。
    pub(super) version: u64,
    undo: Vec<(String, AppConfig)>,
    /// 日志页只看警告和错误
    pub(super) problems_only: bool,
    pub(super) log_menu: Option<String>,
    pub(super) rule: Option<RuleState>,
    pub(super) mods: Option<Mods>,
    /// 正在改的剪贴板槽位，以及该写盘的时刻。
    pub(super) clip_at: Option<(usize, Instant)>,
    pub(super) editor: Option<Editor>,
    /// 主界面右侧正在编辑的触发器。
    pub(super) inspect: Option<Inspect>,
    /// 右侧的改动该落盘的时刻。
    pub(super) edit_at: Option<Instant>,
    /// 例外规则对话框是为正在编辑的触发器打开的。
    pub(super) rule_for_trigger: bool,
    pub(super) snap: SnapEdit,
    pub(super) dialog: Option<Dialog>,
    pub(super) confirm: Option<Confirm>,
    /// 正在屏幕上选取控件。
    pub(super) picking: Option<Receiver<crate::picker::Picked>>,
    /// 正在试着找的目标，结果是一句话
    pub(super) finding: Option<Receiver<(Tone, String)>>,
    /// 这一帧保存条占用的高度，通知要让开它。
    pub(super) bar: f32,
    /// 等窗口去打开的弹出菜单。
    pub popup: Option<PendingPopupMenu>,
    /// 等窗口去弹出的询问和出错提示。
    pub question: Option<Question>,
    pub failure: Option<Failure>,
    /// 最近一次停在哪一步，步骤列表里标出来；再执行或改动后清掉。
    pub(super) failed: Option<Failure>,
    pub(super) secret: Draft,
    pub(super) param: ParamDraft,
    /// 有对话框时通知先收着，免得盖住按钮；关掉后再显示并重新计时。
    held: bool,
}

impl App {
    pub fn new(
        mut config: AppConfig,
        state: UiStateFile,
        launch: &LaunchOptions,
        wake: Wake,
    ) -> Self {
        config.validate_and_clamp();
        let mut prefs = state.prefs();
        if let Some(t) = launch.theme {
            prefs.theme_mode = t;
        }
        let zh = config.language == UiLanguage::Chinese;
        let inert = launch.preview || launch.screenshot_path.is_some();
        let engine = KeyManagerEngine::new(config.clone(), !inert);
        if !inert {
            engine.set_ui_wake(wake.clone());
        }
        let mut app = Self {
            options: OptionsState::new(&config),
            opt_view: OptView::default(),
            updates: Updates {
                status: if zh {
                    format!("当前版本 v{}", updater::CURRENT_VERSION)
                } else {
                    format!("Current version v{}", updater::CURRENT_VERSION)
                },
                auto_at: (prefs.auto_check_updates && !inert)
                    .then(|| Instant::now() + Duration::from_secs(3)),
                ..Default::default()
            },
            page: Page::from_key(launch.page.as_deref().unwrap_or(&state.page)),
            config,
            engine,
            prefs,
            material_status: String::new(),
            maximized: false,
            cmds: Vec::new(),
            inert,
            quitting: false,
            tray: None,
            tray_failed: false,
            tray_shown: None,
            toasts: Vec::new(),
            next_toast: 1,
            wake,
            state,
            dirty_since: None,
            actions: ActionsState::default(),
            version: 0,
            undo: Vec::new(),
            problems_only: false,
            log_menu: None,
            rule: None,
            mods: None,
            clip_at: None,
            editor: None,
            inspect: None,
            edit_at: None,
            rule_for_trigger: false,
            snap: SnapEdit::default(),
            dialog: None,
            confirm: None,
            picking: None,
            finding: None,
            bar: 0.0,
            popup: None,
            question: None,
            failure: None,
            failed: None,
            secret: Draft::default(),
            param: ParamDraft::default(),
            held: false,
        };
        let items = &app.config.active_profile().items;
        let last = app
            .state
            .selected_node_id
            .filter(|i| find_node(items, *i).is_some());
        let sel = last.or(items.first().map(|n| n.id));
        // 选中的可能在菜单里，应用看它最外层的触发器
        let root = items
            .iter()
            .find(|n| find_node(std::slice::from_ref(*n), sel.unwrap_or(0)).is_some());
        app.actions.app = root.and_then(|n| app.config.app_of(n));
        app.actions.selected = sel;
        if !inert {
            app.apply_snap();
        }
        app.log(tr(zh, "Dction 已就绪。", "Dction ready.").into());
        if launch.updated {
            let msg = if zh {
                format!("已成功更新至 Dction v{}。", updater::CURRENT_VERSION)
            } else {
                format!("Updated to Dction v{}.", updater::CURRENT_VERSION)
            };
            app.log(msg.clone());
            app.toast(Tone::Success, msg);
        }
        if let Some(n) = &launch.load_notice {
            let tone = match launch.load_notice_level {
                NoticeLevel::Info => Tone::Info,
                NoticeLevel::Warning => Tone::Warning,
                NoticeLevel::Error => Tone::Error,
            };
            app.toast(tone, n.clone());
        }
        if launch.crashed {
            let t = tr(
                zh,
                "上次运行时崩溃了，报告已存好，可以在“日志”页打开",
                "Dction crashed last time. The report is saved; open it from the Logs page",
            );
            app.toast(Tone::Error, t.into());
        }
        // exe 移动或更新后，让开机启动指向现在这个文件
        if app.config.options.launch_on_startup && !inert {
            if let Err(e) = apply_startup_registry(true) {
                let msg = if zh {
                    format!("自启动注册表修复失败：{e}")
                } else {
                    format!("Failed to repair startup entry: {e}")
                };
                app.toast(Tone::Error, msg);
            }
        }
        if app.config.options.allow_links && !inert {
            if let Err(e) = crate::remote::register(true) {
                app.log(if zh {
                    format!("登记 dction:// 网址失败：{e}")
                } else {
                    format!("Failed to register dction:// links: {e}")
                });
            }
        }
        if let Some(d) = &launch.open_dialog {
            app.open_named(d);
        }
        app
    }

    /// `--open-dialog`：启动后直接打开某个对话框。
    fn open_named(&mut self, name: &str) {
        match name {
            "editor" => {
                let items = &self.config.active_profile().items;
                let ext = |n: &&crate::model::ActionNode| {
                    matches!(n.kind, ActionKind::ExtendedClipboard { .. })
                };
                if let Some(n) = items.iter().find(ext).or(items.first()) {
                    self.editor = Some(Editor::edit(n.clone(), node_has_parent(items, n.id)));
                }
            }
            "action" => self.show_action_tab(),
            "options" => self.page = Page::Options,
            "options-actions" | "options-ai" | "options-updates" | "options-search" => {
                self.page = Page::Options;
                match name {
                    "options-actions" => self.opt_view.tab = OptTab::Actions,
                    "options-ai" => self.opt_view.tab = OptTab::Outside,
                    "options-updates" => self.opt_view.tab = OptTab::Upkeep,
                    _ => self.opt_view.find = tr(self.zh(), "粘贴", "paste").into(),
                }
            }
            "modifiers" => self.page = Page::Modifiers,
            "exception" => {
                let i = self.config.alloc_id();
                self.dialog = Some(Dialog::Rule(RuleState::new(i)));
            }
            "apps" => {
                let i = self.config.alloc_id();
                self.dialog = Some(Dialog::Rule(RuleState::new(i).with_apps()));
            }
            "choose-app" => {
                self.show_action_tab();
                self.dialog = Some(Dialog::Apps(AppPicker::open(None), AppSlot::Launch));
            }
            "import" => self.open_transfer(false),
            "import-flow" => self.open_flow_import(),
            "export" => self.open_transfer(true),
            "kinds" => {
                self.show_action_tab();
                self.act(Act::PickKind(None));
            }
            "history" => self.open_versions(),
            "replace" => self.open_replace(),
            "about" => self.dialog = Some(Dialog::About),
            "glass" => self.open_glass(self.prefs.theme_mode.resolve_dark()),
            _ => {}
        }
    }

    pub fn zh(&self) -> bool {
        self.config.language == UiLanguage::Chinese
    }

    pub fn toast(&mut self, tone: Tone, text: String) {
        self.push_toast(tone, text, false);
    }

    /// 带“撤销”按钮的通知。
    pub(super) fn toast_undo(&mut self, text: String) {
        self.push_toast(Tone::Info, text, true);
    }

    pub(super) fn push_toast(&mut self, tone: Tone, text: String, undo: bool) {
        match tone {
            Tone::Error => logs::error("提示", text.clone()),
            Tone::Warning => logs::warn("提示", text.clone()),
            _ => {}
        }
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            tone,
            text,
            until: (tone != Tone::Error).then(|| Instant::now() + TOAST_TIME),
            undo,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn log(&self, line: String) {
        logs::info("界面", line);
    }

    /// 改动之前记下整份配置。
    pub(super) fn push_undo(&mut self, label: String) {
        self.undo.push((label, self.config.clone()));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
    }

    pub(super) fn undo(&mut self) {
        let Some((label, cfg)) = self.undo.pop() else {
            return;
        };
        self.config = cfg;
        let items = &self.config.active_profile().items;
        self.actions.selected = self
            .actions
            .selected
            .filter(|i| find_node(items, *i).is_some());
        self.cancel_capture();
        self.clip_at = None;
        self.reset_pages();
        self.persist_and_sync();
        let t = if self.zh() {
            format!("已撤销：{label}")
        } else {
            format!("Undid: {label}")
        };
        self.toast(Tone::Info, t);
    }

    pub(super) fn go(&mut self, page: Page) {
        if self.page != page {
            self.flush_edits();
            self.flush_clipboard();
            self.cancel_capture();
            self.secret.clear();
            self.opt_view.find.clear();
            self.param = ParamDraft::default();
            self.page = page;
            self.mark_state_dirty();
        }
    }

    // ------------------------------------------------------------ 文件选择

    pub(super) fn pick(&mut self, p: Pick) {
        self.cmds.push(Cmd::Pick(p));
    }

    /// 正在用的编辑器：对话框在上面就是它，否则是主界面右侧那个。
    pub(super) fn front_editor(&mut self) -> Option<&mut Editor> {
        match &mut self.editor {
            Some(e) => Some(e),
            None => self.inspect.as_mut().map(|i| &mut i.ed),
        }
    }

    /// 文件对话框的结果。
    pub fn picked(&mut self, p: Pick, path: String) {
        let zh = self.zh();
        match p {
            Pick::LaunchFile | Pick::LaunchFolder => {
                if let Some(ActionKind::LaunchProgram { path: to, .. }) =
                    self.front_editor().map(|e| &mut e.node.kind)
                {
                    *to = path;
                }
            }
            Pick::AppFile(slot) => {
                let file = path.rsplit('\\').next().unwrap_or(&path);
                self.fill_app(slot, file);
            }
            Pick::ShotFolder => {
                if let Some(ActionKind::MakeScreenshot { folder, .. }) =
                    self.front_editor().map(|e| &mut e.node.kind)
                {
                    *folder = path;
                }
            }
            Pick::RuleExe | Pick::RuleFolder => {
                let entry = if p == Pick::RuleExe {
                    ExceptionEntry::ExePath(path)
                } else {
                    ExceptionEntry::AppFolder(path)
                };
                // 对话框在页面之上，开着就归它
                let st = match &mut self.dialog {
                    Some(Dialog::Rule(st)) => Some(st),
                    _ => self.rule.as_mut(),
                };
                if let Some(st) = st {
                    st.add(entry, zh);
                }
            }
            Pick::TransferFile | Pick::FlowFile => self.picked_transfer(path, true),
            Pick::TransferFolder => self.picked_transfer(path, false),
        }
    }

    // ------------------------------------------------------------ 按键录入

    /// 正由引擎录入按键：编辑器或修饰键页。
    fn engine_capture(&self) -> bool {
        let busy = |e: &Editor| e.capture.is_some();
        self.editor.as_ref().is_some_and(busy)
            || self.inspect.as_ref().is_some_and(|i| busy(&i.ed))
            || self.mods.as_ref().is_some_and(|m| m.capture.is_some())
    }

    pub fn capturing(&self) -> bool {
        self.options.capturing() || self.engine_capture()
    }

    pub fn cancel_capture(&mut self) {
        self.options.cancel_capture();
        if self.engine_capture() {
            self.engine.cancel_capture();
        }
        if let Some(e) = &mut self.editor {
            e.capture = None;
        }
        if let Some(i) = &mut self.inspect {
            i.ed.capture = None;
        }
        if let Some(m) = &mut self.mods {
            m.capture = None;
        }
    }

    fn captured(&mut self, cap: CapturedInput) {
        if cap.key == InputKey::VirtualKey(0x1B) && cap.modifiers.is_empty() {
            return self.cancel_capture();
        }
        self.engine.cancel_capture();
        match self.front_editor() {
            Some(e) if e.capture.is_some() => e.captured(cap),
            _ => {
                if let Some(m) = &mut self.mods {
                    m.captured(cap);
                }
            }
        }
    }

    /// 取走钩子录到的按键；引擎超时后也收掉界面上的监听状态。
    fn drain_capture(&mut self) {
        if !self.engine_capture() {
            return;
        }
        let (cap, live) = match self.engine.state.lock() {
            Ok(mut st) => (st.captured_input.take(), st.capture_mode),
            Err(_) => return,
        };
        match cap {
            Some(c) => self.captured(c),
            None if !live => self.cancel_capture(),
            None => {}
        }
    }

    /// 界面自己收到的按键；`up` 为松开。钩子在工作时录入由它负责，这里只做后备。
    pub fn capture_key(&mut self, vk: u16, ext: bool, up: bool) {
        let key = InputKey::VirtualKey(vk);
        let modifier = key.is_standard_modifier();
        if self.options.capturing() {
            if vk == 0x1B && !up {
                self.cancel_capture();
            } else if !up && !modifier {
                self.options.capture_key(vk);
            }
            return;
        }
        let hooked = self.engine.state.lock().is_ok_and(|s| s.hook_active);
        // 修饰键可能是组合的前半部分，单独松开才算数
        if !hooked && up == modifier {
            let modifiers = if modifier {
                ModifierFlags::default()
            } else {
                held_modifiers()
            };
            self.captured(CapturedInput {
                key,
                modifiers,
                extended: ext,
            });
        }
    }

    pub fn persist_and_sync(&mut self) -> bool {
        self.version += 1;
        self.edit_at = None;
        // 用户打开了，就是看过了
        for p in &mut self.config.profiles {
            for n in &mut p.items {
                n.each_mut(&mut |n| n.draft &= !n.enabled);
            }
        }
        self.engine.sync_config(&self.config);
        self.apply_snap();
        // 测试不碰用户的配置文件
        if cfg!(test) {
            return true;
        }
        match storage::save_config(&self.config) {
            Ok(()) => true,
            Err(e) => {
                let zh = self.zh();
                self.toast(
                    Tone::Error,
                    if zh {
                        format!("保存配置失败：{e}")
                    } else {
                        format!("Failed to save config: {e}")
                    },
                );
                false
            }
        }
    }

    /// 拖动窗口吸附跟着配置走；暂停时一起停。
    fn apply_snap(&mut self) {
        let snap = &self.config.options.snap;
        self.options.opts.snap = snap.clone();
        if self.inert || cfg!(test) {
            return;
        }
        crate::snap::apply(&crate::model::SnapOptions {
            enabled: snap.enabled && !self.config.paused,
            ..snap.clone()
        });
    }

    pub fn mark_state_dirty(&mut self) {
        self.dirty_since.get_or_insert(Instant::now());
    }

    /// 要存的材质：参数窗口还没点“应用”时，仍是打开它之前的样子。
    pub(super) fn settled_material(&self) -> MaterialPrefs {
        let mut m = self.prefs.material;
        if let Some(Dialog::Glass(g)) = &self.dialog {
            *m.look_mut(g.dark) = g.old;
        }
        m
    }

    pub fn save_state(&mut self) {
        self.dirty_since = None;
        if cfg!(test) {
            return;
        }
        let p = &self.prefs;
        let m = self.settled_material();
        let state = UiStateFile {
            theme_mode: p.theme_mode.as_key().to_string(),
            material: m.kind.is_translucent(),
            material_kind: m.kind.as_key().to_string(),
            material_light: m.light,
            material_dark: m.dark,
            material_elevated: m.elevated,
            auto_check_updates: p.auto_check_updates,
            update_channel: p.update_channel.as_key().to_string(),
            close_to_tray: p.close_to_tray,
            show_tray_icon: p.show_tray_icon,
            page: self.page.as_key().to_string(),
            selected_node_id: self.actions.selected,
            ..self.state.clone()
        };
        if std::fs::create_dir_all(storage::config_dir()).is_ok() {
            if let Ok(json) = storage::write_json(&state) {
                let _ = std::fs::write(ui_state_path(), json);
            }
        }
        self.state = state;
    }

    // ------------------------------------------------------------ 后台事件

    /// 处理引擎、托盘与更新事件；窗口隐藏时也会调用。
    pub fn pump(&mut self) {
        self.sync_tray();
        self.drain_tray();
        self.drain_engine();
        self.drain_capture();
        self.poll_transfer();
        self.poll_target();
        self.poll_found();
        self.poll_updates();
        let now = Instant::now();
        if self.clip_at.is_some_and(|c| c.1 <= now) {
            self.flush_clipboard();
        }
        if self.edit_at.is_some_and(|t| t <= now) {
            self.flush_edits();
        }
        if !self.held {
            self.toasts.retain(|t| t.until.is_none_or(|u| u > now));
        }
        if self.dirty_since.is_some_and(|t| now - t >= SAVE_DELAY) {
            self.save_state();
        }
    }

    /// 距离下一件定时要做的事还有多久。
    pub fn next_deadline(&self) -> Option<Duration> {
        let now = Instant::now();
        // 录入与录制的内容由钩子线程写入，隔一会儿看一次
        let recording = (self.editor.is_some() || self.inspect.is_some())
            && self
                .engine
                .state
                .lock()
                .is_ok_and(|s| s.record_settings.active);
        let watch = if self.engine_capture() {
            Some(now + Duration::from_millis(100))
        } else {
            recording.then(|| now + Duration::from_millis(200))
        };
        self.toasts
            .iter()
            .filter_map(|t| t.until.filter(|_| !self.held))
            .chain(self.updates.auto_at)
            .chain(self.dirty_since.map(|t| t + SAVE_DELAY))
            .chain(self.clip_at.map(|c| c.1))
            .chain(self.edit_at)
            .chain(watch)
            .min()
            .map(|t| t.saturating_duration_since(now) + Duration::from_millis(5))
    }

    fn drain_engine(&mut self) {
        let events: Vec<_> = match self.engine.state.lock() {
            Ok(mut st) => st.ui_events.drain(..).collect(),
            Err(_) => return,
        };
        let mut changed = false;
        for ev in events {
            match ev {
                EngineUiEvent::SetPaused(p) => {
                    self.config.paused = p;
                    changed = true;
                }
                EngineUiEvent::SelectProfileIdx(i) if i < self.config.profiles.len() => {
                    self.config.active_profile_idx = i;
                    self.select_first();
                    changed = true;
                }
                EngineUiEvent::UpdateClipboardSlot { slot, content }
                    if slot < self.config.extended_clipboard.len() =>
                {
                    self.config.extended_clipboard[slot] = content;
                    changed = true;
                }
                EngineUiEvent::OpenPopupMenu(m) => self.popup = Some(m),
                EngineUiEvent::Ask(q) => self.question = Some(q),
                EngineUiEvent::Failed(f) => {
                    if self.config.options.tell_failures {
                        self.failure = Some(f.clone());
                    }
                    self.failed = Some(f);
                }
                _ => {}
            }
        }
        if changed {
            self.persist_and_sync();
        }
    }

    /// 打开停下的那一步。
    pub fn show_failure(&mut self, f: &Failure) {
        let items = &self.config.active_profile().items;
        let inside = |n: &&crate::model::ActionNode| find_node(std::slice::from_ref(*n), f.node).is_some();
        let Some(root) = items.iter().find(inside) else {
            return;
        };
        let app = self.config.app_of(root);
        self.go(Page::Actions);
        self.flush_edits();
        self.actions.search.clear();
        self.actions.app = app;
        self.actions.selected = Some(f.node);
        self.show_step(f.step);
        self.mark_state_dirty();
    }

    fn sync_tray(&mut self) {
        if self.inert || self.quitting {
            return;
        }
        if !self.prefs.show_tray_icon {
            self.tray = None;
            self.tray_failed = false;
        } else if self.tray.is_none() && !self.tray_failed {
            self.tray = TrayHandle::new(
                self.wake.clone(),
                self.zh(),
                self.config.paused,
                self.engine.pause_toggler(),
            );
            self.tray_failed = self.tray.is_none();
            self.tray_shown = None;
        }
        tray_menu::set_look(self.prefs.theme_mode, self.prefs.material);
        let now = (self.zh(), self.config.paused);
        if self.tray_shown != Some(now) {
            self.tray_shown = Some(now);
            if let Some(tray) = &self.tray {
                tray.set_paused_label(now.0, now.1);
                tray.set_tooltip(match now {
                    (true, true) => "Dction（已暂停）",
                    (false, true) => "Dction (paused)",
                    _ => "Dction",
                });
            }
        }
    }

    fn drain_tray(&mut self) {
        let Some(tray) = &self.tray else { return };
        for cmd in tray.commands.try_iter().collect::<Vec<_>>() {
            match cmd {
                TrayCommand::ShowWindow => self.config.paused = self.engine.is_paused(),
                TrayCommand::TogglePause => {
                    self.config.paused = !self.config.paused;
                    self.persist_and_sync();
                }
                TrayCommand::Quit => self.cmds.push(Cmd::Quit),
            }
        }
    }

    pub fn start_update_check(&mut self, silent: bool) {
        let zh = self.zh();
        let u = &mut self.updates;
        if u.checking || u.downloading {
            return;
        }
        u.checking = true;
        u.silent = silent;
        u.auto_at = None;
        if !silent {
            u.status = tr(zh, "正在检查更新…", "Checking for updates…").into();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        u.check_rx = Some(rx);
        let wake = self.wake.clone();
        let channel = self.prefs.update_channel;
        std::thread::spawn(move || {
            let _ = tx.send(updater::check_for_updates(channel));
            wake();
        });
    }

    /// 换通道后马上按新通道查一次；旧通道查到的结果作废。
    pub fn set_update_channel(&mut self, channel: UpdateChannel) {
        if self.updates.downloading || self.prefs.update_channel == channel {
            return;
        }
        self.prefs.update_channel = channel;
        self.updates.available = None;
        self.updates.checking = false;
        self.updates.check_rx = None;
        if !self.inert {
            self.start_update_check(false);
        }
    }

    pub fn start_update_download(&mut self) {
        let zh = self.zh();
        let u = &mut self.updates;
        let Some(info) = u.available.clone().filter(|_| !u.downloading) else {
            return;
        };
        u.downloading = true;
        u.status = if zh {
            format!("正在下载 v{}…", info.version)
        } else {
            format!("Downloading v{}…", info.version)
        };
        let (tx, rx) = std::sync::mpsc::channel();
        u.download_rx = Some(rx);
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let (tx2, wake2) = (tx.clone(), wake.clone());
            let res = updater::download_and_install(&info, move |p| {
                let _ = tx2.send(UpdateEvent::Progress(p));
                wake2();
            });
            let _ = tx.send(UpdateEvent::Done(res));
            wake();
        });
    }

    fn poll_updates(&mut self) {
        let zh = self.zh();
        if self.updates.auto_at.is_some_and(|t| t <= Instant::now()) {
            self.start_update_check(true);
        }
        let checked = self
            .updates
            .check_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(res) = checked {
            self.updates.check_rx = None;
            self.updates.checking = false;
            let silent = self.updates.silent;
            let cur = updater::CURRENT_VERSION;
            let (tone, msg) = match res {
                Ok(CheckOutcome::Available(info)) => {
                    let v = info.version.clone();
                    self.updates.available = Some(info);
                    let msg = if zh {
                        format!("发现新版本 v{v}（当前 v{cur}）")
                    } else {
                        format!("Update available: v{v} (current v{cur})")
                    };
                    (Some(Tone::Info), msg)
                }
                Ok(CheckOutcome::UpToDate) => {
                    self.updates.available = None;
                    let ahead = self.prefs.update_channel == UpdateChannel::Stable
                        && updater::is_prerelease(cur);
                    let msg = if ahead && zh {
                        format!("当前是测试版 v{cur}，还没有比它新的稳定版")
                    } else if ahead {
                        format!("You are on beta v{cur}; no newer stable version yet")
                    } else if zh {
                        format!("已是最新版本（v{cur}）")
                    } else {
                        format!("Up to date (v{cur})")
                    };
                    ((!silent).then_some(Tone::Info), msg)
                }
                Err(e) => {
                    let msg = if zh {
                        format!("检查更新失败：{e}")
                    } else {
                        format!("Update check failed: {e}")
                    };
                    ((!silent).then_some(Tone::Error), msg)
                }
            };
            self.updates.status = msg.clone();
            if let Some(tone) = tone {
                self.toast(tone, msg);
            }
        }

        let events: Vec<_> = self
            .updates
            .download_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for ev in events {
            let u = &mut self.updates;
            match ev {
                UpdateEvent::Progress(p) => {
                    let pct = p
                        .total
                        .filter(|&t| t > 0)
                        .map(|t| format!(" {:.0}%", p.downloaded as f64 / t as f64 * 100.0))
                        .unwrap_or_default();
                    u.status = if zh {
                        format!("{}{pct}", p.phase)
                    } else {
                        format!("Updating…{pct}")
                    };
                    u.progress = Some(p);
                }
                UpdateEvent::Done(res) => {
                    u.download_rx = None;
                    u.downloading = false;
                    u.progress = None;
                    match res {
                        Ok(()) => {
                            u.status = tr(
                                zh,
                                "校验通过，正在重启并应用更新…",
                                "Verified; restarting to apply update…",
                            )
                            .into();
                            self.cmds.push(Cmd::Quit);
                        }
                        Err(e) => {
                            let msg = if zh {
                                format!("更新失败：{e}")
                            } else {
                                format!("Update failed: {e}")
                            };
                            u.status = msg.clone();
                            self.toast(Tone::Error, msg);
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ 外壳

    pub fn render(&mut self, ui: &mut Ui) {
        ui.zh = self.zh();
        self.bar = 0.0;
        let full = Rect::from_min_size(Pos2::ZERO, ui.size);
        ui.fill(full, 0.0, ui.pal.canvas);
        app_mark(ui, pos2(26.0, TITLEBAR_H / 2.0), 20.0);
        let t = "Dction";
        ui.text(
            pos2(44.0, TITLEBAR_H / 2.0),
            t,
            font(14.0),
            ui.pal.text,
            200.0,
        );
        let page = self.page;
        if page == Page::Actions {
            ui.scoped(page.as_key(), |ui| self.actions_page(ui, full));
        } else {
            self.sidebar(
                ui,
                Rect::from_min_max(
                    pos2(12.0, TITLEBAR_H + 4.0),
                    pos2(SIDEBAR_W - 12.0, full.max.y - 12.0),
                ),
            );
        }
        let area = Rect::from_min_max(
            pos2(SIDEBAR_W + 16.0, TITLEBAR_H + 8.0),
            pos2(full.max.x - 24.0, full.max.y),
        );
        ui.scoped(page.as_key(), |ui| match page {
            Page::Actions => {}
            Page::Snap => self.snap_page(ui, area),
            Page::Exceptions => self.exceptions_page(ui, area),
            Page::Modifiers => self.modifiers_page(ui, area),
            Page::Clipboard => self.clipboard_page(ui, area),
            Page::Secrets => self.secrets_page(ui, area),
            Page::Params => self.params_page(ui, area),
            Page::Logs => self.logs_page(ui, area),
            Page::Options => self.options_page(ui, area),
        });
        if !self.modal() && !ui.modal_open() && ui.shortcut(b'Z' as u16, true, false, false) {
            self.undo();
            ui.redo();
        }
        self.editor_dialog(ui);
        self.show_dialog(ui);
        self.show_confirm(ui);
        ui.above_dialogs(|ui| self.window_buttons(ui, full));
        self.show_toasts(ui);
        if self.page != page {
            ui.redo();
        }
    }

    fn window_buttons(&mut self, ui: &mut Ui, full: Rect) {
        let zh = self.zh();
        let (icon, tip) = if self.maximized {
            (Icon::Restore, tr(zh, "还原", "Restore"))
        } else {
            (Icon::Maximize, tr(zh, "最大化", "Maximize"))
        };
        for (i, (icon, tip, cmd)) in [
            (Icon::Close, tr(zh, "关闭", "Close"), Cmd::Close),
            (icon, tip, Cmd::ToggleMaximize),
            (Icon::Minimize, tr(zh, "最小化", "Minimize"), Cmd::Minimize),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(
                pos2(full.max.x - CAPTION_W * (i + 1) as f32, 0.0),
                vec2(CAPTION_W, CAPTION_H),
            );
            if ui.caption(r, icon, tip, cmd == Cmd::Close) {
                self.cmds.push(cmd);
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let (folders, actions) = self.config.active_profile().count_stats();
        let slots = &self.config.extended_clipboard;
        let clips = slots.iter().filter(|s| !s.is_empty()).count();
        let mut y = area.min.y;
        for (page, icon, count) in [
            (Page::Actions, Icon::Actions, folders + actions),
            (Page::Exceptions, Icon::Shield, self.config.exceptions.len()),
            (Page::Modifiers, Icon::ModifierKey, 0),
            (Page::Clipboard, Icon::Clipboard, clips),
            (Page::Secrets, Icon::Lock, 0),
            (Page::Params, Icon::Variable, self.config.params.len()),
            (Page::Snap, Icon::Snap, 0),
            (Page::Logs, Icon::Logs, 0),
            (Page::Options, Icon::Sliders, 0),
        ] {
            let count = (count > 0).then(|| count.to_string());
            let r = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), 42.0));
            y += 50.0;
            if ui.nav_item(r, icon, page.title(zh), self.page == page, count.as_deref()) {
                self.go(page);
            }
        }

        let (dot, text, hook_err) = self.status(ui);
        let cy = area.max.y - 20.0;
        let pal = ui.pal;
        if let Some(e) = &hook_err {
            let w = area.width() - 16.0;
            if let Some(t) = ui.g.layout(e, font(12.0), w, true) {
                let at = pos2(area.min.x + 8.0, area.max.y - 48.0 - t.h);
                ui.paragraph(at, e, font(12.0), pal.danger, w);
            }
        }
        self.app_menu(
            ui,
            Rect::from_center_size(pos2(area.min.x + 16.0, cy), Vec2::splat(32.0)),
        );
        ui.circle(pos2(area.min.x + 42.0, cy), 3.5, dot);
        ui.text(
            pos2(area.min.x + 52.0, cy),
            text,
            font(12.0),
            pal.text,
            88.0,
        );
        self.running_switch(ui, pos2(area.max.x, cy));
    }

    pub(super) fn running_switch(&mut self, ui: &mut Ui, right: Pos2) {
        let mut running = !self.config.paused;
        let tip = tr(
            self.zh(),
            "暂停或恢复全部映射",
            "Pause or resume all remapping",
        );
        if ui.switch("running", right, &mut running, tip) {
            self.config.paused = !running;
            self.persist_and_sync();
        }
    }

    /// 监听状态：颜色、文字，以及出错时的原因。
    pub(super) fn status(&self, ui: &Ui) -> (Color32, &'static str, Option<String>) {
        let zh = self.zh();
        let pal = ui.pal;
        let (on, err) = self
            .engine
            .state
            .lock()
            .map(|s| (s.hook_active, s.hook_error.clone()))
            .unwrap_or((false, None));
        let (dot, text) = if self.config.paused {
            (pal.warning, tr(zh, "已暂停", "Paused"))
        } else if err.is_some() {
            (pal.danger, tr(zh, "监听出错", "Hook error"))
        } else if on {
            (pal.success, tr(zh, "监听中", "Listening"))
        } else {
            (pal.text_hint, tr(zh, "未监听", "Not listening"))
        };
        (dot, text, err)
    }

    pub(super) fn app_menu(&mut self, ui: &mut Ui, r: Rect) {
        let zh = self.zh();
        let resp = ui.icon_button("menu", r, Icon::More, false, tr(zh, "菜单", "Menu"));
        let items = || {
            let item = |icon, text: &str| MenuItem::new(text).icon(icon);
            vec![
                item(Icon::Import, tr(zh, "导入配置", "Import settings")),
                item(Icon::Export, tr(zh, "导出配置", "Export settings")),
                item(Icon::Save, tr(zh, "立即保存", "Save now")),
                item(Icon::History, tr(zh, "版本历史", "Version history")),
                item(Icon::Replace, tr(zh, "批量替换文本", "Replace text")).note("Ctrl+H"),
                MenuItem::separator(),
                item(Icon::Language, tr(zh, "English", "简体中文")),
                item(Icon::Info, tr(zh, "关于 Dction", "About Dction")),
                MenuItem::separator(),
                item(Icon::Quit, tr(zh, "退出", "Quit")),
            ]
        };
        match ui.menu(&resp, r, items, None, 216.0) {
            Some(0) => self.open_transfer(false),
            Some(1) => self.open_transfer(true),
            Some(2) if self.persist_and_sync() => {
                self.toast(Tone::Success, tr(zh, "配置已保存", "Settings saved").into());
            }
            Some(3) => self.open_versions(),
            Some(4) => self.open_replace(),
            Some(6) => {
                self.config.language = if zh {
                    UiLanguage::English
                } else {
                    UiLanguage::Chinese
                };
                self.persist_and_sync();
            }
            Some(7) => self.dialog = Some(Dialog::About),
            Some(9) => self.cmds.push(Cmd::Quit),
            _ => {}
        }
    }

    pub(super) fn modal(&self) -> bool {
        self.editor.is_some() || self.dialog.is_some() || self.confirm.is_some()
    }

    fn show_toasts(&mut self, ui: &mut Ui) {
        const W: f32 = 360.0;
        let modal = self.modal();
        if std::mem::replace(&mut self.held, modal) && !modal {
            for t in &mut self.toasts {
                t.until = t.until.map(|_| Instant::now() + TOAST_TIME);
            }
        }
        if modal {
            return;
        }
        let zh = self.zh();
        let pal = ui.pal;
        // 让开保存条，否则刚保存完再改一项时，提示会挡住保存按钮
        let gap = if self.bar > 0.0 { self.bar + 8.0 } else { 24.0 };
        let mut bottom = ui.size.y - gap;
        let mut close = None;
        let mut undo = false;
        let label = tr(zh, "撤销", "Undo");
        let undo_w = ui.button_width(label, false);
        for t in self.toasts.iter().rev() {
            let w = W - 88.0 - if t.undo { undo_w } else { 0.0 };
            let Some(text) = ui.g.layout(&t.text, font(14.0), w, true) else {
                continue;
            };
            let h = (text.h + 24.0).max(48.0);
            let r = Rect::from_min_size(pos2(ui.size.x - 24.0 - W, bottom - h), vec2(W, h));
            bottom -= h + 8.0;
            let (icon, tint) = match t.tone {
                Tone::Error => (Icon::Error, pal.danger),
                Tone::Warning => (Icon::Warning, pal.warning),
                Tone::Success => (Icon::Success, pal.success),
                Tone::Info => (Icon::Info, pal.text_muted),
            };
            let action = t.undo.then_some(label);
            let (gone, acted) = ui.toast(
                t.id,
                r,
                (icon, tint),
                &text,
                tr(zh, "关闭", "Dismiss"),
                action,
            );
            undo |= acted;
            if gone || acted {
                close = Some(t.id);
            }
        }
        if let Some(id) = close {
            self.toasts.retain(|t| t.id != id);
            ui.redo();
        }
        if undo {
            self.undo();
        }
    }

    /// 收进后台：丢掉界面专用的状态并落盘。
    pub fn enter_background(&mut self) {
        self.cancel_capture();
        self.flush_edits();
        self.flush_clipboard();
        self.options = OptionsState::new(&self.config);
        self.save_state();
        let _ = storage::save_config(&self.config);
    }

    /// 退出前的收尾，可重复调用。
    pub fn shutdown(&mut self) {
        if std::mem::replace(&mut self.quitting, true) {
            return;
        }
        self.config.paused = self.engine.is_paused();
        crate::snap::apply(&crate::model::SnapOptions {
            enabled: false,
            ..Default::default()
        });
        self.save_state();
        let _ = storage::save_config(&self.config);
        self.engine.shutdown();
        self.tray = None;
    }
}

/// 此刻按着的修饰键，区分左右。
fn held_modifiers() -> ModifierFlags {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    let on = |vk: u16| unsafe { GetKeyState(vk as i32) < 0 };
    ModifierFlags {
        l_alt: on(VK_LMENU),
        r_alt: on(VK_RMENU),
        l_ctrl: on(VK_LCONTROL),
        r_ctrl: on(VK_RCONTROL),
        l_shift: on(VK_LSHIFT),
        r_shift: on(VK_RSHIFT),
        l_win: on(VK_LWIN),
        r_win: on(VK_RWIN),
        user_mods: 0,
    }
}

/// 应用标志：灰蓝大键加橙色小键。
pub(super) fn app_mark(ui: &mut Ui, c: Pos2, size: f32) {
    if ui.visible(Rect::from_center_size(c, Vec2::splat(size))) {
        ui.g.mark(c, size);
    }
}

#[cfg(test)]
mod tests {
    use super::super::board::Tab;
    use super::super::steps::blocks;
    use super::super::theme::{Palette, ThemeMode};
    use super::super::ui::{testing, vk, KeyPress};
    use super::super::access::{Remote, Role};
    use super::*;
    use crate::model::{ActionNode, ExceptionScope};

    /// 与真实窗口默认大小相近，按 1 倍缩放。
    const SIZE: (i32, i32) = (1060, 740);

    fn node(i: u64, kind: usize) -> ActionNode {
        let mut n = Editor::new(i, None, ActionKind::default_for_index(kind)).node;
        n.name = format!("动作{i}");
        n.auto_name = false;
        n
    }

    /// 预览模式：不装钩子；测试里也不写配置文件。
    fn app(page: &str) -> App {
        let mut cfg = AppConfig::default();
        let mut menu = node(10, 0);
        menu.children = vec![node(11, 4), node(12, 12)];
        cfg.profiles[0].items = vec![menu, node(13, 5), node(14, 3)];
        cfg.next_id = 100;
        cfg.exceptions.push(crate::model::ExceptionRule {
            id: 50,
            entries: vec![ExceptionEntry::ExePath("a.exe".into())],
            ..Default::default()
        });
        let launch = LaunchOptions {
            load_notice: None,
            load_notice_level: NoticeLevel::Info,
            crashed: false,
            screenshot_path: None,
            updated: false,
            preview: true,
            theme: Some(ThemeMode::Light),
            page: Some(page.into()),
            open_dialog: None,
        };
        App::new(
            cfg,
            UiStateFile::default(),
            &launch,
            std::sync::Arc::new(|| {}),
        )
    }

    fn draw(a: &mut App, u: &mut Ui) {
        u.frame(SIZE, 1.0, |ui| a.render(ui)).unwrap();
    }

    fn press(a: &mut App, u: &mut Ui, vk: u16, ctrl: bool) {
        u.input.keys.push(KeyPress {
            vk,
            ctrl,
            ..Default::default()
        });
        draw(a, u);
    }

    fn click(a: &mut App, u: &mut Ui, at: Pos2) {
        u.input.mouse = Some(at);
        u.input.down = true;
        u.input.pressed = true;
        u.input.clicks = 1;
        draw(a, u);
        u.input.down = false;
        u.input.released = true;
        draw(a, u);
    }

    fn ids(a: &App) -> Vec<u64> {
        a.config
            .active_profile()
            .items
            .iter()
            .map(|n| n.id)
            .collect()
    }

    #[test]
    fn every_page_draws_in_both_languages() {
        for lang in [UiLanguage::Chinese, UiLanguage::English] {
            for p in [
                "actions",
                "exceptions",
                "modifiers",
                "clipboard",
                "snap",
                "secrets",
                "params",
                "logs",
                "options",
            ] {
                let (mut a, mut u) = (app(p), testing::ui());
                a.config.language = lang;
                assert_eq!(a.page.as_key(), p);
                draw(&mut a, &mut u);
                // 只是看一眼，不该出现未保存的更改
                draw(&mut a, &mut u);
                assert_eq!(a.bar, 0.0, "{p}");
            }
        }
    }

    /// 打开收集，画一帧，拿到控件树。
    fn tree(a: &mut App, u: &mut Ui) -> super::super::access::Tree {
        u.acc.on = true;
        draw(a, u);
        u.tree()
    }

    /// 像辅助工具那样按名字操作一个控件。
    fn remote(a: &mut App, u: &mut Ui, role: Role, name: &str, op: Remote) {
        let t = tree(a, u);
        let n = t.nodes.iter().find(|n| n.role == role && n.name == name);
        let id = n.unwrap_or_else(|| panic!("没有 {role:?} {name}")).id;
        u.input.remote.push((id, op));
        draw(a, u);
    }

    #[test]
    fn every_control_has_a_name() {
        for zh in [true, false] {
            for p in ["actions", "exceptions", "modifiers", "clipboard", "params", "snap", "logs", "options"] {
                let (mut a, mut u) = (app(p), testing::ui());
                a.config.language = if zh {
                    UiLanguage::Chinese
                } else {
                    UiLanguage::English
                };
                let t = tree(&mut a, &mut u);
                assert!(t.nodes.len() > 10, "{p}");
                for n in &t.nodes {
                    let ok = n.role == Role::Group || !n.name.trim().is_empty();
                    assert!(ok, "{p}: {n:?}");
                }
            }
        }
    }

    #[test]
    fn controls_answer_remote_requests() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        let before = ids(&a);
        remote(&mut a, &mut u, Role::Edit, "搜索", Remote::Text("zzz".into()));
        let t = tree(&mut a, &mut u);
        let n = t.nodes.iter().find(|n| n.role == Role::Edit && n.name == "搜索");
        assert_eq!(n.unwrap().value.as_deref(), Some("zzz"));
        assert!(!t.nodes.iter().any(|n| n.role == Role::TreeItem));
        remote(&mut a, &mut u, Role::Edit, "搜索", Remote::Text(String::new()));
        let t = tree(&mut a, &mut u);
        let rows: Vec<_> = t.nodes.iter().filter(|n| n.role == Role::TreeItem).collect();
        let last = rows.last().unwrap().id;
        u.input.remote.push((last, Remote::Press));
        draw(&mut a, &mut u);
        assert_eq!(a.actions.selected, Some(14));
        // 选中不能被当成拖动
        assert_eq!(ids(&a), before);
        remote(&mut a, &mut u, Role::Button, "选项", Remote::Press);
        assert_eq!(a.page.as_key(), "options");
    }

    /// 参数窗口边调边生效；没点“应用”就不存，取消后恢复原样。
    #[test]
    fn glass_settings_preview_and_cancel() {
        let (mut a, mut u) = (app("options"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.prefs.theme_mode = ThemeMode::Light;
        let old = a.prefs.material;
        for (button, thickness) in [("取消", 67), ("应用", 20)] {
            a.open_glass(false);
            draw(&mut a, &mut u);
            let id = {
                let t = tree(&mut a, &mut u);
                let hit = |n: &&super::super::access::Node| n.role == Role::Slider && n.name == "材质厚度";
                t.nodes.iter().find(hit).unwrap().id
            };
            u.input.remote.push((id, Remote::Number(20.0)));
            draw(&mut a, &mut u);
            assert_eq!(a.prefs.material.light.thickness, 20, "没有实时预览");
            assert_eq!(a.prefs.material.dark, old.dark, "改到了另一种主题");
            assert_eq!(a.settled_material(), old, "还没应用就会被存下来");
            remote(&mut a, &mut u, Role::Button, button, Remote::Press);
            assert!(a.dialog.is_none());
            assert_eq!(a.prefs.material.light.thickness, thickness);
            assert_eq!(a.settled_material(), a.prefs.material);
        }
    }

    /// 只列出对当前材质起作用的参数，与 Daste 相同。
    #[test]
    fn options_list_what_the_material_uses() {
        let (mut a, mut u) = (app("options"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.prefs.theme_mode = ThemeMode::Light;
        use super::super::material::MaterialKind;
        for &kind in MaterialKind::ALL {
            a.prefs.material.kind = kind;
            draw(&mut a, &mut u);
            let t = tree(&mut a, &mut u);
            let has = |s: &str| t.nodes.iter().any(|n| n.name.contains(s));
            let glass = matches!(kind as u32, 3 | 8);
            let solid = kind == MaterialKind::Solid;
            assert_eq!(has("底色浓度"), glass, "{kind:?}");
            assert_eq!(has("调节…"), glass, "{kind:?}");
            assert_eq!(has("背景不透明度"), !glass && !solid, "{kind:?}");
            assert_eq!(has("选择…"), !glass, "{kind:?}");
            assert_eq!(has("浮起效果"), !solid, "{kind:?}");
            for gone in ["边缘高光", "模糊", "防发灰", "圆角"] {
                assert!(!has(gone), "{gone}");
            }
        }
    }

    #[test]
    fn requests_behind_a_dialog_are_ignored() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        let t = tree(&mut a, &mut u);
        let id = t.nodes.iter().find(|n| n.name == "选项").unwrap().id;
        a.dialog = Some(Dialog::About);
        draw(&mut a, &mut u);
        u.input.remote.push((id, Remote::Press));
        draw(&mut a, &mut u);
        assert_eq!(a.page.as_key(), "actions");
    }

    #[test]
    fn app_picker_searches_and_toggles() {
        use super::super::apps::AppInfo;
        let info = |name: &str, running| AppInfo {
            name: name.into(),
            path: format!("C:\\{name}.exe"),
            entry: Some(ExceptionEntry::ExePath(format!("C:\\{name}.exe"))),
            launch: format!("C:\\{name}.exe"),
            running,
        };
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        let list = vec![info("Alpha", true), info("Beta", false)];
        a.dialog = Some(Dialog::Rule(RuleState::new(90).with_list(list)));
        let entries = |a: &App| match &a.dialog {
            Some(Dialog::Rule(st)) => st.rule.entries.len(),
            _ => panic!("对话框关了"),
        };
        let t = tree(&mut a, &mut u);
        for name in ["正在运行", "已安装"] {
            assert!(t.nodes.iter().any(|n| n.name == name), "{name}");
        }
        remote(&mut a, &mut u, Role::ListItem, "Alpha", Remote::Press);
        assert_eq!(entries(&a), 1);
        remote(&mut a, &mut u, Role::ListItem, "Alpha", Remote::Press);
        assert_eq!(entries(&a), 0);
        remote(&mut a, &mut u, Role::Edit, "搜索软件", Remote::Text("bet".into()));
        let t = tree(&mut a, &mut u);
        assert!(!t.nodes.iter().any(|n| n.name == "Alpha"));
        // 回车选中第一个结果
        press(&mut a, &mut u, vk::RETURN, false);
        assert_eq!(entries(&a), 1);
    }

    #[test]
    fn choosing_an_app_fills_the_action() {
        use super::super::apps::AppInfo;
        let list = || {
            vec![
                AppInfo {
                    name: "Alpha".into(),
                    path: r"C:\a\alpha.exe".into(),
                    entry: Some(ExceptionEntry::ExePath(r"C:\a\alpha.exe".into())),
                    launch: r"C:\a\alpha.exe".into(),
                    running: true,
                },
                AppInfo {
                    name: "Store".into(),
                    path: r"shell:AppsFolder\Store_1!App".into(),
                    entry: None,
                    launch: r"shell:AppsFolder\Store_1!App".into(),
                    running: false,
                },
            ]
        };
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.actions.selected = Some(13);
        let mut set = |a: &mut App, kind: ActionKind| {
            a.config.active_profile_mut().items[1].kind = kind;
            draw(a, &mut u);
            a.show_action_tab();
            draw(a, &mut u);
            // 每一种都有按钮能打开名单
            remote(a, &mut u, Role::Button, "选择软件", Remote::Press);
            let Some(Dialog::Apps(p, _)) = &mut a.dialog else {
                panic!("没有打开名单");
            };
            *p = AppPicker::fixed(list());
            let names = tree(a, &mut u).nodes.iter().any(|n| n.name == "Store");
            (names, std::mem::replace(&mut u, testing::ui()))
        };
        let (store, mut v) = set(&mut a, ActionKind::default_for_index(6));
        assert!(store, "启动时能选商店应用");
        remote(&mut a, &mut v, Role::ListItem, "Store", Remote::Press);
        assert!(a.dialog.is_none(), "选了就关");
        let ActionKind::LaunchProgram { path, .. } = &root(&a, 1).kind else {
            panic!()
        };
        assert_eq!(path, r"shell:AppsFolder\Store_1!App");

        let (store, mut v) = set(&mut a, ActionKind::default_for_index(23));
        assert!(!store, "认窗口要知道是哪个程序");
        remote(&mut a, &mut v, Role::ListItem, "Alpha", Remote::Press);
        let ActionKind::ActivateWindow { target, .. } = &root(&a, 1).kind else {
            panic!()
        };
        assert_eq!(target.app, "alpha.exe");

        let mut kind = ActionKind::default_for_index(15);
        if let ActionKind::If { test } = &mut kind {
            test.subject = crate::model::Subject::Running;
        }
        let (_, mut v) = set(&mut a, kind);
        remote(&mut a, &mut v, Role::ListItem, "Alpha", Remote::Press);
        let ActionKind::If { test } = &root(&a, 1).kind else {
            panic!()
        };
        assert_eq!(test.value, "alpha.exe");
    }

    /// 窗口拉宽，内容要跟着铺开；任何宽度都不能超出去。
    #[test]
    fn pages_follow_the_window_width() {
        for page in ["options", "modifiers", "clipboard", "secrets", "snap", "exceptions", "actions"] {
            let mut last = 0.0;
            for w in [980, 1240, 1500, 2000, 2600] {
                let (mut a, mut u) = (app(page), testing::ui());
                u.acc.on = true;
                for _ in 0..3 {
                    u.frame((w, 900), 1.0, |ui| a.render(ui)).unwrap();
                }
                let right = |n: &super::super::access::Node| n.full.max.x;
                let t = u.tree();
                let far = t.nodes.iter().map(right).fold(0.0, f32::max);
                assert!(far <= w as f32 + 0.5, "{page} {w}: {far}");
                // 正文区里最靠右的控件，标题栏的不算
                let shown = |n: &&super::super::access::Node| n.focusable || n.role == Role::Edit;
                let body = t.nodes.iter().filter(|n| shown(n) && n.full.min.y > 110.0);
                let far = body.map(right).fold(0.0, f32::max);
                assert!(far > last, "{page} {w}: {far} 没有变宽");
                assert!(w as f32 - far < 120.0, "{page} {w}: 右边空着 {}", w as f32 - far);
                last = far;
            }
        }
    }

    #[test]
    fn delete_asks_for_folders_and_undo_restores() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        draw(&mut a, &mut u);
        assert_eq!(a.actions.selected, Some(10));
        press(&mut a, &mut u, vk::DELETE, false);
        assert!(matches!(a.confirm, Some(Confirm::DeleteNode(10))));
        assert_eq!(ids(&a), [10, 13, 14]);
        press(&mut a, &mut u, vk::ESCAPE, false);
        assert!(a.confirm.is_none());
        a.actions.selected = Some(13);
        press(&mut a, &mut u, vk::DELETE, false);
        assert_eq!(ids(&a), [10, 14]);
        press(&mut a, &mut u, b'Z' as u16, true);
        assert_eq!(ids(&a), [10, 13, 14]);
        // 没有可撤销的了
        press(&mut a, &mut u, b'Z' as u16, true);
        assert_eq!(ids(&a), [10, 13, 14]);
    }

    #[test]
    fn undo_does_not_run_behind_a_dialog() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.push_undo("x".into());
        a.dialog = Some(Dialog::About);
        press(&mut a, &mut u, b'Z' as u16, true);
        assert_eq!(a.undo.len(), 1);
    }

    #[test]
    fn toasts_wait_until_dialogs_close() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.toast(Tone::Info, "hi".into());
        a.dialog = Some(Dialog::About);
        draw(&mut a, &mut u);
        a.toasts[0].until = Some(Instant::now() - Duration::from_secs(1));
        a.pump();
        assert_eq!(a.toasts.len(), 1);
        a.dialog = None;
        draw(&mut a, &mut u);
        a.pump();
        assert_eq!(a.toasts.len(), 1);
        assert!(a.toasts[0].until > Some(Instant::now()));
    }

    #[test]
    fn editor_draws_every_kind_and_keeps_drafts() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        let mut n = node(13, 4);
        n.kind = ActionKind::TypeText {
            text: "留着".into(),
        };
        a.editor = Some(Editor::edit(n, false));
        draw(&mut a, &mut u);
        // 用键盘焦点之外的真实点击逐个切换类型
        for i in (0..ActionKind::COUNT).chain([4]) {
            let ed = a.editor.as_mut().unwrap();
            ed.switch_kind(i);
            draw(&mut a, &mut u);
            assert_eq!(a.editor.as_ref().unwrap().node.kind.type_index(), i);
        }
        let ed = a.editor.as_ref().unwrap();
        assert!(matches!(&ed.node.kind, ActionKind::TypeText { text } if text == "留着"));
        press(&mut a, &mut u, vk::ESCAPE, false);
        assert!(a.editor.is_none());
    }

    #[test]
    fn editor_captures_a_trigger_and_escape_only_cancels_capture() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.editor = Some(Editor::edit(node(13, 4), false));
        let start = |a: &mut App| {
            let ed = a.editor.as_mut().unwrap();
            ed.start_capture(&a.engine, super::super::editor::Target::Trigger);
        };
        start(&mut a);
        assert!(a.capturing());
        // 钩子没装上时由窗口按键代替；修饰键按下时还不算完成
        a.capture_key(0xA2, false, false);
        assert!(a.capturing());
        a.capture_key(0x41, false, false);
        assert!(!a.capturing());
        let key = |a: &App| a.editor.as_ref().unwrap().node.trigger.key;
        assert_eq!(key(&a), Some(InputKey::VirtualKey(0x41)));
        start(&mut a);
        a.capture_key(0x1B, false, false);
        assert!(!a.capturing());
        assert_eq!(key(&a), Some(InputKey::VirtualKey(0x41)));
        draw(&mut a, &mut u);
        assert!(a.editor.is_some());
        assert!(!a.engine.state.lock().unwrap().capture_mode);
    }

    #[test]
    fn closing_the_editor_stops_recording() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.editor = Some(Editor::edit(node(14, 3), false));
        a.engine.state.lock().unwrap().record_settings.active = true;
        draw(&mut a, &mut u);
        assert!(a.next_deadline() < Some(Duration::from_secs(1)));
        press(&mut a, &mut u, vk::ESCAPE, false);
        assert!(!a.engine.state.lock().unwrap().record_settings.active);
    }

    #[test]
    fn saving_an_action_whose_place_is_gone_keeps_the_edits() {
        let mut a = app("actions");
        a.save_action(Editor::edit(node(999, 4), false));
        let ed = a.editor.as_ref().expect("kept");
        assert!(ed.is_new && ed.error.is_some());
        let ed = a.editor.take().unwrap();
        a.save_action(ed);
        assert!(a.editor.is_none());
        assert!(ids(&a).contains(&999));
    }

    fn ai_app() -> App {
        let mut a = app("actions");
        a.config.options.allow_ai = true;
        a
    }

    #[test]
    fn ai_needs_the_switch() {
        use crate::remote::AiCall;
        let mut a = app("actions");
        let before = a.config.clone();
        for c in [AiCall::Hello, AiCall::List, AiCall::Get(13), AiCall::Run(13)] {
            assert!(a.ai(c).unwrap_err().contains("AI access is off"));
        }
        let v = serde_json::json!({ "name": "x", "steps": [{ "type": "TypeText", "text": "a" }] });
        assert!(a.ai(AiCall::Create(v)).is_err());
        assert_eq!(a.config.profiles, before.profiles);
    }

    #[test]
    fn ai_work_waits_for_the_user() {
        use crate::remote::AiCall;
        use serde_json::json;
        let mut a = ai_app();
        let out = a.ai(AiCall::Create(json!({
            "name": "保存并提醒",
            "trigger": { "keys": "Ctrl+Alt+S" },
            "app": "notepad.exe",
            "steps": [
                { "type": "Group", "name": "保存" },
                { "type": "KeyCombination", "keys": "Ctrl+S" },
                { "type": "End" },
                { "type": "TypeText", "text": "好了", "delay_ms": 200 },
            ],
        }))).unwrap();
        let i = out["saved"]["id"].as_u64().unwrap();
        let n = find_node(&a.config.active_profile().items, i).unwrap().clone();
        assert!(!n.enabled && n.draft && n.extra.len() == 3);
        assert_eq!(a.actions.selected, Some(i));
        assert_eq!(a.config.app_of(&n).map(|r| r != 50), Some(true), "另建了记事本的规则");
        assert!(a.ai(AiCall::Run(i)).unwrap_err().contains("off"), "没启用就不能执行");
        // 读出来的能原样写回去
        let got = a.ai(AiCall::Get(i)).unwrap();
        let steps = got["steps"].clone();
        a.ai(AiCall::Update(i, json!({ "steps": steps, "trigger": got["trigger"] }))).unwrap();
        let again = find_node(&a.config.active_profile().items, i).unwrap();
        assert_eq!((&again.kind, &again.extra, &again.trigger), (&n.kind, &n.extra, &n.trigger));

        // 用户启用之后标记去掉；AI 再改，又要重新确认
        a.act(Act::SetEnabled(i, true));
        assert!(!find_node(&a.config.active_profile().items, i).unwrap().draft);
        let rules = a.config.exceptions.len();
        a.ai(AiCall::Update(i, json!({ "name": "改名", "app": "NOTEPAD.exe" }))).unwrap();
        let n = find_node(&a.config.active_profile().items, i).unwrap();
        assert!(!n.enabled && n.draft && n.name == "改名");
        assert_eq!(a.config.exceptions.len(), rules, "同一个程序不重复建规则");
        a.undo();
        assert!(find_node(&a.config.active_profile().items, i).unwrap().enabled, "能撤销");
    }

    #[test]
    fn full_access_lets_ai_turn_things_on() {
        use crate::remote::AiCall;
        use serde_json::json;
        let v = json!({ "name": "x", "steps": [{ "type": "TypeText", "text": "a" }], "enabled": true });
        let mut a = ai_app();
        for c in [AiCall::Create(v.clone()), AiCall::Enable(13, false), AiCall::Delete(13)] {
            assert!(a.ai(c).unwrap_err().contains("full access"));
        }
        assert_eq!(a.ai(AiCall::Hello).unwrap()["full"], false);
        a.config.options.ai_full = true;
        a.config.options.allow_ai = false;
        assert!(a.ai(AiCall::Delete(13)).unwrap_err().contains("AI access is off"), "总开关说了算");
        a.config.options.allow_ai = true;
        assert_eq!(a.ai(AiCall::Hello).unwrap()["full"], true);
        let out = a.ai(AiCall::Create(v)).unwrap();
        let i = out["saved"]["id"].as_u64().unwrap();
        let get = |a: &App| find_node(&a.config.active_profile().items, i).map(|n| (n.enabled, n.draft));
        assert_eq!(get(&a), Some((true, false)));
        // 改名不会把开着的关掉
        a.ai(AiCall::Update(i, json!({ "name": "y" }))).unwrap();
        assert_eq!(get(&a), Some((true, false)));
        a.ai(AiCall::Enable(i, false)).unwrap();
        assert_eq!(get(&a), Some((false, false)));
        a.ai(AiCall::Delete(i)).unwrap();
        assert_eq!(get(&a), None);
        a.undo();
        assert_eq!(get(&a), Some((false, false)), "能撤销");
        // 没写启用的新动作仍然等人看
        let v = json!({ "name": "z", "steps": [{ "type": "TypeText", "text": "a" }] });
        let i = a.ai(AiCall::Create(v)).unwrap()["saved"]["id"].as_u64().unwrap();
        let n = find_node(&a.config.active_profile().items, i).unwrap();
        assert!(!n.enabled && n.draft);
    }

    #[test]
    fn options_can_be_searched_across_sections() {
        let (mut a, mut u) = (app("options"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        let has = |t: &super::super::access::Tree, s: &str| t.nodes.iter().any(|n| n.name == s);
        let t = tree(&mut a, &mut u);
        assert!(has(&t, "主题") && !has(&t, "粘贴后恢复原剪贴板"));
        remote(&mut a, &mut u, Role::Radio, "按键与动作", Remote::Press);
        let t = tree(&mut a, &mut u);
        assert!(!has(&t, "主题") && has(&t, "粘贴后恢复原剪贴板"));
        for (find, yes, no) in [
            ("剪贴板", "粘贴后恢复原剪贴板", "停止录制"),
            ("深色", "主题", "窗口材质"),
            ("更新 启动", "启动时检查更新", "更新通道"),
            ("录制热键", "停止录制", "主题"),
        ] {
            remote(&mut a, &mut u, Role::Edit, "搜索选项", Remote::Text(find.into()));
            draw(&mut a, &mut u);
            let t = tree(&mut a, &mut u);
            assert!(has(&t, yes) && !has(&t, no), "{find}");
        }
        // 搜到的开关照样能用
        remote(&mut a, &mut u, Role::Edit, "搜索选项", Remote::Text("托盘图标".into()));
        let was = a.prefs.show_tray_icon;
        remote(&mut a, &mut u, Role::CheckBox, "显示托盘图标", Remote::Press);
        assert_ne!(a.prefs.show_tray_icon, was);
        remote(&mut a, &mut u, Role::Edit, "搜索选项", Remote::Text("没有这个".into()));
        let t = tree(&mut a, &mut u);
        assert!(has(&t, "没有匹配的选项") && !t.nodes.iter().any(|n| n.role == Role::CheckBox && n.full.min.x > 220.0));
        assert!(!has(&t, "启动与窗口"), "空的组不留在控件树里");
        a.go(Page::Logs);
        a.go(Page::Options);
        assert!(has(&tree(&mut a, &mut u), "粘贴后恢复原剪贴板"), "回来还在原来那一类");
    }

    /// 按住拖一段，中途原来的那一条要跟着，松手后放下。
    #[test]
    fn dragged_items_follow_the_mouse() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        let t = tree(&mut a, &mut u);
        let rows: Vec<_> = t.nodes.iter().filter(|n| n.role == Role::TreeItem).map(|n| n.full).collect();
        let before = ids(&a);
        let (from, to) = (rows[rows.len() - 1].center(), rows[0].min + emath::vec2(40.0, 4.0));
        let mut go = |a: &mut App, at: Pos2, down: bool, edge: bool| {
            u.input.mouse = Some(at);
            u.input.down = down;
            (u.input.pressed, u.input.released, u.input.clicks) = (down && edge, !down && edge, 1);
            draw(a, &mut u);
            u.lifted().is_some()
        };
        assert!(!go(&mut a, from, true, true));
        assert!(!go(&mut a, from + emath::vec2(2.0, 0.0), true, false), "手抖不算拖动");
        assert!(go(&mut a, to, true, false), "拖起来了");
        // 拖出窗口也不丢
        assert!(go(&mut a, pos2(-300.0, -300.0), true, false));
        assert!(go(&mut a, to, true, false));
        go(&mut a, to, false, true);
        assert!(!go(&mut a, to, false, false));
        assert_eq!(ids(&a).first(), before.last());
    }

    /// 把拖动途中的样子存成图片，目录由 `DCTION_SHOTS` 指定。
    #[test]
    #[ignore = "只用来看样子"]
    fn drag_shots() {
        let dir = std::env::var("DCTION_SHOTS").unwrap();
        for (name, role, k, by) in [("step", Role::ListItem, 1, 95.0), ("trigger", Role::TreeItem, 2, -70.0)] {
            for dark in [true, false] {
                let (mut a, mut u) = (app("actions"), testing::ui());
                a.prefs.theme_mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
                u.pal = Palette::resolve_with_opacity(dark, false, 100);
                a.config.language = UiLanguage::Chinese;
                let n = &mut a.config.active_profile_mut().items[1];
                n.extra = [3, 4, 5].map(|i| crate::model::ActionStep { kind: node(0, i).kind, ..Default::default() }).to_vec();
                let i = n.id;
                a.act(Act::Select(i));
                u.acc.on = true;
                let mut go = |a: &mut App, at: Option<Pos2>, down: bool, edge: bool| {
                    u.input.mouse = at;
                    u.input.down = down;
                    (u.input.pressed, u.input.clicks) = (down && edge, 1);
                    u.frame((1860, 1000), 1.5, |ui| a.render(ui)).unwrap();
                    u.tree().nodes.iter().filter(|n| n.role == role && n.full.min.x > 200.0).nth(k).map(|n| n.full.center())
                };
                go(&mut a, None, false, false);
                let at = go(&mut a, None, false, false).unwrap();
                let to = at + emath::vec2(60.0, by);
                go(&mut a, Some(at), true, true);
                go(&mut a, Some(to), true, false);
                go(&mut a, Some(to), true, false);
                let mut px = u.g.pixels().to_vec();
                let at = ((to.x * 1.5) as i32, (to.y * 1.5) as i32);
                u.lifted().expect("正在拖").show_on(&mut px, 1860, at);
                let raw = px.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
                let path = format!("{dir}/drag-{name}-{dark}.png");
                image::RgbaImage::from_raw(1860, 1000, raw).unwrap().save(path).unwrap();
            }
        }
    }

    #[test]
    fn bad_ai_requests_change_nothing() {
        use crate::remote::AiCall;
        use serde_json::json;
        let mut a = ai_app();
        let before = a.config.clone();
        let step = json!([{ "type": "TypeText", "text": "a" }]);
        for v in [
            json!({ "steps": step }),
            json!({ "name": "x" }),
            json!({ "name": "", "steps": step }),
            json!({ "name": "x", "steps": step, "enabled": true }),
            json!({ "name": "x", "steps": step, "app": "C:\\*" }),
            json!({ "name": "x", "steps": [{ "type": "ClickElement" }] }),
            json!({ "name": "x", "steps": step, "trigger": { "keys": "Ctrl+Nope" } }),
        ] {
            assert!(a.ai(AiCall::Create(v.clone())).is_err(), "{v}");
        }
        assert!(a.ai(AiCall::Update(999, json!({ "name": "x" }))).is_err());
        assert!(a.ai(AiCall::Update(10, json!({ "steps": step }))).is_err(), "菜单只能用户改");
        let same = |c: &AppConfig| serde_json::to_string(c).unwrap();
        assert_eq!(same(&a.config), same(&before));
        a.confirm = Some(Confirm::DeleteAll);
        let ok = json!({ "name": "x", "steps": step });
        assert!(a.ai(AiCall::Create(ok.clone())).unwrap_err().contains("dialog"));
        a.confirm = None;
        // 没写触发键也行，由用户来定
        let out = a.ai(AiCall::Create(ok)).unwrap();
        assert!(out["notes"][0].as_str().unwrap().contains("No trigger"));
    }

    /// 真的启动 `dction --mcp`，经管道和隐藏窗口走完一遍。要用 `DCTION_EXE` 指明程序。
    #[test]
    #[ignore = "要先编译好程序"]
    fn mcp_live() {
        use crate::remote;
        use std::io::{BufRead, BufReader, Write};
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        thread_local!(static APP: std::cell::RefCell<Option<App>> = const { std::cell::RefCell::new(None) });
        unsafe extern "system" fn proc(h: isize, m: u32, w: usize, l: isize) -> isize {
            if m != WM_COPYDATA {
                return DefWindowProcW(h as _, m, w, l);
            }
            let Some(r) = remote::receive(l) else { return 0 };
            let remote::Call::Ai(c, to) = r.call else { return 0 };
            let out = APP.with(|a| a.borrow_mut().as_mut().unwrap().ai(c));
            remote::reply_ai(&to, &out).to_result()
        }
        let exe = std::env::var("DCTION_EXE").unwrap();
        let class = format!("DctionAiTest{}", std::process::id());
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        APP.with(|a| *a.borrow_mut() = Some(ai_app()));
        unsafe {
            let name = wide(&class);
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(std::mem::transmute::<*const (), unsafe extern "system" fn(_, _, _, _) -> _>(proc as *const ()));
            wc.lpszClassName = name.as_ptr();
            RegisterClassW(&wc);
            let nil = std::ptr::null_mut();
            let h = CreateWindowExW(0, name.as_ptr(), wide("Dction").as_ptr(), 0, 0, 0, 0, 0, nil, nil, nil, std::ptr::null());
            assert!(!h.is_null());
        }
        let talk = std::thread::spawn(move || {
            let mut p = std::process::Command::new(exe)
                .arg("--mcp")
                .env("DCTION_CLASS", class)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut to = p.stdin.take().unwrap();
            let mut from = BufReader::new(p.stdout.take().unwrap()).lines();
            let mut say = |method: &str, params: serde_json::Value| {
                let m = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
                writeln!(to, "{m}").unwrap();
                let v: serde_json::Value = serde_json::from_str(&from.next().unwrap().unwrap()).unwrap();
                v["result"].clone()
            };
            let mut use_tool = |name: &str, args: serde_json::Value| {
                let r = say("tools/call", serde_json::json!({ "name": name, "arguments": args }));
                (r["isError"] == true, r["content"][0]["text"].as_str().unwrap().to_owned())
            };
            let guide = use_tool("describe_steps", serde_json::json!({}));
            let made = use_tool("create_trigger", serde_json::json!({
                "name": "测试", "steps": [{ "type": "TypeText", "text": "中文" }] }));
            let list = use_tool("list_triggers", serde_json::json!({}));
            let windows = use_tool("list_windows", serde_json::json!({}));
            // 找一个开着的窗口数一数控件，只看数量
            let all: serde_json::Value = serde_json::from_str(&windows.1).unwrap();
            let mut counts = Vec::new();
            for w in all.as_array().unwrap().iter().take(4) {
                let t = std::time::Instant::now();
                let (bad, s) = use_tool("list_controls", w.clone());
                let v: serde_json::Value = serde_json::from_str(&s).unwrap_or_default();
                counts.push((bad, v["controls"].as_array().map(|c| c.len()), t.elapsed()));
            }
            drop(use_tool);
            drop(say);
            drop(to);
            assert!(p.wait().unwrap().success());
            (guide, made, list, all.as_array().unwrap().len(), counts)
        });
        while !talk.is_finished() {
            unsafe {
                let mut m = std::mem::zeroed();
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let (guide, made, list, windows, counts) = talk.join().unwrap();
        println!("说明 {} 字节，窗口 {windows} 个，控件 {counts:?}", guide.1.len());
        assert!(!guide.0 && !made.0 && !list.0, "{made:?}");
        assert!(list.1.contains("测试") && list.1.contains("waiting_for_user"));
    }

    #[test]
    fn deleting_a_rule_clears_its_uses() {
        let (mut a, mut u) = (app("exceptions"), testing::ui());
        let scope = ExceptionScope::Exception(50);
        a.config.active_profile_mut().items[1].condition.scope = scope.clone();
        draw(&mut a, &mut u);
        assert!(a.rule.is_some());
        let mut ed = Editor::edit(node(14, 3), false);
        ed.node.condition.scope = scope.clone();
        a.editor = Some(ed);
        a.confirm = Some(Confirm::DeleteRule(50));
        press(&mut a, &mut u, vk::TAB, false);
        press(&mut a, &mut u, vk::ESCAPE, false);
        assert_eq!(a.config.exceptions.len(), 1);
        a.confirmed(Confirm::DeleteRule(50));
        let everywhere = ExceptionScope::Everywhere;
        assert_eq!(
            a.config.active_profile().items[1].condition.scope,
            everywhere
        );
        assert_eq!(a.editor.as_ref().unwrap().node.condition.scope, everywhere);
        assert!(a.rule.is_none());
        a.editor = None;
        a.undo();
        assert_eq!(a.config.active_profile().items[1].condition.scope, scope);
    }

    #[test]
    fn a_failure_opens_the_step_it_stopped_at() {
        let mut a = app("options");
        let n = &mut a.config.active_profile_mut().items[1];
        n.extra = vec![Default::default(); 2];
        let node = n.id;
        let f = Failure {
            node,
            title: "表单".into(),
            step: 2,
            number: 2,
            steps: 3,
            began: true,
            name: "核对".into(),
            why: "没有通过".into(),
        };
        a.failed = Some(f.clone());
        a.show_failure(&f);
        let mut u = testing::ui();
        u.acc.on = true;
        draw(&mut a, &mut u);
        assert!(a.page == Page::Actions);
        assert_eq!(a.actions.selected, Some(node));
        assert_eq!(a.inspect.as_ref().unwrap().step, 2);
        a.show_failure(&Failure { node: 9999, ..f });
        assert_eq!(a.actions.selected, Some(node), "已经删掉的不管");
    }

    #[test]
    fn picked_files_go_to_the_front_dialog() {
        let mut a = app("exceptions");
        a.rule = Some(RuleState::new(60));
        a.dialog = Some(Dialog::Rule(RuleState::new(61)));
        a.picked(Pick::RuleExe, "b.exe".into());
        a.picked(Pick::RuleExe, "B.EXE".into());
        let Some(Dialog::Rule(st)) = &a.dialog else {
            panic!()
        };
        assert_eq!(st.rule.entries.len(), 1);
        assert!(st.status.is_some());
        assert!(a.rule.as_ref().unwrap().rule.entries.is_empty());
    }

    #[test]
    fn clipboard_edits_are_saved_after_a_pause_or_on_leaving() {
        let (mut a, mut u) = (app("clipboard"), testing::ui());
        draw(&mut a, &mut u);
        click(&mut a, &mut u, pos2(400.0, 148.0));
        u.input.keys.push(KeyPress {
            ch: Some('x'),
            ..Default::default()
        });
        draw(&mut a, &mut u);
        assert_eq!(a.config.extended_clipboard[0], "x");
        assert!(a.clip_at.is_some());
        let v = a.version;
        a.go(Page::Logs);
        assert!(a.clip_at.is_none() && a.version > v);
    }

    #[test]
    fn export_then_import_round_trips_and_can_be_undone() {
        let dir = std::env::temp_dir().join(format!("dction-native-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.display().to_string();
        let mut a = app("actions");
        let wait = |a: &mut App| {
            let end = Instant::now() + Duration::from_secs(10);
            while matches!(&a.dialog, Some(Dialog::Transfer(t)) if t.busy()) {
                assert!(Instant::now() < end, "timed out");
                std::thread::sleep(Duration::from_millis(5));
                a.poll_transfer();
            }
        };
        a.open_transfer(true);
        a.picked_transfer(path.clone(), true);
        wait(&mut a);
        a.config.active_profile_mut().items.remove(1);
        assert_eq!(ids(&a), [10, 14]);
        a.open_transfer(false);
        a.picked_transfer(path, true);
        wait(&mut a);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ids(&a), [10, 13, 14]);
        a.undo();
        assert_eq!(ids(&a), [10, 14]);
    }

    #[test]
    fn flow_files_add_triggers_that_wait_for_the_user() {
        let file = std::env::temp_dir().join(format!("dction-flow-{}.dction", std::process::id()));
        // 记事本另存的文件开头可能有 BOM
        std::fs::write(&file, format!("\u{feff}{}", crate::ai::FILE_EXAMPLE)).unwrap();
        let mut a = app("actions");
        assert!(!a.config.options.allow_ai, "自己导入文件不用打开 AI 开关");
        let before = ids(&a);
        a.open_flow_import();
        a.picked_transfer(file.display().to_string(), true);
        let end = Instant::now() + Duration::from_secs(10);
        while matches!(&a.dialog, Some(Dialog::Transfer(t)) if t.busy()) {
            assert!(Instant::now() < end, "timed out");
            std::thread::sleep(Duration::from_millis(5));
            a.poll_transfer();
        }
        std::fs::remove_file(&file).unwrap();
        let now = ids(&a);
        assert_eq!(now[..before.len()], before[..], "原来的都在");
        assert_eq!(now.len(), before.len() + 1);
        let n = a.config.active_profile().items.last().unwrap().clone();
        assert!(!n.enabled && n.draft && n.extra.len() == 1);
        assert_eq!(a.actions.selected, Some(n.id));
        a.undo();
        assert_eq!(ids(&a), before);
    }

    #[test]
    fn the_flow_import_dialog_fits_and_copies_the_guide() {
        for (zh, names, copy, copied) in [
            (true, ["Dction 备份", "流程文件", "从 Key Manager 迁移", "选择文件", "导入"], "复制写法说明", "已复制"),
            (false, ["Dction backup", "Flow file", "Migrate from Key Manager", "Choose file", "Import"], "Copy the guide", "Copied"),
        ] {
            let (mut a, mut u) = (app("actions"), testing::ui());
            a.config.language = if zh { UiLanguage::Chinese } else { UiLanguage::English };
            a.open_flow_import();
            let look = |a: &mut App, u: &mut Ui| {
                let t = tree(a, u);
                let mut at: Vec<(String, Rect)> = Vec::new();
                for name in names.into_iter().chain([copy]) {
                    let n = t.nodes.iter().rev().find(|n| n.name == name);
                    let n = n.unwrap_or_else(|| panic!("没有 {name}"));
                    assert_eq!(n.rect, n.full, "{name} 被挡住一截");
                    at.push((name.into(), n.rect));
                }
                for (i, (x, p)) in at.iter().enumerate() {
                    for (y, q) in &at[i + 1..] {
                        let r = p.intersect(*q);
                        assert!(r.width() <= 0.5 || r.height() <= 0.5, "{x} 和 {y} 叠在一起：{p:?} {q:?}");
                    }
                }
                let all = at.iter().fold(at[0].1, |r, (_, p)| r.union(*p));
                assert!(all.width() <= 560.0, "超出对话框：{all:?}");
                println!("{at:?}");
            };
            look(&mut a, &mut u);
            remote(&mut a, &mut u, Role::Button, copy, Remote::Press);
            // 多了一行提示，别的不能被挤到
            look(&mut a, &mut u);
            let Some(Dialog::Transfer(st)) = &a.dialog else { panic!() };
            assert!(st.said().is_some_and(|s| s.starts_with(copied)));
        }
    }

    #[test]
    fn a_wrong_flow_file_changes_nothing() {
        use super::super::ai::add_flows;
        let mut a = app("actions");
        let before = a.config.clone();
        let good = r#"{"name":"x","steps":[{"type":"TypeText","text":"a"}]}"#;
        for (text, want) in [
            ("{", "JSON"),
            ("[]", "\"dction\""),
            (r#"{"version":2,"profiles":[]}"#, "\"dction\""),
            (r#"{"dction":2,"flows":[]}"#, "更新版本"),
            (r#"{"dction":1,"flows":[]}"#, "没有流程"),
            (r#"{"dction":1,"flows":[],"extra":1}"#, "extra"),
            (r#"{"dction":1,"flows":[GOOD,{"name":"y"}]}"#, "flows[1]: steps is missing"),
            (r#"{"dction":1,"flows":[GOOD,{"name":"y","steps":[{"type":"Nope"}]}]}"#, "flows[1]: steps[0]"),
            (r#"{"dction":1,"flows":[{"name":"y","enabled":true,"steps":[{"type":"TypeText","text":"a"}]}]}"#, "enabled"),
        ] {
            let e = add_flows(&mut a.config, text.replace("GOOD", good).as_bytes(), true);
            let e = e.err().expect(text);
            assert!(e.contains(want), "{text}: {e}");
            assert_eq!(a.config.profiles, before.profiles);
        }
        let two = format!(r#"{{"dction":1,"flows":[{good},{good}]}}"#);
        let added = add_flows(&mut a.config, two.as_bytes(), true).unwrap();
        assert!(added.count == 2 && added.has_notes, "没写触发方式要提醒");
        let new = &a.config.active_profile().items[before.active_profile().items.len()..];
        assert!(new.len() == 2 && new[0].id != new[1].id && new[0].id == added.first);
    }

    fn root(a: &App, i: usize) -> &ActionNode {
        &a.config.active_profile().items[i]
    }

    #[test]
    fn looking_at_triggers_changes_nothing() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.active_profile_mut().items[1].auto_name = true;
        for lang in [UiLanguage::Chinese, UiLanguage::English] {
            a.config.language = lang;
            for sel in [10, 11, 12, 13, 14] {
                for tab in [Tab::Trigger, Tab::Action] {
                    a.actions.selected = Some(sel);
                    draw(&mut a, &mut u);
                    a.inspect.as_mut().unwrap().tab = tab;
                    draw(&mut a, &mut u);
                }
            }
        }
        assert_eq!((a.version, a.undo.len()), (0, 0));
        assert!(a.edit_at.is_none());
    }

    #[test]
    fn inline_edits_are_written_back_and_undone_as_one() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        for k in [0x41, 0x42] {
            let ins = a.inspect.as_mut().unwrap();
            ins.ed.node.trigger.key = Some(InputKey::VirtualKey(k));
            draw(&mut a, &mut u);
        }
        let key = |a: &App| root(a, 1).trigger.key;
        assert_eq!(key(&a), Some(InputKey::VirtualKey(0x42)));
        assert!(a.edit_at.is_some());
        a.go(Page::Logs);
        assert!(a.edit_at.is_none());
        a.go(Page::Actions);
        a.undo();
        draw(&mut a, &mut u);
        assert_eq!(key(&a), None);
        assert_eq!(a.inspect.as_ref().unwrap().ed.node.trigger.key, None);
        assert!(a.undo.is_empty());
    }

    #[test]
    fn every_kind_can_be_edited_inline_in_narrow_and_wide_windows() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.actions.selected = Some(14);
        draw(&mut a, &mut u);
        a.inspect.as_mut().unwrap().tab = Tab::Action;
        for size in [(980, 600), (1800, 1000)] {
            for i in 0..ActionKind::COUNT {
                a.inspect.as_mut().unwrap().ed.switch_kind(i);
                u.frame(size, 1.0, |ui| a.render(ui)).unwrap();
                assert_eq!(root(&a, 2).kind.type_index(), i);
            }
        }
    }

    #[test]
    fn blocks_are_added_whole_and_filled_from_inside() {
        let mut a = app("actions");
        a.actions.selected = Some(13);
        a.show_action_tab();
        let kinds = |a: &App| -> Vec<usize> {
            let n = a.inspect.as_ref().unwrap().ed.node.clone();
            n.extra.iter().map(|s| s.kind.type_index()).collect()
        };
        a.act(Act::AddStep(ActionKind::default_for_index(15)));
        assert_eq!(kinds(&a).len(), 2);
        // 停在“如果”上，接着加的放进里面
        assert_eq!(a.inspect.as_ref().unwrap().step, 1);
        a.act(Act::AddStep(ActionKind::default_for_index(14)));
        a.act(Act::Step(0));
        a.act(Act::AddStep(ActionKind::default_for_index(9)));
        a.act(Act::Step(0));
        assert_eq!(kinds(&a), [15, 14, 18, 9]);
    }

    #[test]
    fn picking_an_action_replaces_or_adds() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.actions.selected = Some(13);
        a.show_action_tab();
        remote(&mut a, &mut u, Role::Button, "再加一个动作", Remote::Press);
        remote(&mut a, &mut u, Role::Edit, "搜索动作", Remote::Text("左半屏".into()));
        press(&mut a, &mut u, vk::RETURN, false);
        assert!(a.dialog.is_none());
        let n = root(&a, 1);
        assert_eq!((n.extra.len(), n.extra[0].kind.type_index()), (1, 10));
        assert!(!n.extra[0].kind.is_incomplete());
        // 换成“如果”时自动配上“结束”，换走时一起拿掉
        remote(&mut a, &mut u, Role::Combo, "动作类型", Remote::Press);
        remote(&mut a, &mut u, Role::ListItem, "如果", Remote::Press);
        draw(&mut a, &mut u);
        assert_eq!(root(&a, 1).extra.len(), 2);
        assert_eq!(blocks(root(&a, 1)).loose, 0);
        remote(&mut a, &mut u, Role::Combo, "动作类型", Remote::Press);
        remote(&mut a, &mut u, Role::ListItem, "打开网页", Remote::Press);
        draw(&mut a, &mut u);
        let kinds: Vec<_> = root(&a, 1).extra.iter().map(|s| s.kind.type_index()).collect();
        assert_eq!(kinds, [7]);
    }

    /// 选取的结果填进正在编辑的那一步；只要窗口的不带控件。
    #[test]
    fn a_picked_control_lands_in_the_open_step() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.actions.selected = Some(13);
        a.show_action_tab();
        let hit = UiTarget {
            app: "chrome.exe".into(),
            name: "下载".into(),
            role: 50000,
            ..Default::default()
        };
        a.act(Act::AddStep(ActionKind::default_for_index(19)));
        draw(&mut a, &mut u);
        assert!(root(&a, 1).extra[0].kind.is_incomplete());
        a.picked_target(hit.clone());
        draw(&mut a, &mut u);
        let kind = &root(&a, 1).extra[0].kind;
        assert!(!kind.is_incomplete());
        assert_eq!(kind.auto_name(&[], true), "点击 “下载”按钮");
        a.act(Act::AddStep(ActionKind::default_for_index(23)));
        a.picked_target(hit.clone());
        draw(&mut a, &mut u);
        let ActionKind::ActivateWindow { target, .. } = &root(&a, 1).extra[1].kind else {
            panic!()
        };
        assert_eq!((target.app.as_str(), target.name.as_str(), target.role), ("chrome.exe", "", 0));
        // 不需要控件的动作不受影响，预览里也不会真的去选
        a.act(Act::AddStep(ActionKind::default_for_index(7)));
        a.picked_target(hit);
        a.pick_target(true);
        assert!(a.picking.is_none() && a.cmds.is_empty());
    }

    #[test]
    fn picking_always_says_how_it_ended() {
        use crate::picker::Picked;
        let mut a = app("actions");
        for (end, want) in [(Some(Picked::Cancelled), "取消"), (Some(Picked::Late), "两分钟"), (None, "出错")] {
            let (tx, rx) = std::sync::mpsc::channel();
            a.config.language = UiLanguage::Chinese;
            a.picking = Some(rx);
            a.poll_target();
            assert!(a.picking.is_some(), "还没选完不该收场");
            if let Some(e) = end {
                tx.send(e).unwrap();
            }
            drop(tx);
            a.poll_target();
            assert!(a.picking.is_none() && a.toasts.last().unwrap().text.contains(want));
        }
    }

    /// 几步一起剪下来，粘贴到另一个触发器。
    #[test]
    fn steps_move_between_triggers() {
        use super::super::actions::Many;
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        for i in [7, 6] {
            a.act(Act::AddStep(ActionKind::default_for_index(i)));
            draw(&mut a, &mut u);
        }
        let kinds = |a: &App, i| root(a, i).extra.iter().map(|s| s.kind.type_index()).collect::<Vec<_>>();
        assert_eq!(kinds(&a, 1), [7, 6]);
        assert_eq!(a.click_step(1, false, false), Some(1));
        a.act(Act::Step(1));
        assert_eq!(a.click_step(2, true, false), Some(2));
        a.act(Act::Step(2));
        assert_eq!(a.picked_steps(), [1, 2]);
        // 再点一次去掉；Shift 从上次点的地方连选
        // （打开着的那步被去掉时，换成还选着的）
        let next = a.click_step(2, true, false).unwrap();
        a.act(Act::Step(next));
        assert_eq!(a.picked_steps(), [1]);
        a.click_step(0, false, true);
        assert_eq!(a.picked_steps(), [0, 1, 2]);
        a.act(Act::Steps(vec![1, 2], Many::On(false)));
        draw(&mut a, &mut u);
        assert!(root(&a, 1).extra.iter().all(|s| s.disabled));
        a.click_step(1, false, false);
        a.click_step(2, true, false);
        let kept = root(&a, 1).id;
        press(&mut a, &mut u, b'X' as u16, true);
        draw(&mut a, &mut u);
        assert!(root(&a, 1).extra.is_empty() && root(&a, 1).id == kept);
        let other = a.config.active_profile().items[0].id;
        let before = root(&a, 0).extra.len();
        a.act(Act::Select(other));
        draw(&mut a, &mut u);
        a.act(Act::Steps(vec![0], Many::Paste));
        draw(&mut a, &mut u);
        assert_eq!(kinds(&a, 0)[..2], [7, 6]);
        assert_eq!(root(&a, 0).extra.len(), before + 2);
        assert_eq!(a.picked_steps(), [1, 2], "刚粘贴的留着选中");
    }

    /// 用鼠标点：Ctrl 加选，右键打开的菜单管着所有选中的步骤。
    #[test]
    fn the_mouse_picks_steps_and_opens_their_menu() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        for i in [7, 6, 4] {
            a.act(Act::AddStep(ActionKind::default_for_index(i)));
            draw(&mut a, &mut u);
        }
        let row = |a: &mut App, u: &mut Ui, name: &str| {
            let t = tree(a, u);
            let n = t.nodes.iter().find(|n| n.role == Role::ListItem && n.rect.min.x > 400.0 && n.name.contains(name));
            let r = n.unwrap_or_else(|| panic!("没有 {name}")).rect;
            pos2(r.min.x + 40.0, r.center().y)
        };
        let at = row(&mut a, &mut u, "打开网页");
        click(&mut a, &mut u, at);
        assert_eq!(a.picked_steps(), [1]);
        let at = row(&mut a, &mut u, "模拟输入文本");
        u.input.ctrl = true;
        click(&mut a, &mut u, at);
        u.input.ctrl = false;
        draw(&mut a, &mut u);
        assert_eq!(a.picked_steps(), [1, 3]);
        u.input.mouse = Some(at);
        u.input.right = true;
        draw(&mut a, &mut u);
        u.input.right = false;
        draw(&mut a, &mut u);
        assert_eq!(a.picked_steps(), [1, 3], "在选中的上面点右键不该丢掉选择");
        remote(&mut a, &mut u, Role::MenuItem, "删除", Remote::Press);
        draw(&mut a, &mut u);
        let left: Vec<_> = root(&a, 1).extra.iter().map(|s| s.kind.type_index()).collect();
        assert_eq!(left, [6]);
    }

    /// 选几步编成一组，改名，再取消；都能撤销。
    #[test]
    fn steps_can_be_grouped_and_released() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        for i in [7, 4, 7] {
            a.act(Act::AddStep(ActionKind::default_for_index(i)));
            draw(&mut a, &mut u);
        }
        let kinds = |a: &App| root(a, 1).extra.iter().map(|s| s.kind.type_index()).collect::<Vec<_>>();
        a.act(Act::Step(1));
        let step = a.click_step(2, false, true).unwrap();
        a.act(Act::Step(step));
        press(&mut a, &mut u, b'G' as u16, true);
        draw(&mut a, &mut u);
        assert_eq!(kinds(&a), [26, 7, 4, 18, 7]);
        assert_eq!(a.inspect.as_ref().unwrap().step, 1, "停在编组上，好起名字");
        remote(&mut a, &mut u, Role::Edit, "编组名称", Remote::Text("填地址".into()));
        a.flush_edits();
        assert_eq!(root(&a, 1).extra[0].kind.auto_name(&[], true), "填地址");
        // 全部收起，再全部展开
        remote(&mut a, &mut u, Role::Button, "全部收起", Remote::Press);
        draw(&mut a, &mut u);
        assert!(root(&a, 1).extra[0].folded);
        remote(&mut a, &mut u, Role::Button, "全部展开", Remote::Press);
        draw(&mut a, &mut u);
        assert!(!root(&a, 1).extra[0].folded);
        a.act(Act::Steps(vec![1, 2, 3, 4], super::super::actions::Many::Ungroup));
        draw(&mut a, &mut u);
        assert_eq!(kinds(&a), [7, 4, 7]);
        a.undo();
        assert_eq!(kinds(&a), [26, 7, 4, 18, 7]);
    }

    /// 拖动两栏之间：只有这两栏变，窗口变大后比例不变，双击还原。
    #[test]
    fn columns_can_be_resized() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        draw(&mut a, &mut u);
        let cols = |a: &mut App, u: &mut Ui| {
            let t = tree(a, u);
            ["应用", "触发器", "依次执行的动作", "配置"]
                .map(|n| t.nodes.iter().find(|x| x.role == Role::Group && x.name == n).unwrap().rect)
        };
        let was = cols(&mut a, &mut u);
        let grip = pos2(was[1].max.x + 4.0, was[1].center().y);
        u.input.mouse = Some(grip);
        (u.input.down, u.input.pressed, u.input.clicks) = (true, true, 1);
        draw(&mut a, &mut u);
        u.input.mouse = Some(grip - vec2(30.0, 0.0));
        u.input.down = true;
        draw(&mut a, &mut u);
        u.input.mouse = Some(grip - vec2(30.0, 0.0));
        u.input.released = true;
        draw(&mut a, &mut u);
        let now = cols(&mut a, &mut u);
        assert!((now[1].width() - was[1].width() + 30.0).abs() < 1.0, "{was:?} {now:?}");
        assert!((now[2].width() - was[2].width() - 30.0).abs() < 1.0);
        assert_eq!((now[0], now[3]), (was[0], was[3]));
        a.state.columns = Some([0.0, 0.0, 0.0, 1.0]);
        let tight = cols(&mut a, &mut u);
        assert!(tight.iter().all(|r| r.width() >= 139.0), "再怎么拖也留得下");
        a.state.columns = None;
        assert_eq!(cols(&mut a, &mut u), was);
    }

    /// “如果”收起来以后里面的看不见；要看里面的某一步会自己展开。
    #[test]
    fn blocks_fold_and_open_again() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        for i in [15, 7] {
            a.act(Act::AddStep(ActionKind::default_for_index(i)));
            draw(&mut a, &mut u);
        }
        let rows = |a: &mut App, u: &mut Ui| {
            let t = tree(a, u);
            let row = |n: &&super::super::access::Node| n.role == Role::ListItem && n.rect.min.x > 400.0;
            t.nodes.iter().filter(row).count()
        };
        // 第一个动作、如果、打开网页、结束
        assert_eq!(rows(&mut a, &mut u), 4);
        let undos = a.undo.len();
        remote(&mut a, &mut u, Role::Button, "收起", Remote::Press);
        draw(&mut a, &mut u);
        assert_eq!(rows(&mut a, &mut u), 2);
        assert!(root(&a, 1).extra[0].folded);
        assert_eq!(a.inspect.as_ref().unwrap().step, 1, "正打开的一步收进去了，停在外面");
        assert_eq!(a.undo.len(), undos, "收起不占撤销");
        a.show_step(2);
        draw(&mut a, &mut u);
        assert_eq!(rows(&mut a, &mut u), 4);
    }

    #[test]
    fn f9_sets_a_breakpoint_on_the_chosen_steps() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        for i in [15, 7] {
            a.act(Act::AddStep(ActionKind::default_for_index(i)));
            draw(&mut a, &mut u);
        }
        for (k, ctrl) in [(0, false), (1, true)] {
            let step = a.click_step(k, ctrl, false).unwrap();
            a.act(Act::Step(step));
        }
        press(&mut a, &mut u, 0x78, false);
        draw(&mut a, &mut u);
        let n = root(&a, 1);
        let marks: Vec<_> = n.extra.iter().map(|s| s.pause).collect();
        // “结束”不会停，标上也没有意义
        assert_eq!((n.pause, marks), (true, vec![true, true, false]));
        press(&mut a, &mut u, 0x78, false);
        draw(&mut a, &mut u);
        assert!(!root(&a, 1).pause && root(&a, 1).extra.iter().all(|s| !s.pause));
    }

    #[test]
    fn a_renamed_parameter_keeps_working() {
        let (mut a, mut u) = (app("params"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.config.profiles[0].items[1].kind = ActionKind::TypeText { text: "寄到 %km_var{地址}".into() };
        assert_eq!(a.try_param(None, "地址", "东京"), Ok(0));
        assert!(a.try_param(None, "地址", "重名").is_err());
        assert_eq!(a.param_uses("地址"), 1);
        assert_eq!(a.try_param(Some("地址"), "收货地址", "大阪"), Ok(1));
        assert_eq!((a.param_uses("收货地址"), a.config.params.len()), (1, 1));
        // 有动作在用，删之前要确认
        remote(&mut a, &mut u, Role::Button, "删除", Remote::Press);
        assert!(matches!(a.confirm, Some(Confirm::DeleteParam(_))));
        a.confirm = None;
        a.delete_param("收货地址");
        assert!(a.config.params.is_empty());
        a.undo();
        assert_eq!(a.config.params[0].value, "大阪");
    }

    #[test]
    fn replacing_and_restoring_can_be_undone() {
        use super::super::versions::Versions;
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        let text = |t: &str| ActionKind::TypeText { text: t.into() };
        a.config.profiles[0].items[1].kind = text("旧的地址");
        let old = a.config.clone();
        a.open_replace();
        draw(&mut a, &mut u);
        remote(&mut a, &mut u, Role::Edit, "查找", Remote::Text("旧的".into()));
        remote(&mut a, &mut u, Role::Edit, "替换为", Remote::Text("新的".into()));
        draw(&mut a, &mut u);
        remote(&mut a, &mut u, Role::Button, "替换 1 处", Remote::Press);
        assert!(a.dialog.is_none());
        assert_eq!(root(&a, 1).kind, text("新的地址"));
        let v = crate::history::Version::sample(old, "改之前", 30);
        a.dialog = Some(Dialog::Versions(Versions::new(vec![v])));
        draw(&mut a, &mut u);
        draw(&mut a, &mut u);
        remote(&mut a, &mut u, Role::Button, "恢复这个版本", Remote::Press);
        assert!(a.dialog.is_none());
        assert_eq!(root(&a, 1).kind, text("旧的地址"));
        a.undo();
        assert_eq!(root(&a, 1).kind, text("新的地址"));
    }

    #[test]
    fn deleting_a_block_can_be_undone_alone() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        for i in [15, 7] {
            a.act(Act::AddStep(ActionKind::default_for_index(i)));
            draw(&mut a, &mut u);
        }
        assert_eq!(root(&a, 1).extra.len(), 3);
        a.act(Act::DeleteStep(1));
        draw(&mut a, &mut u);
        assert!(root(&a, 1).extra.is_empty());
        assert!(a.toasts.iter().any(|t| t.undo));
        a.undo();
        draw(&mut a, &mut u);
        assert_eq!(root(&a, 1).extra.len(), 3);
    }

    #[test]
    fn steps_follow_the_mouse() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        for i in [15, 7] {
            a.act(Act::AddStep(ActionKind::default_for_index(i)));
            draw(&mut a, &mut u);
        }
        let t = tree(&mut a, &mut u);
        let group = t.nodes.iter().find(|n| n.name == "依次执行的动作").unwrap().rect;
        let row = |k: f32| pos2(group.center().x - 20.0, group.min.y + 44.0 + 54.0 * k);
        // 把第一步拖到最后
        u.input.mouse = Some(row(0.5));
        (u.input.down, u.input.pressed) = (true, true);
        draw(&mut a, &mut u);
        for k in [1.0, 2.0, 3.9] {
            u.input.mouse = Some(row(k));
            draw(&mut a, &mut u);
        }
        (u.input.down, u.input.released) = (false, true);
        draw(&mut a, &mut u);
        draw(&mut a, &mut u);
        let n = root(&a, 1);
        let mut kinds = vec![n.kind.type_index()];
        kinds.extend(n.extra.iter().map(|s| s.kind.type_index()));
        assert_eq!(kinds, [15, 7, 18, 5]);
    }

    #[test]
    fn unused_conditions_stay_folded() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.config.language = UiLanguage::Chinese;
        a.actions.selected = Some(13);
        a.show_trigger_tab(false);
        let has = |a: &mut App, u: &mut Ui, s: &str| tree(a, u).nodes.iter().any(|n| n.name == s);
        assert!(!has(&mut a, &mut u, "Caps Lock"));
        remote(&mut a, &mut u, Role::Button, "生效条件", Remote::Press);
        assert!(has(&mut a, &mut u, "Caps Lock"));
        // 顶层触发器的应用由左边一栏决定
        assert!(!has(&mut a, &mut u, "生效范围"));
    }

    #[test]
    fn trigger_types_keep_what_was_filled_in() {
        use crate::model::Special;
        let mut ed = Editor::edit(node(13, 4), false);
        let key = ed.node.trigger.clone();
        ed.switch_way(4);
        assert!(ed.node.trigger.key.is_none());
        ed.node.trigger.special = Some(Special::Typed { text: ";a".into() });
        ed.switch_way(1);
        ed.switch_way(4);
        assert!(matches!(&ed.node.trigger.special, Some(Special::Typed { text }) if text == ";a"));
        ed.switch_way(0);
        assert_eq!(ed.node.trigger, key);
    }

    #[test]
    fn every_trigger_type_draws_in_both_languages() {
        for zh in [true, false] {
            for i in 0..super::super::editor::WAYS {
                let mut a = app("actions");
                a.config.language = if zh { UiLanguage::Chinese } else { UiLanguage::English };
                let mut n = node(13, 4);
                if i > 0 {
                    n.trigger = Default::default();
                    n.trigger.special = super::super::editor::new_special(i);
                }
                n.condition.variable = Some(Default::default());
                a.config.active_profile_mut().items = vec![n];
                a.actions.selected = Some(13);
                a.show_trigger_tab(false);
                let mut u = testing::ui();
                for _ in 0..3 {
                    draw(&mut a, &mut u);
                }
            }
        }
    }

    #[test]
    fn steps_can_be_added_moved_and_removed() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        let mut go = |a: &mut App, act| {
            a.act(act);
            draw(a, &mut u);
            let n = root(a, 1);
            let mut v = vec![n.kind.type_index()];
            v.extend(n.extra.iter().map(|s| s.kind.type_index()));
            (v, a.inspect.as_ref().unwrap().step)
        };
        assert_eq!(go(&mut a, Act::AddStep(ActionKind::default_for_index(7))), (vec![5, 7], 1));
        assert_eq!(go(&mut a, Act::AddStep(ActionKind::default_for_index(10))), (vec![5, 7, 10], 2));
        assert_eq!(go(&mut a, Act::MoveStep(2, 1)), (vec![5, 10, 7], 1));
        assert_eq!(go(&mut a, Act::MoveStep(1, 0)), (vec![10, 5, 7], 0));
        assert_eq!(go(&mut a, Act::DeleteStep(0)), (vec![5, 7], 0));
        assert_eq!(go(&mut a, Act::StepOn(1, false)), (vec![5, 7], 0));
        assert!(root(&a, 1).extra[0].disabled);
        assert_eq!(go(&mut a, Act::Step(1)), (vec![5, 7], 1));
        // 编辑的是第二步，主动作不受影响
        a.inspect.as_mut().unwrap().ed.switch_kind(4);
        assert_eq!(go(&mut a, Act::Step(1)), (vec![5, 4], 1));
    }

    #[test]
    fn new_triggers_land_in_the_selected_app() {
        use super::super::actions::{Act, New};
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.act(Act::App(Some(50)));
        draw(&mut a, &mut u);
        assert!(a.actions.selected.is_none() && a.inspect.is_none());
        a.act(Act::New(None, New::Gesture));
        draw(&mut a, &mut u);
        let n = root(&a, 3).clone();
        assert_eq!(n.condition.scope, ExceptionScope::Exception(50));
        assert_eq!(n.trigger.gesture.len(), 1);
        assert_eq!(a.actions.selected, Some(n.id));
        // 挪到“所有应用”后跟过去看
        a.act(Act::Rescope(n.id, None));
        draw(&mut a, &mut u);
        assert_eq!((a.actions.app, a.actions.selected), (None, Some(n.id)));
        assert_eq!(root(&a, 3).condition.scope, ExceptionScope::Everywhere);
    }

    #[test]
    fn taking_the_left_button_is_switched_off_first() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        a.actions.selected = Some(13);
        draw(&mut a, &mut u);
        assert!(root(&a, 1).enabled);
        let ins = a.inspect.as_mut().unwrap();
        ins.ed.node.trigger.key = Some(InputKey::MouseLeft);
        draw(&mut a, &mut u);
        assert!(!root(&a, 1).enabled);
    }

    #[test]
    fn unpacking_a_menu_keeps_each_child_once() {
        let (mut a, mut u) = (app("actions"), testing::ui());
        draw(&mut a, &mut u);
        a.inspect.as_mut().unwrap().ed.switch_kind(7);
        draw(&mut a, &mut u);
        assert_eq!(ids(&a), [10, 11, 12, 13, 14]);
        assert!(root(&a, 0).children.is_empty());
        a.undo();
        assert_eq!(ids(&a), [10, 13, 14]);
    }

    #[test]
    fn switching_channel_drops_the_other_channels_result() {
        let mut a = app("options");
        a.inert = true;
        a.prefs.update_channel = UpdateChannel::Beta;
        let (tx, rx) = std::sync::mpsc::channel();
        a.updates.checking = true;
        a.updates.check_rx = Some(rx);
        a.set_update_channel(UpdateChannel::Stable);
        assert!(tx.send(Ok(CheckOutcome::UpToDate)).is_err());
        assert!(!a.updates.checking && a.updates.available.is_none());

        // 下载途中不换
        a.updates.downloading = true;
        a.set_update_channel(UpdateChannel::Beta);
        assert_eq!(a.prefs.update_channel, UpdateChannel::Stable);
    }
}
