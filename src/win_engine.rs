//! Key Manager 引擎层：全局低级钩子、触发匹配、动作派发与执行。
//!
//! 设计要点（对应 2026-12-23 审计的引擎条目）：
//! - 钩子回调只做查表 + 入队：配置在 `sync_config` 时预构建为
//!   `Arc<ConfigSnapshot>`（触发键索引 `HashMap<InputKey, Vec<候选>>`），
//!   回调不深拷贝 profile、不持状态大锁做重活；前台窗口信息按 hwnd 缓存，
//!   窗口不变不重复 OpenProcess。
//! - 动作与按键回放走同一条串行派发队列（有界、去抖、每动作独立 stop
//!   标志）；回放期间有短暂“门控”，后续物理按键排队等待，保证顺序不被
//!   超车（门控有超时上限，队列卡住时不会冻结输入）。
//! - 钩子线程带 50ms 定时器：长按阈值判定、二次按键超时回放、按键状态
//!   对账（GetAsyncKeyState 自愈漏 keyup）、摘钩探针检测与自动重装。
//! - 合成输入批量 SendInput 并检查插入数；组合键发送前抬起用户物理
//!   按住的非目标修饰键，发送后按重新采样的物理状态恢复。

use crate::ask::{self, Question};
use crate::flow::{self, say, Next, Walk};
use crate::gesture::{Dir, Recognizer};
use crate::keys::{extended_matches, InputKey, ModifierFlags};
use crate::logs;
use crate::model::{
    ActionKind, ActionNode, AppConfig, AppOptions, AskHow, ConditionSpec, CornerAnchor, CursorMoveMode,
    ExceptionEntry, ExceptionMode, ExceptionScope, ExtClipboardOp, ImageFormatKind, KmControlKind,
    MenuPosition, PasteFormat, ScreenModeCondition, ScreenshotSource, ScriptOutput, SequenceStep,
    Special, Subject, SysCommandKind, Test, TriState, UiLanguage, UiTarget, UserModifier, KB_REPEAT_CAP, KB_REPEAT_RESET,
    MOUSE_TACT_DURATION_MS,
};
use crate::remote::{Call, Reply, Request};
use crate::script::{self, End, Script};
use crate::templates::{
    expand_templates, expand_to_tokens, expand_with_secrets, needs_clipboard_text,
    needs_selected_text, secrets_in, TypeToken,
};
use crate::triggers::{CornerWatch, TapWatch, Typed};
use std::collections::{HashMap, HashSet, VecDeque};
#[cfg(windows)]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

/// dwExtraInfo 哨兵常量：
/// - 0xFE99: 内部合成事件，钩子无条件放行（不参与匹配/录制）
/// - 0xFE98: 短按/超时回放的原按键，放行且不进长按/二次匹配
/// - 0xFE95: 直接全局替换输出，放行且跳过直接替换表防止死循环
/// - 0xFE94: 摘钩探针事件，钩子吞掉（探针被看到 = 钩子还活着）
pub const INJECTED_EXTRA_INFO: usize = 0xFE99;
const REPLAY_EXTRA_INFO: usize = 0xFE98;
/// 吞掉的按键最多按这么久；再久就当作漏掉了松开（长按上限为 5 秒）。
const SWALLOWED_MAX_MS: u64 = 10_000;
/// 按下后这么久还没开始画，就当作普通的按住。
const GESTURE_IDLE_MS: u64 = 450;
const DIRECT_REMAP_EXTRA_INFO: usize = 0xFE95;
#[cfg_attr(not(windows), allow(dead_code))]
#[cfg(not(test))]
const PROBE_EXTRA_INFO: usize = 0xFE94;
/// 测试另用一个值，免得与正在运行的 Dction 互相吞掉探针。
#[cfg(test)]
const PROBE_EXTRA_INFO: usize = 0xFE84;

/// 二次按键第一键等待超时：超时回放第一键，不让按键凭空消失。
const SECOND_PRESS_TIMEOUT_MS: u64 = 350;
/// 录制步骤上限，防止长录制无限吃内存。
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_RECORDED_STEPS: usize = 5000;
/// UI 事件队列上限。
const MAX_UI_EVENTS: usize = 256;
/// 日志队列上限。
const MAX_RECENT_LOGS: usize = 80;
/// 派发队列中动作任务上限（回放/门控任务另计）。
const MAX_QUEUED_ACTIONS: usize = 128;
/// 回放门控最长持续时间：队列被长动作堵住时到期自动放行，避免冻结输入。
const REPLAY_GATE_MAX_MS: u64 = 1000;
/// 捕获模式自动取消超时（对话框异常关闭时不让后续按键一直被吞）。
#[cfg_attr(not(windows), allow(dead_code))]
const CAPTURE_TIMEOUT_MS: u64 = 60_000;
/// 动作树递归深度上限（坏配置深嵌套不栈溢出）。
const MAX_TREE_DEPTH: usize = 64;

// ---------------------------------------------------------------------------
// 对外类型（接口契约：保持既有 pub 类型名与字段）
// ---------------------------------------------------------------------------

/// 当前运行的窗口信息（供例外规则选择器使用）
#[derive(Debug, Clone)]
pub struct RunningWindowInfo {
    pub title: String,
    pub exe_path: String,
}

/// 捕获模式结果（供 UI 按钮绑定按键/鼠标）
#[derive(Debug, Clone)]
pub struct CapturedInput {
    pub key: InputKey,
    pub modifiers: ModifierFlags,
    pub extended: bool,
}

/// 宏录制配置
#[derive(Debug, Clone, Default)]
pub struct RecordSettings {
    pub active: bool,
    pub pass_through: bool,
    pub record_delays: bool,
    pub record_mouse: bool,
    pub record_cursor_mode: Option<CursorMoveMode>,
}

/// 待显示的弹出菜单请求（由钩子或测试运行触发，由主界面渲染弹出菜单）
#[derive(Debug, Clone)]
pub struct PendingPopupMenu {
    pub title: String,
    pub items: Vec<ActionNode>,
    pub screen_pos: (i32, i32),
    pub focus_menu: bool,
}

/// 引擎通知 UI 的同步指令（如通过快捷键暂停/切换配置/更新扩展剪贴板）
#[derive(Debug, Clone)]
pub enum EngineUiEvent {
    SetPaused(bool),
    SelectProfileIdx(usize),
    UpdateClipboardSlot { slot: usize, content: String },
    OpenPopupMenu(PendingPopupMenu),
    /// 动作执行到一半，要用户回答
    Ask(crate::ask::Question),
    /// 一串动作没做完就停下了
    Failed(Failure),
    Log(String),
}

/// 停在哪一步、为什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub node: u64,
    /// 触发器的名称
    pub title: String,
    /// 从 0 数起，连“结束”这类也算
    pub step: usize,
    /// 给用户看的第几步
    pub number: usize,
    /// 假表示动手之前就发现缺东西，一步也没做
    pub began: bool,
    pub steps: usize,
    /// 这一步的名称
    pub name: String,
    pub why: String,
}

/// 运行时共享引擎状态
pub struct EngineState {
    pub config: AppConfig,
    pub hook_active: bool,
    pub hook_error: Option<String>,
    pub capture_mode: bool,
    pub captured_input: Option<CapturedInput>,
    pub record_settings: RecordSettings,
    pub recorded_steps: Vec<SequenceStep>,
    pub last_record_time: Option<Instant>,
    pub last_record_cursor: Option<(i32, i32)>,
    pub ui_events: VecDeque<EngineUiEvent>,
    pub recent_logs: VecDeque<String>,
    pub last_hidden_hwnd: isize,
    pub all_minimized: bool,
    /// 正在执行哪个触发器的第几步
    pub progress: Option<(u64, usize)>,
    ui_wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl EngineState {
    pub fn new(config: AppConfig) -> Self {
        flow::speak(config.language);
        Self {
            config,
            hook_active: false,
            hook_error: None,
            capture_mode: false,
            captured_input: None,
            record_settings: RecordSettings::default(),
            recorded_steps: Vec::new(),
            last_record_time: None,
            last_record_cursor: None,
            ui_events: VecDeque::new(),
            recent_logs: VecDeque::new(),
            last_hidden_hwnd: 0,
            all_minimized: false,
            progress: None,
            ui_wake: None,
        }
    }

    pub fn set_ui_wake(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.ui_wake = Some(cb);
    }

    fn notify_ui(&self) {
        if let Some(cb) = &self.ui_wake {
            cb();
        }
    }

    /// 入队 UI 事件并保持上限：满时优先丢弃最旧的 Log 事件，
    /// 其次丢弃最旧事件，绝不无限增长。
    pub fn push_ui_event(&mut self, ev: EngineUiEvent) {
        while self.ui_events.len() >= MAX_UI_EVENTS {
            if let Some(pos) = self
                .ui_events
                .iter()
                .position(|e| matches!(e, EngineUiEvent::Log(_)))
            {
                self.ui_events.remove(pos);
            } else {
                self.ui_events.pop_front();
            }
        }
        self.ui_events.push_back(ev);
        self.notify_ui();
    }

    pub fn push_log(&mut self, msg: String) {
        self.push_line(logs::Level::Info, msg);
    }

    pub fn push_line(&mut self, level: logs::Level, msg: String) {
        logs::add(level, "引擎", without_seen(&msg));
        let ts = chrono::Local::now().format("%H:%M:%S");
        let line = format!("[{ts}] {msg}");
        self.recent_logs.push_front(line.clone());
        while self.recent_logs.len() > MAX_RECENT_LOGS {
            self.recent_logs.pop_back();
        }
        self.push_ui_event(EngineUiEvent::Log(line));
    }
}

// ---------------------------------------------------------------------------
// 纯逻辑：长按 / 二次按键状态机、条件匹配（不依赖 Windows API，可单测）
// ---------------------------------------------------------------------------

/// 键盘长按 tacts → 时间阈值换算。
/// 原版按系统自动重复计数判定（count == tacts），但自动重复可被用户
/// 关闭/改速，单靠计数会永不触发或触发时机漂移。这里双路判定：
/// 重复计数达到 tacts **或** 按下时长达到阈值，任一先到即触发。
/// 阈值取 350ms 起步、每拍 +50ms（tacts=1→350ms，2→400ms，10→800ms），
/// 与鼠标 tacts*100ms 的手感量级一致且不依赖系统重复设置。
pub fn kb_hold_threshold_ms(tacts: u32) -> u64 {
    let t = tacts.clamp(1, 50) as u64;
    (350 + (t - 1) * 50).min(3000)
}

/// 鼠标长按 tacts → 时间阈值（原版 tacts * 100ms）。
pub fn mouse_hold_threshold_ms(tacts: u32) -> u64 {
    (tacts.clamp(1, 50) as u64) * MOUSE_TACT_DURATION_MS
}

/// 长按松开时的处置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldRelease {
    /// 未达阈值：回放原始按键（短按语义）
    Replay,
    /// 松开瞬间已达阈值但定时器还没跑到：现在触发动作
    Fire,
    /// 已在按住期间触发过：只吞掉 keyup
    Suppress,
}

/// 长按状态机（键盘/鼠标共用，时间以毫秒单调时钟注入，便于单测）。
#[derive(Debug, Clone)]
pub struct LongPressMachine {
    pub is_mouse: bool,
    pub tacts: u32,
    pub down_ms: u64,
    pub fired: bool,
    pub repeat_count: u32,
}

impl LongPressMachine {
    pub fn new(is_mouse: bool, tacts: u32, down_ms: u64) -> Self {
        Self {
            is_mouse,
            tacts: tacts.clamp(1, 50),
            down_ms,
            fired: false,
            repeat_count: 0,
        }
    }

    pub fn threshold_ms(&self) -> u64 {
        if self.is_mouse {
            mouse_hold_threshold_ms(self.tacts)
        } else {
            kb_hold_threshold_ms(self.tacts)
        }
    }

    fn elapsed(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.down_ms)
    }

    /// 自动重复事件（仅键盘）。返回 true 表示此刻应触发动作。
    pub fn on_repeat(&mut self, now_ms: u64) -> bool {
        self.repeat_count = self.repeat_count.saturating_add(1);
        if self.repeat_count > KB_REPEAT_CAP {
            self.repeat_count = KB_REPEAT_RESET;
        }
        if !self.fired
            && (self.repeat_count >= self.tacts || self.elapsed(now_ms) >= self.threshold_ms())
        {
            self.fired = true;
            return true;
        }
        false
    }

    /// 还没触发时，到阈值的时刻。
    pub fn due_ms(&self) -> Option<u64> {
        (!self.fired).then(|| self.down_ms + self.threshold_ms())
    }

    /// 定时检查（鼠标长按在按住期间到阈值即触发，不等松开）。
    pub fn on_tick(&mut self, now_ms: u64) -> bool {
        if !self.fired && self.elapsed(now_ms) >= self.threshold_ms() {
            self.fired = true;
            return true;
        }
        false
    }

    /// 松开判定。
    pub fn on_up(&mut self, now_ms: u64) -> HoldRelease {
        if self.fired {
            HoldRelease::Suppress
        } else if self.elapsed(now_ms) >= self.threshold_ms()
            || (!self.is_mouse && self.repeat_count >= self.tacts)
        {
            self.fired = true;
            HoldRelease::Fire
        } else {
            HoldRelease::Replay
        }
    }
}

/// 二次按键下一输入的处置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecondOutcome {
    /// 无待定第一键，或该输入不应消费待定（修饰键/自动重复）
    Ignore,
    /// 命中第二键：触发动作
    Fire,
    /// 不是第二键：回放第一键，然后正常处理当前输入
    ReplayFirstAndProcess,
}

/// 二次按键状态机：第一键被吞后等待第二键，超时回放。
/// 自动重复事件不算第二击（只认真实 keydown 边沿），修饰键不消费待定。
#[derive(Debug, Clone)]
pub struct SecondPressMachine {
    pub first_key: Option<InputKey>,
    pub deadline_ms: u64,
    pub timeout_ms: u64,
}

impl Default for SecondPressMachine {
    fn default() -> Self {
        Self::new(SECOND_PRESS_TIMEOUT_MS)
    }
}

impl SecondPressMachine {
    pub fn new(timeout_ms: u64) -> Self {
        Self {
            first_key: None,
            deadline_ms: 0,
            timeout_ms,
        }
    }

    pub fn start(&mut self, first_key: InputKey, now_ms: u64) {
        self.first_key = Some(first_key);
        self.deadline_ms = now_ms.saturating_add(self.timeout_ms);
    }

    pub fn is_active(&self) -> bool {
        self.first_key.is_some()
    }

    #[allow(dead_code)]
    pub fn clear(&mut self) -> Option<InputKey> {
        self.first_key.take()
    }

    /// 定时检查：超时返回被吞的第一键（调用方负责回放）。
    pub fn on_tick(&mut self, now_ms: u64) -> Option<InputKey> {
        if self.first_key.is_some() && now_ms >= self.deadline_ms {
            return self.first_key.take();
        }
        None
    }

    /// 下一个 keydown 边沿到来时的判定。
    pub fn on_next_key(
        &mut self,
        key: InputKey,
        is_modifier: bool,
        is_repeat: bool,
        second_keys: &[InputKey],
    ) -> SecondOutcome {
        if self.first_key.is_none() || is_modifier || is_repeat {
            return SecondOutcome::Ignore;
        }
        if second_keys.contains(&key) {
            self.first_key = None;
            SecondOutcome::Fire
        } else {
            self.first_key = None;
            SecondOutcome::ReplayFirstAndProcess
        }
    }
}

/// 前台窗口信息（条件匹配的纯输入；hwnd==0 表示无前台窗口）。
#[derive(Debug, Clone, Default)]
pub struct ForegroundInfo {
    pub hwnd: isize,
    pub title: String,
    pub exe_path: String,
    pub is_fullscreen: bool,
    pub keyboard_layout: String,
}

fn normalize_path_lower(p: &str) -> String {
    let mut s = p.trim().replace('/', "\\").to_lowercase();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// 单条例外条目是否命中前台窗口（纯函数）。
/// - ExePath：含路径分隔符时要求全路径精确相等；只有文件名时要求
///   基名精确相等（不再用 ends_with 模糊匹配，`notepad.exe` 不会命中
///   `xnotepad.exe`）。
/// - AppFolder：文件夹前缀匹配带路径边界（`C:\App` 不命中 `C:\App2\...`）。
/// - WindowTitle：标题子串（大小写不敏感）。
pub fn exception_entry_matches(entry: &ExceptionEntry, fg: &ForegroundInfo) -> bool {
    match entry {
        ExceptionEntry::ExePath(p) => {
            let pat = normalize_path_lower(p);
            if pat.is_empty() || fg.exe_path.is_empty() {
                return false;
            }
            let exe = normalize_path_lower(&fg.exe_path);
            if pat.contains('\\') {
                exe == pat
            } else {
                exe.rsplit('\\').next() == Some(pat.as_str())
            }
        }
        ExceptionEntry::AppFolder(folder) => {
            let dir = normalize_path_lower(folder);
            if dir.is_empty() || fg.exe_path.is_empty() {
                return false;
            }
            let exe = normalize_path_lower(&fg.exe_path);
            exe.len() > dir.len()
                && exe.starts_with(&dir)
                && exe.as_bytes().get(dir.len()) == Some(&b'\\')
        }
        ExceptionEntry::WindowTitle(sub) => {
            !sub.trim().is_empty() && fg.title.to_lowercase().contains(&sub.trim().to_lowercase())
        }
    }
}

/// 条件是否成立（纯函数，fail-closed）：
/// - 例外规则 id 找不到 → 不成立（OnlyIn 不扩大为全局，ExceptIn 也不
///   因为规则丢失就放行）；
/// - 无前台窗口（hwnd==0）且条件有任何非默认要求 → 不成立；
/// - 锁键状态由调用方提供（钩子跟踪值），不在这里调 GetKeyState。
pub fn condition_matches(
    cond: &ConditionSpec,
    exceptions: &[crate::model::ExceptionRule],
    fg: Option<&ForegroundInfo>,
    locks: (bool, bool, bool),
) -> bool {
    let lock_ok = |req: TriState, on: bool| match req {
        TriState::Ignore => true,
        TriState::On => on,
        TriState::Off => !on,
    };
    if !lock_ok(cond.caps_lock, locks.0)
        || !lock_ok(cond.num_lock, locks.1)
        || !lock_ok(cond.scroll_lock, locks.2)
    {
        return false;
    }
    if cond.variable.as_ref().is_some_and(|t| !flow::var_holds(t)) {
        return false;
    }

    let needs_fg = cond.fullscreen != ScreenModeCondition::Ignore
        || !cond.keyboard_layout.trim().is_empty()
        || matches!(cond.scope, ExceptionScope::Exception(_));
    let fg = match fg {
        Some(f) if f.hwnd != 0 => Some(f),
        _ => {
            if needs_fg {
                return false;
            }
            None
        }
    };

    if let Some(f) = fg {
        match cond.fullscreen {
            ScreenModeCondition::Fullscreen if !f.is_fullscreen => return false,
            ScreenModeCondition::Windowed if f.is_fullscreen => return false,
            _ => {}
        }
        let layout = cond.keyboard_layout.trim();
        if !layout.is_empty() && !f.keyboard_layout.eq_ignore_ascii_case(layout) {
            return false;
        }
    }

    if let ExceptionScope::Exception(ex_id) = cond.scope {
        let Some(rule) = exceptions.iter().find(|e| e.id == ex_id) else {
            return false; // fail-closed：规则被删不等于全局生效
        };
        let Some(f) = fg else {
            return false;
        };
        let matched = rule.entries.iter().any(|e| exception_entry_matches(e, f));
        return match rule.mode {
            ExceptionMode::OnlyIn => matched,
            ExceptionMode::ExceptIn => !matched,
        };
    }
    true
}

/// RTF 转义：把纯文本生成合法 RTF 文档。
/// 花括号/反斜杠转义，换行转 \par，制表符转 \tab，非 ASCII 按
/// UTF-16 码元转 \uN?（N 为有符号 16 位十进制，? 为回退字符）。
pub fn text_to_rtf_document(text: &str) -> String {
    let mut out = String::from("{\\rtf1\\ansi\\deff0 ");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '\r' => {}
            '\n' => out.push_str("\\par "),
            '\t' => out.push_str("\\tab "),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\'{:02x}", c as u32));
            }
            c if (c as u32) < 0x80 => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{}?", *unit as i16));
                }
            }
        }
    }
    out.push('}');
    out
}

/// 截图文件名候选生成（纯函数）：在目录中找第一个不存在的名字，
/// 计数器从 `start_counter` 起自增，绝不覆盖已有文件。
pub fn next_screenshot_path(
    dir: &std::path::Path,
    prefix: &str,
    date_part: &str,
    include_counter: bool,
    start_counter: u32,
    suffix: &str,
    ext: &str,
) -> std::path::PathBuf {
    let base_prefix = if prefix.trim().is_empty() {
        "screenshot_"
    } else {
        prefix
    };
    let mut counter = start_counter.max(1);
    loop {
        let mut name = String::from(base_prefix);
        name.push_str(date_part);
        if include_counter {
            name.push_str(&format!("_{counter:03}"));
        } else if counter > start_counter.max(1) {
            // 未启用计数器但同名已存在：追加序号避免覆盖
            name.push_str(&format!("_{}", counter - start_counter.max(1)));
        }
        name.push_str(suffix);
        let path = dir.join(format!("{name}.{ext}"));
        if !path.exists() {
            return path;
        }
        counter = counter.saturating_add(1);
        if counter > start_counter.max(1).saturating_add(100_000) {
            return path;
        }
    }
}

// ---------------------------------------------------------------------------
// 配置快照与触发索引（sync_config 时预构建，回调只查表）
// ---------------------------------------------------------------------------

/// 一个可触发候选：触发规格字段已展开，避免回调里再解引用整棵树。
#[derive(Clone)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Candidate {
    node: Arc<ActionNode>,
    trigger_key: InputKey,
    modifiers: ModifierFlags,
    extended: bool,
    second_press: Option<InputKey>,
    long_press: bool,
    long_press_tacts: u32,
    gesture: Vec<Dir>,
    condition: ConditionSpec,
    ignore_mods: bool,
    is_direct_remap: bool,
    is_blocking: bool,
    allow_when_paused: bool,
}

/// 按键以外的触发器。
struct SpecialCandidate {
    special: Special,
    node: Arc<ActionNode>,
    condition: ConditionSpec,
    allow_when_paused: bool,
}

/// 配置的不可变快照。回调克隆 Arc 后无锁读取；sync_config 整体替换。
#[derive(Clone)]
struct ConfigSnapshot {
    paused: bool,
    options: AppOptions,
    user_modifiers: Vec<UserModifier>,
    exceptions: Arc<Vec<crate::model::ExceptionRule>>,
    /// 触发键 → 候选（保持配置中的先后顺序，先匹配者胜）。
    /// 二次按键候选同时索引在第一键与第二键下。
    index: HashMap<InputKey, Vec<Arc<Candidate>>>,
    specials: Arc<Vec<SpecialCandidate>>,
    active_profile_idx: usize,
    profile_names: Vec<String>,
    extended_clipboard: Vec<String>,
}

fn runs_when_paused(kind: &ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::KeyManagerControl {
            control: KmControlKind::PauseToggle | KmControlKind::Unpause
        }
    )
}

fn collect_candidates(
    nodes: &[ActionNode],
    depth: usize,
    out: &mut Vec<Arc<Candidate>>,
    specials: &mut Vec<SpecialCandidate>,
) {
    if depth > MAX_TREE_DEPTH {
        return;
    }
    for n in nodes {
        if !n.enabled || n.kind.is_separator() {
            continue;
        }
        // 还没填完的动作不占用按键；它的子项照常
        let ready = !n.kind.is_incomplete() || !n.extra.is_empty();
        if let Some(special) = &n.trigger.special {
            if ready && special.is_ready() {
                specials.push(SpecialCandidate {
                    special: special.clone(),
                    node: Arc::new(n.clone()),
                    condition: n.condition.clone(),
                    allow_when_paused: runs_when_paused(&n.kind),
                });
            }
        } else if let Some(trig_key) = n.trigger.key.filter(|_| ready) {
            // 后面还跟着别的动作时，屏蔽和直接替换都按普通动作执行
            let single = n.extra.is_empty();
            let ignore_mods = single
                && matches!(
                    n.kind,
                    ActionKind::KeyBlocking { full_block: true }
                        | ActionKind::KeyCombination {
                            direct_global_remap: true,
                            ..
                        }
                );
            out.push(Arc::new(Candidate {
                node: Arc::new(n.clone()),
                trigger_key: trig_key,
                modifiers: n.trigger.modifiers,
                extended: n.trigger.extended,
                second_press: n.trigger.second_press,
                long_press: n.trigger.long_press,
                long_press_tacts: n.trigger.long_press_tacts.clamp(1, 50),
                gesture: if trig_key.can_draw_gesture() {
                    n.trigger.gesture.clone()
                } else {
                    Vec::new()
                },
                condition: n.condition.clone(),
                ignore_mods,
                is_direct_remap: single
                    && matches!(
                        n.kind,
                        ActionKind::KeyCombination {
                            direct_global_remap: true,
                            ..
                        }
                    ),
                is_blocking: single && matches!(n.kind, ActionKind::KeyBlocking { .. }),
                allow_when_paused: runs_when_paused(&n.kind),
            }));
        }
        if !n.children.is_empty() {
            collect_candidates(&n.children, depth + 1, out, specials);
        }
    }
}

fn build_snapshot(cfg: &AppConfig) -> ConfigSnapshot {
    flow::set_params(&cfg.params);
    let mut candidates = Vec::new();
    let mut specials = Vec::new();
    if !cfg.profiles.is_empty() {
        let idx = cfg
            .active_profile_idx
            .min(cfg.profiles.len().saturating_sub(1));
        collect_candidates(
            &cfg.profiles[idx].items,
            0,
            &mut candidates,
            &mut specials,
        );
    }
    let mut index: HashMap<InputKey, Vec<Arc<Candidate>>> = HashMap::new();
    for cand in candidates {
        index
            .entry(cand.trigger_key)
            .or_default()
            .push(cand.clone());
        if let Some(second) = cand.second_press {
            if second != cand.trigger_key {
                index.entry(second).or_default().push(cand);
            }
        }
    }
    ConfigSnapshot {
        paused: cfg.paused,
        options: cfg.options.clone(),
        user_modifiers: cfg.user_modifiers.clone(),
        exceptions: Arc::new(cfg.exceptions.clone()),
        index,
        specials: Arc::new(specials),
        active_profile_idx: cfg.active_profile_idx,
        profile_names: cfg.profiles.iter().map(|p| p.name.clone()).collect(),
        extended_clipboard: cfg.extended_clipboard.clone(),
    }
}

/// 候选与一次输入事件的纯匹配（触发键已由索引保证，顺序：暂停 →
/// 防回环 → extended → 修饰键 → 条件，先比便宜的再查条件）。
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)] // 回调为懒获取前台信息内联了同等逻辑；此函数供单测与复用
fn candidate_matches(
    cand: &Candidate,
    key: InputKey,
    extended: bool,
    mods: ModifierFlags,
    paused: bool,
    extra_info: usize,
    fg: Option<&ForegroundInfo>,
    locks: (bool, bool, bool),
    exceptions: &[crate::model::ExceptionRule],
) -> bool {
    if paused && !cand.allow_when_paused {
        return false;
    }
    if extra_info == DIRECT_REMAP_EXTRA_INFO && cand.is_direct_remap {
        return false;
    }
    if extra_info == REPLAY_EXTRA_INFO && cand.long_press {
        return false;
    }
    if cand.trigger_key != key {
        return false;
    }
    if !extended_matches(key, cand.extended, extended) {
        return false;
    }
    if !cand.ignore_mods && cand.modifiers != mods {
        return false;
    }
    condition_matches(&cand.condition, exceptions, fg, locks)
}

// ---------------------------------------------------------------------------
// 输入跟踪状态（独立短锁：只做哈希表/状态机操作，绝不持锁做 IO）
// ---------------------------------------------------------------------------

struct HoldEntry {
    machine: LongPressMachine,
    node: Arc<ActionNode>,
    extended: bool,
    down_pos: (i32, i32),
}

/// 按住鼠标键画手势；没画就松开则按单击处理。
struct GestureEntry {
    path: Recognizer,
    candidates: Vec<Arc<Candidate>>,
    /// 同一个键上的普通动作，没画手势时执行。
    fallback: Option<Arc<Candidate>>,
    extended: bool,
    down_pos: (i32, i32),
    down_ms: u64,
    /// 这个键还等着和滚轮一起用。
    wheel: bool,
    /// 已经和滚轮一起用过，松开时不再算单击。
    used: bool,
}

impl GestureEntry {
    /// 把吞掉的按下还给系统。
    fn press(&self, key: InputKey) -> ReplayEvent {
        ReplayEvent {
            key,
            pressed: true,
            extended: self.extended,
            pos: Some(self.down_pos),
            restore_cursor: false,
        }
    }

    /// 一直不动时该放手的时刻：有长按动作就到点触发，什么都没有就还给系统，
    /// 这样按住一会儿再拖仍是普通的拖动。
    fn due_ms(&self) -> Option<u64> {
        if self.path.moved() || self.used {
            return None;
        }
        match &self.fallback {
            Some(c) if c.long_press => {
                Some(self.down_ms + mouse_hold_threshold_ms(c.long_press_tacts))
            }
            Some(_) => None,
            None if self.wheel => None,
            None => Some(self.down_ms + GESTURE_IDLE_MS),
        }
    }

    /// 只等滚轮的键移动了就是普通拖动，要还给系统。
    fn is_drag(&self, at: (i32, i32)) -> bool {
        let far = (at.0 - self.down_pos.0).abs().max((at.1 - self.down_pos.1).abs()) > 8;
        far && !self.used && self.candidates.is_empty() && self.fallback.is_none()
    }
}

struct PendingSecond {
    machine: SecondPressMachine,
    candidates: Vec<Arc<Candidate>>,
    extended: bool,
    down_pos: (i32, i32),
}

#[derive(Default)]
struct Tracker {
    /// 物理按下的键（用户自定义修饰键判定 + 自动重复边沿检测）
    pressed: HashSet<InputKey>,
    /// 按下已被吞、松开也必须吞的键 → 吞下时刻（对账清理用）
    suppressed: HashMap<InputKey, Instant>,
    /// 长按多槽位：每键独立跟踪
    holds: HashMap<InputKey, HoldEntry>,
    /// 正在画的手势
    gesture: Option<(InputKey, GestureEntry)>,
    /// 二次按键待定第一键
    pending: Option<PendingSecond>,
    /// 捕获模式下先按下的修饰键（松开未组合 = 捕获纯修饰键）
    capture_pending_modifier: Option<InputKey>,
    capture_started: Option<Instant>,
    /// Caps/Num/Scroll 切换状态（钩子跟踪，不用钩子线程 GetKeyState）
    locks: (bool, bool, bool),
    locks_seeded: bool,
    /// 已回放 down 且仍物理按住的键：重复/松开直接放行
    passthrough: HashSet<InputKey>,
    /// 录制中已录下 down 的键（只录对应的 up，避免孤儿步骤）
    recorded_down: HashSet<InputKey>,
    taps: TapWatch,
    corners: CornerWatch,
    /// 刚打出的字，以及打在哪个窗口里
    typed: Typed,
    typed_in: isize,
}

// ---------------------------------------------------------------------------
// 串行派发队列（动作 + 回放 + 门控等待输入，同一队列保序）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct ReplayEvent {
    key: InputKey,
    pressed: bool,
    extended: bool,
    /// 鼠标事件的原始位置（回放点击在按下位置补发）
    pos: Option<(i32, i32)>,
    /// 回放后是否把光标恢复到回放前位置（短点击回放用）
    restore_cursor: bool,
}

enum JobKind {
    Action(Arc<ActionNode>, Option<Part>),
    Replay(Vec<ReplayEvent>),
    Held(ReplayEvent),
    InjectCombo {
        key: InputKey,
        modifiers: ModifierFlags,
        extended: bool,
    },
}

struct Job {
    id: u64,
    kind: JobKind,
    stop: Arc<AtomicBool>,
    node_id: Option<u64>,
    /// 是否计入回放门控（回放/门控等待/直接替换注入）
    gate: bool,
}

struct RunningJob {
    node_id: Option<u64>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct DispatchInner {
    queue: VecDeque<Job>,
    running: HashMap<u64, RunningJob>,
    next_id: u64,
    /// 设了间隔的触发器，到什么时候才能再执行
    rest: HashMap<u64, Instant>,
}

/// 动作重复派发策略（防自动重复/滚轮刻度无限 spawn）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepeatPolicy {
    /// 允许重复排队但有上限（按键重映射按住应能重复）
    CapPending(usize),
    /// 同一动作排队中或执行中时丢弃新派发（启动程序等）
    Debounce,
}

fn node_policy(node: &ActionNode) -> RepeatPolicy {
    if node.extra.is_empty() && node.rest_s == 0 {
        repeat_policy(&node.kind)
    } else {
        // 一串动作没跑完之前不重复触发
        RepeatPolicy::Debounce
    }
}

fn repeat_policy(kind: &ActionKind) -> RepeatPolicy {
    match kind {
        ActionKind::KeyCombination { .. } => RepeatPolicy::CapPending(4),
        ActionKind::SetVariable { .. } => RepeatPolicy::CapPending(16),
        ActionKind::TypeText { .. }
        | ActionKind::PasteText { .. }
        | ActionKind::KeySequence { .. } => RepeatPolicy::CapPending(1),
        _ => RepeatPolicy::Debounce,
    }
}

// ---------------------------------------------------------------------------
// 共享引擎核心
// ---------------------------------------------------------------------------

struct Shared {
    state: Arc<Mutex<EngineState>>,
    snapshot: RwLock<Arc<ConfigSnapshot>>,
    tracker: Mutex<Tracker>,
    dispatch: Mutex<DispatchInner>,
    dispatch_cv: Condvar,
    worker_running: AtomicBool,
    shutdown_requested: AtomicBool,
    hook_running: AtomicBool,
    hook_tid: Mutex<Option<u32>>,
    gate_pending: AtomicUsize,
    gate_deadline: Mutex<Option<Instant>>,
    last_callback_ms: AtomicU64,
    probe_kb_seen: AtomicBool,
    probe_ms_seen: AtomicBool,
    /// 兼容旧字段 KeyManagerEngine::stop_action_flag 的镜像标志
    stop_legacy: Arc<AtomicBool>,
    /// 引擎模态交互（区域选区/保存对话框）期间输入直通，不触发动作
    modal_passthrough: AtomicBool,
}

impl Shared {
    fn new(config: AppConfig) -> Arc<Self> {
        let snapshot = build_snapshot(&config);
        Arc::new(Self {
            state: Arc::new(Mutex::new(EngineState::new(config))),
            snapshot: RwLock::new(Arc::new(snapshot)),
            tracker: Mutex::new(Tracker::default()),
            dispatch: Mutex::new(DispatchInner::default()),
            dispatch_cv: Condvar::new(),
            worker_running: AtomicBool::new(false),
            shutdown_requested: AtomicBool::new(false),
            hook_running: AtomicBool::new(false),
            hook_tid: Mutex::new(None),
            gate_pending: AtomicUsize::new(0),
            gate_deadline: Mutex::new(None),
            last_callback_ms: AtomicU64::new(0),
            probe_kb_seen: AtomicBool::new(false),
            probe_ms_seen: AtomicBool::new(false),
            stop_legacy: Arc::new(AtomicBool::new(false)),
            modal_passthrough: AtomicBool::new(false),
        })
    }

    fn snapshot(&self) -> Arc<ConfigSnapshot> {
        match self.snapshot.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn log(&self, msg: String) {
        if let Ok(mut st) = self.state.lock() {
            st.push_log(msg);
        }
    }

    /// 回调路径用：拿不到锁就丢日志，绝不阻塞钩子。
    fn log_try(&self, msg: String) {
        if let Ok(mut st) = self.state.try_lock() {
            st.push_log(msg);
        }
    }

    fn push_ui_event(&self, ev: EngineUiEvent) {
        if let Ok(mut st) = self.state.lock() {
            st.push_ui_event(ev);
        }
    }

    // -- 派发 ---------------------------------------------------------------

    fn ensure_worker(self: &Arc<Self>) {
        if self
            .worker_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            let weak: Weak<Shared> = Arc::downgrade(self);
            let spawned = std::thread::Builder::new()
                .name("dction-worker".into())
                .stack_size(512 * 1024)
                .spawn(move || worker_loop(weak));
            if spawned.is_err() {
                let weak_fb: Weak<Shared> = Arc::downgrade(self);
                std::thread::spawn(move || worker_loop(weak_fb));
            }
        }
    }

    fn next_job_id(inner: &mut DispatchInner) -> u64 {
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.next_id
    }

    /// 入队动作（去抖/限流）。返回是否接受。`by_hand`：在界面里点的，不受间隔限制。
    fn enqueue_action(self: &Arc<Self>, node: Arc<ActionNode>, by_hand: bool) -> bool {
        self.enqueue_part(node, None, by_hand)
    }

    /// `part` 不为空时只执行这几步。
    fn enqueue_part(
        self: &Arc<Self>,
        node: Arc<ActionNode>,
        part: Option<Part>,
        by_hand: bool,
    ) -> bool {
        self.shutdown_requested.store(false, Ordering::SeqCst);
        {
            let mut inner = match self.dispatch.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let queued_actions = inner
                .queue
                .iter()
                .filter(|j| matches!(j.kind, JobKind::Action(..)))
                .count();
            if queued_actions >= MAX_QUEUED_ACTIONS {
                drop(inner);
                self.log_try("动作队列已满，丢弃一次派发".into());
                return false;
            }
            let same_queued = inner
                .queue
                .iter()
                .filter(|j| j.node_id == Some(node.id))
                .count();
            let same_running = inner.running.values().any(|r| r.node_id == Some(node.id));
            match node_policy(&node) {
                RepeatPolicy::Debounce if same_queued > 0 || same_running => {
                    return false;
                }
                RepeatPolicy::CapPending(cap) if same_queued + usize::from(same_running) >= cap => {
                    return false;
                }
                _ => {}
            }
            let now = Instant::now();
            inner.rest.retain(|_, t| *t > now);
            if let Some(t) = inner.rest.get(&node.id).filter(|_| node.rest_s > 0 && !by_hand) {
                let left = (*t - now).as_secs() + 1;
                drop(inner);
                self.log_try(format!("{}: 刚执行过，{left} 秒后才会再次执行", log_title(&node)));
                return false;
            }
            let id = Self::next_job_id(&mut inner);
            inner.queue.push_back(Job {
                id,
                kind: JobKind::Action(node.clone(), part),
                stop: Arc::new(AtomicBool::new(false)),
                node_id: Some(node.id),
                gate: false,
            });
        }
        self.ensure_worker();
        self.dispatch_cv.notify_all();
        true
    }

    /// 入队门控任务（回放/等待输入/直接替换）：插到排队动作之前、
    /// 已有门控任务之后，保证回放不被动作堵住、彼此保序。
    fn enqueue_gate_job(self: &Arc<Self>, kind: JobKind) {
        if matches!(kind, JobKind::InjectCombo { .. })
            && self.gate_pending.load(Ordering::SeqCst) > 64
        {
            return; // 直接替换重复事件洪泛时丢弃，避免队列积压
        }
        {
            let mut inner = match self.dispatch.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if inner.queue.len() > 1024 {
                return;
            }
            let id = Self::next_job_id(&mut inner);
            let job = Job {
                id,
                kind,
                stop: Arc::new(AtomicBool::new(false)),
                node_id: None,
                gate: true,
            };
            let pos = inner
                .queue
                .iter()
                .position(|j| !j.gate)
                .unwrap_or(inner.queue.len());
            inner.queue.insert(pos, job);
        }
        self.gate_pending.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut d) = self.gate_deadline.lock() {
            *d = Some(Instant::now() + Duration::from_millis(REPLAY_GATE_MAX_MS));
        }
        self.ensure_worker();
        self.dispatch_cv.notify_all();
    }

    fn enqueue_replay(self: &Arc<Self>, events: Vec<ReplayEvent>) {
        if !events.is_empty() {
            self.enqueue_gate_job(JobKind::Replay(events));
        }
    }

    fn gate_active(&self) -> bool {
        if self.gate_pending.load(Ordering::SeqCst) == 0 {
            return false;
        }
        match self.gate_deadline.lock() {
            Ok(d) => d.map(|t| Instant::now() < t).unwrap_or(false),
            Err(_) => false,
        }
    }

    /// 停止全部排队中与执行中的动作（回放/门控任务不受影响）。
    /// 每动作独立 stop 标志：之后的派发拿到的是新标志，不会被“复活”，
    /// 也不会被这次停止误伤。
    fn stop_all_actions(&self) {
        self.stop_legacy.store(true, Ordering::SeqCst);
        let mut inner = match self.dispatch.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        for r in inner.running.values() {
            r.stop.store(true, Ordering::SeqCst);
        }
        inner.queue.retain(|j| {
            if matches!(j.kind, JobKind::Action(..)) {
                j.stop.store(true, Ordering::SeqCst);
                false
            } else {
                true
            }
        });
        drop(inner);
        self.dispatch_cv.notify_all();
    }

    /// 派发一个动作节点：KeyManagerControl 立即执行（Stop 必须能打断
    /// 正在执行的长动作，不能排在它后面），其余进串行队列。
    fn dispatch_node(self: &Arc<Self>, node: Arc<ActionNode>) {
        if matches!(node.kind, ActionKind::KeyManagerControl { .. }) && node.extra.is_empty() {
            let stop = Arc::new(AtomicBool::new(false));
            execute_action_node(&node, &self.state, &stop);
        } else {
            self.enqueue_action(node, false);
        }
    }

    // -- 暂停 / 状态清理 ------------------------------------------------------

    /// 清理长按/二次待定/捕获待定。`replay=true` 时把被吞的键回放出去
    /// （仍按住的只回放 down，松开自然放行；已松开的回放 down+up），
    /// 已触发的长按则把 keyup 记入 suppressed 吞掉。不留卡键。
    fn clear_transient(self: &Arc<Self>, replay: bool) {
        let mut events: Vec<ReplayEvent> = Vec::new();
        {
            let mut tr = match self.tracker.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let holds: Vec<(InputKey, HoldEntry)> = tr.holds.drain().collect();
            for (key, entry) in holds {
                if entry.machine.fired {
                    tr.suppressed.insert(key, Instant::now());
                } else if replay {
                    let still_down = tr.pressed.contains(&key);
                    if still_down {
                        tr.passthrough.insert(key);
                    }
                    events.push(ReplayEvent {
                        key,
                        pressed: true,
                        extended: entry.extended,
                        pos: Some(entry.down_pos),
                        restore_cursor: !still_down && key.is_mouse_button(),
                    });
                    if !still_down {
                        events.push(ReplayEvent {
                            key,
                            pressed: false,
                            extended: entry.extended,
                            pos: Some(entry.down_pos),
                            restore_cursor: false,
                        });
                    }
                } else if tr.pressed.contains(&key) {
                    // 明确丢弃但不卡键：松开时吞掉，避免孤儿 keyup
                    tr.suppressed.insert(key, Instant::now());
                }
            }
            if let Some((key, g)) = tr.gesture.take() {
                if tr.pressed.contains(&key) {
                    if replay && !g.path.moved() && !g.used {
                        tr.passthrough.insert(key);
                        events.push(g.press(key));
                    } else {
                        tr.suppressed.insert(key, Instant::now());
                    }
                }
            }
            if let Some(pending) = tr.pending.take() {
                if let Some(first) = pending.machine.first_key {
                    if replay {
                        let still_down = tr.pressed.contains(&first);
                        if still_down {
                            tr.passthrough.insert(first);
                        }
                        events.push(ReplayEvent {
                            key: first,
                            pressed: true,
                            extended: pending.extended,
                            pos: Some(pending.down_pos),
                            restore_cursor: !still_down && first.is_mouse_button(),
                        });
                        if !still_down {
                            events.push(ReplayEvent {
                                key: first,
                                pressed: false,
                                extended: pending.extended,
                                pos: Some(pending.down_pos),
                                restore_cursor: false,
                            });
                        }
                    } else if tr.pressed.contains(&first) {
                        tr.suppressed.insert(first, Instant::now());
                    }
                }
            }
            tr.capture_pending_modifier = None;
        }
        self.enqueue_replay(events);
    }

    /// 安全复位：清全部跟踪状态并停止动作（Ctrl+Shift+Esc 等）。
    fn safety_reset(self: &Arc<Self>) {
        {
            let mut tr = match self.tracker.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            tr.pressed.clear();
            tr.suppressed.clear();
            tr.holds.clear();
            tr.gesture = None;
            tr.pending = None;
            tr.capture_pending_modifier = None;
            tr.passthrough.clear();
            tr.recorded_down.clear();
            tr.taps = TapWatch::default();
            tr.typed.clear();
        }
        self.stop_all_actions();
    }

    /// 设置暂停状态（同步 state.config + 快照，通知 UI）。
    /// 进入暂停时清理长按/待定并回放被吞按键，暂停后松开长按不执行动作。
    fn set_paused(self: &Arc<Self>, paused: bool, notify_ui: bool) {
        let was_paused = self.snapshot().paused;
        if let Ok(mut st) = self.state.lock() {
            st.config.paused = paused;
            if notify_ui {
                st.push_ui_event(EngineUiEvent::SetPaused(paused));
            }
        }
        {
            let mut snap = match self.snapshot.write() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let mut next = (**snap).clone();
            next.paused = paused;
            *snap = Arc::new(next);
        }
        if paused && !was_paused {
            self.clear_transient(true);
        }
    }

    fn sync_config(self: &Arc<Self>, cfg: &AppConfig) {
        flow::speak(cfg.language);
        let was_paused = self.snapshot().paused;
        let snapshot = build_snapshot(cfg);
        {
            let mut snap = match self.snapshot.write() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *snap = Arc::new(snapshot);
        }
        if let Ok(mut st) = self.state.lock() {
            st.config = cfg.clone();
        }
        if cfg.paused && !was_paused {
            self.clear_transient(true);
        }
    }

    /// 从 state.config 重建快照（引擎内部改了配置后调用，如切换 profile）。
    fn rebuild_snapshot_from_state(&self) {
        let cfg = match self.state.lock() {
            Ok(st) => st.config.clone(),
            Err(_) => return,
        };
        let snapshot = build_snapshot(&cfg);
        let mut snap = match self.snapshot.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *snap = Arc::new(snapshot);
    }

    fn shutdown(self: &Arc<Self>) {
        self.shutdown_requested.store(true, Ordering::SeqCst);
        self.stop_all_actions();
        #[cfg(windows)]
        {
            // tid 还没写入时也不怕：钩子线程启动后会检查 shutdown_requested
            let tid = self.hook_tid.lock().ok().and_then(|g| *g);
            if let Some(id) = tid {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                        id,
                        windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT,
                        0,
                        0,
                    );
                }
            }
        }
        self.dispatch_cv.notify_all();
    }
}

/// 全局引擎单例（弱引用，可替换）：最新创建/启动钩子的实例为准，
/// 旧实例的钩子会被停掉，绝不出现两套钩子动作触发两次。
static GLOBAL_ENGINE: Mutex<Option<Weak<Shared>>> = Mutex::new(None);

fn global_shared() -> Option<Arc<Shared>> {
    let guard = GLOBAL_ENGINE.lock().ok()?;
    guard.as_ref().and_then(|w| w.upgrade())
}

/// 把 `shared` 注册为全局引擎，返回被替换掉的旧实例（若不同）。
fn register_global(shared: &Arc<Shared>) -> Option<Arc<Shared>> {
    let mut guard = match GLOBAL_ENGINE.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let old = guard.as_ref().and_then(|w| w.upgrade());
    *guard = Some(Arc::downgrade(shared));
    match old {
        Some(o) if !Arc::ptr_eq(&o, shared) => Some(o),
        _ => None,
    }
}

/// 派发工作线程：串行执行队列任务。持 Weak，引擎释放后自动退出。
fn worker_loop(weak: Weak<Shared>) {
    loop {
        let Some(shared) = weak.upgrade() else {
            return;
        };
        let job = {
            let mut inner = match shared.dispatch.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            loop {
                if let Some(job) = inner.queue.pop_front() {
                    inner.running.insert(
                        job.id,
                        RunningJob {
                            node_id: job.node_id,
                            stop: job.stop.clone(),
                        },
                    );
                    break Some(job);
                }
                if shared.shutdown_requested.load(Ordering::SeqCst) {
                    break None;
                }
                let (guard, _) = match shared
                    .dispatch_cv
                    .wait_timeout(inner, Duration::from_millis(250))
                {
                    Ok(v) => v,
                    Err(p) => p.into_inner(),
                };
                inner = guard;
                if weak.upgrade().is_none() {
                    shared.worker_running.store(false, Ordering::SeqCst);
                    return;
                }
            }
        };
        let Some(job) = job else {
            shared.worker_running.store(false, Ordering::SeqCst);
            return;
        };
        run_job(&shared, job);
    }
}

/// 长时间等待期间照样补发被扣下的按键，不让用户的键盘跟着停住。
fn keep_replaying<T>(state: &Arc<Mutex<EngineState>>, f: impl FnOnce() -> T) -> T {
    let Some(shared) = shared_for_state(state) else {
        return f();
    };
    /// 出错提前离开时也要让补发的线程停下。
    struct Done<'a>(&'a AtomicBool, &'a Condvar);
    impl Drop for Done<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
            self.1.notify_all();
        }
    }
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut inner = shared.dispatch.lock().unwrap_or_else(|p| p.into_inner());
            while !done.load(Ordering::SeqCst) {
                if let Some(i) = inner.queue.iter().position(|j| j.gate) {
                    let job = inner.queue.remove(i);
                    drop(inner);
                    if let Some(job) = job {
                        run_job(&shared, job);
                    }
                    inner = shared.dispatch.lock().unwrap_or_else(|p| p.into_inner());
                    continue;
                }
                let wait = Duration::from_millis(100);
                inner = match shared.dispatch_cv.wait_timeout(inner, wait) {
                    Ok((g, _)) => g,
                    Err(p) => p.into_inner().0,
                };
            }
        });
        let _done = Done(&done, &shared.dispatch_cv);
        f()
    })
}

fn run_job(shared: &Arc<Shared>, job: Job) {
    {
        let gate = job.gate;
        let job_id = job.id;
        let mut rest = None;
        match job.kind {
            JobKind::Action(node, part) => {
                let whole = part.is_none();
                execute_part(&node, part, &shared.state, &job.stop);
                rest = (node.rest_s > 0 && whole).then_some((node.id, node.rest_s));
            }
            JobKind::Replay(events) => {
                for ev in &events {
                    send_replay_event(ev);
                }
            }
            JobKind::Held(ev) => {
                send_replay_event(&ev);
            }
            JobKind::InjectCombo {
                key,
                modifiers,
                extended,
            } => {
                send_key_combination_with_extra(
                    key,
                    modifiers,
                    extended,
                    true,
                    DIRECT_REMAP_EXTRA_INFO,
                );
            }
        }
        if let Ok(mut inner) = shared.dispatch.lock() {
            inner.running.remove(&job_id);
            if let Some((node, secs)) = rest {
                let until = Instant::now() + Duration::from_secs(secs as u64);
                inner.rest.insert(node, until);
            }
        }
        if gate {
            let remaining = shared.gate_pending.fetch_sub(1, Ordering::SeqCst);
            if remaining <= 1 {
                if let Ok(mut d) = shared.gate_deadline.lock() {
                    *d = None;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 对外引擎句柄
// ---------------------------------------------------------------------------

/// 全局引擎句柄。同一时刻只允许一个实例拥有钩子：新建实例会替换全局
/// 注册并停掉旧实例的钩子（以最新实例为准）。
pub struct KeyManagerEngine {
    pub state: Arc<Mutex<EngineState>>,
    /// 兼容旧代码的停止标志镜像。真正的每动作 stop 标志在派发队列内部；
    /// 新派发不会重置它，StopAction 后也不会被下一次派发“复活”。
    pub stop_action_flag: Arc<AtomicBool>,
    shared: Arc<Shared>,
}

impl KeyManagerEngine {
    pub fn new(config: AppConfig, enable_hooks: bool) -> Self {
        let shared = Shared::new(config);
        if let Some(old) = register_global(&shared) {
            old.shutdown();
        }
        let engine = Self {
            state: shared.state.clone(),
            stop_action_flag: shared.stop_legacy.clone(),
            shared,
        };
        if enable_hooks {
            engine.start_hooks();
        }
        engine
    }

    pub fn sync_config(&self, cfg: &AppConfig) {
        self.shared.sync_config(cfg);
    }

    /// 启动全局钩子。防重入：已在运行/启动中时直接返回，不装第二套。
    pub fn start_hooks(&self) {
        // 最新启动者拥有钩子：替换全局并停掉旧实例钩子
        if let Some(old) = register_global(&self.shared) {
            old.shutdown();
        }
        #[cfg(windows)]
        {
            if self
                .shared
                .hook_running
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }
            self.shared
                .shutdown_requested
                .store(false, Ordering::SeqCst);
            let weak: Weak<Shared> = Arc::downgrade(&self.shared);
            let run_hook = move |w: Weak<Shared>| {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    win_impl::run_hook_loop(w.clone());
                }));
                if result.is_err() {
                    if let Some(shared) = w.upgrade() {
                        shared.hook_running.store(false, Ordering::SeqCst);
                        if let Ok(mut st) = shared.state.lock() {
                            st.hook_active = false;
                            st.hook_error = Some("钩子线程异常退出".into());
                            st.push_line(logs::Level::Error, "钩子线程异常退出，已停止".into());
                            st.notify_ui();
                        }
                    }
                }
            };
            let weak_fb = weak.clone();
            let spawned = std::thread::Builder::new()
                .name("dction-hook".into())
                .stack_size(256 * 1024)
                .spawn(move || run_hook(weak));
            if spawned.is_err() {
                std::thread::spawn(move || run_hook(weak_fb));
            }
        }
        #[cfg(not(windows))]
        {
            if let Ok(mut st) = self.state.lock() {
                st.hook_active = false;
                st.hook_error = Some("全局钩子仅支持 Windows 平台".into());
                st.notify_ui();
            }
        }
    }

    /// 停止钩子与派发。竞态安全：钩子线程 tid 尚未写入时也能停
    /// （线程启动后检查 shutdown 标志自行退出）。
    pub fn shutdown(&self) {
        self.shared.shutdown();
    }

    /// 注册 UI 唤醒回调（事件到达时触发，替代轮询线程）。
    pub fn set_ui_wake(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut st) = self.state.lock() {
            st.set_ui_wake(cb);
        }
    }

    /// 供托盘 Timer 直接切换引擎暂停状态（主窗口隐藏时亦可生效），返回新暂停状态。
    pub fn pause_toggler(&self) -> Arc<dyn Fn() -> bool + Send + Sync> {
        let shared = self.shared.clone();
        Arc::new(move || {
            let next = !shared.snapshot().paused;
            shared.set_paused(next, true);
            next
        })
    }

    /// 手动立即测试执行任意动作节点（供界面右键“测试执行”或弹出菜单点击调用）。
    /// 走串行派发队列并受去抖限流；KeyManagerControl 立即执行。
    pub fn execute_node_async(&self, node: ActionNode) {
        self.shared.dispatch_node(Arc::new(node));
    }

    /// 在界面里点“立即执行”：明确要执行，不受间隔限制。
    /// 返回假表示它还在执行，这次没有开始。
    pub fn run_by_hand(&self, node: ActionNode) -> bool {
        let alone = matches!(node.kind, ActionKind::KeyManagerControl { .. }) && node.extra.is_empty();
        if alone {
            self.execute_node_async(node);
            true
        } else {
            self.shared.enqueue_action(Arc::new(node), true)
        }
    }

    /// 只执行其中几步，用来试。
    pub fn run_part(&self, node: ActionNode, part: Part) -> bool {
        self.shared.enqueue_part(Arc::new(node), Some(part), true)
    }

    /// 处理命令行或网址送来的要求。
    pub fn call(&self, r: &Request) -> Reply {
        let name = match &r.call {
            _ if r.web && !self.shared.snapshot().options.allow_links => return Reply::NotAllowed,
            Call::Run(name) => name.trim(),
            _ if r.web => return Reply::NotAllowed,
            Call::Set(name, value) => {
                return match flow::set_var(name, value) {
                    true => Reply::Done,
                    false => Reply::Failed,
                }
            }
            Call::Pause(on) => {
                self.set_paused(*on);
                return Reply::Done;
            }
            // 要改配置，由主窗口处理
            Call::Ai(..) => return Reply::NotAllowed,
        };
        let found = {
            let Ok(st) = self.state.lock() else {
                return Reply::Failed;
            };
            find_callable(&st.config.active_profile().items, name, r.web).cloned()
        };
        let node = match found {
            Ok(n) => n,
            Err(e) => return e,
        };
        if self.is_paused() && !runs_when_paused(&node.kind) {
            return Reply::Paused;
        }
        self.shared.dispatch_node(Arc::new(node));
        Reply::Done
    }

    /// 停止全部排队中与执行中的动作（托盘/界面“停止”入口）。
    pub fn stop_all_actions(&self) {
        self.shared.stop_all_actions();
    }

    /// 设置暂停（托盘/界面入口）：进入暂停时回放被吞按键、清长按待定。
    pub fn set_paused(&self, paused: bool) {
        self.shared.set_paused(paused, true);
    }

    pub fn toggle_paused(&self) -> bool {
        let next = !self.shared.snapshot().paused;
        self.shared.set_paused(next, true);
        next
    }

    pub fn is_paused(&self) -> bool {
        self.shared.snapshot().paused
    }

    /// 钩子健康状态：(是否活跃, 错误信息)。
    pub fn hook_health(&self) -> (bool, Option<String>) {
        match self.state.lock() {
            Ok(st) => (st.hook_active, st.hook_error.clone()),
            Err(_) => (false, Some("引擎状态锁不可用".into())),
        }
    }

    /// 安全复位：清全部按键跟踪状态并停止动作。
    pub fn safety_reset(&self) {
        self.shared.safety_reset();
    }

    /// 开始捕获（界面入口）：清旧结果并记录开始时刻，60 秒自动取消。
    pub fn start_capture(&self) {
        if let Ok(mut tr) = self.shared.tracker.lock() {
            tr.capture_started = Some(Instant::now());
            tr.capture_pending_modifier = None;
        }
        if let Ok(mut st) = self.state.lock() {
            st.captured_input = None;
            st.capture_mode = true;
        }
    }

    /// 取消捕获（对话框关闭时调用，避免捕获模式残留吞键）。
    pub fn cancel_capture(&self) {
        if let Ok(mut tr) = self.shared.tracker.lock() {
            tr.capture_started = None;
            tr.capture_pending_modifier = None;
        }
        if let Ok(mut st) = self.state.lock() {
            st.capture_mode = false;
        }
    }
}

impl Drop for KeyManagerEngine {
    fn drop(&mut self) {
        self.shared.shutdown();
    }
}

/// 按 `#编号` 或名称找启用的动作，重名时取最前面的。来自网址的只认选了“外部调用”的。
fn find_callable<'a>(roots: &'a [ActionNode], name: &str, web: bool) -> Result<&'a ActionNode, Reply> {
    let id = name.strip_prefix('#').and_then(|n| n.parse::<u64>().ok());
    let mut stack: Vec<&ActionNode> = roots.iter().rev().collect();
    let mut miss = Reply::NotFound;
    while let Some(n) = stack.pop() {
        if !n.enabled || n.kind.is_separator() {
            continue;
        }
        if id == Some(n.id) || n.name.trim() == name {
            if !web || n.trigger.special == Some(Special::External) {
                return Ok(n);
            }
            miss = Reply::NotAllowed;
        }
        stack.extend(n.children.iter().rev());
    }
    Err(miss)
}

/// 找到与 `state` 对应的共享核心（execute_action_node 的自由函数入口用）。
fn shared_for_state(state: &Arc<Mutex<EngineState>>) -> Option<Arc<Shared>> {
    let shared = global_shared()?;
    if Arc::ptr_eq(&shared.state, state) {
        Some(shared)
    } else {
        None
    }
}

fn log_to_state(state: &Arc<Mutex<EngineState>>, msg: String) {
    if let Ok(mut st) = state.lock() {
        st.push_log(msg);
    }
}

// ---------------------------------------------------------------------------
// 动作执行（工作线程；全部动作类型）
// ---------------------------------------------------------------------------

/// 写进日志的动作名：不带要输入的文字、变量值、脚本和网址参数。
fn log_name(kind: &ActionKind) -> String {
    let bare = || ActionKind::type_name_by_index(kind.type_index(), true).to_owned();
    match kind {
        ActionKind::TypeText { .. }
        | ActionKind::PasteText { .. }
        | ActionKind::RunScript { .. }
        | ActionKind::CreateEmail { .. } => bare(),
        ActionKind::SetVariable { name, .. } => format!("{} {}", bare(), name.trim()),
        ActionKind::OpenWebPage { url, .. } => format!("{} {}", bare(), without_query(url)),
        _ => kind.auto_name(&[], true),
    }
}

/// 触发器的名字；自动生成的可能带着内容，换成 `log_name`。
fn log_title(node: &ActionNode) -> String {
    match node.auto_name {
        true => log_name(&node.kind),
        false => node.name.clone(),
    }
}

/// 网址问号后面常带着登录凭据之类的东西。
fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or("")
}

/// 失败原因里“现在是什么”的开头。
const SEEN: [&str; 2] = ["，现在是“", "; it is now “"];

/// 从别的程序读到的文字只在界面里提示，不写进日志。
fn without_seen(msg: &str) -> String {
    let cut = SEEN.iter().find_map(|s| Some((msg.find(s)?, msg.rfind('”')?)));
    match cut {
        Some((a, b)) if a < b => format!("{}{}", &msg[..a], &msg[b + '”'.len_utf8()..]),
        _ => msg.to_owned(),
    }
}

/// 只执行其中几步。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub steps: Vec<usize>,
    /// 每一步都先停下来问
    pub walk: bool,
}

/// 执行单个动作节点（在工作线程中运行）。
/// `stop` 是该动作独立的停止标志：置位后 PasteText 不再发 Ctrl+V、
/// KeySequence/TypeText 释放已按下的合成修饰键后退出。
pub fn execute_action_node(
    node: &ActionNode,
    state: &Arc<Mutex<EngineState>>,
    stop: &Arc<AtomicBool>,
) {
    execute_part(node, None, state, stop);
}

fn execute_part(
    node: &ActionNode,
    part: Option<Part>,
    state: &Arc<Mutex<EngineState>>,
    stop: &Arc<AtomicBool>,
) {
    let secret = |k: &ActionKind| k.secret_text().is_some_and(|t| !secrets_in(t).is_empty());
    let mut kinds = vec![&node.kind];
    kinds.extend(node.extra.iter().map(|s| &s.kind));
    let plain = !node.pause && !part.as_ref().is_some_and(|p| p.walk);
    if kinds.len() == 1 && plain && !node.kind.is_flow() && !node.kind.is_step() && !secret(&node.kind) {
        return execute_single(node, state, stop);
    }
    // 问到的保密内容只在这一次执行里有效
    let _forget = crate::vault::Forget;
    let mark = |at: Option<usize>| {
        if let Ok(mut st) = state.lock() {
            st.progress = at.map(|i| (node.id, i));
            st.notify_ui();
        }
    };
    let picked = |i: usize| part.as_ref().is_none_or(|p| p.steps.contains(&i));
    let disabled = |i: usize| i.checked_sub(1).is_some_and(|i| node.extra[i].disabled);
    // 停用了的块，里面的也都不执行
    let mut asleep = vec![false; kinds.len()];
    for b in flow::Blocks::new(&kinds).blocks {
        if disabled(b.start) && picked(b.start) {
            asleep[b.start..b.end].fill(true);
        }
    }
    let off = |i: usize| {
        // 只执行编组里的几步时，编组本身不必选上
        let left_out = !picked(i) && !matches!(kinds[i], ActionKind::Group { .. });
        left_out
            || asleep[i]
            || disabled(i) && picked(i) && part.as_ref().is_none_or(|p| p.steps.len() > 1)
    };
    let preflight = preflight(&kinds, &off);
    // 点名只执行一步时不必再停下来问
    let hold = match &part {
        Some(p) if p.walk => Hold::Each,
        Some(p) if p.steps.len() == 1 => Hold::Never,
        _ => Hold::Marked,
    };
    let ended = preflight.clone().and_then(|()| run_steps(node, &kinds, &off, hold, state, stop, &mark));
    mark(None);
    let Err((step, end)) = ended else { return };
    let name = log_name(kinds[step]);
    let Halt::Failed(why) = end else {
        if end == Halt::Cancelled {
            log_to_state(state, format!("{name}: 已取消，后面的动作不再执行"));
        }
        return;
    };
    if let Ok(mut st) = state.lock() {
        let (number, steps) = flow::step_number(&kinds, step);
        let at = format!("第 {number}/{steps} 步");
        let msg = format!("“{}”{at} {name}: {why}，后面的动作不再执行", log_title(node));
        st.push_line(logs::Level::Error, msg);
        let zh = st.config.language == UiLanguage::Chinese;
        st.push_ui_event(EngineUiEvent::Failed(Failure {
            node: node.id,
            title: node.name.clone(),
            step,
            number,
            steps,
            began: preflight.is_ok(),
            name: kinds[step].auto_name(&[], zh),
            why,
        }));
    }
}

/// 一串动作为什么没做完。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Halt {
    Failed(String),
    /// 用户在询问时取消
    Cancelled,
    Stopped,
}

/// 动手之前先看一遍，缺东西就一步也不做，免得停在半路上。
fn preflight(kinds: &[&ActionKind], off: &dyn Fn(usize) -> bool) -> Result<(), (usize, Halt)> {
    let mut asked = HashSet::new();
    for (i, kind) in kinds.iter().enumerate() {
        if off(i) {
            continue;
        }
        if kind.is_step() && kind.is_incomplete() {
            return Err((i, Halt::Failed(say("还没填完", "it is not set up yet"))));
        }
        if let ActionKind::Ask { how: AskHow::Secret, var, .. } = kind {
            asked.insert(var.trim().to_owned());
        }
        for name in kind.secret_text().map(secrets_in).unwrap_or_default() {
            if !asked.contains(&name) && !crate::vault::saved(&name) {
                return Err((i, Halt::Failed(format!("{}: {name}", say("没有保存这项保密内容", "this secret is not saved")))));
            }
        }
    }
    Ok(())
}

fn run_steps(
    node: &ActionNode,
    kinds: &[&ActionKind],
    off: &dyn Fn(usize) -> bool,
    mut hold: Hold,
    state: &Arc<Mutex<EngineState>>,
    stop: &Arc<AtomicBool>,
    mark: &dyn Fn(Option<usize>),
) -> Result<(), (usize, Halt)> {
    let step = |i: usize| i.checked_sub(1).map(|i| &node.extra[i]);
    let mut walk = Walk::new(kinds);
    loop {
        let next = walk.next(off);
        let (Next::Run(i) | Next::Ask(i)) = next else {
            return Ok(());
        };
        mark(Some(i));
        let marked = step(i).map_or(node.pause, |s| s.pause);
        if hold == Hold::Each || marked && hold == Hold::Marked {
            hold = pause_at(node, kinds, i, state, stop).map_err(|e| (i, e))?;
        }
        let delay = step(i).map_or(0, |s| s.delay_ms) as u64;
        if delay > 0 {
            keep_replaying(state, || sleep_interruptible(delay, stop));
        }
        if i > 0 && stop.load(Ordering::SeqCst) {
            return Err((i, Halt::Stopped));
        }
        let began = Instant::now();
        match kinds[i] {
            ActionKind::If { test } => {
                let yes = test_holds(test, state, stop);
                log_to_state(
                    state,
                    format!("{}：{}", kinds[i].auto_name(&[], true), if yes { "是" } else { "否" }),
                );
                walk.decide(i, yes);
            }
            // 没做成时后面的多半也会落空，默认就此停下
            kind if kind.is_on_screen() => on_screen(kind, state, stop).map_err(|e| (i, e))?,
            kind @ ActionKind::Ask { .. } => ask(node, kind, state, stop).map_err(|e| (i, e))?,
            ActionKind::Check { test, limit_s } => {
                check(test, *limit_s, state, stop).map_err(|e| (i, e))?
            }
            _ if i == 0 => execute_single(node, state, stop),
            kind => {
                let next = ActionNode {
                    id: node.id,
                    enabled: true,
                    name: kind.auto_name(&[], true),
                    kind: kind.clone(),
                    ..Default::default()
                };
                execute_single(&next, state, stop);
            }
        }
        if kinds[i].is_step() || kinds.len() > 1 {
            let ms = began.elapsed().as_millis();
            let (n, all) = flow::step_number(kinds, i);
            log_to_state(state, format!("第 {n}/{all} 步做完，用时 {ms} 毫秒"));
        }
    }
}

/// 走到哪些步骤要先停下来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    Never,
    /// 设了断点的
    Marked,
    /// 每一步
    Each,
}

/// 停在断点上等用户决定，返回接下来怎么停。
fn pause_at(
    node: &ActionNode,
    kinds: &[&ActionKind],
    i: usize,
    state: &Arc<Mutex<EngineState>>,
    stop: &Arc<AtomicBool>,
) -> Result<Hold, Halt> {
    let zh = state.lock().map(|s| s.config.language == UiLanguage::Chinese).unwrap_or(true);
    let name = kinds[i].auto_name(&[], zh);
    let (n, all) = flow::step_number(kinds, i);
    let at = format!("{n}/{all}");
    let text = match zh {
        true => format!("接下来是第 {at} 步：{name}"),
        false => format!("Next is step {at}: {name}"),
    };
    let front = win_impl::front_window();
    let mut q = Question::new(node.name.clone(), AskHow::Confirm, text, PAUSE_LIMIT, front);
    q.detail = Some(shown_vars());
    let Ok(mut st) = state.lock() else {
        return Err(Halt::Stopped);
    };
    st.push_log(format!("停在断点：第 {at} 步 {}", log_name(kinds[i])));
    st.push_ui_event(EngineUiEvent::Ask(q.clone()));
    drop(st);
    let answer = keep_replaying(state, || q.wait(stop)).map_err(|m| match m {
        ask::Miss::Stopped => Halt::Stopped,
        _ => Halt::Cancelled,
    })?;
    win_impl::return_to(front);
    Ok(if *answer == *ask::ONE_STEP { Hold::Each } else { Hold::Marked })
}

/// 停下来最多等这么久。
const PAUSE_LIMIT: Duration = Duration::from_secs(3600);

/// 停在断点时给用户看的变量，太多太长就省略。
fn shown_vars() -> String {
    const ROWS: usize = 8;
    let all = flow::set_vars();
    let mut out: Vec<String> = Vec::new();
    for (k, v) in all.iter().take(ROWS) {
        let line = v.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut short: String = line.chars().take(40).collect();
        if short.len() < line.len() {
            short.push('…');
        }
        out.push(format!("{k} = {short}"));
    }
    if all.len() > ROWS {
        out.push("…".into());
    }
    out.join("\n")
}

/// 弹出小窗问用户，答案存进变量；保密的只记到这次执行完。
fn ask(
    node: &ActionNode,
    kind: &ActionKind,
    state: &Arc<Mutex<EngineState>>,
    stop: &Arc<AtomicBool>,
) -> Result<(), Halt> {
    let ActionKind::Ask { how, message, var, options, preset, limit_s } = kind else {
        return Ok(());
    };
    log_to_state(state, format!("执行动作: {}", kind.auto_name(&[], true)));
    let o = options_of(state);
    let expand = |t: &str| {
        let (cb, sel) = resolve_template_sources(t, o.restore_clipboard, o.paste_delay_ms, stop);
        expand_templates(t, &cb, &sel)
    };
    let limit = Duration::from_secs(*limit_s as u64);
    let front = win_impl::front_window();
    let mut text = expand(message);
    if text.trim().is_empty() {
        text = match how {
            AskHow::Choice => say("请选择", "Choose one"),
            _ => format!("{} {}", say("请输入", "Enter"), var.trim()),
        };
    }
    let mut q = Question::new(node.name.clone(), *how, text, limit, front);
    if *how == AskHow::Text {
        q.preset = expand(preset);
    }
    if *how == AskHow::Choice {
        let all = expand(options);
        q.options = all.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect();
        if q.options.is_empty() {
            return Err(Halt::Failed(say("没有可选的项", "there is nothing to choose from")));
        }
    }
    let Ok(mut st) = state.lock() else {
        return Err(Halt::Stopped);
    };
    st.push_ui_event(EngineUiEvent::Ask(q.clone()));
    drop(st);
    let answer = keep_replaying(state, || q.wait(stop)).map_err(|m| match m {
        ask::Miss::Cancelled => Halt::Cancelled,
        ask::Miss::Late => Halt::Failed(say("到时间没有回答", "no answer in time")),
        ask::Miss::Stopped => Halt::Stopped,
    })?;
    // 焦点回到原来的窗口，后面的动作才会作用在那里
    win_impl::return_to(front);
    match how {
        AskHow::Confirm => {}
        AskHow::Secret => crate::vault::remember(var, answer),
        _ if !flow::set_var(var, &answer) => return Err(Halt::Failed(say("变量太多，存不下", "too many variables"))),
        _ => {}
    }
    Ok(())
}

/// 限定时间内条件成立才算通过。
fn check(
    t: &Test,
    limit_s: u32,
    state: &Arc<Mutex<EngineState>>,
    stop: &Arc<AtomicBool>,
) -> Result<(), Halt> {
    let what = t.summary(true);
    log_to_state(state, format!("执行动作: 核对 {what}"));
    let o = options_of(state);
    let (cb, sel) = resolve_template_sources(&t.value, o.restore_clipboard, o.paste_delay_ms, stop);
    let want = expand_templates(&t.value, &cb, &sel);
    let end = Instant::now() + Duration::from_secs(limit_s as u64);
    let held = keep_replaying(state, || loop {
        if stop.load(Ordering::SeqCst) {
            return Err(Halt::Stopped);
        }
        // 页面还在变的时候可能碰巧对上，隔一会儿再看一次才算数
        if flow::holds(t, &want, &System) {
            sleep_interruptible(150, stop);
            if flow::holds(t, &want, &System) {
                return Ok(true);
            }
        }
        if Instant::now() >= end {
            return Ok(false);
        }
        sleep_interruptible(250, stop);
    })?;
    if held {
        return Ok(());
    }
    let now = match flow::found(t, &System) {
        Some(s) if s.is_empty() => say("，现在是空的", "; it is empty now"),
        Some(s) => format!("{}{s}”", say(SEEN[0], SEEN[1])),
        None if t.subject == Subject::ElementText => say("，没有读到文字", "; no text was found"),
        None => String::new(),
    };
    Err(Halt::Failed(format!("{}{now}", say("没有通过", "did not pass"))))
}

/// 操作别的程序的窗口和控件。设了“没做成也继续”的，没做成也不算错。
fn on_screen(
    kind: &ActionKind,
    state: &Arc<Mutex<EngineState>>,
    stop: &Arc<AtomicBool>,
) -> Result<(), Halt> {
    use crate::element::{self, Done, Miss, Op};
    let name = kind.auto_name(&[], true);
    log_to_state(state, format!("执行动作: {name}"));
    let secs = |s: &u32| Duration::from_secs(*s as u64);
    let click = |x, y, how| win_impl::click_at(x, y, how);
    let opts = options_of(state);
    let (result, go_on) = keep_replaying(state, || match kind {
        ActionKind::ClickElement { target, how, wait_s, go_on } => {
            (element::act(target, Op::Click(*how), secs(wait_s), stop, &click), go_on)
        }
        ActionKind::FillElement { target, text, wait_s, go_on } => {
            // 选中的文本要在切换窗口之前取
            let (cb, sel) = resolve_template_sources(text, opts.restore_clipboard, opts.paste_delay_ms, stop);
            let private = !secrets_in(text).is_empty();
            let text = match expand_with_secrets(text, &cb, &sel, crate::vault::get) {
                Ok(t) => t,
                Err(name) => {
                    let why = format!("{}: {name}", say("取不出这项保密内容", "could not open this secret"));
                    return (Err(Miss::Failed(why)), &false);
                }
            };
            let r = element::act(target, Op::Fill(&text), secs(wait_s), stop, &click);
            if r == Ok(Done::Type) {
                send_ctrl_combo(0x41); // Ctrl+A
                if text.is_empty() {
                    let del = InputKey::VirtualKey(0x2E);
                    send_key_combination(del, ModifierFlags::default(), true, true);
                } else if private {
                    // 保密内容不经过剪贴板
                    for chunk in text.chars().collect::<Vec<_>>().chunks(32) {
                        send_unicode_text(chunk);
                        sleep_interruptible(opts.type_text_delay_ms as u64, stop);
                    }
                } else {
                    let backup = opts.restore_clipboard.then(get_clipboard_text).flatten();
                    paste_text(&text, PasteFormat::PlainText, backup, &opts, state, stop);
                }
                if !text.trim().is_empty() && !stop.load(Ordering::SeqCst) && element::still_empty(target) {
                    if let Ok(mut st) = state.lock() {
                        let msg = format!("{name}: 填写后读回来还是空的，可能没写进去");
                        st.push_line(logs::Level::Warn, msg);
                    }
                }
            }
            (r, go_on)
        }
        ActionKind::ReadElement { target, var, wait_s, go_on } => {
            let r = element::act(target, Op::Read, secs(wait_s), stop, &click);
            let r = match r {
                Ok(Done::Text(s)) if !flow::set_var(var, &s) => Err(Miss::Failed(say("变量太多，存不下", "too many variables"))),
                r => r,
            };
            (r, go_on)
        }
        ActionKind::WaitFor { what, target, limit_s, go_on } => {
            (element::wait(*what, target, secs(limit_s), stop), go_on)
        }
        ActionKind::ActivateWindow { target, go_on } => (element::activate(target), go_on),
        _ => (Ok(Done::Ok), &true),
    });
    let why = match result {
        Ok(_) => return Ok(()),
        Err(Miss::Stopped) => return Err(Halt::Stopped),
        Err(Miss::NotFound) if matches!(kind, ActionKind::WaitFor { .. }) => say("等到时间也没有等到", "it did not happen in time"),
        Err(Miss::NotFound) => say("没有找到", "not found"),
        Err(Miss::Failed(e)) => e,
    };
    if !*go_on {
        return Err(Halt::Failed(why));
    }
    if let Ok(mut st) = state.lock() {
        st.push_line(logs::Level::Warn, format!("{name}: {why}，按设置继续"));
    }
    Ok(())
}

/// 判断条件时现查现用。
struct System;

impl flow::World for System {
    fn app(&self) -> String {
        foreground_info().map(|f| f.exe_path).unwrap_or_default()
    }
    fn title(&self) -> String {
        foreground_info().map(|f| f.title).unwrap_or_default()
    }
    fn clipboard(&self) -> String {
        get_clipboard_text().unwrap_or_default()
    }
    fn running(&self) -> Vec<String> {
        running_programs()
    }
    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(path).exists()
    }
    fn minute(&self) -> u32 {
        use chrono::Timelike;
        let now = chrono::Local::now();
        now.hour() * 60 + now.minute()
    }
    fn window(&self, what: &str) -> bool {
        crate::element::window_exists(what)
    }
    fn element(&self, t: &UiTarget) -> bool {
        crate::element::exists(t)
    }
    fn text(&self, t: &UiTarget) -> Option<String> {
        crate::element::text(t)
    }
}

fn options_of(state: &Arc<Mutex<EngineState>>) -> AppOptions {
    match state.lock() {
        Ok(st) => st.config.options.clone(),
        Err(p) => p.into_inner().config.options.clone(),
    }
}

/// 没填完的条件当作不成立。
fn test_holds(t: &Test, state: &Arc<Mutex<EngineState>>, stop: &Arc<AtomicBool>) -> bool {
    let o = options_of(state);
    let (cb, sel) = resolve_template_sources(&t.value, o.restore_clipboard, o.paste_delay_ms, stop);
    t.is_ready() && flow::holds(t, &expand_templates(&t.value, &cb, &sel), &System)
}

/// 经剪贴板粘贴一段文字。
fn paste_text(
    text: &str,
    format: PasteFormat,
    backup: Option<String>,
    opts: &AppOptions,
    state: &Arc<Mutex<EngineState>>,
    stop: &Arc<AtomicBool>,
) {
    let written = match format {
        PasteFormat::PlainText => set_clipboard_text(text),
        // 纯文本格式写纯文本，RTF 格式写转义生成的 RTF 文档
        PasteFormat::RtfText => set_clipboard_rtf_and_text(text),
    };
    if !written {
        // 写入失败绝不发 Ctrl+V，避免把旧剪贴板内容粘出去
        log_to_state(state, "粘贴文本写入剪贴板失败，已取消粘贴".into());
        return;
    }
    sleep_interruptible(opts.paste_delay_ms.clamp(20, 10000) as u64, stop);
    if stop.load(Ordering::SeqCst) {
        if let Some(old) = backup {
            let _ = set_clipboard_text(&old);
        }
        return;
    }
    send_ctrl_combo(0x56); // Ctrl+V
    if let Some(old) = backup {
        sleep_interruptible(opts.paste_delay_ms.clamp(50, 10000) as u64, stop);
        let _ = set_clipboard_text(&old);
    }
}

/// 脚本能读到的环境变量。选中文本要模拟复制，用到才取。
fn script_env(code: &str, opts: &AppOptions, stop: &Arc<AtomicBool>) -> Vec<(String, String)> {
    let mut env: Vec<_> = flow::all_vars()
        .into_iter()
        .map(|(k, v)| (format!("DCTION_VAR_{k}"), v))
        .collect();
    if code.contains("DCTION_CLIPBOARD") {
        let v = get_clipboard_text().unwrap_or_default();
        env.push(("DCTION_CLIPBOARD".into(), v));
    }
    if code.contains("DCTION_SELECTION") {
        let (restore, delay) = (opts.restore_clipboard, opts.paste_delay_ms);
        let (_, sel) = resolve_template_sources("%km_seltext", restore, delay, stop);
        env.push(("DCTION_SELECTION".into(), sel));
    }
    env
}

/// 执行节点的主动作，不含后续步骤。
fn execute_single(node: &ActionNode, state: &Arc<Mutex<EngineState>>, stop: &Arc<AtomicBool>) {
    let shared = shared_for_state(state);
    let (opts, active_profile_idx, profile_names, ext_slots) = match &shared {
        Some(s) => {
            let snap = s.snapshot();
            (
                snap.options.clone(),
                snap.active_profile_idx,
                snap.profile_names.clone(),
                snap.extended_clipboard.clone(),
            )
        }
        None => {
            let Ok(st) = state.lock() else { return };
            (
                st.config.options.clone(),
                st.config.active_profile_idx,
                st.config
                    .profiles
                    .iter()
                    .map(|p| p.name.clone())
                    .collect::<Vec<_>>(),
                st.config.extended_clipboard.clone(),
            )
        }
    };
    let profile_count = profile_names.len();

    log_to_state(state, format!("执行动作: {}", log_title(node)));

    match &node.kind {
        ActionKind::PopupMenu {
            focus_menu,
            position,
        } => {
            let screen_pos = compute_menu_screen_pos(position);
            if let Ok(mut st) = state.lock() {
                st.push_ui_event(EngineUiEvent::OpenPopupMenu(PendingPopupMenu {
                    title: node.name.clone(),
                    items: node.children.clone(),
                    screen_pos,
                    focus_menu: *focus_menu,
                }));
            }
        }
        ActionKind::MenuSeparator | ActionKind::KeyBlocking { .. } => {}
        // 走向由 execute_action_node 决定，操作窗口的也在那里执行
        ActionKind::If { .. }
        | ActionKind::Else
        | ActionKind::Repeat { .. }
        | ActionKind::Group { .. }
        | ActionKind::End => {}
        ActionKind::ClickElement { .. }
        | ActionKind::FillElement { .. }
        | ActionKind::ReadElement { .. }
        | ActionKind::WaitFor { .. }
        | ActionKind::ActivateWindow { .. }
        | ActionKind::Ask { .. }
        | ActionKind::Check { .. } => {}
        ActionKind::SetVariable { name, op, value } => {
            let (cb, sel) =
                resolve_template_sources(value, opts.restore_clipboard, opts.paste_delay_ms, stop);
            let value = expand_templates(value, &cb, &sel);
            if !flow::set_var(name, &flow::changed(*op, &flow::var(name), &value)) {
                log_to_state(state, format!("变量名不能用，或变量太多: {name}"));
            }
        }
        ActionKind::RunScript {
            lang,
            code,
            visible,
            limit_s,
            output,
            var,
        } => {
            let s = Script {
                lang: *lang,
                code,
                env: script_env(code, &opts, stop),
                visible: *visible,
                limit: (*limit_s > 0).then(|| Duration::from_secs(*limit_s as u64)),
            };
            let r = match script::run(&s, stop) {
                Ok(r) => r,
                Err(e) => {
                    log_to_state(state, format!("无法运行 {}: {e}", lang.label()));
                    return;
                }
            };
            match r.end {
                End::Stopped => return log_to_state(state, "脚本已中止".into()),
                End::TimedOut => {
                    return log_to_state(state, format!("脚本超过 {limit_s} 秒，已结束"));
                }
                End::Exit(0) => {}
                End::Exit(n) => {
                    let why: String = r.err.lines().next().unwrap_or("").chars().take(200).collect();
                    log_to_state(state, format!("脚本返回 {n} {why}"));
                }
            }
            match output {
                ScriptOutput::Ignore => {}
                ScriptOutput::Paste if r.out.is_empty() => {}
                ScriptOutput::Paste => {
                    let backup = opts.restore_clipboard.then(get_clipboard_text).flatten();
                    let text = r.out.replace('\n', "\r\n");
                    paste_text(&text, PasteFormat::PlainText, backup, &opts, state, stop);
                }
                ScriptOutput::Clipboard => {
                    if !set_clipboard_text(&r.out.replace('\n', "\r\n")) {
                        log_to_state(state, "脚本输出没能写入剪贴板".into());
                    }
                }
                ScriptOutput::Variable => {
                    if !flow::set_var(var, &r.out) {
                        log_to_state(state, format!("变量名不能用，或变量太多: {var}"));
                    }
                }
            }
        }
        ActionKind::KeyCombination {
            key,
            modifiers,
            extended,
            ..
        } => {
            if let Some(k) = key {
                if !send_key_combination(*k, *modifiers, *extended, opts.restore_modifiers) {
                    log_to_state(state, "发送组合键失败（可能被提权窗口拒绝）".into());
                }
            }
        }
        ActionKind::KeySequence {
            steps,
            return_cursor,
        } => {
            let orig_cursor = if *return_cursor {
                Some(get_cursor_pos())
            } else {
                None
            };
            // 跟踪已按下未松开的合成键，stop 时全部释放，不留卡键
            let mut held: Vec<(InputKey, bool)> = Vec::new();
            for step in steps {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                match step {
                    SequenceStep::KeyEvent {
                        key,
                        pressed,
                        extended,
                    } => {
                        send_single_key_event(*key, *pressed, *extended);
                        if *pressed && !key.is_mouse_wheel() {
                            if !held.iter().any(|(k, _)| k == key) {
                                held.push((*key, *extended));
                            }
                        } else {
                            held.retain(|(k, _)| k != key);
                        }
                        if opts.key_sequence_delay_ms > 0 {
                            sleep_interruptible(opts.key_sequence_delay_ms as u64, stop);
                        }
                    }
                    SequenceStep::Delay { ms } => {
                        sleep_interruptible(*ms as u64, stop);
                    }
                    SequenceStep::CursorMove { mode, anchor, x, y } => {
                        move_cursor_step(*mode, *anchor, *x, *y);
                    }
                }
            }
            for (key, extended) in held.iter().rev() {
                send_single_key_event(*key, false, *extended);
            }
            if let Some((ox, oy)) = orig_cursor {
                set_cursor_pos(ox, oy);
            }
        }
        ActionKind::TypeText { text } => {
            let (cb, sel) =
                resolve_template_sources(text, opts.restore_clipboard, opts.paste_delay_ms, stop);
            // 单次扫描展开：剪贴板/选中文本是不透明插入值，其中的
            // %km_vk_* 字样不会被解析成按键（防注入）。
            let tokens = expand_to_tokens(text, &cb, &sel);
            // 抬起用户物理按住的修饰键，避免输入变成快捷键；结束时按
            // 重新采样的物理状态恢复。
            let lifted = lift_physical_modifiers();
            let mut held_mods: Vec<u16> = Vec::new();
            'outer: for tok in tokens {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                match tok {
                    TypeToken::Text(s) => {
                        if opts.type_text_delay_ms == 0 {
                            // 无字间延迟时整段批量发送（分块检查 stop）
                            for chunk in s.chars().collect::<Vec<_>>().chunks(128) {
                                if stop.load(Ordering::SeqCst) {
                                    break 'outer;
                                }
                                send_unicode_text(chunk);
                            }
                        } else {
                            for ch in s.chars() {
                                if stop.load(Ordering::SeqCst) {
                                    break 'outer;
                                }
                                send_unicode_char(ch);
                                sleep_interruptible(opts.type_text_delay_ms as u64, stop);
                            }
                        }
                    }
                    TypeToken::Secret(name) => {
                        // 一步也没做之前已经查过有没有
                        if let Some(s) = crate::vault::get(&name) {
                            for ch in s.chars() {
                                if stop.load(Ordering::SeqCst) {
                                    break 'outer;
                                }
                                send_unicode_char(ch);
                                sleep_interruptible(opts.type_text_delay_ms as u64, stop);
                            }
                        }
                    }
                    TypeToken::VirtualKeyPress(vk) => {
                        send_single_key_event(InputKey::VirtualKey(vk), true, false);
                        send_single_key_event(InputKey::VirtualKey(vk), false, false);
                        if opts.type_text_delay_ms > 0 {
                            sleep_interruptible(opts.type_text_delay_ms as u64, stop);
                        }
                    }
                    TypeToken::ModifierDown(vk) => {
                        send_single_key_event(InputKey::VirtualKey(vk), true, false);
                        if !held_mods.contains(&vk) {
                            held_mods.push(vk);
                        }
                    }
                    TypeToken::ModifierUp(vk) => {
                        send_single_key_event(InputKey::VirtualKey(vk), false, false);
                        held_mods.retain(|v| *v != vk);
                    }
                }
            }
            // 无论正常结束还是被 stop，释放合成修饰键并恢复物理修饰键
            for vk in held_mods.iter().rev() {
                send_single_key_event(InputKey::VirtualKey(*vk), false, false);
            }
            restore_physical_modifiers(&lifted);
        }
        ActionKind::PasteText { format, text } => {
            let backup = if opts.restore_clipboard {
                get_clipboard_text()
            } else {
                None
            };
            let (cb, sel) = resolve_template_sources(text, false, opts.paste_delay_ms, stop);
            let expanded = expand_templates(text, &cb, &sel);
            paste_text(&expanded, *format, backup, &opts, state, stop);
        }
        ActionKind::LaunchProgram {
            path,
            params,
            show_mode,
        } => {
            let (cb, sel) = resolve_template_sources(
                &format!("{path} {params}"),
                opts.restore_clipboard,
                opts.paste_delay_ms,
                stop,
            );
            let exp_path = expand_templates(path, &cb, &sel);
            let exp_params = expand_templates(params, &cb, &sel);
            if exp_path.trim().is_empty() {
                log_to_state(state, "启动程序路径为空".into());
            } else if !shell_execute(&exp_path, &exp_params, show_mode.to_win32_sw()) {
                log_to_state(state, format!("启动失败: {exp_path}"));
            }
        }
        ActionKind::OpenWebPage { url, show_mode } => {
            let (cb, sel) =
                resolve_template_sources(url, opts.restore_clipboard, opts.paste_delay_ms, stop);
            let mut exp_url = expand_templates(url, &cb, &sel).trim().to_string();
            if !exp_url.is_empty() && !exp_url.contains("://") {
                exp_url = format!("https://{exp_url}");
            }
            if !exp_url.is_empty() && !shell_execute(&exp_url, "", show_mode.to_win32_sw()) {
                log_to_state(state, format!("打开网页失败: {}", without_query(&exp_url)));
            }
        }
        ActionKind::CreateEmail {
            to,
            cc,
            bcc,
            subject,
            body,
        } => {
            let combined = format!("{to}{cc}{bcc}{subject}{body}");
            let (cb, sel) = resolve_template_sources(
                &combined,
                opts.restore_clipboard,
                opts.paste_delay_ms,
                stop,
            );
            let to = expand_templates(to, &cb, &sel);
            let cc = expand_templates(cc, &cb, &sel);
            let bcc = expand_templates(bcc, &cb, &sel);
            let subject = expand_templates(subject, &cb, &sel);
            let body = expand_templates(body, &cb, &sel);
            let mut uri = format!(
                "mailto:{}?subject={}",
                url_encode(&to),
                url_encode(&subject)
            );
            if !cc.is_empty() {
                uri.push_str(&format!("&cc={}", url_encode(&cc)));
            }
            if !bcc.is_empty() {
                uri.push_str(&format!("&bcc={}", url_encode(&bcc)));
            }
            if !body.is_empty() {
                uri.push_str(&format!("&body={}", url_encode(&body)));
            }
            if !shell_execute(&uri, "", 1) {
                log_to_state(state, "创建邮件失败（无默认邮件客户端？）".into());
            }
        }
        ActionKind::MakeScreenshot {
            source,
            include_frame,
            resize_enabled,
            resize_w,
            resize_h,
            keep_aspect,
            save_to_clipboard,
            save_to_file,
            format,
            quality,
            ask_path,
            folder,
            prefix,
            include_date,
            include_counter,
            counter,
            suffix,
        } => {
            match capture_and_save_screenshot(
                *source,
                *include_frame,
                *resize_enabled,
                *resize_w,
                *resize_h,
                *keep_aspect,
                *save_to_clipboard,
                *save_to_file,
                *format,
                *quality,
                *ask_path,
                folder,
                prefix,
                *include_date,
                *include_counter,
                *counter,
                suffix,
            ) {
                Ok(Some(path)) => {
                    log_to_state(state, format!("截图已保存: {}", path.display()));
                }
                Ok(None) => {
                    log_to_state(state, "截图已取消".into());
                }
                Err(err) => {
                    log_to_state(state, format!("截图失败: {err}"));
                }
            }
        }
        ActionKind::SystemCommand { command } => {
            execute_system_command(command, state);
        }
        ActionKind::KeyManagerControl { control } => match control {
            KmControlKind::PauseToggle => {
                let next = !shared
                    .as_ref()
                    .map(|s| s.snapshot().paused)
                    .unwrap_or_else(|| state.lock().map(|st| st.config.paused).unwrap_or(false));
                match &shared {
                    Some(s) => s.set_paused(next, true),
                    None => {
                        if let Ok(mut st) = state.lock() {
                            st.config.paused = next;
                            st.push_ui_event(EngineUiEvent::SetPaused(next));
                        }
                    }
                }
            }
            KmControlKind::Pause => match &shared {
                Some(s) => s.set_paused(true, true),
                None => {
                    if let Ok(mut st) = state.lock() {
                        st.config.paused = true;
                        st.push_ui_event(EngineUiEvent::SetPaused(true));
                    }
                }
            },
            KmControlKind::Unpause => match &shared {
                Some(s) => s.set_paused(false, true),
                None => {
                    if let Ok(mut st) = state.lock() {
                        st.config.paused = false;
                        st.push_ui_event(EngineUiEvent::SetPaused(false));
                    }
                }
            },
            KmControlKind::StopAction => {
                // 停全部排队/执行中的动作；本控制动作不经队列，不会停到自己
                match &shared {
                    Some(s) => s.stop_all_actions(),
                    None => stop.store(true, Ordering::SeqCst),
                }
            }
            KmControlKind::PreviousProfile | KmControlKind::NextProfile => {
                if profile_count > 0 {
                    let next = if matches!(control, KmControlKind::PreviousProfile) {
                        if active_profile_idx == 0 {
                            profile_count - 1
                        } else {
                            active_profile_idx - 1
                        }
                    } else {
                        (active_profile_idx + 1) % profile_count
                    };
                    switch_profile(state, &shared, next);
                }
            }
            KmControlKind::SelectProfile(name) => {
                if let Some(idx) = profile_names.iter().position(|n| n == name) {
                    switch_profile(state, &shared, idx);
                }
            }
        },
        ActionKind::ExtendedClipboard { op, slot } => {
            let slot = (*slot).min(crate::model::EXTENDED_CLIPBOARD_SLOTS - 1);
            match op {
                ExtClipboardOp::CopyTo | ExtClipboardOp::CutTo => {
                    let backup = if opts.restore_clipboard {
                        get_clipboard_text()
                    } else {
                        None
                    };
                    let seq_before = clipboard_sequence_number();
                    let vk = if matches!(op, ExtClipboardOp::CopyTo) {
                        0x43 // C
                    } else {
                        0x58 // X
                    };
                    send_ctrl_combo(vk);
                    sleep_interruptible(opts.paste_delay_ms.clamp(50, 10000) as u64, stop);
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    // 剪贴板序号未变 = 复制没发生（无选中/目标拒绝），
                    // 不把陈旧内容存进槽位
                    if clipboard_sequence_number() == seq_before {
                        log_to_state(state, "扩展剪贴板复制未生效（剪贴板未变化）".into());
                        return;
                    }
                    let Some(content) = get_clipboard_text() else {
                        log_to_state(state, "扩展剪贴板读取复制内容失败".into());
                        return;
                    };
                    if let Ok(mut st) = state.lock() {
                        if slot < st.config.extended_clipboard.len() {
                            st.config.extended_clipboard[slot] = content.clone();
                        }
                        st.push_ui_event(EngineUiEvent::UpdateClipboardSlot { slot, content });
                    }
                    if let Some(s) = &shared {
                        s.rebuild_snapshot_from_state();
                    }
                    if let Some(old) = backup {
                        let _ = set_clipboard_text(&old);
                    }
                }
                ExtClipboardOp::PasteFrom => {
                    let content = ext_slots.get(slot).cloned().unwrap_or_default();
                    let backup = if opts.restore_clipboard {
                        get_clipboard_text()
                    } else {
                        None
                    };
                    if !set_clipboard_text(&content) {
                        log_to_state(state, "扩展剪贴板写入失败，已取消粘贴".into());
                        return;
                    }
                    sleep_interruptible(opts.paste_delay_ms.clamp(20, 10000) as u64, stop);
                    if stop.load(Ordering::SeqCst) {
                        if let Some(old) = backup {
                            let _ = set_clipboard_text(&old);
                        }
                        return;
                    }
                    send_ctrl_combo(0x56); // Ctrl+V
                    if let Some(old) = backup {
                        sleep_interruptible(opts.paste_delay_ms.clamp(50, 10000) as u64, stop);
                        let _ = set_clipboard_text(&old);
                    }
                }
            }
        }
    }
}

fn switch_profile(state: &Arc<Mutex<EngineState>>, shared: &Option<Arc<Shared>>, idx: usize) {
    if let Ok(mut st) = state.lock() {
        st.config.active_profile_idx = idx;
        st.push_ui_event(EngineUiEvent::SelectProfileIdx(idx));
    }
    if let Some(s) = shared {
        // 切 profile 时清长按/待定并回放被吞键，避免旧 profile 的
        // 长按在新 profile 下触发
        s.clear_transient(true);
        s.rebuild_snapshot_from_state();
    }
}

fn sleep_interruptible(ms: u64, stop: &Arc<AtomicBool>) {
    let mut rem = ms;
    while rem > 0 && !stop.load(Ordering::SeqCst) {
        let step = rem.min(20);
        std::thread::sleep(Duration::from_millis(step));
        rem -= step;
    }
}

/// 解析模板需要的剪贴板/选中文本。选中文本经 Ctrl+C 抓取，并用剪贴板
/// 序号确认复制真的发生，未变化时返回空串而不是陈旧剪贴板内容。
fn resolve_template_sources(
    text: &str,
    restore_clipboard: bool,
    paste_delay_ms: u32,
    stop: &Arc<AtomicBool>,
) -> (String, String) {
    let cb = if needs_clipboard_text(text) {
        get_clipboard_text().unwrap_or_default()
    } else {
        String::new()
    };
    let sel = if needs_selected_text(text) && !stop.load(Ordering::SeqCst) {
        let backup = if restore_clipboard {
            get_clipboard_text()
        } else {
            None
        };
        let seq_before = clipboard_sequence_number();
        send_ctrl_combo(0x43); // Ctrl+C
        sleep_interruptible(paste_delay_ms.clamp(40, 2000) as u64, stop);
        let grabbed = if clipboard_sequence_number() != seq_before {
            get_clipboard_text().unwrap_or_default()
        } else {
            String::new()
        };
        if let Some(old) = backup {
            if clipboard_sequence_number() != seq_before {
                let _ = set_clipboard_text(&old);
            }
        }
        grabbed
    } else {
        String::new()
    };
    (cb, sel)
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'@' => {
                out.push(*b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn send_ctrl_combo(vk: u16) {
    // restore=true：抬起非目标物理修饰键并在发送后按物理状态恢复，
    // 触发时按住 Alt/Shift 不会把 Ctrl+V 变成 Ctrl+Alt+Shift+V。
    let _ = send_key_combination(
        InputKey::VirtualKey(vk),
        ModifierFlags {
            l_ctrl: true,
            ..Default::default()
        },
        false,
        true,
    );
}

// ---------------------------------------------------------------------------
// 平台分发包装（非 Windows 为无操作/空实现，保证可编译与单测）
// ---------------------------------------------------------------------------

/// 枚举当前系统中可见窗口及其可执行文件路径（用于例外规则对话框）
pub fn enumerate_running_windows() -> Vec<RunningWindowInfo> {
    #[cfg(windows)]
    {
        win_impl::enumerate_running_windows()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// 设置或取消随 Windows 启动（HKCU\...\Run）。
/// 删除失败如实报错（值不存在视为已取消）；current_exe 失败报错，
/// 绝不写入空串。每次启用都写当前 exe 路径，exe 移动后重新调用即修复。
pub fn apply_startup_registry(enable: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_impl::apply_startup_registry(enable)
    }
    #[cfg(not(windows))]
    {
        let _ = enable;
        Err("自启动注册表仅支持 Windows".into())
    }
}

/// 注册表自启动项是否已指向当前 exe（UI 启动时可据此自动修复移动过的 exe）。
pub fn startup_registry_matches_current_exe() -> bool {
    #[cfg(windows)]
    {
        win_impl::startup_registry_matches_current_exe()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn get_clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        win_impl::get_clipboard_text()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 写入剪贴板纯文本。成功返回 true；失败返回 false 且原剪贴板内容
/// 不被销毁（先分配好内存再 EmptyClipboard）。
pub fn set_clipboard_text(text: &str) -> bool {
    #[cfg(windows)]
    {
        win_impl::set_clipboard_text(text)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}

/// 同时写入纯文本格式（纯文本本身）与 RTF 格式（转义生成的 RTF 文档）。
fn set_clipboard_rtf_and_text(plain_text: &str) -> bool {
    #[cfg(windows)]
    {
        win_impl::set_clipboard_rtf_and_text(plain_text)
    }
    #[cfg(not(windows))]
    {
        let _ = plain_text;
        false
    }
}

fn clipboard_sequence_number() -> u32 {
    #[cfg(windows)]
    {
        win_impl::clipboard_sequence_number()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

fn get_cursor_pos() -> (i32, i32) {
    #[cfg(windows)]
    {
        win_impl::get_cursor_pos()
    }
    #[cfg(not(windows))]
    {
        (0, 0)
    }
}

fn set_cursor_pos(x: i32, y: i32) {
    #[cfg(windows)]
    {
        win_impl::set_cursor_pos(x, y);
    }
    #[cfg(not(windows))]
    {
        let _ = (x, y);
    }
}

/// 弹出菜单屏幕坐标：AtCaret 取文本插入点（GetGUIThreadInfo），
/// 取不到回退鼠标位置；AtMouse/Exact 按定义填充。
fn compute_menu_screen_pos(pos: &MenuPosition) -> (i32, i32) {
    match pos {
        MenuPosition::AtCaret { dx, dy } => {
            let (x, y) = caret_screen_pos().unwrap_or_else(get_cursor_pos);
            (x + dx, y + dy)
        }
        MenuPosition::AtMouse { dx, dy } => {
            let (mx, my) = get_cursor_pos();
            (mx + dx, my + dy)
        }
        MenuPosition::Exact { x, y } => (*x, *y),
    }
}

/// 当前文本插入点（caret）的屏幕坐标，取不到返回 None。
pub fn caret_screen_pos() -> Option<(i32, i32)> {
    #[cfg(windows)]
    {
        win_impl::caret_screen_pos()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn move_cursor_step(mode: CursorMoveMode, anchor: CornerAnchor, x: i32, y: i32) {
    #[cfg(windows)]
    {
        win_impl::move_cursor_step(mode, anchor, x, y);
    }
    #[cfg(not(windows))]
    {
        let _ = (mode, anchor, x, y);
    }
}

fn send_single_key_event(key: InputKey, pressed: bool, extended: bool) -> bool {
    #[cfg(windows)]
    {
        win_impl::send_single_key_event_with_extra(key, pressed, extended, INJECTED_EXTRA_INFO)
    }
    #[cfg(not(windows))]
    {
        let _ = (key, pressed, extended);
        false
    }
}

fn send_replay_event(ev: &ReplayEvent) {
    #[cfg(windows)]
    {
        win_impl::send_replay_event(ev);
    }
    #[cfg(not(windows))]
    {
        let _ = ev;
    }
}

fn send_key_combination(
    key: InputKey,
    modifiers: ModifierFlags,
    extended: bool,
    restore_modifiers: bool,
) -> bool {
    send_key_combination_with_extra(
        key,
        modifiers,
        extended,
        restore_modifiers,
        INJECTED_EXTRA_INFO,
    )
}

fn send_key_combination_with_extra(
    key: InputKey,
    modifiers: ModifierFlags,
    extended: bool,
    restore_modifiers: bool,
    extra_info: usize,
) -> bool {
    #[cfg(windows)]
    {
        win_impl::send_key_combination_with_extra(
            key,
            modifiers,
            extended,
            restore_modifiers,
            extra_info,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (key, modifiers, extended, restore_modifiers, extra_info);
        false
    }
}

/// 抬起全部物理按住的标准修饰键，返回被抬起的 VK 列表。
fn foreground_info() -> Option<ForegroundInfo> {
    win_impl::get_foreground_info_cached()
}

/// 正在运行的程序的文件名。
fn running_programs() -> Vec<String> {
    win_impl::running_programs()
}

fn lift_physical_modifiers() -> Vec<u16> {
    #[cfg(windows)]
    {
        win_impl::lift_physical_modifiers()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// 恢复之前抬起的修饰键（仅恢复此刻仍物理按住的，避免卡键竞态）。
fn restore_physical_modifiers(lifted: &[u16]) {
    #[cfg(windows)]
    {
        win_impl::restore_physical_modifiers(lifted);
    }
    #[cfg(not(windows))]
    {
        let _ = lifted;
    }
}

fn send_unicode_char(ch: char) {
    #[cfg(windows)]
    {
        win_impl::send_unicode_text(&[ch]);
    }
    #[cfg(not(windows))]
    {
        let _ = ch;
    }
}

fn send_unicode_text(chars: &[char]) {
    #[cfg(windows)]
    {
        win_impl::send_unicode_text(chars);
    }
    #[cfg(not(windows))]
    {
        let _ = chars;
    }
}

fn shell_execute(target: &str, params: &str, show_cmd: i32) -> bool {
    #[cfg(windows)]
    {
        win_impl::shell_execute(target, params, show_cmd)
    }
    #[cfg(not(windows))]
    {
        let _ = (target, params, show_cmd);
        false
    }
}

fn execute_system_command(cmd: &SysCommandKind, state: &Arc<Mutex<EngineState>>) {
    #[cfg(windows)]
    {
        win_impl::execute_system_command(cmd, state);
    }
    #[cfg(not(windows))]
    {
        let _ = (cmd, state);
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_and_save_screenshot(
    source: ScreenshotSource,
    include_frame: bool,
    resize_enabled: bool,
    resize_w: u32,
    resize_h: u32,
    keep_aspect: bool,
    save_to_clipboard: bool,
    save_to_file: bool,
    format: ImageFormatKind,
    quality: u8,
    ask_path: bool,
    folder: &str,
    prefix: &str,
    include_date: bool,
    include_counter: bool,
    counter: u32,
    suffix: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    #[cfg(windows)]
    {
        win_impl::capture_and_save_screenshot(
            source,
            include_frame,
            resize_enabled,
            resize_w,
            resize_h,
            keep_aspect,
            save_to_clipboard,
            save_to_file,
            format,
            quality,
            ask_path,
            folder,
            prefix,
            include_date,
            include_counter,
            counter,
            suffix,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (
            source,
            include_frame,
            resize_enabled,
            resize_w,
            resize_h,
            keep_aspect,
            save_to_clipboard,
            save_to_file,
            format,
            quality,
            ask_path,
            folder,
            prefix,
            include_date,
            include_counter,
            counter,
            suffix,
        );
        Err("仅支持 Windows 截图".into())
    }
}

// ---------------------------------------------------------------------------
// Windows 实现
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win_impl {
    use super::*;
    use crate::keys::vk_from_scan;
    use crate::model::{ActiveWindowOp, MonitorOp, PowerOp, Press, SoundOp};
    use crate::touchpad;
    use crate::triggers::same_modifier;
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, GlobalFree, BOOL, COLORREF, HANDLE, HGLOBAL, HINSTANCE, HWND,
        LPARAM, LRESULT, POINT, RECT, WAIT_FAILED, WAIT_OBJECT_0, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
        CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, FillRect, FrameRect, GetDC, GetDIBits,
        GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromWindow, RedrawWindow,
        ReleaseDC, SelectObject, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HBRUSH, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
        RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW, SRCCOPY,
    };
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::System::Power::SetSuspendState;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
    };
    use windows_sys::Win32::System::Shutdown::{
        ExitWindowsEx, EWX_FORCEIFHUNG, EWX_LOGOFF, EWX_REBOOT, EWX_SHUTDOWN,
    };
    use windows_sys::Win32::System::Threading::{
        CancelWaitableTimer, CreateWaitableTimerExW, GetCurrentProcess, GetCurrentThread,
        GetCurrentThreadId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
        SetThreadPriority, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE,
        PROCESS_QUERY_LIMITED_INFORMATION, THREAD_PRIORITY_HIGHEST, TIMER_ALL_ACCESS,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetKeyState, GetKeyboardLayout, MapVirtualKeyExW, MapVirtualKeyW,
        ReleaseCapture, SendInput, SetCapture, ToUnicodeEx, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_HWHEEL,
        MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
        MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
        MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        EnumWindows, FindWindowW, GetClientRect, GetCursorPos, GetForegroundWindow,
        GetGUIThreadInfo, GetMessageW, GetSystemMetrics, GetWindowPlacement, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, IsZoomed, KillTimer, LoadCursorW, MsgWaitForMultipleObjectsEx,
        PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, SetCursorPos,
        SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowPos, SetWindowsHookExW,
        ShowWindow, TranslateMessage, UnhookWindowsHookEx, WindowFromPoint, GUITHREADINFO, HHOOK,
        KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT,
        MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SC_MONITORPOWER, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
        SW_SHOW, WH_KEYBOARD_LL, WH_MOUSE_LL, WINDOWPLACEMENT, WM_CLOSE, WM_COMMAND, WM_DESTROY,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
        WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_QUIT, WM_RBUTTONDOWN,
        WM_RBUTTONUP, WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN,
        WM_XBUTTONUP, WNDCLASSW,
    };

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIB: u32 = 8;
    const SC_SCREENSAVE: u32 = 0xF140;
    const SM_XVIRTUALSCREEN: i32 = 76;
    const SM_YVIRTUALSCREEN: i32 = 77;
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;
    const CAPTUREBLT: u32 = 0x4000_0000;
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const LWA_ALPHA: u32 = 0x2;
    const ERROR_FILE_NOT_FOUND: u32 = 2;

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn monotonic_ms() -> u64 {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_millis() as u64
    }

    fn lock_tracker(shared: &Shared) -> std::sync::MutexGuard<'_, Tracker> {
        match shared.tracker.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    // -- 钩子线程 -------------------------------------------------------------

    fn install_hooks() -> (HHOOK, HHOOK) {
        unsafe {
            let hmod = GetModuleHandleW(null());
            let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), hmod, 0);
            let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hmod, 0);
            (kb, ms)
        }
    }

    pub fn run_hook_loop(weak: Weak<Shared>) {
        let Some(shared) = weak.upgrade() else {
            return;
        };
        unsafe {
            let tid = GetCurrentThreadId();
            if let Ok(mut slot) = shared.hook_tid.lock() {
                *slot = Some(tid);
            }
            // shutdown 竞态：tid 写入前已请求停止时直接退出
            if shared.shutdown_requested.load(Ordering::SeqCst) {
                shared.hook_running.store(false, Ordering::SeqCst);
                if let Ok(mut slot) = shared.hook_tid.lock() {
                    *slot = None;
                }
                return;
            }

            // 种子：锁键切换状态 + 当前物理按住的修饰键
            {
                let mut tr = lock_tracker(&shared);
                tr.locks = (
                    (GetKeyState(0x14) & 1) != 0,
                    (GetKeyState(0x90) & 1) != 0,
                    (GetKeyState(0x91) & 1) != 0,
                );
                tr.locks_seeded = true;
                for vk in [0xA0u16, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C] {
                    if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                        tr.pressed.insert(InputKey::VirtualKey(vk));
                    }
                }
            }

            let (mut kb_hook, mut ms_hook) = install_hooks();
            update_hook_state(&shared, kb_hook, ms_hook, true);

            let timer_id = SetTimer(null_mut(), 1, 50, None);
            let mut tick_count: u64 = 0;
            let mut probe_sent_at: Option<Instant> = None;
            let mut last_probe = Instant::now();

            // 钩子回调排在别的线程后面，整个系统的鼠标键盘都会跟着慢
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            let mut due = DueTimer::new();
            let mut pads = TouchSwitch::default();
            let mut msg: MSG = std::mem::zeroed();
            'run: loop {
                // 钩子回调在取消息时执行，每轮都按最新的长按重新定时
                due.arm(&shared);
                if due.wait_or_message() {
                    fire_due(&shared);
                }
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        break 'run;
                    }
                    if msg.message == WM_TIMER {
                        tick_count += 1;
                        hook_tick(
                            &shared,
                            tick_count,
                            &mut kb_hook,
                            &mut ms_hook,
                            &mut probe_sent_at,
                            &mut last_probe,
                        );
                        pads.update(&shared);
                        if shared.shutdown_requested.load(Ordering::SeqCst) {
                            break 'run;
                        }
                    } else {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }

            if timer_id != 0 {
                KillTimer(null_mut(), timer_id);
            }
            if !kb_hook.is_null() {
                UnhookWindowsHookEx(kb_hook);
            }
            if !ms_hook.is_null() {
                UnhookWindowsHookEx(ms_hook);
            }
            if let Ok(mut st) = shared.state.lock() {
                st.hook_active = false;
                st.notify_ui();
            }
            if let Ok(mut slot) = shared.hook_tid.lock() {
                if *slot == Some(tid) {
                    *slot = None;
                }
            }
            shared.hook_running.store(false, Ordering::SeqCst);
        }
    }

    fn update_hook_state(shared: &Shared, kb: HHOOK, ms: HHOOK, log_start: bool) {
        if let Ok(mut st) = shared.state.lock() {
            if kb.is_null() || ms.is_null() {
                st.hook_active = false;
                st.hook_error = Some(format!("创建全局钩子失败 (GetLastError={:?})", unsafe {
                    GetLastError()
                }));
                st.push_line(logs::Level::Error, "创建全局键盘或鼠标钩子失败".into());
                st.notify_ui();
            } else {
                st.hook_active = true;
                st.hook_error = None;
                if log_start {
                    st.push_log("全局键盘与鼠标钩子已启动 (WH_KEYBOARD_LL / WH_MOUSE_LL)".into());
                }
                st.notify_ui();
            }
        }
    }

    /// 有触控板手势时才监听触控板。
    #[derive(Default)]
    struct TouchSwitch {
        on: Option<touchpad::Listener>,
        failed: Option<Instant>,
    }

    impl TouchSwitch {
        fn update(&mut self, shared: &Arc<Shared>) {
            let snap = shared.snapshot();
            let touch = |c: &SpecialCandidate| matches!(c.special, Special::Touch { .. });
            if snap.paused || !snap.specials.iter().any(touch) {
                self.on = None;
                return;
            }
            let wait = Duration::from_secs(10);
            if self.on.is_some() || self.failed.is_some_and(|t| t.elapsed() < wait) {
                return;
            }
            let weak = Arc::downgrade(shared);
            self.on = touchpad::Listener::start(Box::new(move |fingers, motion| {
                let Some(shared) = weak.upgrade() else { return };
                let want = Special::Touch { fingers, motion };
                if !busy_with_ui(&shared) {
                    fire_special(&shared, |s| *s == want);
                }
            }));
            if self.on.is_none() {
                self.failed = Some(Instant::now());
                shared.log("监听触控板失败，稍后再试".into());
            }
        }
    }

    /// 正在捕获或录制按键，或引擎自己弹着窗口。
    fn busy_with_ui(shared: &Shared) -> bool {
        let mode = mode_snapshot(shared).is_some_and(|m| m.capture || m.record.active);
        mode || shared.modal_passthrough.load(Ordering::SeqCst) || crate::ask::in_front()
    }

    /// 第一个合条件的触发器。
    fn find_special(
        shared: &Shared,
        snapshot: &ConfigSnapshot,
        want: impl Fn(&Special) -> bool,
    ) -> Option<Arc<ActionNode>> {
        let mut locks = None;
        let mut fg = None;
        let hit = snapshot.specials.iter().find(|c| {
            if !want(&c.special) || (snapshot.paused && !c.allow_when_paused) {
                return false;
            }
            let locks = *locks.get_or_insert_with(|| lock_tracker(shared).locks);
            let fg = fg.get_or_insert_with(get_foreground_info_cached);
            condition_matches(&c.condition, &snapshot.exceptions, fg.as_ref(), locks)
        });
        hit.map(|c| c.node.clone())
    }

    fn fire_special(shared: &Arc<Shared>, want: impl Fn(&Special) -> bool) -> bool {
        let node = find_special(shared, &shared.snapshot(), want);
        let hit = node.is_some();
        if let Some(n) = node {
            shared.dispatch_node(n);
        }
        hit
    }

    /// 光标在屏幕角落停够了时间。
    fn check_corners(shared: &Arc<Shared>, pos: (i32, i32), screen: (i32, i32, i32, i32), ms: u64) {
        let snap = shared.snapshot();
        let mut waits: Vec<u32> = Vec::new();
        for c in snap.specials.iter() {
            if let Special::Corner { wait_ms, .. } = c.special {
                waits.push(wait_ms);
            }
        }
        if waits.is_empty() {
            return;
        }
        waits.sort_unstable();
        waits.dedup();
        let due = {
            let mut tr = lock_tracker(shared);
            if tr.pressed.iter().any(|k| k.is_mouse_button()) {
                return tr.corners.reset();
            }
            let Some((corner, held)) = tr.corners.on(pos, screen, ms) else {
                return;
            };
            waits.retain(|w| held >= *w as u64 && tr.corners.take(*w));
            corner
        };
        for w in waits {
            let want = Special::Corner {
                at: due,
                wait_ms: w,
            };
            fire_special(shared, |s| *s == want);
        }
    }

    fn cursor_and_screen() -> Option<((i32, i32), (i32, i32, i32, i32))> {
        unsafe {
            let mut p: POINT = std::mem::zeroed();
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let ok = GetCursorPos(&mut p) != 0
                && GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi) != 0;
            let r = mi.rcMonitor;
            ok.then_some(((p.x, p.y), (r.left, r.top, r.right, r.bottom)))
        }
    }

    /// 按住鼠标键滚动滚轮。返回是否用掉了这一格。
    fn wheel_with_button(shared: &Arc<Shared>, snapshot: &ConfigSnapshot, up: bool) -> bool {
        let held = match &lock_tracker(shared).gesture {
            Some((key, g)) if g.wheel => *key,
            _ => return false,
        };
        let want = Special::HoldWheel { button: held, up };
        let Some(node) = find_special(shared, snapshot, |s| *s == want) else {
            return false;
        };
        if let Some((_, g)) = &mut lock_tracker(shared).gesture {
            g.used = true;
        }
        shared.dispatch_node(node);
        true
    }

    /// 这个键按现在的键盘布局打出什么字；快捷键和功能键没有。
    fn typed_char(vk: u16, shift: bool, caps: bool, alt_gr: bool, layout: isize) -> Option<char> {
        unsafe {
            let mut keys = [0u8; 256];
            let mut hold = |on: bool, vks: &[usize]| {
                vks.iter().filter(|_| on).for_each(|k| keys[*k] = 0x80);
            };
            hold(shift, &[0x10, 0xA0]);
            hold(alt_gr, &[0x11, 0x12, 0xA2, 0xA5]);
            keys[0x14] = u8::from(caps);
            let scan = MapVirtualKeyExW(vk as u32, 0, layout as _);
            let mut buf = [0u16; 8];
            // 第 2 位：不改动系统里的死键状态，否则会打断用户正在输入的重音字母
            let n = ToUnicodeEx(vk as u32, scan, keys.as_ptr(), buf.as_mut_ptr(), 8, 4, layout as _);
            if n != 1 {
                return None;
            }
            char::from_u32(buf[0] as u32).filter(|c| !c.is_control())
        }
    }

    /// 记下刚打的字，返回刚打完的缩写的动作和缩写的长度。
    fn note_typed(
        shared: &Shared,
        snapshot: &ConfigSnapshot,
        c: char,
    ) -> Option<(Arc<ActionNode>, usize)> {
        let mut done: Vec<&str> = {
            let mut tr = lock_tracker(shared);
            tr.typed.push(c);
            let ends = |c: &'_ SpecialCandidate| matches!(&c.special, Special::Typed { text } if tr.typed.ends_with(text.trim()));
            let hits = snapshot.specials.iter().filter(|c| ends(c));
            hits.filter_map(|c| match &c.special {
                Special::Typed { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
        };
        // 几个都对得上时取最长的
        done.sort_by_key(|t| std::cmp::Reverse(t.trim().chars().count()));
        let (node, n) = done.into_iter().find_map(|t| {
            let hit = |s: &Special| matches!(s, Special::Typed { text } if text == t);
            Some((find_special(shared, snapshot, hit)?, t.trim().chars().count()))
        })?;
        lock_tracker(shared).typed.clear();
        Some((node, n))
    }

    /// 缩写的最后一个字不送出去，前面的用退格删掉，再执行动作。
    fn handle_typing(shared: &Arc<Shared>, snapshot: &ConfigSnapshot, key: InputKey) -> bool {
        let InputKey::VirtualKey(vk) = key else {
            return false;
        };
        let typed = |c: &SpecialCandidate| matches!(c.special, Special::Typed { .. });
        if snapshot.paused || key.is_standard_modifier() || !snapshot.specials.iter().any(typed) {
            return false;
        }
        let (hwnd, layout, own) = unsafe {
            let hwnd = GetForegroundWindow();
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(hwnd, &mut pid);
            (hwnd as isize, GetKeyboardLayout(tid) as isize, pid == std::process::id())
        };
        let m = current_modifiers(shared, snapshot, key);
        let (ctrl, alt) = (m.l_ctrl || m.r_ctrl, m.l_alt || m.r_alt);
        let alt_gr = ctrl && m.r_alt;
        let shortcut = (ctrl || alt) && !alt_gr || m.l_win || m.r_win;
        let caps = {
            let mut tr = lock_tracker(shared);
            // 在 Dction 自己的窗口里正填着缩写呢
            if own || shortcut || std::mem::replace(&mut tr.typed_in, hwnd) != hwnd {
                tr.typed.clear();
            }
            if own || shortcut {
                return false;
            }
            tr.locks.0
        };
        if vk == 0x08 {
            lock_tracker(shared).typed.back();
            return false;
        }
        let Some(c) = typed_char(vk, m.l_shift || m.r_shift, caps, alt_gr, layout) else {
            // 光标可能已经挪走，之前打的不作数
            if !matches!(vk, 0x14 | 0x90 | 0x91) {
                lock_tracker(shared).typed.clear();
            }
            return false;
        };
        let Some((node, n)) = note_typed(shared, snapshot, c) else {
            return false;
        };
        lock_tracker(shared).suppressed.insert(key, Instant::now());
        let erase: Vec<INPUT> = (1..n)
            .flat_map(|_| [true, false])
            .map(|down| make_key_input(0x08, down, false, INJECTED_EXTRA_INFO))
            .collect();
        if !erase.is_empty() && send_input_batch(&erase).is_err() {
            shared.log_try("没能删掉缩写（可能被提权窗口拒绝）".into());
        }
        shared.dispatch_node(node);
        true
    }

    /// 长按与二次按键的到点唤醒。50ms 的轮询会让 100ms 的长按拖到 150ms 以上，
    /// 所以按最近的到点时刻单独定一个高精度定时器。
    struct DueTimer {
        handle: HANDLE,
        armed: Option<u64>,
    }

    impl DueTimer {
        fn new() -> Self {
            let handle = unsafe {
                let h = CreateWaitableTimerExW(
                    null(),
                    null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                );
                if h.is_null() {
                    // 旧系统没有高精度定时器
                    CreateWaitableTimerExW(null(), null(), 0, TIMER_ALL_ACCESS)
                } else {
                    h
                }
            };
            Self {
                handle,
                armed: None,
            }
        }

        fn arm(&mut self, shared: &Shared) {
            let next = {
                let tr = lock_tracker(shared);
                let holds = tr.holds.values().filter_map(|h| h.machine.due_ms());
                let second = tr.pending.as_ref().map(|p| p.machine.deadline_ms);
                let gesture = tr.gesture.as_ref().and_then(|(_, g)| g.due_ms());
                holds.chain(second).chain(gesture).min()
            };
            if self.handle.is_null() || next == self.armed {
                return;
            }
            self.armed = next;
            unsafe {
                match next {
                    Some(at) => {
                        // 相对时间，单位 100ns
                        let ms = at.saturating_sub(monotonic_ms()).max(1) as i64;
                        SetWaitableTimer(self.handle, &(-ms * 10_000), 0, None, null(), 0);
                    }
                    None => {
                        CancelWaitableTimer(self.handle);
                    }
                }
            }
        }

        /// 等到点或有消息，返回是否到点。
        fn wait_or_message(&mut self) -> bool {
            let n = u32::from(!self.handle.is_null());
            let r = unsafe {
                MsgWaitForMultipleObjectsEx(
                    n,
                    &self.handle,
                    INFINITE,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if r == WAIT_FAILED {
                std::thread::sleep(Duration::from_millis(1));
            }
            let hit = n == 1 && r == WAIT_OBJECT_0;
            if hit {
                self.armed = None;
            }
            hit
        }
    }

    impl Drop for DueTimer {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { CloseHandle(self.handle) };
            }
        }
    }

    /// 触发到点的长按，回放等不到第二键的第一键。
    fn fire_due(shared: &Arc<Shared>) {
        let now_ms = monotonic_ms();

        // 长按到阈值触发（按住期间，不等松开）
        let mut fire_nodes: Vec<Arc<ActionNode>> = Vec::new();
        let mut pending_replay: Vec<ReplayEvent> = Vec::new();
        {
            let mut tr = lock_tracker(shared);
            for entry in tr.holds.values_mut() {
                if entry.machine.on_tick(now_ms) {
                    fire_nodes.push(entry.node.clone());
                }
            }
            if tr
                .gesture
                .as_ref()
                .and_then(|(_, g)| g.due_ms())
                .is_some_and(|t| t <= now_ms)
            {
                if let Some((key, g)) = tr.gesture.take() {
                    match &g.fallback {
                        Some(c) => {
                            tr.suppressed.insert(key, Instant::now());
                            fire_nodes.push(c.node.clone());
                        }
                        None => {
                            tr.passthrough.insert(key);
                            pending_replay.push(g.press(key));
                        }
                    }
                }
            }
            let pending_expired = tr
                .pending
                .as_mut()
                .map(|p| p.machine.on_tick(now_ms).is_some())
                .unwrap_or(false);
            if pending_expired {
                if let Some(pending) = tr.pending.take() {
                    if let Some(first) = pending.machine.first_key {
                        let still_down = tr.pressed.contains(&first);
                        if still_down {
                            tr.passthrough.insert(first);
                        }
                        pending_replay.push(ReplayEvent {
                            key: first,
                            pressed: true,
                            extended: pending.extended,
                            pos: Some(pending.down_pos),
                            restore_cursor: !still_down && first.is_mouse_button(),
                        });
                        if !still_down {
                            pending_replay.push(ReplayEvent {
                                key: first,
                                pressed: false,
                                extended: pending.extended,
                                pos: Some(pending.down_pos),
                                restore_cursor: false,
                            });
                        }
                    }
                }
            }
        }
        if shared.snapshot().paused {
            // 暂停期间长按不执行（正常路径暂停时已清理，这里兜底）
            if !fire_nodes.is_empty() {
                shared.clear_transient(true);
            }
        } else {
            for node in fire_nodes {
                shared.dispatch_node(node);
            }
        }
        shared.enqueue_replay(pending_replay);
    }

    /// 钩子线程 50ms 定时器：捕获超时、对账、摘钩探针，并兜底长按与二次超时。
    fn hook_tick(
        shared: &Arc<Shared>,
        tick_count: u64,
        kb_hook: &mut HHOOK,
        ms_hook: &mut HHOOK,
        probe_sent_at: &mut Option<Instant>,
        last_probe: &mut Instant,
    ) {
        fire_due(shared);
        if let Some((pos, screen)) = cursor_and_screen().filter(|_| !busy_with_ui(shared)) {
            check_corners(shared, pos, screen, monotonic_ms());
        }

        // 捕获超时自动取消
        let capture_expired = {
            let tr = lock_tracker(shared);
            tr.capture_started
                .map(|t| t.elapsed() > Duration::from_millis(CAPTURE_TIMEOUT_MS))
                .unwrap_or(false)
        };
        if capture_expired {
            if let Ok(mut st) = shared.state.try_lock() {
                if st.capture_mode {
                    st.capture_mode = false;
                    st.push_log("按键捕获超时，已自动取消".into());
                }
            }
            let mut tr = lock_tracker(shared);
            tr.capture_started = None;
            tr.capture_pending_modifier = None;
        }

        // 每秒对账一次按键状态
        if tick_count % 20 == 0 {
            reconcile_pressed(shared);
        }

        // 摘钩探针：每 5 秒发一个会被钩子吞掉的合成事件，
        // 400ms 内没被看到说明钩子已被系统摘除，自动重装。
        if let Some(sent) = *probe_sent_at {
            if sent.elapsed() > Duration::from_millis(400) {
                let kb_seen = shared.probe_kb_seen.load(Ordering::SeqCst);
                let ms_seen = shared.probe_ms_seen.load(Ordering::SeqCst);
                *probe_sent_at = None;
                *last_probe = Instant::now();
                // 前台是管理员权限的窗口时，系统会悄悄拦下探针。两个都没到、
                // 真实输入却一直收得到，说明钩子还在，重装反而会漏掉按键。
                let since = monotonic_ms().saturating_sub(sent.elapsed().as_millis() as u64);
                let alive = shared.last_callback_ms.load(Ordering::Relaxed) > since;
                if probe_means_unhooked(kb_seen, ms_seen, alive) {
                    unsafe {
                        if !kb_hook.is_null() {
                            UnhookWindowsHookEx(*kb_hook);
                        }
                        if !ms_hook.is_null() {
                            UnhookWindowsHookEx(*ms_hook);
                        }
                    }
                    let (kb, ms) = install_hooks();
                    *kb_hook = kb;
                    *ms_hook = ms;
                    shared.log(format!(
                        "检测到钩子可能已被系统摘除 (键盘探针={kb_seen}, 鼠标探针={ms_seen})，已自动重装"
                    ));
                    update_hook_state(shared, kb, ms, false);
                }
            }
        } else if last_probe.elapsed() > Duration::from_secs(5)
            && !shared.shutdown_requested.load(Ordering::SeqCst)
        {
            shared.probe_kb_seen.store(false, Ordering::SeqCst);
            shared.probe_ms_seen.store(false, Ordering::SeqCst);
            if send_probe() {
                *probe_sent_at = Some(Instant::now());
            } else {
                // SendInput 本身被拒时不误判摘钩，下个周期再试
                *last_probe = Instant::now();
            }
        }
    }

    /// 只有一个探针没到，是那个钩子掉了；两个都没到，要再看有没有真实输入。
    fn probe_means_unhooked(kb_seen: bool, ms_seen: bool, real_input: bool) -> bool {
        match (kb_seen, ms_seen) {
            (true, true) => false,
            (false, false) => !real_input,
            _ => true,
        }
    }

    fn send_probe() -> bool {
        // 位移或滚动量为 0 的鼠标事件不会交给钩子，会被误判成掉钩。
        // 移动 1 像素会，并且被钩子吞掉，光标不会真的动。
        let inputs = [
            make_key_input(0xFF, true, false, PROBE_EXTRA_INFO),
            make_key_input(0xFF, false, false, PROBE_EXTRA_INFO),
            make_mouse_input(MOUSEEVENTF_MOVE, 0, probe_dx(), 0, PROBE_EXTRA_INFO),
        ];
        send_input_batch(&inputs).is_ok()
    }

    /// 朝屏幕中间移动，光标贴着屏幕边时也不会被截成 0。
    fn probe_dx() -> i32 {
        unsafe {
            let mut p: POINT = std::mem::zeroed();
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetCursorPos(&mut p) != 0
                && GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi) != 0
                && p.x > (mi.rcMonitor.left + mi.rcMonitor.right) / 2
            {
                -1
            } else {
                1
            }
        }
    }

    /// 状态对账：用 GetAsyncKeyState 修正 pressed/suppressed/holds，
    /// UAC/锁屏/摘钩期间漏掉的 keyup 自动自愈，不留卡位修饰键。
    fn reconcile_pressed(shared: &Arc<Shared>) {
        fn async_down(key: InputKey) -> Option<bool> {
            let vk = match key {
                InputKey::VirtualKey(vk) => vk as i32,
                InputKey::MouseLeft => 0x01,
                InputKey::MouseRight => 0x02,
                InputKey::MouseMiddle => 0x04,
                InputKey::MouseX1 => 0x05,
                InputKey::MouseX2 => 0x06,
                _ => return None,
            };
            Some(unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 })
        }

        let mut release_events: Vec<ReplayEvent> = Vec::new();
        let mut fire_nodes: Vec<Arc<ActionNode>> = Vec::new();
        {
            let mut tr = lock_tracker(shared);
            // 被吞掉的按键，系统状态始终是“没按下”，不能据此认定已经松开，
            // 否则正按着的长按会被当成短按。超过时限才当作漏掉了松开。
            let now_ms = monotonic_ms();
            let now = Instant::now();
            let swallowed =
                |tr: &Tracker, k: &InputKey| {
                    tr.holds.get(k).is_some_and(|h| {
                        now_ms.saturating_sub(h.machine.down_ms) < SWALLOWED_MAX_MS
                    }) || tr.gesture.as_ref().is_some_and(|(g, e)| {
                        g == k && now_ms.saturating_sub(e.down_ms) < SWALLOWED_MAX_MS
                    }) || tr.suppressed.get(k).is_some_and(|t| {
                        now.duration_since(*t) < Duration::from_millis(SWALLOWED_MAX_MS)
                    })
                };
            // pressed 中物理已松开的键：移除；若有长按条目按松开处置
            let stale: Vec<InputKey> = tr
                .pressed
                .iter()
                .copied()
                .filter(|k| async_down(*k) == Some(false) && !swallowed(&tr, k))
                .collect();
            for key in stale {
                tr.pressed.remove(&key);
                tr.passthrough.remove(&key);
                if tr.gesture.as_ref().is_some_and(|(g, _)| *g == key) {
                    tr.gesture = None;
                }
                if let Some(mut entry) = tr.holds.remove(&key) {
                    match entry.machine.on_up(monotonic_ms()) {
                        HoldRelease::Replay => {
                            release_events.push(ReplayEvent {
                                key,
                                pressed: true,
                                extended: entry.extended,
                                pos: Some(entry.down_pos),
                                restore_cursor: key.is_mouse_button(),
                            });
                            release_events.push(ReplayEvent {
                                key,
                                pressed: false,
                                extended: entry.extended,
                                pos: Some(entry.down_pos),
                                restore_cursor: false,
                            });
                        }
                        HoldRelease::Fire => fire_nodes.push(entry.node.clone()),
                        HoldRelease::Suppress => {}
                    }
                }
            }
            // suppressed 中超过时限的：keyup 已漏，清理
            tr.suppressed.retain(|key, since| {
                !(async_down(*key) == Some(false)
                    && now.duration_since(*since) > Duration::from_millis(SWALLOWED_MAX_MS))
            });
            // 修饰键物理状态补录（钩子安装时已按住/漏掉 keydown 的情况）
            for vk in [0xA0u16, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C] {
                let key = InputKey::VirtualKey(vk);
                if async_down(key) == Some(true) {
                    tr.pressed.insert(key);
                }
            }
            // 录制已停但残留 recorded_down 时清理
            if !tr.recorded_down.is_empty() {
                if let Ok(st) = shared.state.try_lock() {
                    if !st.record_settings.active {
                        tr.recorded_down.clear();
                    }
                }
            }
        }
        for node in fire_nodes {
            if !shared.snapshot().paused {
                shared.dispatch_node(node);
            }
        }
        shared.enqueue_replay(release_events);
    }

    // -- 钩子回调 ---------------------------------------------------------------

    fn note_lock_toggle(shared: &Shared, vk: u16) {
        let mut tr = lock_tracker(shared);
        match vk {
            0x14 => tr.locks.0 = !tr.locks.0,
            0x90 => tr.locks.1 = !tr.locks.1,
            0x91 => tr.locks.2 = !tr.locks.2,
            _ => {}
        }
    }

    unsafe extern "system" fn keyboard_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            let is_down = wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN;
            let is_up = wparam as u32 == WM_KEYUP || wparam as u32 == WM_SYSKEYUP;
            let injected = (kb.flags & LLKHF_INJECTED) != 0;
            let extra = kb.dwExtraInfo;
            let extended = (kb.flags & LLKHF_EXTENDED) != 0;
            // 左右修饰键区分：右 Shift 扫描码 0x36 无 extended 位（见 keys::vk_from_scan）
            let vk = vk_from_scan(kb.vkCode as u16, kb.scanCode, extended);
            let key = InputKey::VirtualKey(vk);

            if let Some(shared) = global_shared() {
                shared
                    .last_callback_ms
                    .store(monotonic_ms(), Ordering::Relaxed);
                if extra == PROBE_EXTRA_INFO {
                    shared.probe_kb_seen.store(true, Ordering::SeqCst);
                    return 1;
                }
                if is_down && matches!(vk, 0x14 | 0x90 | 0x91) {
                    // 锁键切换跟踪：物理键只认边沿（pressed 中没有才算），
                    // 合成键每次 down 都切换系统状态
                    let is_repeat = !injected && lock_tracker(&shared).pressed.contains(&key);
                    if !is_repeat {
                        note_lock_toggle(&shared, vk);
                    }
                }
                if matches!(
                    extra,
                    INJECTED_EXTRA_INFO | REPLAY_EXTRA_INFO | DIRECT_REMAP_EXTRA_INFO
                ) {
                    // 自己合成的输入直接放行，不参与匹配/捕获/录制
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
                if is_down || is_up {
                    let pos = get_cursor_pos();
                    let suppress = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        handle_input_event(&shared, key, is_down, extended, injected, extra, pos)
                    }))
                    .unwrap_or_else(|_| {
                        shared.safety_reset();
                        false
                    });
                    if suppress {
                        return 1;
                    }
                }
            }
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }

    unsafe extern "system" fn mouse_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let ms = &*(lparam as *const MSLLHOOKSTRUCT);
            let injected = (ms.flags & LLMHF_INJECTED) != 0;
            let extra = ms.dwExtraInfo;
            let pos = (ms.pt.x, ms.pt.y);

            if let Some(shared) = global_shared() {
                shared
                    .last_callback_ms
                    .store(monotonic_ms(), Ordering::Relaxed);
                if extra == PROBE_EXTRA_INFO {
                    shared.probe_ms_seen.store(true, Ordering::SeqCst);
                    return 1;
                }
                if matches!(
                    extra,
                    INJECTED_EXTRA_INFO | REPLAY_EXTRA_INFO | DIRECT_REMAP_EXTRA_INFO
                ) {
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
                if wparam as u32 == WM_MOUSEMOVE {
                    if !injected {
                        handle_mouse_move(&shared, pos);
                    }
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
                let parsed: Option<(InputKey, bool)> = match wparam as u32 {
                    WM_LBUTTONDOWN => Some((InputKey::MouseLeft, true)),
                    WM_LBUTTONUP => Some((InputKey::MouseLeft, false)),
                    WM_RBUTTONDOWN => Some((InputKey::MouseRight, true)),
                    WM_RBUTTONUP => Some((InputKey::MouseRight, false)),
                    WM_MBUTTONDOWN => Some((InputKey::MouseMiddle, true)),
                    WM_MBUTTONUP => Some((InputKey::MouseMiddle, false)),
                    WM_XBUTTONDOWN => {
                        let xbtn = (ms.mouseData >> 16) & 0xFFFF;
                        Some((
                            if xbtn == 1 {
                                InputKey::MouseX1
                            } else {
                                InputKey::MouseX2
                            },
                            true,
                        ))
                    }
                    WM_XBUTTONUP => {
                        let xbtn = (ms.mouseData >> 16) & 0xFFFF;
                        Some((
                            if xbtn == 1 {
                                InputKey::MouseX1
                            } else {
                                InputKey::MouseX2
                            },
                            false,
                        ))
                    }
                    WM_MOUSEWHEEL => {
                        let delta = ((ms.mouseData >> 16) & 0xFFFF) as i16;
                        Some((
                            if delta > 0 {
                                InputKey::MouseWheelUp
                            } else {
                                InputKey::MouseWheelDown
                            },
                            true,
                        ))
                    }
                    WM_MOUSEHWHEEL => {
                        let delta = ((ms.mouseData >> 16) & 0xFFFF) as i16;
                        Some((
                            if delta > 0 {
                                InputKey::MouseWheelRight
                            } else {
                                InputKey::MouseWheelLeft
                            },
                            true,
                        ))
                    }
                    _ => None,
                };
                if let Some((key, is_down)) = parsed {
                    let suppress = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        handle_input_event(&shared, key, is_down, false, injected, extra, pos)
                    }))
                    .unwrap_or_else(|_| {
                        shared.safety_reset();
                        false
                    });
                    if suppress {
                        return 1;
                    }
                }
            }
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }

    /// 鼠标长按期间移动超过阈值：取消长按、立即在按下位置补发 down，
    /// 后续移动/松开自然放行，拖拽语义保留。
    fn handle_mouse_move(shared: &Arc<Shared>, pos: (i32, i32)) {
        let mut replay: Vec<ReplayEvent> = Vec::new();
        {
            let mut tr = lock_tracker(shared);
            if let Some((_, g)) = &mut tr.gesture {
                g.path.push(pos);
            }
            if tr.gesture.as_ref().is_some_and(|(_, g)| g.is_drag(pos)) {
                if let Some((key, g)) = tr.gesture.take() {
                    tr.passthrough.insert(key);
                    replay.push(g.press(key));
                }
            }
            let drag_key = tr.holds.iter().find_map(|(key, entry)| {
                if key.is_mouse_button()
                    && !entry.machine.fired
                    && ((pos.0 - entry.down_pos.0).abs() > 8
                        || (pos.1 - entry.down_pos.1).abs() > 8)
                {
                    Some(*key)
                } else {
                    None
                }
            });
            if let Some(key) = drag_key {
                if let Some(entry) = tr.holds.remove(&key) {
                    tr.passthrough.insert(key);
                    replay.push(ReplayEvent {
                        key,
                        pressed: true,
                        extended: entry.extended,
                        pos: Some(entry.down_pos),
                        restore_cursor: false,
                    });
                }
            }
        }
        shared.enqueue_replay(replay);
    }

    fn current_modifiers(
        shared: &Shared,
        snapshot: &ConfigSnapshot,
        exclude_key: InputKey,
    ) -> ModifierFlags {
        let tr = lock_tracker(shared);
        let mut m = ModifierFlags {
            l_alt: tr.pressed.contains(&InputKey::VirtualKey(0xA4)),
            r_alt: tr.pressed.contains(&InputKey::VirtualKey(0xA5)),
            l_ctrl: tr.pressed.contains(&InputKey::VirtualKey(0xA2)),
            r_ctrl: tr.pressed.contains(&InputKey::VirtualKey(0xA3)),
            l_shift: tr.pressed.contains(&InputKey::VirtualKey(0xA0)),
            r_shift: tr.pressed.contains(&InputKey::VirtualKey(0xA1)),
            l_win: tr.pressed.contains(&InputKey::VirtualKey(0x5B)),
            r_win: tr.pressed.contains(&InputKey::VirtualKey(0x5C)),
            user_mods: 0,
        };
        m.clear_key(exclude_key);
        for (i, um) in snapshot.user_modifiers.iter().take(16).enumerate() {
            if let Some(uk) = um.key {
                if uk != exclude_key && tr.pressed.contains(&uk) {
                    m.user_mods |= 1 << i;
                }
            }
        }
        m
    }

    /// 外部程序化输入的修饰键状态（物理 pressed 表里没有合成键，
    /// 用 GetAsyncKeyState 采样标准修饰键）。
    fn current_modifiers_async(
        shared: &Shared,
        snapshot: &ConfigSnapshot,
        exclude_key: InputKey,
    ) -> ModifierFlags {
        let down = |vk: i32| unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
        let mut m = ModifierFlags {
            l_alt: down(0xA4),
            r_alt: down(0xA5),
            l_ctrl: down(0xA2),
            r_ctrl: down(0xA3),
            l_shift: down(0xA0),
            r_shift: down(0xA1),
            l_win: down(0x5B),
            r_win: down(0x5C),
            user_mods: 0,
        };
        m.clear_key(exclude_key);
        let tr = lock_tracker(shared);
        for (i, um) in snapshot.user_modifiers.iter().take(16).enumerate() {
            if let Some(uk) = um.key {
                if uk != exclude_key && tr.pressed.contains(&uk) {
                    m.user_mods |= 1 << i;
                }
            }
        }
        m
    }

    struct ModeSnapshot {
        capture: bool,
        record: RecordSettings,
        record_stop_vk: u16,
        remap_keys: bool,
        remap_mouse: bool,
    }

    fn mode_snapshot(shared: &Shared) -> Option<ModeSnapshot> {
        let st = shared.state.try_lock().ok()?;
        Some(ModeSnapshot {
            capture: st.capture_mode,
            record: st.record_settings.clone(),
            record_stop_vk: st.config.options.record_stop_vk,
            remap_keys: st.config.options.remap_programmatic_keys,
            remap_mouse: st.config.options.remap_programmatic_mouse,
        })
    }

    /// 核心输入事件处理。返回 true = 吞掉该事件。
    /// 回调只做：更新按键表（短锁）→ 查快照索引 → 入队派发/回放。
    /// 不深拷贝配置、不在持锁时做 IO；状态锁拿不到时仍正确处理
    /// suppressed 的 keyup，不产生孤儿 keyup。
    fn handle_input_event(
        shared: &Arc<Shared>,
        key: InputKey,
        is_down: bool,
        extended: bool,
        injected: bool,
        extra_info: usize,
        pos: (i32, i32),
    ) -> bool {
        let snapshot = shared.snapshot();
        let mode = mode_snapshot(shared);

        // 1. 更新按键表（捕获/录制/程序化过滤路径也更新，状态不残留；
        //    自己合成的输入已在钩子入口放行，不会进到这里）。
        let is_repeat = {
            let mut tr = lock_tracker(shared);
            if is_down {
                if key.is_mouse_wheel() {
                    false
                } else {
                    !tr.pressed.insert(key)
                }
            } else {
                tr.pressed.remove(&key);
                false
            }
        };
        if !injected && !is_repeat {
            let tapped = {
                let mut tr = lock_tracker(shared);
                if is_down && key.is_mouse_button() {
                    tr.typed.clear();
                }
                tr.taps.on(key, is_down, monotonic_ms())
            };
            if let Some(k) = tapped.filter(|_| !busy_with_ui(shared)) {
                fire_special(shared, |s| match s {
                    Special::DoubleTap { key, side } => same_modifier(k, *key, *side),
                    _ => false,
                });
            }
        }

        // 2. 安全复位组合：清全部状态并放行
        if is_down && !injected {
            let mods = current_modifiers(shared, &snapshot, key);
            let ctrl = mods.l_ctrl || mods.r_ctrl;
            let shift = mods.l_shift || mods.r_shift;
            let alt = mods.l_alt || mods.r_alt;
            let win = mods.l_win || mods.r_win;
            let safety = (key == InputKey::VirtualKey(0x1B) && ctrl && shift && !alt && !win)
                || (key == InputKey::VirtualKey(0x2E) && ctrl && alt && !shift && !win);
            if safety {
                shared.safety_reset();
                return false;
            }
        }

        // 引擎模态交互（区域选区/保存对话框/回答中途询问）期间输入直通
        if shared.modal_passthrough.load(Ordering::SeqCst) || crate::ask::in_front() {
            if !is_down {
                return lock_tracker(shared).suppressed.remove(&key).is_some();
            }
            return false;
        }

        // 3. 回放门控：回放任务未执行完时，后续物理输入排队等待，
        //    保证回放不被后续按键超车（门控有 1 秒上限防冻结）。
        //    捕获/录制是界面交互，不受门控影响。
        let in_capture_or_record = mode
            .as_ref()
            .map(|m| m.capture || m.record.active)
            .unwrap_or(false);
        if !injected && !in_capture_or_record && shared.gate_active() {
            // 已回放 down 且仍物理按住的键，其重复/松开直接放行
            let passthrough = lock_tracker(shared).passthrough.contains(&key);
            if !passthrough {
                shared.enqueue_gate_job(JobKind::Held(ReplayEvent {
                    key,
                    pressed: is_down,
                    extended,
                    pos: Some(pos),
                    restore_cursor: false,
                }));
                return true;
            }
        }

        // 4. 松开事件
        if !is_down {
            return handle_key_up(shared, &snapshot, &mode, key, extended, pos);
        }

        // 5. 捕获模式（合成输入不参与捕获，避免被其它程序误绑）
        if let Some(m) = &mode {
            if m.capture {
                if injected {
                    return false;
                }
                return handle_capture_down(shared, &snapshot, key, extended, is_repeat);
            }
        }

        // 6. 录制模式（停止键优先）。别的程序模拟的按键也录，自己发出的进不到这里
        if let Some(m) = &mode {
            if m.record.active {
                if let InputKey::VirtualKey(vk) = key {
                    if !is_repeat && vk == m.record_stop_vk {
                        if let Ok(mut st) = shared.state.try_lock() {
                            st.record_settings.active = false;
                            st.push_log("宏录制已停止".into());
                        }
                        let mut tr = lock_tracker(shared);
                        tr.suppressed.insert(key, Instant::now());
                        tr.recorded_down.clear();
                        return true;
                    }
                }
                // 点在自己窗口上的是在操作界面（例如“停止录制”），照常生效，不录
                if key.is_mouse() && over_own_window(pos) {
                    return false;
                }
                return handle_record_event(shared, m, key, true, extended, pos);
            }
        }

        // 7. 外部程序化输入过滤
        if injected {
            let remap = match &mode {
                Some(m) => {
                    if key.is_mouse() {
                        m.remap_mouse
                    } else {
                        m.remap_keys
                    }
                }
                None => false,
            };
            if !remap {
                return false;
            }
        }

        // 8. 长按重复事件：已在跟踪的长按键只更新状态机
        if is_repeat {
            let fire_node = {
                let mut tr = lock_tracker(shared);
                match tr.holds.get_mut(&key) {
                    Some(entry) => {
                        if entry.machine.on_repeat(monotonic_ms()) {
                            Some(entry.node.clone())
                        } else {
                            None
                        }
                    }
                    None => None,
                }
            };
            if let Some(node) = fire_node {
                if !snapshot.paused {
                    shared.dispatch_node(node);
                }
                return true;
            }
            if lock_tracker(shared).holds.contains_key(&key) {
                return true;
            }
            if lock_tracker(shared).passthrough.contains(&key) {
                return false;
            }
            // 普通触发的自动重复走下面的匹配（按动作类型限流/去抖）
        }

        // 9. 二次按键：待定第一键存在时先判定当前边沿
        if !is_repeat && !injected {
            let outcome = {
                let mut tr = lock_tracker(shared);
                match tr.pending.as_mut() {
                    Some(pending) => {
                        let second_keys: Vec<InputKey> = pending
                            .candidates
                            .iter()
                            .filter_map(|c| c.second_press)
                            .collect();
                        pending.machine.on_next_key(
                            key,
                            key.is_standard_modifier(),
                            is_repeat,
                            &second_keys,
                        )
                    }
                    None => SecondOutcome::Ignore,
                }
            };
            match outcome {
                SecondOutcome::Fire => {
                    let pending = {
                        let mut tr = lock_tracker(shared);
                        let pending = tr.pending.take();
                        // 第一键仍按住时其松开也要吞，避免孤儿 keyup
                        if let Some(p) = &pending {
                            if let Some(first) = p.machine.first_key {
                                if tr.pressed.contains(&first) {
                                    tr.suppressed.insert(first, Instant::now());
                                }
                            }
                        }
                        pending
                    };
                    if let Some(pending) = pending {
                        if let Some(cand) = pending
                            .candidates
                            .iter()
                            .find(|c| c.second_press == Some(key))
                        {
                            if !key.is_mouse_wheel() {
                                lock_tracker(shared).suppressed.insert(key, Instant::now());
                            }
                            if !snapshot.paused || cand.allow_when_paused {
                                shared.dispatch_node(cand.node.clone());
                            }
                            return true;
                        }
                    }
                    return true;
                }
                SecondOutcome::ReplayFirstAndProcess => {
                    let pending = lock_tracker(shared).pending.take();
                    if let Some(pending) = pending {
                        if let Some(first) = pending.machine.first_key {
                            let still_down = lock_tracker(shared).pressed.contains(&first);
                            if still_down {
                                lock_tracker(shared).passthrough.insert(first);
                            }
                            let mut events = vec![ReplayEvent {
                                key: first,
                                pressed: true,
                                extended: pending.extended,
                                pos: Some(pending.down_pos),
                                restore_cursor: !still_down && first.is_mouse_button(),
                            }];
                            if !still_down {
                                events.push(ReplayEvent {
                                    key: first,
                                    pressed: false,
                                    extended: pending.extended,
                                    pos: Some(pending.down_pos),
                                    restore_cursor: false,
                                });
                            }
                            shared.enqueue_replay(events);
                        }
                    }
                    // 当前键继续正常处理；若最终放行则改为排队等待回放，
                    // 保证顺序（第一键回放在前，当前键在后）
                    let suppress = handle_trigger_match(
                        shared, &snapshot, key, extended, injected, extra_info, pos, is_repeat,
                    );
                    if !suppress && !key.is_mouse_wheel() {
                        shared.enqueue_gate_job(JobKind::Held(ReplayEvent {
                            key,
                            pressed: true,
                            extended,
                            pos: Some(pos),
                            restore_cursor: false,
                        }));
                        return true;
                    }
                    return suppress;
                }
                SecondOutcome::Ignore => {}
            }
        }

        // 10. 常规触发匹配；没用上的按键再看是不是在打缩写
        handle_trigger_match(
            shared, &snapshot, key, extended, injected, extra_info, pos, is_repeat,
        ) || (!injected && handle_typing(shared, &snapshot, key))
    }

    /// 松开手势键：画了就找对应的动作，没画就按单击处理。
    fn finish_gesture(
        shared: &Arc<Shared>,
        snapshot: &ConfigSnapshot,
        key: InputKey,
        g: &GestureEntry,
    ) {
        if g.used {
            return;
        }
        if g.path.moved() && !g.candidates.is_empty() {
            let hit = g.path.strokes().and_then(|s| {
                let ok = |c: &&Arc<Candidate>| !snapshot.paused || c.allow_when_paused;
                g.candidates.iter().filter(ok).find(|c| c.gesture == s)
            });
            if let Some(c) = hit {
                shared.dispatch_node(c.node.clone());
            }
            return;
        }
        match &g.fallback {
            // 长按没按够，和没有普通动作一样，还回一次单击
            Some(c) if !c.long_press => fire_plain(shared, c),
            _ => {
                let down = ReplayEvent {
                    restore_cursor: true,
                    ..g.press(key)
                };
                let up = ReplayEvent {
                    pressed: false,
                    ..g.press(key)
                };
                shared.enqueue_replay(vec![down, up]);
            }
        }
    }

    /// 执行一个普通触发的动作。
    fn fire_plain(shared: &Arc<Shared>, cand: &Candidate) {
        if cand.is_blocking {
            return;
        }
        match &cand.node.kind {
            ActionKind::KeyCombination {
                key: Some(key),
                modifiers,
                extended,
                ..
            } if cand.is_direct_remap => shared.enqueue_gate_job(JobKind::InjectCombo {
                key: *key,
                modifiers: *modifiers,
                extended: *extended,
            }),
            _ => shared.dispatch_node(cand.node.clone()),
        }
    }

    fn handle_key_up(
        shared: &Arc<Shared>,
        snapshot: &ConfigSnapshot,
        mode: &Option<ModeSnapshot>,
        key: InputKey,
        extended: bool,
        pos: (i32, i32),
    ) -> bool {
        let drawn = {
            let mut tr = lock_tracker(shared);
            match &tr.gesture {
                Some((g, _)) if *g == key => tr.gesture.take(),
                _ => None,
            }
        };
        if let Some((_, mut g)) = drawn {
            g.path.push(pos);
            finish_gesture(shared, snapshot, key, &g);
            return true;
        }

        // 长按松开判定（多槽位按key取）
        let hold = lock_tracker(shared).holds.remove(&key);
        if let Some(mut entry) = hold {
            match entry.machine.on_up(monotonic_ms()) {
                HoldRelease::Replay => {
                    // 短按回放：鼠标在按下位置补发完整点击并恢复光标；
                    // 键盘补发 down+up。走串行队列+门控保序。
                    shared.enqueue_replay(vec![
                        ReplayEvent {
                            key,
                            pressed: true,
                            extended: entry.extended,
                            pos: Some(entry.down_pos),
                            restore_cursor: key.is_mouse_button(),
                        },
                        ReplayEvent {
                            key,
                            pressed: false,
                            extended: entry.extended,
                            pos: Some(entry.down_pos),
                            restore_cursor: false,
                        },
                    ]);
                }
                HoldRelease::Fire => {
                    if !snapshot.paused {
                        shared.dispatch_node(entry.node.clone());
                    }
                }
                HoldRelease::Suppress => {}
            }
            return true;
        }

        // 二次按键第一键松开：待定保留（等第二键或超时），吞掉松开
        {
            let tr = lock_tracker(shared);
            if let Some(pending) = &tr.pending {
                if pending.machine.first_key == Some(key) {
                    return true;
                }
            }
        }

        // 录制中的松开（只录按下时录过的键，避免孤儿 up 步骤）
        if let Some(m) = mode {
            if m.record.active {
                let was_recorded = {
                    let mut tr = lock_tracker(shared);
                    let hit = tr.recorded_down.remove(&key);
                    if hit {
                        // 这次松开在下面处理；标记留着会吞掉下一次的松开，造成卡键
                        tr.suppressed.remove(&key);
                    }
                    hit
                };
                if was_recorded {
                    return handle_record_event(shared, m, key, false, extended, pos);
                }
                if key.is_mouse() && !m.record.record_mouse {
                    return false;
                }
            }
        }

        // 捕获纯修饰键：修饰键松开且未组合时完成捕获；
        // 其 down 已放行，up 也放行，不产生孤儿事件。
        if let Some(m) = mode {
            if m.capture {
                let pending_mod = lock_tracker(shared).capture_pending_modifier;
                if pending_mod == Some(key) {
                    let mods = current_modifiers(shared, snapshot, key);
                    {
                        let mut tr = lock_tracker(shared);
                        tr.capture_pending_modifier = None;
                        tr.capture_started = None;
                    }
                    if let Ok(mut st) = shared.state.try_lock() {
                        st.captured_input = Some(CapturedInput {
                            key,
                            modifiers: mods,
                            extended,
                        });
                        st.capture_mode = false;
                        st.notify_ui();
                    }
                    return false;
                }
            }
        }

        // 已回放 down 的键：松开自然放行
        if lock_tracker(shared).passthrough.remove(&key) {
            return false;
        }

        // 按下被吞的键松开也吞（独立短锁，拿不到状态锁也不孤儿）
        lock_tracker(shared).suppressed.remove(&key).is_some()
    }

    fn handle_capture_down(
        shared: &Arc<Shared>,
        snapshot: &ConfigSnapshot,
        key: InputKey,
        extended: bool,
        is_repeat: bool,
    ) -> bool {
        // 记录捕获开始时刻（UI 直接置 capture_mode 时也生效，超时自动取消）
        {
            let mut tr = lock_tracker(shared);
            if tr.capture_started.is_none() {
                tr.capture_started = Some(Instant::now());
            }
        }
        if key.is_standard_modifier() {
            // 修饰键先记下并放行：后续组合键完成组合捕获；
            // 单独松开则捕获为纯修饰键（见 handle_key_up）。
            if !is_repeat {
                lock_tracker(shared).capture_pending_modifier = Some(key);
            }
            return false;
        }
        if is_repeat {
            return true;
        }
        let mods = current_modifiers(shared, snapshot, key);
        {
            let mut tr = lock_tracker(shared);
            tr.capture_pending_modifier = None;
            tr.capture_started = None;
            if !key.is_mouse_wheel() {
                tr.suppressed.insert(key, Instant::now());
            }
        }
        if let Ok(mut st) = shared.state.try_lock() {
            st.captured_input = Some(CapturedInput {
                key,
                modifiers: mods,
                extended,
            });
            st.capture_mode = false;
            st.notify_ui();
        }
        true
    }

    fn over_own_window(pos: (i32, i32)) -> bool {
        let mut pid = 0;
        unsafe {
            let hwnd = WindowFromPoint(POINT { x: pos.0, y: pos.1 });
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        pid == std::process::id()
    }

    fn handle_record_event(
        shared: &Arc<Shared>,
        mode: &ModeSnapshot,
        key: InputKey,
        is_down: bool,
        extended: bool,
        pos: (i32, i32),
    ) -> bool {
        if key.is_mouse() && !mode.record.record_mouse {
            return false;
        }
        let suppress = !mode.record.pass_through;
        if is_down && suppress && !key.is_mouse_wheel() {
            lock_tracker(shared).suppressed.insert(key, Instant::now());
        }
        if is_down && !key.is_mouse_wheel() {
            lock_tracker(shared).recorded_down.insert(key);
        }
        let Ok(mut st) = shared.state.try_lock() else {
            return suppress;
        };
        if st.recorded_steps.len() >= MAX_RECORDED_STEPS {
            st.record_settings.active = false;
            st.push_log(format!(
                "录制步骤已达上限 {MAX_RECORDED_STEPS}，自动停止录制"
            ));
            drop(st);
            lock_tracker(shared).recorded_down.clear();
            return suppress;
        }
        let now = Instant::now();
        if mode.record.record_delays {
            if let Some(prev) = st.last_record_time {
                let delta = now.duration_since(prev).as_millis() as u32;
                if delta >= 15 {
                    st.recorded_steps.push(SequenceStep::Delay { ms: delta });
                }
            }
        }
        st.last_record_time = Some(now);
        if key.is_mouse() && is_down {
            if let Some(cmode) = mode.record.record_cursor_mode {
                let (cx, cy) = pos;
                let (rx, ry) = match cmode {
                    CursorMoveMode::Screen => (cx, cy),
                    CursorMoveMode::ActiveWindow => {
                        let (wl, wt, _, _) = get_foreground_rect();
                        (cx - wl, cy - wt)
                    }
                    CursorMoveMode::RelativeShift => {
                        if let Some((px, py)) = st.last_record_cursor {
                            (cx - px, cy - py)
                        } else {
                            (0, 0)
                        }
                    }
                };
                st.last_record_cursor = Some((cx, cy));
                st.recorded_steps.push(SequenceStep::CursorMove {
                    mode: cmode,
                    anchor: CornerAnchor::UpperLeft,
                    x: rx,
                    y: ry,
                });
            }
        }
        st.recorded_steps.push(SequenceStep::KeyEvent {
            key,
            pressed: is_down,
            extended,
        });
        st.notify_ui();
        suppress
    }

    /// 触发匹配：查索引 → 逐候选先比触发键/extended/修饰键，
    /// 最后才查条件（前台窗口信息按 hwnd 缓存，懒获取）。
    #[allow(clippy::too_many_arguments)]
    fn handle_trigger_match(
        shared: &Arc<Shared>,
        snapshot: &Arc<ConfigSnapshot>,
        key: InputKey,
        extended: bool,
        injected: bool,
        extra_info: usize,
        pos: (i32, i32),
        is_repeat: bool,
    ) -> bool {
        if !injected && matches!(key, InputKey::MouseWheelUp | InputKey::MouseWheelDown) {
            let up = key == InputKey::MouseWheelUp;
            if wheel_with_button(shared, snapshot, up) {
                return true;
            }
        }
        // 这个键还要等着和滚轮一起用
        let wheel = !injected
            && key.can_draw_gesture()
            && find_special(shared, snapshot, |s| {
                matches!(s, Special::HoldWheel { button, .. } if *button == key)
            })
            .is_some();
        let candidates = snapshot.index.get(&key).map_or(&[][..], Vec::as_slice);
        if candidates.is_empty() && !wheel {
            return false;
        }
        let mods = if injected {
            current_modifiers_async(shared, snapshot, key)
        } else {
            current_modifiers(shared, snapshot, key)
        };
        let locks = lock_tracker(shared).locks;
        let mut fg_cache: Option<Option<ForegroundInfo>> = None;

        // 收集全部命中的二次按键候选（同一第一键可对应多个第二键）
        let mut second_candidates: Vec<Arc<Candidate>> = Vec::new();
        let mut hits = |cand: &Candidate| {
            if snapshot.paused && !cand.allow_when_paused {
                return false;
            }
            if extra_info == DIRECT_REMAP_EXTRA_INFO && cand.is_direct_remap {
                return false;
            }
            if extra_info == REPLAY_EXTRA_INFO && (cand.long_press || !cand.gesture.is_empty()) {
                return false;
            }
            if cand.trigger_key != key {
                return false;
            }
            if !extended_matches(key, cand.extended, extended) {
                return false;
            }
            if !cand.ignore_mods && cand.modifiers != mods {
                return false;
            }
            // 条件最后查；前台信息只取一次（缓存命中时零 OpenProcess）
            let fg = fg_cache.get_or_insert_with(get_foreground_info_cached);
            condition_matches(&cand.condition, &snapshot.exceptions, fg.as_ref(), locks)
        };

        // 手势优先于同键的普通动作，不论谁排在前面：没画就松开时再执行普通动作
        if wheel || !injected && candidates.iter().any(|c| !c.gesture.is_empty()) {
            let gestures: Vec<_> = candidates
                .iter()
                .filter(|c| !c.gesture.is_empty() && hits(c))
                .cloned()
                .collect();
            if wheel || !gestures.is_empty() {
                let fallback = candidates
                    .iter()
                    .find(|c| c.gesture.is_empty() && c.second_press.is_none() && hits(c))
                    .cloned();
                let entry = GestureEntry {
                    path: Recognizer::new(pos),
                    candidates: gestures,
                    fallback,
                    extended,
                    down_pos: pos,
                    down_ms: monotonic_ms(),
                    wheel,
                    used: false,
                };
                let mut tr = lock_tracker(shared);
                // 另一个键的手势画到一半：放弃它，等它松开时吞掉
                if let Some((old, _)) = tr.gesture.replace((key, entry)) {
                    if old != key {
                        tr.suppressed.insert(old, Instant::now());
                    }
                }
                return true;
            }
        }

        for cand in candidates {
            if !cand.gesture.is_empty() || !hits(cand) {
                continue;
            }
            if cand.second_press.is_some() {
                second_candidates.push(cand.clone());
                continue;
            }
            if !second_candidates.is_empty() {
                break;
            }

            // 长按（滚轮无 keyup，永不进长按等待，直接触发）
            if cand.long_press && !key.is_mouse_wheel() {
                if is_repeat {
                    return true;
                }
                let mut tr = lock_tracker(shared);
                tr.holds.entry(key).or_insert_with(|| HoldEntry {
                    machine: LongPressMachine::new(
                        key.is_mouse(),
                        cand.long_press_tacts,
                        monotonic_ms(),
                    ),
                    node: cand.node.clone(),
                    extended,
                    down_pos: pos,
                });
                return true;
            }

            // 普通触发：自动重复按动作类型限流
            if is_repeat && matches!(node_policy(&cand.node), RepeatPolicy::Debounce) {
                return true;
            }
            if !key.is_mouse_wheel() {
                lock_tracker(shared).suppressed.insert(key, Instant::now());
            }
            if cand.is_blocking {
                return true;
            }
            if cand.is_direct_remap {
                if let ActionKind::KeyCombination {
                    key: Some(dst_k),
                    modifiers: dst_m,
                    extended: dst_ext,
                    ..
                } = cand.node.kind
                {
                    shared.enqueue_gate_job(JobKind::InjectCombo {
                        key: dst_k,
                        modifiers: dst_m,
                        extended: dst_ext,
                    });
                    return true;
                }
                return true;
            }
            shared.dispatch_node(cand.node.clone());
            return true;
        }

        if !second_candidates.is_empty() {
            if is_repeat {
                // 第一键自动重复不算新边沿，只吞掉
                return true;
            }
            let mut machine = SecondPressMachine::default();
            machine.start(key, monotonic_ms());
            let mut tr = lock_tracker(shared);
            tr.pending = Some(PendingSecond {
                machine,
                candidates: second_candidates,
                extended,
                down_pos: pos,
            });
            return true;
        }
        false
    }

    // -- 前台窗口信息（按 hwnd 缓存） -------------------------------------------

    thread_local! {
        static FG_CACHE: RefCell<Option<(ForegroundInfo, u32, Instant)>> =
            const { RefCell::new(None) };
    }

    pub fn running_programs() -> Vec<String> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
        let mut out = Vec::new();
        unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if all == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut p: PROCESSENTRY32W = std::mem::zeroed();
            p.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(all, &mut p);
            while more != 0 {
                let n = p.szExeFile.iter().position(|c| *c == 0);
                out.push(String::from_utf16_lossy(&p.szExeFile[..n.unwrap_or(0)]));
                more = Process32NextW(all, &mut p);
            }
            CloseHandle(all);
        }
        out
    }

    pub fn get_foreground_info_cached() -> Option<ForegroundInfo> {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                FG_CACHE.with(|c| *c.borrow_mut() = None);
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let cached = FG_CACHE.with(|c| c.borrow().clone());
            if let Some((info, cached_pid, at)) = cached {
                if info.hwnd == hwnd as isize && cached_pid == pid {
                    if at.elapsed() < Duration::from_millis(500) {
                        return Some(info);
                    }
                    // 同窗口超时：只刷新标题/全屏/布局，exe 路径复用缓存
                    let mut info = info;
                    info.title = get_hwnd_title(hwnd);
                    info.is_fullscreen = is_window_fullscreen(hwnd);
                    info.keyboard_layout = get_hwnd_layout(hwnd);
                    FG_CACHE.with(|c| *c.borrow_mut() = Some((info.clone(), pid, Instant::now())));
                    return Some(info);
                }
            }
            let (title, exe_path) = get_hwnd_info(hwnd);
            let info = ForegroundInfo {
                hwnd: hwnd as isize,
                title,
                exe_path,
                is_fullscreen: is_window_fullscreen(hwnd),
                keyboard_layout: get_hwnd_layout(hwnd),
            };
            FG_CACHE.with(|c| *c.borrow_mut() = Some((info.clone(), pid, Instant::now())));
            Some(info)
        }
    }

    unsafe fn get_hwnd_layout(hwnd: HWND) -> String {
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(hwnd, &mut pid);
        let hkl = GetKeyboardLayout(tid) as usize & 0xFFFF;
        format!("{:04X}", hkl)
    }

    unsafe fn get_hwnd_title(hwnd: HWND) -> String {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }

    unsafe fn is_window_fullscreen(hwnd: HWND) -> bool {
        let mut wr: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut wr) == 0 {
            return false;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.is_null() {
            return false;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) == 0 {
            return false;
        }
        wr.left <= mi.rcMonitor.left
            && wr.top <= mi.rcMonitor.top
            && wr.right >= mi.rcMonitor.right
            && wr.bottom >= mi.rcMonitor.bottom
    }

    unsafe fn get_hwnd_info(hwnd: HWND) -> (String, String) {
        let title = get_hwnd_title(hwnd);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let mut exe_path = String::new();
        if pid != 0 {
            let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !hproc.is_null() {
                let mut buf = vec![0u16; 1024];
                let mut sz = buf.len() as u32;
                if QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut sz) != 0 {
                    exe_path = String::from_utf16_lossy(&buf[..sz as usize]);
                }
                CloseHandle(hproc);
            }
        }
        (title, exe_path)
    }

    pub fn enumerate_running_windows() -> Vec<RunningWindowInfo> {
        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            if IsWindowVisible(hwnd) != 0 {
                let (title, exe_path) = get_hwnd_info(hwnd);
                if !title.trim().is_empty() && !exe_path.is_empty() {
                    let list = &mut *(lparam as *mut Vec<RunningWindowInfo>);
                    if list.len() < 500 {
                        list.push(RunningWindowInfo { title, exe_path });
                    }
                }
            }
            1
        }
        let mut list = Vec::new();
        unsafe {
            EnumWindows(
                Some(enum_proc),
                (&mut list as *mut Vec<RunningWindowInfo>) as LPARAM,
            );
        }
        list
    }

    // -- 注册表自启动 -------------------------------------------------------------

    const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const RUN_VALUE_NAME: &str = "Dction";
    const LEGACY_RUN_VALUE_NAME: &str = "KeyManagerRust";

    pub fn apply_startup_registry(enable: bool) -> Result<(), String> {
        unsafe {
            let subkey = to_wide(RUN_SUBKEY);
            let mut hkey = null_mut();
            let status = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            );
            if status != 0 {
                return Err(format!("打开启动项注册表失败 (code={status})"));
            }
            let val_name = to_wide(RUN_VALUE_NAME);
            let res = if enable {
                let exe = match std::env::current_exe() {
                    Ok(p) => format!("\"{}\"", p.display()),
                    Err(e) => {
                        RegCloseKey(hkey);
                        return Err(format!("获取当前 exe 路径失败: {e}"));
                    }
                };
                let wexe = to_wide(&exe);
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    wexe.as_ptr() as *const u8,
                    (wexe.len() * 2) as u32,
                )
            } else {
                RegDeleteValueW(hkey, val_name.as_ptr())
            };
            // 无论启用或禁用，顺手清理旧版 KeyManagerRust 启动项（不存在则忽略）
            if res == 0 || (!enable && res == ERROR_FILE_NOT_FOUND) {
                let legacy_name = to_wide(LEGACY_RUN_VALUE_NAME);
                let _ = RegDeleteValueW(hkey, legacy_name.as_ptr());
            }
            RegCloseKey(hkey);
            if res != 0 {
                if !enable && res == ERROR_FILE_NOT_FOUND {
                    return Ok(()); // 本来就没有该值，视为已取消
                }
                return Err(if enable {
                    format!("写入启动项失败 (code={res})")
                } else {
                    format!("删除启动项失败 (code={res})")
                });
            }
            Ok(())
        }
    }

    pub fn startup_registry_matches_current_exe() -> bool {
        unsafe {
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            let expected = format!("\"{}\"", exe.display());
            let subkey = to_wide(RUN_SUBKEY);
            let mut hkey = null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
                return false;
            }
            let val_name = to_wide(RUN_VALUE_NAME);
            let mut buf = vec![0u16; 1024];
            let mut bytes = (buf.len() * 2) as u32;
            let mut ty = 0u32;
            let status = RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                null_mut(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut bytes,
            );
            RegCloseKey(hkey);
            if status != 0 {
                return false;
            }
            let units = (bytes as usize / 2).min(buf.len());
            let value = String::from_utf16_lossy(&buf[..units]);
            value.trim_end_matches('\0').eq_ignore_ascii_case(&expected)
        }
    }

    // -- 光标 / caret -------------------------------------------------------------

    pub fn front_window() -> isize {
        unsafe { GetForegroundWindow() as isize }
    }

    /// 等小窗关掉、焦点回到原来的窗口；没回去就再切一次。
    pub fn return_to(h: isize) {
        for _ in 0..20 {
            if h == 0 || front_window() == h {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        if unsafe { IsWindowVisible(h as HWND) } != 0 {
            crate::element::raise(h as HWND);
        }
    }

    pub fn get_cursor_pos() -> (i32, i32) {
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            (pt.x, pt.y)
        }
    }

    /// 在屏幕的一点上点击，点完把光标放回原处。
    pub fn click_at(x: i32, y: i32, how: Press) -> bool {
        let back = get_cursor_pos();
        // 触发时还按着的 Ctrl 之类会改变点击的意思
        let lifted = lift_physical_modifiers();
        set_cursor_pos(x, y);
        std::thread::sleep(Duration::from_millis(20));
        let key = if how == Press::Right { InputKey::MouseRight } else { InputKey::MouseLeft };
        let mut v = Vec::new();
        for _ in 0..if how == Press::Double { 2 } else { 1 } {
            for down in [true, false] {
                v.extend(make_input_for_key(key, down, false, INJECTED_EXTRA_INFO));
            }
        }
        let ok = send_input_batch(&v).is_ok();
        std::thread::sleep(Duration::from_millis(40));
        set_cursor_pos(back.0, back.1);
        restore_physical_modifiers(&lifted);
        ok
    }

    pub fn set_cursor_pos(x: i32, y: i32) {
        unsafe {
            SetCursorPos(x, y);
        }
    }

    /// 文本插入点屏幕坐标：GetGUIThreadInfo 取 caret 矩形（客户区坐标），
    /// ClientToScreen 转屏幕坐标；无 caret 时返回 None 由调用方回退鼠标。
    pub fn caret_screen_pos() -> Option<(i32, i32)> {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            let mut pid = 0u32;
            let tid = GetWindowThreadProcessId(hwnd, &mut pid);
            let mut info: GUITHREADINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
            if GetGUIThreadInfo(tid, &mut info) == 0 || info.hwndCaret.is_null() {
                return None;
            }
            let mut pt = POINT {
                x: info.rcCaret.left,
                y: info.rcCaret.bottom,
            };
            if ClientToScreen(info.hwndCaret, &mut pt) == 0 {
                return None;
            }
            Some((pt.x, pt.y))
        }
    }

    fn get_foreground_rect() -> (i32, i32, i32, i32) {
        unsafe {
            let hwnd = GetForegroundWindow();
            let mut r: RECT = std::mem::zeroed();
            if !hwnd.is_null() && GetWindowRect(hwnd, &mut r) != 0 {
                (r.left, r.top, r.right, r.bottom)
            } else {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            }
        }
    }

    pub fn move_cursor_step(mode: CursorMoveMode, anchor: CornerAnchor, x: i32, y: i32) {
        match mode {
            CursorMoveMode::RelativeShift => {
                let (cx, cy) = get_cursor_pos();
                set_cursor_pos(cx + x, cy + y);
            }
            CursorMoveMode::Screen => unsafe {
                // 以虚拟桌面（含负坐标多屏）为基准
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
                let (tx, ty) = match anchor {
                    CornerAnchor::UpperLeft => (vx + x, vy + y),
                    CornerAnchor::UpperRight => (vx + vw - x, vy + y),
                    CornerAnchor::LowerLeft => (vx + x, vy + vh - y),
                    CornerAnchor::LowerRight => (vx + vw - x, vy + vh - y),
                };
                set_cursor_pos(tx, ty);
            },
            CursorMoveMode::ActiveWindow => {
                let (l, t, r, b) = get_foreground_rect();
                let (tx, ty) = match anchor {
                    CornerAnchor::UpperLeft => (l + x, t + y),
                    CornerAnchor::UpperRight => (r - x, t + y),
                    CornerAnchor::LowerLeft => (l + x, b - y),
                    CornerAnchor::LowerRight => (r - x, b - y),
                };
                set_cursor_pos(tx, ty);
            }
        }
    }

    // -- 合成输入（批量 SendInput + 查返回值 + 真实扫描码） -----------------------

    fn make_key_input(vk: u16, pressed: bool, extended: bool, extra_info: usize) -> INPUT {
        let mut flags = 0u32;
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        if crate::keys::vk_send_extended(vk, extended) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        // 真实扫描码（MapVirtualKeyW VK→VSC），不用 0
        let scan = unsafe { MapVirtualKeyW(vk as u32, 0) } as u16;
        let mut input: INPUT = unsafe { std::mem::zeroed() };
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous = INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: extra_info,
            },
        };
        input
    }

    fn make_mouse_input(flags: u32, data: u32, dx: i32, dy: i32, extra_info: usize) -> INPUT {
        let mut input: INPUT = unsafe { std::mem::zeroed() };
        input.r#type = INPUT_MOUSE;
        input.Anonymous = INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: extra_info,
            },
        };
        input
    }

    fn make_input_for_key(
        key: InputKey,
        pressed: bool,
        extended: bool,
        extra_info: usize,
    ) -> Option<INPUT> {
        match key {
            InputKey::VirtualKey(vk) => Some(make_key_input(vk, pressed, extended, extra_info)),
            mouse_key => {
                let (flags, data) = match (mouse_key, pressed) {
                    (InputKey::MouseLeft, true) => (MOUSEEVENTF_LEFTDOWN, 0u32),
                    (InputKey::MouseLeft, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (InputKey::MouseRight, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (InputKey::MouseRight, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (InputKey::MouseMiddle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (InputKey::MouseMiddle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (InputKey::MouseX1, true) => (MOUSEEVENTF_XDOWN, 1),
                    (InputKey::MouseX1, false) => (MOUSEEVENTF_XUP, 1),
                    (InputKey::MouseX2, true) => (MOUSEEVENTF_XDOWN, 2),
                    (InputKey::MouseX2, false) => (MOUSEEVENTF_XUP, 2),
                    (InputKey::MouseWheelUp, _) => (MOUSEEVENTF_WHEEL, 120u32),
                    (InputKey::MouseWheelDown, _) => (MOUSEEVENTF_WHEEL, (-120i32) as u32),
                    (InputKey::MouseWheelRight, _) => (MOUSEEVENTF_HWHEEL, 120u32),
                    (InputKey::MouseWheelLeft, _) => (MOUSEEVENTF_HWHEEL, (-120i32) as u32),
                    _ => return None,
                };
                Some(make_mouse_input(flags, data, 0, 0, extra_info))
            }
        }
    }

    /// 批量提交并检查插入数。Err(已插入数) 表示部分/全部失败
    /// （如目标为提权窗口被 UIPI 拒绝）。
    fn send_input_batch(inputs: &[INPUT]) -> Result<(), usize> {
        if inputs.is_empty() {
            return Ok(());
        }
        let inserted = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        } as usize;
        if inserted == inputs.len() {
            Ok(())
        } else {
            Err(inserted)
        }
    }

    fn log_send_failure(what: &str, inserted: usize, total: usize) {
        if let Some(shared) = global_shared() {
            shared.log_try(format!(
                "{what}失败: SendInput 插入 {inserted}/{total} (GetLastError={:?})",
                unsafe { GetLastError() }
            ));
        }
    }

    pub fn send_single_key_event_with_extra(
        key: InputKey,
        pressed: bool,
        extended: bool,
        extra_info: usize,
    ) -> bool {
        match make_input_for_key(key, pressed, extended, extra_info) {
            Some(input) => match send_input_batch(&[input]) {
                Ok(()) => true,
                Err(n) => {
                    log_send_failure("发送按键", n, 1);
                    false
                }
            },
            None => false,
        }
    }

    pub fn send_replay_event(ev: &ReplayEvent) {
        let orig = if ev.pos.is_some() && ev.key.is_mouse_button() {
            let cur = get_cursor_pos();
            if let Some((x, y)) = ev.pos {
                set_cursor_pos(x, y);
            }
            Some(cur)
        } else {
            None
        };
        send_single_key_event_with_extra(ev.key, ev.pressed, ev.extended, REPLAY_EXTRA_INFO);
        if ev.restore_cursor {
            if let Some((x, y)) = orig {
                set_cursor_pos(x, y);
            }
        }
    }

    const STANDARD_MOD_VKS: [u16; 8] = [0xA2, 0xA3, 0xA4, 0xA5, 0xA0, 0xA1, 0x5B, 0x5C];

    fn physical_mod_down(vk: u16) -> bool {
        unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
    }

    pub fn lift_physical_modifiers() -> Vec<u16> {
        let lifted: Vec<u16> = STANDARD_MOD_VKS
            .into_iter()
            .filter(|vk| physical_mod_down(*vk))
            .collect();
        if !lifted.is_empty() {
            let inputs: Vec<INPUT> = lifted
                .iter()
                .map(|vk| make_key_input(*vk, false, false, INJECTED_EXTRA_INFO))
                .collect();
            let _ = send_input_batch(&inputs);
        }
        lifted
    }

    pub fn restore_physical_modifiers(lifted: &[u16]) {
        // 恢复前重新采样：用户已松开的修饰键绝不补发 down（防卡键竞态）
        let restore: Vec<INPUT> = lifted
            .iter()
            .filter(|vk| physical_mod_down(**vk))
            .map(|vk| make_key_input(*vk, true, false, INJECTED_EXTRA_INFO))
            .collect();
        if !restore.is_empty() {
            let _ = send_input_batch(&restore);
        }
    }

    /// 发送组合键：
    /// 1. 抬起用户物理按住但不在目标组合里的修饰键（否则 Ctrl+F9→B
    ///    实际发出 Ctrl+B）；
    /// 2. 一批 SendInput 提交 抬起+目标修饰键 down+主键 down/up+
    ///    目标修饰键 up，并检查插入数，部分失败时回滚已落下的修饰键；
    /// 3. 恢复被抬起的修饰键与（restore_modifiers 时）目标修饰键，
    ///    恢复前重新采样物理状态，用户已松开的不补发。
    pub fn send_key_combination_with_extra(
        key: InputKey,
        modifiers: ModifierFlags,
        extended: bool,
        restore_modifiers: bool,
        extra_info: usize,
    ) -> bool {
        let target_mods = modifiers.to_vks();
        let lifted: Vec<u16> = STANDARD_MOD_VKS
            .into_iter()
            .filter(|vk| !target_mods.contains(vk) && physical_mod_down(*vk))
            .collect();
        let target_was_physical: Vec<u16> = target_mods
            .iter()
            .copied()
            .filter(|vk| physical_mod_down(*vk))
            .collect();

        let mut batch: Vec<INPUT> = Vec::new();
        for vk in &lifted {
            batch.push(make_key_input(*vk, false, false, extra_info));
        }
        for vk in &target_mods {
            batch.push(make_key_input(*vk, true, false, extra_info));
        }
        if let Some(input) = make_input_for_key(key, true, extended, extra_info) {
            batch.push(input);
        }
        if !key.is_mouse_wheel() {
            if let Some(input) = make_input_for_key(key, false, extended, extra_info) {
                batch.push(input);
            }
        }
        for vk in target_mods.iter().rev() {
            batch.push(make_key_input(*vk, false, false, extra_info));
        }

        let total = batch.len();
        let result = send_input_batch(&batch);
        if let Err(inserted) = result {
            log_send_failure("发送组合键", inserted, total);
            // 回滚：释放可能已落下的目标修饰键 down，恢复被抬起的修饰键
            let mut rollback: Vec<INPUT> = target_mods
                .iter()
                .rev()
                .map(|vk| make_key_input(*vk, false, false, extra_info))
                .collect();
            for vk in lifted.iter().filter(|vk| physical_mod_down(**vk)) {
                rollback.push(make_key_input(*vk, true, false, extra_info));
            }
            let _ = send_input_batch(&rollback);
            return false;
        }

        // 恢复阶段：重新采样物理状态后决定补发哪些 down
        let mut restore: Vec<INPUT> = Vec::new();
        for vk in &lifted {
            if physical_mod_down(*vk) {
                restore.push(make_key_input(*vk, true, false, extra_info));
            }
        }
        if restore_modifiers {
            for vk in &target_was_physical {
                if physical_mod_down(*vk) {
                    restore.push(make_key_input(*vk, true, false, extra_info));
                }
            }
        }
        if !restore.is_empty() {
            let n = restore.len();
            if let Err(inserted) = send_input_batch(&restore) {
                log_send_failure("恢复修饰键", inserted, n);
            }
        }
        true
    }

    pub fn send_unicode_text(chars: &[char]) {
        let mut inputs: Vec<INPUT> = Vec::new();
        for ch in chars {
            match ch {
                '\r' => continue,
                '\n' => {
                    inputs.push(make_key_input(0x0D, true, false, INJECTED_EXTRA_INFO));
                    inputs.push(make_key_input(0x0D, false, false, INJECTED_EXTRA_INFO));
                }
                '\t' => {
                    inputs.push(make_key_input(0x09, true, false, INJECTED_EXTRA_INFO));
                    inputs.push(make_key_input(0x09, false, false, INJECTED_EXTRA_INFO));
                }
                c => {
                    let mut buf = [0u16; 2];
                    for unit in c.encode_utf16(&mut buf) {
                        for pressed in [true, false] {
                            let mut input: INPUT = unsafe { std::mem::zeroed() };
                            input.r#type = INPUT_KEYBOARD;
                            input.Anonymous = INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: 0,
                                    wScan: *unit,
                                    dwFlags: if pressed {
                                        KEYEVENTF_UNICODE
                                    } else {
                                        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                                    },
                                    time: 0,
                                    dwExtraInfo: INJECTED_EXTRA_INFO,
                                },
                            };
                            inputs.push(input);
                        }
                    }
                }
            }
        }
        for chunk in inputs.chunks(256) {
            if let Err(n) = send_input_batch(chunk) {
                log_send_failure("模拟输入文本", n, chunk.len());
                break;
            }
        }
    }

    // -- 剪贴板 -------------------------------------------------------------------

    /// 打开着的剪贴板，离开作用域时关闭。
    ///
    /// 不带窗口打开时，不能指望系统替同一进程里的线程互斥，而一个线程关闭
    /// 剪贴板会让另一个线程正在读的内存失效。界面与动作线程都会用到，所以自己加锁。
    struct Clipboard {
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl Drop for Clipboard {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    fn open_clipboard_retry() -> Option<Clipboard> {
        static LOCK: Mutex<()> = Mutex::new(());
        let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for attempt in 0..5 {
            if unsafe { OpenClipboard(null_mut()) } != 0 {
                return Some(Clipboard { _lock: lock });
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        None
    }

    pub fn clipboard_sequence_number() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    pub fn get_clipboard_text() -> Option<String> {
        unsafe {
            let _open = open_clipboard_retry()?;
            let h = GetClipboardData(CF_UNICODETEXT);
            let res = if !h.is_null() {
                let size = GlobalSize(h as HGLOBAL);
                let ptr = GlobalLock(h as HGLOBAL) as *const u16;
                if !ptr.is_null() && size >= 2 {
                    // GlobalSize 限界：不可信的未以 NUL 结尾数据不越界读
                    let max_units = (size / 2).min(16 * 1024 * 1024);
                    let slice = std::slice::from_raw_parts(ptr, max_units);
                    let len = slice.iter().position(|u| *u == 0).unwrap_or(max_units);
                    let s = String::from_utf16_lossy(&slice[..len]);
                    GlobalUnlock(h as HGLOBAL);
                    Some(s)
                } else {
                    if !ptr.is_null() {
                        GlobalUnlock(h as HGLOBAL);
                    }
                    None
                }
            } else {
                None
            };
            res
        }
    }

    /// 分配并填好一块可移动全局内存（失败返回 null 且不泄漏）。
    unsafe fn alloc_global_copy(bytes: &[u8]) -> HGLOBAL {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
        if hmem.is_null() {
            return null_mut();
        }
        let dst = GlobalLock(hmem) as *mut u8;
        if dst.is_null() {
            GlobalFree(hmem);
            return null_mut();
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        GlobalUnlock(hmem);
        hmem
    }

    pub fn set_clipboard_text(text: &str) -> bool {
        unsafe {
            // 先分配填好，再打开/清空：失败时原剪贴板不被销毁
            let wide = to_wide(text);
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let hmem = alloc_global_copy(bytes);
            if hmem.is_null() {
                return false;
            }
            let Some(_open) = open_clipboard_retry() else {
                GlobalFree(hmem);
                return false;
            };
            if EmptyClipboard() == 0 {
                GlobalFree(hmem);
                return false;
            }
            let ok = !SetClipboardData(CF_UNICODETEXT, hmem as _).is_null();
            if !ok {
                GlobalFree(hmem);
            }
            ok
        }
    }

    /// 纯文本格式写纯文本本身，RTF 格式写转义生成的 RTF 文档。
    /// 两块内存都先分配好再 EmptyClipboard；任一失败返回 false。
    pub fn set_clipboard_rtf_and_text(plain_text: &str) -> bool {
        unsafe {
            let wide = to_wide(plain_text);
            let text_bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let htext = alloc_global_copy(text_bytes);
            if htext.is_null() {
                return false;
            }
            let mut rtf_bytes = text_to_rtf_document(plain_text).into_bytes();
            rtf_bytes.push(0);
            let hrtf = alloc_global_copy(&rtf_bytes);
            if hrtf.is_null() {
                GlobalFree(htext);
                return false;
            }
            let fmt_name = to_wide("Rich Text Format");
            let cf_rtf = RegisterClipboardFormatW(fmt_name.as_ptr());
            if cf_rtf == 0 {
                GlobalFree(htext);
                GlobalFree(hrtf);
                return false;
            }
            let Some(_open) = open_clipboard_retry() else {
                GlobalFree(htext);
                GlobalFree(hrtf);
                return false;
            };
            if EmptyClipboard() == 0 {
                GlobalFree(htext);
                GlobalFree(hrtf);
                return false;
            }
            let ok_text = !SetClipboardData(CF_UNICODETEXT, htext as _).is_null();
            if !ok_text {
                GlobalFree(htext);
            }
            let ok_rtf = !SetClipboardData(cf_rtf, hrtf as _).is_null();
            if !ok_rtf {
                GlobalFree(hrtf);
            }
            ok_text && ok_rtf
        }
    }

    pub fn shell_execute(target: &str, params: &str, show_cmd: i32) -> bool {
        unsafe {
            let op = to_wide("open");
            let file = to_wide(target);
            let p = to_wide(params);
            let p_ptr = if params.is_empty() {
                null()
            } else {
                p.as_ptr()
            };
            let result = ShellExecuteW(
                null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                p_ptr,
                null(),
                show_cmd,
            );
            result as isize > 32
        }
    }

    // -- 系统命令 -----------------------------------------------------------------

    pub fn execute_system_command(cmd: &SysCommandKind, state: &Arc<Mutex<EngineState>>) {
        unsafe {
            match cmd {
                SysCommandKind::ActiveWindow {
                    op,
                    move_enabled,
                    left,
                    top,
                    resize_enabled,
                    width,
                    height,
                    redraw,
                } => {
                    let hwnd = GetForegroundWindow();
                    if hwnd.is_null() {
                        return;
                    }
                    match op {
                        ActiveWindowOp::Place(p) => crate::snap::place(hwnd, *p),
                        ActiveWindowOp::NextMonitor => crate::snap::next_monitor(hwnd),
                        ActiveWindowOp::ToggleTopmost => crate::snap::toggle_topmost(hwnd),
                        ActiveWindowOp::Close => {
                            PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        }
                        ActiveWindowOp::Minimize => {
                            ShowWindow(hwnd, SW_MINIMIZE);
                        }
                        ActiveWindowOp::Maximize => {
                            ShowWindow(hwnd, SW_MAXIMIZE);
                        }
                        ActiveWindowOp::MinimizeRestore => {
                            if IsIconic(hwnd) != 0 {
                                ShowWindow(hwnd, SW_RESTORE);
                            } else {
                                ShowWindow(hwnd, SW_MINIMIZE);
                            }
                        }
                        ActiveWindowOp::MinimizeMaximize => {
                            if IsZoomed(hwnd) != 0 {
                                ShowWindow(hwnd, SW_MINIMIZE);
                            } else {
                                ShowWindow(hwnd, SW_MAXIMIZE);
                            }
                        }
                        ActiveWindowOp::Hide => {
                            ShowWindow(hwnd, SW_HIDE);
                            if let Ok(mut st) = state.lock() {
                                st.last_hidden_hwnd = hwnd as isize;
                            }
                        }
                        ActiveWindowOp::HideShow => {
                            let prev = state.lock().map(|s| s.last_hidden_hwnd).unwrap_or(0);
                            if prev != 0 && IsWindow(prev as HWND) != 0 {
                                ShowWindow(prev as HWND, SW_SHOW);
                                SetForegroundWindow(prev as HWND);
                                if let Ok(mut st) = state.lock() {
                                    st.last_hidden_hwnd = 0;
                                }
                            } else {
                                ShowWindow(hwnd, SW_HIDE);
                                if let Ok(mut st) = state.lock() {
                                    st.last_hidden_hwnd = hwnd as isize;
                                }
                            }
                        }
                        ActiveWindowOp::Redraw => {
                            RedrawWindow(
                                hwnd,
                                null(),
                                null_mut(),
                                RDW_INVALIDATE
                                    | RDW_UPDATENOW
                                    | RDW_ERASE
                                    | RDW_FRAME
                                    | RDW_ALLCHILDREN,
                            );
                        }
                        ActiveWindowOp::Move => {
                            SetWindowPos(
                                hwnd,
                                null_mut(),
                                *left,
                                *top,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                            if *redraw {
                                RedrawWindow(
                                    hwnd,
                                    null(),
                                    null_mut(),
                                    RDW_INVALIDATE | RDW_UPDATENOW,
                                );
                            }
                        }
                        ActiveWindowOp::Resize => {
                            SetWindowPos(
                                hwnd,
                                null_mut(),
                                0,
                                0,
                                (*width).max(1),
                                (*height).max(1),
                                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                            if *redraw {
                                RedrawWindow(
                                    hwnd,
                                    null(),
                                    null_mut(),
                                    RDW_INVALIDATE | RDW_UPDATENOW,
                                );
                            }
                        }
                        ActiveWindowOp::MoveAndResize => {
                            let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
                            if !*move_enabled {
                                flags |= SWP_NOMOVE;
                            }
                            if !*resize_enabled {
                                flags |= SWP_NOSIZE;
                            }
                            let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
                            wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                            let _ = GetWindowPlacement(hwnd, &mut wp);
                            SetWindowPos(
                                hwnd,
                                null_mut(),
                                *left,
                                *top,
                                (*width).max(1),
                                (*height).max(1),
                                flags,
                            );
                            if *redraw {
                                RedrawWindow(
                                    hwnd,
                                    null(),
                                    null_mut(),
                                    RDW_INVALIDATE | RDW_UPDATENOW,
                                );
                            }
                        }
                    }
                }
                SysCommandKind::MinimizeAllWindows => {
                    let tray = FindWindowW(to_wide("Shell_TrayWnd").as_ptr(), null());
                    if !tray.is_null() {
                        SendMessageW(tray, WM_COMMAND, 419, 0);
                    }
                }
                SysCommandKind::MinimizeOrRestoreAllWindows => {
                    let tray = FindWindowW(to_wide("Shell_TrayWnd").as_ptr(), null());
                    if !tray.is_null() {
                        let currently_min = state.lock().map(|s| s.all_minimized).unwrap_or(false);
                        let cmd_id = if currently_min { 416 } else { 419 };
                        SendMessageW(tray, WM_COMMAND, cmd_id, 0);
                        if let Ok(mut st) = state.lock() {
                            st.all_minimized = !currently_min;
                        }
                    }
                }
                SysCommandKind::StartScreensaver => {
                    let hwnd = GetForegroundWindow();
                    let target = if hwnd.is_null() {
                        0xFFFFusize as HWND // HWND_BROADCAST
                    } else {
                        hwnd
                    };
                    PostMessageW(target, WM_SYSCOMMAND, SC_SCREENSAVE as usize, 0);
                }
                SysCommandKind::Monitor { op } => {
                    let hwnd = GetForegroundWindow();
                    let target = if hwnd.is_null() {
                        0xFFFFusize as HWND
                    } else {
                        hwnd
                    };
                    let lparam = match op {
                        MonitorOp::TurnOff => 2,
                        MonitorOp::TurnOn => -1,
                    };
                    PostMessageW(target, WM_SYSCOMMAND, SC_MONITORPOWER as usize, lparam);
                }
                SysCommandKind::Sound { op, volume_percent } => {
                    execute_sound_op(*op, *volume_percent, state);
                }
                SysCommandKind::Power { op, force } => {
                    enable_shutdown_privilege();
                    let force_flag = if *force { EWX_FORCEIFHUNG } else { 0 };
                    match op {
                        PowerOp::ShutDown => {
                            ExitWindowsEx(EWX_SHUTDOWN | force_flag, 0);
                        }
                        PowerOp::Restart => {
                            ExitWindowsEx(EWX_REBOOT | force_flag, 0);
                        }
                        PowerOp::LogOut => {
                            ExitWindowsEx(EWX_LOGOFF | force_flag, 0);
                        }
                        PowerOp::Sleep | PowerOp::LightSleep => {
                            SetSuspendState(0, if *force { 1 } else { 0 }, 0);
                        }
                        PowerOp::Hibernate => {
                            SetSuspendState(1, if *force { 1 } else { 0 }, 0);
                        }
                    }
                }
            }
        }
    }

    unsafe fn enable_shutdown_privilege() {
        let mut htoken = null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut htoken,
        ) != 0
        {
            let mut luid = std::mem::zeroed();
            let priv_name = to_wide("SeShutdownPrivilege");
            if LookupPrivilegeValueW(null(), priv_name.as_ptr(), &mut luid) != 0 {
                let tp = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                AdjustTokenPrivileges(htoken, 0, &tp, 0, null_mut(), null_mut());
            }
            CloseHandle(htoken);
        }
    }

    // -- 音量：Core Audio IAudioEndpointVolume（手动 vtable 调用） ----------------
    //
    // 不依赖 windows-sys 的 Media_Audio_Endpoints 接口绑定签名，只需
    // Win32_System_Com 的 CoInitializeEx/CoCreateInstance/CoUninitialize。
    // vtable 槽位（IUnknown 占 0..2）：
    //   IMMDeviceEnumerator::GetDefaultAudioEndpoint = 4
    //   IMMDevice::Activate = 3
    //   IAudioEndpointVolume::SetMasterVolumeLevelScalar = 7
    //   IAudioEndpointVolume::GetMasterVolumeLevelScalar = 9
    //   IAudioEndpointVolume::SetMute = 14
    //   IAudioEndpointVolume::GetMute = 15
    // 失败时回退单次媒体键（不再连发 50 次 VolumeDown 清零冒充静音）。

    const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xBCDE0395,
        data2: 0xE52F,
        data3: 0x467C,
        data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
    };
    const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xA95664D2,
        data2: 0x9614,
        data3: 0x4F35,
        data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
    };
    const IID_I_AUDIO_ENDPOINT_VOLUME: GUID = GUID {
        data1: 0x5CDF2C82,
        data2: 0x841E,
        data3: 0x4546,
        data4: [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A],
    };

    type ComPtr = *mut std::ffi::c_void;

    unsafe fn com_vtable_fn<T>(obj: ComPtr, slot: usize) -> T {
        let vtable = *(obj as *const *const usize);
        std::mem::transmute_copy(&*vtable.add(slot))
    }

    unsafe fn com_release(obj: ComPtr) {
        if !obj.is_null() {
            let release: unsafe extern "system" fn(ComPtr) -> u32 = com_vtable_fn(obj, 2);
            release(obj);
        }
    }

    /// 取得默认渲染端点的 IAudioEndpointVolume。调用方负责 com_release
    /// 返回值并在用完后 CoUninitialize（若本函数初始化了 COM）。
    unsafe fn audio_endpoint_volume() -> Option<(ComPtr, bool)> {
        const COINIT_MULTITHREADED: u32 = 0x0;
        const CLSCTX_ALL: u32 = 0x17;
        const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
        let hr = CoInitializeEx(null(), COINIT_MULTITHREADED);
        let need_uninit = hr >= 0;
        if hr < 0 && hr != RPC_E_CHANGED_MODE {
            return None;
        }
        let mut enumerator: ComPtr = null_mut();
        let hr = CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        );
        if hr < 0 || enumerator.is_null() {
            if need_uninit {
                CoUninitialize();
            }
            return None;
        }
        // GetDefaultAudioEndpoint(eRender=0, eConsole=0, &mut device)
        let get_default: unsafe extern "system" fn(ComPtr, u32, u32, *mut ComPtr) -> i32 =
            com_vtable_fn(enumerator, 4);
        let mut device: ComPtr = null_mut();
        let hr = get_default(enumerator, 0, 0, &mut device);
        com_release(enumerator);
        if hr < 0 || device.is_null() {
            if need_uninit {
                CoUninitialize();
            }
            return None;
        }
        // IMMDevice::Activate(iid, CLSCTX_ALL, null, &mut volume)
        let activate: unsafe extern "system" fn(
            ComPtr,
            *const GUID,
            u32,
            *mut std::ffi::c_void,
            *mut ComPtr,
        ) -> i32 = com_vtable_fn(device, 3);
        let mut volume: ComPtr = null_mut();
        let hr = activate(
            device,
            &IID_I_AUDIO_ENDPOINT_VOLUME,
            CLSCTX_ALL,
            null_mut(),
            &mut volume,
        );
        com_release(device);
        if hr < 0 || volume.is_null() {
            if need_uninit {
                CoUninitialize();
            }
            return None;
        }
        Some((volume, need_uninit))
    }

    fn execute_sound_op(op: SoundOp, volume_percent: u8, state: &Arc<Mutex<EngineState>>) {
        let ok = unsafe {
            match audio_endpoint_volume() {
                Some((volume, need_uninit)) => {
                    let result = (|| -> bool {
                        // SAFETY: volume 是有效的 IAudioEndpointVolume 指针，
                        // vtable 槽位见上方注释；调用期间未 Release。
                        #[allow(unused_unsafe)]
                        unsafe {
                            match op {
                                SoundOp::ToggleMute | SoundOp::Mute | SoundOp::Unmute => {
                                    let target_mute: i32 = match op {
                                        SoundOp::Mute => 1,
                                        SoundOp::Unmute => 0,
                                        _ => {
                                            let get_mute: unsafe extern "system" fn(
                                                ComPtr,
                                                *mut i32,
                                            )
                                                -> i32 = com_vtable_fn(volume, 15);
                                            let mut muted: i32 = 0;
                                            if get_mute(volume, &mut muted) < 0 {
                                                return false;
                                            }
                                            if muted != 0 {
                                                0
                                            } else {
                                                1
                                            }
                                        }
                                    };
                                    let set_mute: unsafe extern "system" fn(
                                        ComPtr,
                                        i32,
                                        *const GUID,
                                    )
                                        -> i32 = com_vtable_fn(volume, 14);
                                    set_mute(volume, target_mute, null()) >= 0
                                }
                                SoundOp::SetVolume | SoundOp::VolumeUp | SoundOp::VolumeDown => {
                                    let get_scalar: unsafe extern "system" fn(
                                        ComPtr,
                                        *mut f32,
                                    )
                                        -> i32 = com_vtable_fn(volume, 9);
                                    let set_scalar: unsafe extern "system" fn(
                                        ComPtr,
                                        f32,
                                        *const GUID,
                                    )
                                        -> i32 = com_vtable_fn(volume, 7);
                                    let target = match op {
                                        SoundOp::SetVolume => {
                                            volume_percent.min(100) as f32 / 100.0
                                        }
                                        SoundOp::VolumeUp | SoundOp::VolumeDown => {
                                            let mut cur: f32 = 0.0;
                                            if get_scalar(volume, &mut cur) < 0 {
                                                return false;
                                            }
                                            let delta = if matches!(op, SoundOp::VolumeUp) {
                                                0.02
                                            } else {
                                                -0.02
                                            };
                                            (cur + delta).clamp(0.0, 1.0)
                                        }
                                        _ => unreachable!(),
                                    };
                                    if set_scalar(volume, target, null()) < 0 {
                                        return false;
                                    }
                                    if target > 0.0 {
                                        // 设音量/调大时顺带取消静音
                                        let set_mute: unsafe extern "system" fn(
                                            ComPtr,
                                            i32,
                                            *const GUID,
                                        )
                                            -> i32 = com_vtable_fn(volume, 14);
                                        let _ = set_mute(volume, 0, null());
                                    }
                                    true
                                }
                            }
                        }
                    })();
                    com_release(volume);
                    if need_uninit {
                        CoUninitialize();
                    }
                    result
                }
                None => false,
            }
        };
        if ok {
            return;
        }
        // Core Audio 失败回退：单次媒体键（静音键是切换语义，
        // Mute/Unmute 回退时只能切换并记录日志说明）
        log_to_state(
            state,
            "Core Audio 音量控制失败，回退媒体键（静音为切换语义）".into(),
        );
        let vk = match op {
            SoundOp::ToggleMute | SoundOp::Mute | SoundOp::Unmute => 0xAD,
            SoundOp::VolumeDown => 0xAE,
            SoundOp::VolumeUp | SoundOp::SetVolume => 0xAF,
        };
        send_single_key_event_with_extra(
            InputKey::VirtualKey(vk),
            true,
            false,
            INJECTED_EXTRA_INFO,
        );
        send_single_key_event_with_extra(
            InputKey::VirtualKey(vk),
            false,
            false,
            INJECTED_EXTRA_INFO,
        );
    }

    // -- 截图 -----------------------------------------------------------------------

    fn virtual_screen_rect() -> (i32, i32, i32, i32) {
        unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        }
    }

    /// 抓取屏幕矩形（虚拟桌面坐标，可为负）为 RGBA 图像。
    /// 全部 GDI 调用检查返回值，失败返回 Err 并清理资源。
    fn capture_rect_rgba(x: i32, y: i32, w: i32, h: i32) -> Result<image::RgbaImage, String> {
        if w <= 0 || h <= 0 {
            return Err(format!("截图区域无效: {w}x{h}"));
        }
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        unsafe {
            let hdc_screen = GetDC(null_mut());
            if hdc_screen.is_null() {
                return Err("GetDC 失败".into());
            }
            let hdc_mem = CreateCompatibleDC(hdc_screen);
            if hdc_mem.is_null() {
                ReleaseDC(null_mut(), hdc_screen);
                return Err("CreateCompatibleDC 失败".into());
            }
            let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
            if hbm.is_null() {
                DeleteDC(hdc_mem);
                ReleaseDC(null_mut(), hdc_screen);
                return Err("CreateCompatibleBitmap 失败".into());
            }
            let old = SelectObject(hdc_mem, hbm as _);
            let blt_ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, x, y, SRCCOPY | CAPTUREBLT) != 0;
            let mut dib_ok = false;
            if blt_ok {
                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bmi.bmiHeader.biWidth = w;
                bmi.bmiHeader.biHeight = -h; // top-down
                bmi.bmiHeader.biPlanes = 1;
                bmi.bmiHeader.biBitCount = 32;
                bmi.bmiHeader.biCompression = BI_RGB;
                let lines = GetDIBits(
                    hdc_mem,
                    hbm,
                    0,
                    h as u32,
                    rgba.as_mut_ptr() as *mut _,
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                dib_ok = lines == h;
            }
            SelectObject(hdc_mem, old);
            DeleteObject(hbm as _);
            DeleteDC(hdc_mem);
            ReleaseDC(null_mut(), hdc_screen);
            if !blt_ok {
                return Err(format!("BitBlt 失败 (GetLastError={:?})", GetLastError()));
            }
            if !dib_ok {
                return Err(format!(
                    "GetDIBits 失败 (GetLastError={:?})",
                    GetLastError()
                ));
            }
        }
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2); // BGRA -> RGBA
            px[3] = 255;
        }
        image::RgbaImage::from_raw(w as u32, h as u32, rgba)
            .ok_or_else(|| "构造截图缓冲失败".to_string())
    }

    // 区域选区覆盖窗口状态（仅在执行截图的工作线程上使用）
    struct RegionSelectState {
        origin: (i32, i32),
        start: Option<(i32, i32)>,
        current: (i32, i32),
        result: Option<RECT>,
        cancelled: bool,
    }

    thread_local! {
        static REGION_STATE: RefCell<Option<RegionSelectState>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn region_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let client_pos = (
            (lparam & 0xFFFF) as i16 as i32,
            ((lparam >> 16) & 0xFFFF) as i16 as i32,
        );
        match msg {
            WM_LBUTTONDOWN => {
                REGION_STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.start = Some(client_pos);
                        st.current = client_pos;
                    }
                });
                SetCapture(hwnd);
                0
            }
            WM_MOUSEMOVE => {
                let dragging = REGION_STATE.with(|s| {
                    let mut guard = s.borrow_mut();
                    match guard.as_mut() {
                        Some(st) if st.start.is_some() => {
                            st.current = client_pos;
                            true
                        }
                        _ => false,
                    }
                });
                if dragging {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONUP => {
                ReleaseCapture();
                let done = REGION_STATE.with(|s| {
                    let mut guard = s.borrow_mut();
                    match guard.as_mut() {
                        Some(st) => match st.start.take() {
                            Some(start) => {
                                let left = start.0.min(client_pos.0) + st.origin.0;
                                let top = start.1.min(client_pos.1) + st.origin.1;
                                let right = start.0.max(client_pos.0) + st.origin.0;
                                let bottom = start.1.max(client_pos.1) + st.origin.1;
                                if right - left >= 4 && bottom - top >= 4 {
                                    st.result = Some(RECT {
                                        left,
                                        top,
                                        right,
                                        bottom,
                                    });
                                } else {
                                    st.cancelled = true;
                                }
                                true
                            }
                            None => false,
                        },
                        None => false,
                    }
                });
                if done {
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_RBUTTONDOWN => {
                REGION_STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.cancelled = true;
                    }
                });
                DestroyWindow(hwnd);
                0
            }
            WM_KEYDOWN => {
                if wparam as u32 == 0x1B {
                    // Esc 取消
                    REGION_STATE.with(|s| {
                        if let Some(st) = s.borrow_mut().as_mut() {
                            st.cancelled = true;
                        }
                    });
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_null() {
                    // 半透明深色底（窗口级 alpha），选区画亮色边框
                    let bg = CreateSolidBrush(0x0010_1010 as COLORREF);
                    if !bg.is_null() {
                        FillRect(hdc, &ps.rcPaint, bg);
                        DeleteObject(bg as _);
                    }
                    let selection = REGION_STATE.with(|s| {
                        s.borrow().as_ref().and_then(|st| {
                            st.start.map(|start| RECT {
                                left: start.0.min(st.current.0),
                                top: start.1.min(st.current.1),
                                right: start.0.max(st.current.0),
                                bottom: start.1.max(st.current.1),
                            })
                        })
                    });
                    if let Some(rect) = selection {
                        let border = CreateSolidBrush(0x00FF_FF00 as COLORREF);
                        if !border.is_null() {
                            for inset in 0..2 {
                                let r = RECT {
                                    left: rect.left + inset,
                                    top: rect.top + inset,
                                    right: rect.right - inset,
                                    bottom: rect.bottom - inset,
                                };
                                FrameRect(hdc, &r, border as HBRUSH);
                            }
                            DeleteObject(border as _);
                        }
                    }
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    /// 模态直通守卫：区域选区/保存对话框期间钩子不触发动作。
    struct ModalPassthroughGuard(Option<Arc<Shared>>);
    impl ModalPassthroughGuard {
        fn new() -> Self {
            let shared = global_shared();
            if let Some(s) = &shared {
                s.modal_passthrough.store(true, Ordering::SeqCst);
            }
            Self(shared)
        }
    }
    impl Drop for ModalPassthroughGuard {
        fn drop(&mut self) {
            if let Some(s) = &self.0 {
                s.modal_passthrough.store(false, Ordering::SeqCst);
            }
        }
    }

    /// 全屏覆盖选区：覆盖整个虚拟桌面（含负坐标多屏），拖拽选区，
    /// Esc/右键取消。返回屏幕坐标矩形 (x, y, w, h)，取消返回 None。
    /// 在工作线程运行自有消息循环，不在钩子回调里做。
    fn select_region_interactive() -> Option<(i32, i32, i32, i32)> {
        let _modal = ModalPassthroughGuard::new();
        let (vx, vy, vw, vh) = virtual_screen_rect();
        unsafe {
            let class_name = to_wide("DctionRegionSelect");
            let hinstance = GetModuleHandleW(null()) as HINSTANCE;
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(region_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: null_mut(),
                hCursor: LoadCursorW(null_mut(), 32515usize as *const u16), // IDC_CROSS
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class_name.as_ptr(),
            };
            // 重复注册返回 0（类已存在）可忽略
            RegisterClassW(&wc);

            REGION_STATE.with(|s| {
                *s.borrow_mut() = Some(RegionSelectState {
                    origin: (vx, vy),
                    start: None,
                    current: (0, 0),
                    result: None,
                    cancelled: false,
                });
            });

            let title = to_wide("Select region");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                null_mut(),
                null_mut(),
                hinstance,
                null(),
            );
            if hwnd.is_null() {
                REGION_STATE.with(|s| *s.borrow_mut() = None);
                return None;
            }
            SetLayeredWindowAttributes(hwnd, 0, 110, LWA_ALPHA);
            SetWindowPos(
                hwnd,
                (-1isize) as HWND, // HWND_TOPMOST
                vx,
                vy,
                vw,
                vh,
                SWP_SHOWWINDOW,
            );
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            SetForegroundWindow(hwnd);

            let mut msg: MSG = std::mem::zeroed();
            loop {
                let ret = GetMessageW(&mut msg, null_mut(), 0, 0);
                if ret <= 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                let finished = REGION_STATE.with(|s| {
                    s.borrow()
                        .as_ref()
                        .map(|st| st.result.is_some() || st.cancelled)
                        .unwrap_or(true)
                });
                if finished && IsWindow(hwnd) == 0 {
                    break;
                }
            }
            if IsWindow(hwnd) != 0 {
                DestroyWindow(hwnd);
            }
            let result = REGION_STATE.with(|s| {
                s.borrow_mut()
                    .take()
                    .and_then(|st| if st.cancelled { None } else { st.result })
            });
            result.map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top))
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn capture_and_save_screenshot(
        source: ScreenshotSource,
        include_frame: bool,
        resize_enabled: bool,
        resize_w: u32,
        resize_h: u32,
        keep_aspect: bool,
        save_to_clipboard: bool,
        save_to_file: bool,
        format: ImageFormatKind,
        quality: u8,
        ask_path: bool,
        folder: &str,
        prefix: &str,
        include_date: bool,
        include_counter: bool,
        counter: u32,
        suffix: &str,
    ) -> Result<Option<std::path::PathBuf>, String> {
        let (x, y, w, h) = match source {
            ScreenshotSource::FullScreen => virtual_screen_rect(),
            ScreenshotSource::SelectedRegion => match select_region_interactive() {
                Some(rect) => rect,
                None => return Ok(None), // 用户取消
            },
            ScreenshotSource::ActiveWindow => unsafe {
                let hwnd = GetForegroundWindow();
                if hwnd.is_null() {
                    virtual_screen_rect()
                } else if include_frame {
                    let mut r: RECT = std::mem::zeroed();
                    if GetWindowRect(hwnd, &mut r) == 0 {
                        return Err("GetWindowRect 失败".into());
                    }
                    (r.left, r.top, r.right - r.left, r.bottom - r.top)
                } else {
                    // 客户区：ClientToScreen 取客户区原点（旧代码用窗口
                    // 左上角冒充，带边框/标题栏时整体偏移）
                    let mut cr: RECT = std::mem::zeroed();
                    if GetClientRect(hwnd, &mut cr) == 0 {
                        return Err("GetClientRect 失败".into());
                    }
                    let mut origin = POINT { x: 0, y: 0 };
                    if ClientToScreen(hwnd, &mut origin) == 0 {
                        return Err("ClientToScreen 失败".into());
                    }
                    (origin.x, origin.y, cr.right - cr.left, cr.bottom - cr.top)
                }
            },
        };

        let mut img = capture_rect_rgba(x, y, w, h)?;

        if resize_enabled && resize_w > 0 && resize_h > 0 {
            let (tw, th) = if keep_aspect {
                let rw = resize_w as f64 / img.width().max(1) as f64;
                let rh = resize_h as f64 / img.height().max(1) as f64;
                let ratio = rw.min(rh);
                (
                    ((img.width() as f64 * ratio).round() as u32).max(1),
                    ((img.height() as f64 * ratio).round() as u32).max(1),
                )
            } else {
                (resize_w, resize_h)
            };
            img = image::imageops::resize(&img, tw, th, image::imageops::FilterType::Triangle);
        }

        if save_to_clipboard && !copy_rgba_image_to_clipboard(&img) {
            if !save_to_file {
                return Err("复制截图到剪贴板失败".into());
            }
        }

        if save_to_file {
            let dir = if folder.trim().is_empty() {
                crate::storage::config_dir().join("screenshots")
            } else {
                std::path::PathBuf::from(folder)
            };
            let date_part = if include_date {
                chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
            } else {
                String::new()
            };
            // 计数器进程内自增 + 文件存在性检查，绝不覆盖同名文件
            static SCREENSHOT_COUNTER: AtomicU32 = AtomicU32::new(0);
            let start_counter = counter.max(SCREENSHOT_COUNTER.fetch_add(1, Ordering::SeqCst) + 1);
            let default_path = next_screenshot_path(
                &dir,
                prefix,
                &date_part,
                include_counter,
                start_counter,
                suffix,
                format.ext(),
            );
            let out_path = if ask_path {
                // ask_path 落地：工作线程同步保存对话框（不在钩子回调里）
                let mut dialog = rfd::FileDialog::new()
                    .set_title("保存截图")
                    .add_filter("Image", &[format.ext()]);
                if let Some(parent) = default_path.parent() {
                    dialog = dialog.set_directory(parent);
                }
                if let Some(name) = default_path.file_name().and_then(|n| n.to_str()) {
                    dialog = dialog.set_file_name(name);
                }
                let _modal = ModalPassthroughGuard::new();
                match dialog.save_file() {
                    Some(p) => p,
                    None => return Ok(None),
                }
            } else {
                default_path
            };
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("创建截图目录失败: {e}"))?;
                }
            }
            match format {
                ImageFormatKind::Png => {
                    img.save_with_format(&out_path, image::ImageFormat::Png)
                        .map_err(|e| format!("保存 PNG 失败: {e}"))?;
                }
                ImageFormatKind::Bmp => {
                    img.save_with_format(&out_path, image::ImageFormat::Bmp)
                        .map_err(|e| format!("保存 BMP 失败: {e}"))?;
                }
                ImageFormatKind::Jpeg => {
                    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
                    let mut file = std::fs::File::create(&out_path)
                        .map_err(|e| format!("创建 JPEG 失败: {e}"))?;
                    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(
                        &mut file,
                        quality.clamp(1, 100),
                    );
                    enc.encode_image(&rgb)
                        .map_err(|e| format!("编码 JPEG 失败: {e}"))?;
                }
            }
            return Ok(Some(out_path));
        }

        Ok(None)
    }

    fn copy_rgba_image_to_clipboard(img: &image::RgbaImage) -> bool {
        let w = img.width() as i32;
        let h = img.height() as i32;
        let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
        let pixel_bytes = (w as usize) * (h as usize) * 4;
        let total = header_size + pixel_bytes;

        // 先组装好整块 DIB 再打开剪贴板，失败不销毁原内容
        let mut dib = vec![0u8; total];
        unsafe {
            let mut hdr: BITMAPINFOHEADER = std::mem::zeroed();
            hdr.biSize = header_size as u32;
            hdr.biWidth = w;
            hdr.biHeight = h; // bottom-up DIB
            hdr.biPlanes = 1;
            hdr.biBitCount = 32;
            hdr.biCompression = BI_RGB;
            hdr.biSizeImage = pixel_bytes as u32;
            std::ptr::copy_nonoverlapping(
                &hdr as *const _ as *const u8,
                dib.as_mut_ptr(),
                header_size,
            );
            for row in 0..h as usize {
                let src_row = (h as usize - 1) - row;
                for col in 0..w as usize {
                    let p = img.get_pixel(col as u32, src_row as u32);
                    let idx = header_size + (row * w as usize + col) * 4;
                    dib[idx] = p[2]; // B
                    dib[idx + 1] = p[1]; // G
                    dib[idx + 2] = p[0]; // R
                    dib[idx + 3] = 255; // A
                }
            }
            let hmem = alloc_global_copy(&dib);
            if hmem.is_null() {
                return false;
            }
            let Some(_open) = open_clipboard_retry() else {
                GlobalFree(hmem);
                return false;
            };
            if EmptyClipboard() == 0 {
                GlobalFree(hmem);
                return false;
            }
            let ok = !SetClipboardData(CF_DIB, hmem as _).is_null();
            if !ok {
                GlobalFree(hmem);
            }
            ok
        }
    }

    #[cfg(test)]
    mod record_tests {
        use super::*;
        use crate::model::{CornerAnchor, ModKey, Side};

        /// 长按必须到点就触发，不能等下一次 50ms 轮询。
        #[test]
        fn long_press_fires_on_time() {
            let shared = Shared::new(AppConfig::default());
            let mut due = DueTimer::new();
            let mut late = Vec::new();
            for _ in 0..10 {
                let node = ActionNode {
                    kind: ActionKind::MenuSeparator,
                    ..Default::default()
                };
                let entry = HoldEntry {
                    machine: LongPressMachine::new(true, 1, monotonic_ms()),
                    node: Arc::new(node),
                    extended: false,
                    down_pos: (0, 0),
                };
                let start = Instant::now();
                lock_tracker(&shared).holds.insert(InputKey::MouseX1, entry);
                loop {
                    due.arm(&shared);
                    if due.wait_or_message() {
                        fire_due(&shared);
                    }
                    if lock_tracker(&shared).holds[&InputKey::MouseX1]
                        .machine
                        .fired
                    {
                        break;
                    }
                }
                late.push(start.elapsed().as_secs_f64() * 1000.0);
                lock_tracker(&shared).holds.clear();
            }
            late.sort_by(f64::total_cmp);
            println!("按下到触发 ms: {late:.1?}");
            assert!(late[0] >= 98.0, "{late:?}");
            // 取中位数，偶尔被系统抢占不算
            assert!(late[5] < 115.0, "{late:?}");
        }

        fn button(id: u64, gesture: &[Dir]) -> ActionNode {
            ActionNode {
                id,
                enabled: true,
                kind: ActionKind::OpenWebPage {
                    url: "https://a.b".into(),
                    show_mode: Default::default(),
                },
                trigger: crate::model::TriggerSpec {
                    key: Some(InputKey::MouseX1),
                    gesture: gesture.to_vec(),
                    ..Default::default()
                },
                ..Default::default()
            }
        }

        /// 只走到“派发”为止：队列停在工作线程之前，不真的执行。
        fn gesture_shared(items: Vec<ActionNode>) -> Arc<Shared> {
            let mut cfg = AppConfig::default();
            cfg.profiles[0].items = items;
            let shared = Shared::new(cfg);
            shared.worker_running.store(true, Ordering::SeqCst);
            shared
        }

        fn queued(shared: &Shared) -> Vec<String> {
            let mut q = shared.dispatch.lock().unwrap();
            q.queue
                .drain(..)
                .map(|j| match j.kind {
                    JobKind::Action(n, _) => n.id.to_string(),
                    JobKind::Replay(ev) => format!("replay{}", ev.len()),
                    _ => "other".into(),
                })
                .collect()
        }

        fn press_and_draw(shared: &Arc<Shared>, path: &[(i32, i32)]) -> bool {
            let key = InputKey::MouseX1;
            let end = *path.last().unwrap();
            let down = handle_input_event(shared, key, true, false, false, 0, path[0]);
            for p in &path[1..] {
                handle_mouse_move(shared, *p);
            }
            let up = handle_input_event(shared, key, false, false, false, 0, end);
            assert_eq!(down, up, "按下和松开必须一起吞或一起放");
            down
        }

        #[test]
        fn gestures_beat_plain_actions_and_fall_back_to_them() {
            let shared = gesture_shared(vec![
                button(1, &[]),
                button(2, &[Dir::Down]),
                button(3, &[Dir::Down, Dir::Right]),
            ]);
            assert!(press_and_draw(&shared, &[(0, 0), (2, 80)]));
            assert_eq!(queued(&shared), ["2"]);
            assert!(press_and_draw(&shared, &[(0, 0), (0, 80), (90, 80)]));
            assert_eq!(queued(&shared), ["3"]);
            // 没画就是普通动作；画了没有的手势什么都不做
            assert!(press_and_draw(&shared, &[(0, 0), (3, 3)]));
            assert_eq!(queued(&shared), ["1"]);
            assert!(press_and_draw(&shared, &[(0, 0), (0, -80)]));
            assert!(queued(&shared).is_empty());
        }

        #[test]
        fn a_click_without_a_plain_action_is_given_back() {
            let shared = gesture_shared(vec![button(2, &[Dir::Down])]);
            assert!(press_and_draw(&shared, &[(0, 0), (3, 3)]));
            assert_eq!(queued(&shared), ["replay2"]);
        }

        #[test]
        fn holding_still_becomes_a_normal_drag() {
            let shared = gesture_shared(vec![button(2, &[Dir::Down])]);
            let key = InputKey::MouseX1;
            assert!(handle_input_event(
                &shared,
                key,
                true,
                false,
                false,
                0,
                (0, 0)
            ));
            fire_due(&shared);
            assert!(lock_tracker(&shared).gesture.is_some());
            std::thread::sleep(Duration::from_millis(GESTURE_IDLE_MS + 20));
            fire_due(&shared);
            assert_eq!(queued(&shared), ["replay1"]);
            assert!(!handle_input_event(
                &shared,
                key,
                false,
                false,
                false,
                0,
                (0, 0)
            ));
        }

        fn special(id: u64, s: Special) -> ActionNode {
            let mut n = button(id, &[]);
            n.trigger = crate::model::TriggerSpec {
                special: Some(s),
                ..Default::default()
            };
            n
        }

        fn wheel(shared: &Arc<Shared>, up: bool) -> bool {
            let key = if up {
                InputKey::MouseWheelUp
            } else {
                InputKey::MouseWheelDown
            };
            handle_input_event(shared, key, true, false, false, 0, (0, 0))
        }

        #[test]
        fn wheel_works_only_while_the_button_is_held() {
            let hold = |up| Special::HoldWheel {
                button: InputKey::MouseX1,
                up,
            };
            let shared = gesture_shared(vec![special(1, hold(true))]);
            assert!(!wheel(&shared, true));
            let x1 = |down| {
                handle_input_event(&shared, InputKey::MouseX1, down, false, false, 0, (0, 0))
            };
            assert!(x1(true));
            for _ in 0..2 {
                assert!(wheel(&shared, true));
                assert_eq!(queued(&shared), ["1"]);
            }
            assert!(!wheel(&shared, false), "没设的方向照常滚动");
            assert!(x1(false));
            // 滚过之后松开，不再补一次单击
            assert!(queued(&shared).is_empty());
            // 没滚就是普通单击
            assert!(x1(true) && x1(false));
            assert_eq!(queued(&shared), ["replay2"]);
        }

        #[test]
        fn double_tap_leaves_the_key_alone() {
            let tap = Special::DoubleTap {
                key: ModKey::Ctrl,
                side: Side::Left,
            };
            let shared = gesture_shared(vec![special(1, tap)]);
            let send = |vk, down| {
                let key = InputKey::VirtualKey(vk);
                handle_input_event(&shared, key, down, false, false, 0, (-30000, -30000))
            };
            let tap = |vk| assert!(!send(vk, true) && !send(vk, false));
            tap(0xA2);
            assert!(queued(&shared).is_empty());
            tap(0xA2);
            assert_eq!(queued(&shared), ["1"]);
            // 中间按过别的键，或者按的是右边，都不算
            tap(0xA2);
            tap(0x41);
            tap(0xA2);
            tap(0xA3);
            tap(0xA3);
            assert!(queued(&shared).is_empty());
        }

        #[test]
        fn corners_fire_once_per_visit() {
            let at = |wait_ms| Special::Corner {
                at: CornerAnchor::UpperLeft,
                wait_ms,
            };
            let shared = gesture_shared(vec![special(1, at(100)), special(2, at(500))]);
            let screen = (0, 0, 1920, 1080);
            let go = |pos, ms| check_corners(&shared, pos, screen, ms);
            go((0, 0), 1000);
            assert!(queued(&shared).is_empty());
            go((0, 0), 1150);
            go((0, 0), 1200);
            assert_eq!(queued(&shared), ["1"]);
            go((0, 0), 1600);
            go((0, 0), 1700);
            assert_eq!(queued(&shared), ["2"]);
            go((500, 500), 1800);
            go((0, 0), 1900);
            go((0, 0), 2050);
            assert_eq!(queued(&shared), ["1"]);
        }

        #[test]
        fn abbreviations_match_the_longest_and_start_over() {
            let abbr = |t: &str| Special::Typed { text: t.into() };
            let shared = gesture_shared(vec![special(1, abbr("sig")), special(2, abbr(";sig"))]);
            let snap = shared.snapshot();
            let mut hits = Vec::new();
            for c in "sig ;sig Sig;si".chars() {
                hits.extend(note_typed(&shared, &snap, c).map(|(n, len)| (n.id, len)));
            }
            assert_eq!(hits, [(1, 3), (2, 4)]);
        }

        #[test]
        fn calls_from_outside_respect_the_rules() {
            let mut link = special(2, Special::External);
            link.name = "link".into();
            let mut plain = button(1, &[]);
            plain.name = "plain".into();
            let shared = gesture_shared(vec![plain, link]);
            let engine = KeyManagerEngine {
                state: shared.state.clone(),
                shared: shared.clone(),
                stop_action_flag: Default::default(),
            };
            let run = |name: &str, web| {
                engine.call(&Request {
                    call: Call::Run(name.into()),
                    web,
                })
            };
            assert_eq!(run("plain", false), Reply::Done);
            assert_eq!(run("#2", false), Reply::Done);
            assert_eq!(queued(&shared), ["1", "2"]);
            assert_eq!(run("nope", false), Reply::NotFound);
            assert_eq!(run("link", true), Reply::NotAllowed, "默认不收网址");
            let mut cfg = shared.state.lock().unwrap().config.clone();
            cfg.options.allow_links = true;
            engine.sync_config(&cfg);
            assert_eq!(run("link", true), Reply::Done);
            assert_eq!(run("plain", true), Reply::NotAllowed);
            assert_eq!(queued(&shared), ["2"]);
        }

        /// 每秒的对账不能把正按着的长按当成已松开。
        #[test]
        fn reconcile_keeps_a_held_long_press() {
            let shared = Shared::new(AppConfig::default());
            let key = InputKey::MouseX1;
            {
                let mut tr = lock_tracker(&shared);
                tr.pressed.insert(key);
                tr.holds.insert(
                    key,
                    HoldEntry {
                        machine: LongPressMachine::new(true, 5, monotonic_ms()),
                        node: Arc::new(ActionNode::default()),
                        extended: false,
                        down_pos: (0, 0),
                    },
                );
            }
            reconcile_pressed(&shared);
            let tr = lock_tracker(&shared);
            assert!(tr.holds.contains_key(&key) && tr.pressed.contains(&key));
        }

        #[test]
        fn blocked_probe_is_not_a_lost_hook() {
            assert!(!probe_means_unhooked(true, true, false));
            assert!(!probe_means_unhooked(false, false, true));
            assert!(probe_means_unhooked(false, false, false));
            assert!(probe_means_unhooked(true, false, true));
            assert!(probe_means_unhooked(false, true, true));
        }

        /// 真实钩子跑一轮：收得到输入、不会无故重装，并能及时退出。
        /// 会短暂安装全局钩子，只手动运行；没有启用任何动作，输入照常放行。
        #[test]
        #[ignore]
        fn hook_loop_receives_events_and_stops() {
            let shared = Shared::new(AppConfig::default());
            // 钩子回调靠全局登记找到引擎
            register_global(&shared);
            let weak = Arc::downgrade(&shared);
            let t = std::thread::spawn(move || run_hook_loop(weak));
            // 循环每 5 秒自己发一次探针
            std::thread::sleep(Duration::from_millis(5600));
            let got = shared.last_callback_ms.load(Ordering::SeqCst);
            let (active, logs) = {
                let st = shared.state.lock().unwrap();
                (st.hook_active, st.recent_logs.clone())
            };
            shared.shutdown();
            let stop = Instant::now();
            t.join().unwrap();
            let seen = (
                shared.probe_kb_seen.load(Ordering::SeqCst),
                shared.probe_ms_seen.load(Ordering::SeqCst),
            );
            println!("探针 {seen:?}，最近一次输入 {got} ms，日志 {logs:?}");
            assert!(active && seen == (true, true), "{seen:?}");
            assert!(!logs.iter().any(|l| l.contains("重装")), "{logs:?}");
            assert!(stop.elapsed() < Duration::from_millis(200));
        }

        /// 录过的键松开后，紧接着再按同一个键必须完整放行，否则会卡键，
        /// “停止录制”按钮也点不动。
        #[test]
        fn recorded_keys_do_not_swallow_the_next_release() {
            let shared = Shared::new(AppConfig::default());
            // 屏幕之外，光标下没有窗口
            let send = |key, down| {
                handle_input_event(&shared, key, down, false, false, 0, (-30000, -30000))
            };
            let record = |on| {
                let mut st = shared.state.lock().unwrap();
                st.record_settings.active = on;
                st.record_settings.record_mouse = true;
            };
            for key in [InputKey::VirtualKey(0x41), InputKey::MouseLeft] {
                record(true);
                assert!(send(key, true) && send(key, false));
                record(false);
                assert!(!send(key, true));
                assert!(!send(key, false), "{key:?}");
            }
            assert_eq!(shared.state.lock().unwrap().recorded_steps.len(), 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ExceptionRule, TriggerSpec};

    #[test]
    fn mouse_long_press_fires_while_held_not_on_release() {
        // tacts=2 -> 200ms 阈值
        let mut m = LongPressMachine::new(true, 2, 1000);
        assert!(!m.on_tick(1199));
        assert!(m.on_tick(1200), "按住到阈值应立即触发");
        assert!(!m.on_tick(1500), "只触发一次");
        assert_eq!(m.on_up(1600), HoldRelease::Suppress);
    }

    #[test]
    fn short_press_replays() {
        let mut mouse = LongPressMachine::new(true, 2, 0);
        assert_eq!(mouse.on_up(120), HoldRelease::Replay);
        let mut kb = LongPressMachine::new(false, 2, 0);
        assert_eq!(kb.on_up(100), HoldRelease::Replay);
    }

    #[test]
    fn keyboard_long_press_by_repeat_count() {
        let mut m = LongPressMachine::new(false, 3, 0);
        // 时间未达阈值（tacts=3 -> 450ms）时靠重复计数触发
        assert!(!m.on_repeat(100));
        assert!(!m.on_repeat(133));
        assert!(m.on_repeat(166), "重复计数达到 tacts 触发");
        assert_eq!(m.on_up(200), HoldRelease::Suppress);
    }

    #[test]
    fn keyboard_long_press_by_time_without_autorepeat() {
        // 自动重复关闭时没有 repeat 事件，靠时间阈值触发
        let mut m = LongPressMachine::new(false, 2, 0);
        assert_eq!(m.threshold_ms(), kb_hold_threshold_ms(2));
        assert!(!m.on_tick(m.threshold_ms() - 1));
        assert!(m.on_tick(m.threshold_ms()));
    }

    #[test]
    fn second_press_ignores_autorepeat_and_modifiers() {
        let first = InputKey::VirtualKey(0x41); // A
        let second = InputKey::VirtualKey(0x42); // B
        let mut m = SecondPressMachine::new(350);
        m.start(first, 0);
        // 第一键按住不放的自动重复不是第二击
        assert_eq!(
            m.on_next_key(first, false, true, &[second]),
            SecondOutcome::Ignore
        );
        assert!(m.is_active());
        // 修饰键不消费待定
        assert_eq!(
            m.on_next_key(InputKey::VirtualKey(0xA2), true, false, &[second]),
            SecondOutcome::Ignore
        );
        assert!(m.is_active());
        // 真实第二击命中
        assert_eq!(
            m.on_next_key(second, false, false, &[second]),
            SecondOutcome::Fire
        );
        assert!(!m.is_active());
    }

    #[test]
    fn second_press_mismatch_and_timeout_replay_first() {
        let first = InputKey::VirtualKey(0x41);
        let second = InputKey::VirtualKey(0x42);
        let other = InputKey::VirtualKey(0x43);
        let mut m = SecondPressMachine::new(350);
        m.start(first, 0);
        assert_eq!(
            m.on_next_key(other, false, false, &[second]),
            SecondOutcome::ReplayFirstAndProcess
        );

        let mut m2 = SecondPressMachine::new(350);
        m2.start(first, 1000);
        assert_eq!(m2.on_tick(1349), None);
        assert_eq!(m2.on_tick(1350), Some(first), "超时回放第一键");
        assert!(!m2.is_active());
    }

    fn fg(exe: &str, title: &str) -> ForegroundInfo {
        ForegroundInfo {
            hwnd: 1234,
            title: title.into(),
            exe_path: exe.into(),
            is_fullscreen: false,
            keyboard_layout: "0409".into(),
        }
    }

    fn rule(id: u64, mode: ExceptionMode, entries: Vec<ExceptionEntry>) -> ExceptionRule {
        ExceptionRule {
            id,
            name: "test".into(),
            auto_name: false,
            mode,
            entries,
        }
    }

    #[test]
    fn exception_missing_rule_fails_closed() {
        let cond = ConditionSpec {
            scope: ExceptionScope::Exception(999),
            ..Default::default()
        };
        // 规则被删：OnlyIn 不扩大为全局
        assert!(!condition_matches(
            &cond,
            &[],
            Some(&fg("C:\\Windows\\notepad.exe", "x")),
            (false, false, false)
        ));
    }

    #[test]
    fn exception_folder_prefix_has_path_boundary() {
        let entry = ExceptionEntry::AppFolder("C:\\App".into());
        assert!(exception_entry_matches(
            &entry,
            &fg("C:\\App\\tool.exe", "")
        ));
        assert!(!exception_entry_matches(
            &entry,
            &fg("C:\\App2\\tool.exe", "")
        ));
        assert!(!exception_entry_matches(
            &entry,
            &fg("C:\\Application\\tool.exe", "")
        ));
    }

    #[test]
    fn exception_exe_path_exact_semantics() {
        let by_name = ExceptionEntry::ExePath("notepad.exe".into());
        assert!(exception_entry_matches(
            &by_name,
            &fg("C:\\Windows\\System32\\notepad.exe", "")
        ));
        assert!(!exception_entry_matches(
            &by_name,
            &fg("C:\\Windows\\xnotepad.exe", "")
        ));
        let by_path = ExceptionEntry::ExePath("C:\\Windows\\notepad.exe".into());
        assert!(exception_entry_matches(
            &by_path,
            &fg("c:\\windows\\NOTEPAD.EXE", "")
        ));
        assert!(!exception_entry_matches(
            &by_path,
            &fg("C:\\Other\\notepad.exe", "")
        ));
    }

    #[test]
    fn condition_no_foreground_window_fails_closed() {
        let rules = vec![rule(
            1,
            ExceptionMode::OnlyIn,
            vec![ExceptionEntry::ExePath("notepad.exe".into())],
        )];
        let cond = ConditionSpec {
            scope: ExceptionScope::Exception(1),
            ..Default::default()
        };
        assert!(!condition_matches(
            &cond,
            &rules,
            None,
            (false, false, false)
        ));
        let mut no_hwnd = fg("C:\\notepad.exe", "");
        no_hwnd.hwnd = 0;
        assert!(!condition_matches(
            &cond,
            &rules,
            Some(&no_hwnd),
            (false, false, false)
        ));
        // 无任何条件要求时无前台窗口仍可生效（全局动作）
        assert!(condition_matches(
            &ConditionSpec::default(),
            &[],
            None,
            (false, false, false)
        ));
        // 锁键条件
        let caps = ConditionSpec {
            caps_lock: TriState::On,
            ..Default::default()
        };
        assert!(condition_matches(&caps, &[], None, (true, false, false)));
        assert!(!condition_matches(&caps, &[], None, (false, false, false)));
    }

    fn test_candidate(trigger: TriggerSpec) -> Candidate {
        Candidate {
            node: Arc::new(ActionNode {
                id: 1,
                enabled: true,
                name: "t".into(),
                auto_name: false,
                trigger: trigger.clone(),
                condition: ConditionSpec::default(),
                kind: ActionKind::KeyBlocking { full_block: false },
                children: Vec::new(),
                expanded: false,
                extra: Vec::new(),
                rest_s: 0,
                pause: false,
                folded: false,
                draft: false,
            }),
            trigger_key: trigger.key.unwrap(),
            modifiers: trigger.modifiers,
            extended: trigger.extended,
            second_press: trigger.second_press,
            long_press: trigger.long_press,
            long_press_tacts: trigger.long_press_tacts,
            gesture: Vec::new(),
            condition: ConditionSpec::default(),
            ignore_mods: false,
            is_direct_remap: false,
            is_blocking: true,
            allow_when_paused: false,
        }
    }

    #[test]
    fn trigger_extended_distinguishes_numpad_enter() {
        let enter = InputKey::VirtualKey(0x0D);
        let numpad = test_candidate(TriggerSpec {
            key: Some(enter),
            extended: true,
            ..Default::default()
        });
        let mods = ModifierFlags::default();
        // 小键盘 Enter 事件 extended=true 命中，主键盘 Enter 不命中
        assert!(candidate_matches(
            &numpad,
            enter,
            true,
            mods,
            false,
            0,
            None,
            (false, false, false),
            &[]
        ));
        assert!(!candidate_matches(
            &numpad,
            enter,
            false,
            mods,
            false,
            0,
            None,
            (false, false, false),
            &[]
        ));
        // 暂停时普通候选不命中
        assert!(!candidate_matches(
            &numpad,
            enter,
            true,
            mods,
            true,
            0,
            None,
            (false, false, false),
            &[]
        ));
    }

    #[test]
    fn rtf_escaping() {
        let doc = text_to_rtf_document("a{b}\\c\nd\te\u{4e2d}\u{1f600}");
        assert!(doc.starts_with("{\\rtf1"));
        assert!(doc.contains("a\\{b\\}\\\\c"));
        assert!(doc.contains("\\par "));
        assert!(doc.contains("\\tab "));
        // 中 = U+4E2D = 20013
        assert!(doc.contains("\\u20013?"));
        // 代理对两码元都转义
        assert_eq!(doc.matches("\\u").count(), 3);
        assert!(doc.ends_with('}'));
    }

    #[test]
    fn screenshot_counter_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("km-shot-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let first = next_screenshot_path(&dir, "shot_", "20261223", true, 1, "", "png");
        std::fs::write(&first, b"x").unwrap();
        let second = next_screenshot_path(&dir, "shot_", "20261223", true, 1, "", "png");
        assert_ne!(first, second);
        assert!(second.to_string_lossy().contains("_002"));
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn ui_event_and_log_queues_are_capped() {
        let mut st = EngineState::new(AppConfig::default_with_samples());
        for i in 0..(MAX_UI_EVENTS + 50) {
            st.push_log(format!("log {i}"));
        }
        assert!(st.ui_events.len() <= MAX_UI_EVENTS);
        assert!(st.recent_logs.len() <= MAX_RECENT_LOGS);
        for _ in 0..(MAX_UI_EVENTS + 10) {
            st.push_ui_event(EngineUiEvent::SetPaused(true));
        }
        assert!(st.ui_events.len() <= MAX_UI_EVENTS);
    }

    #[test]
    fn steps_run_in_order_and_stop_cuts_the_wait() {
        let control = |disabled, delay_ms, i: usize| crate::model::ActionStep {
            disabled,
            delay_ms,
            kind: ActionKind::default_for_index(i),
            ..Default::default()
        };
        let mut st = EngineState::new(AppConfig::default());
        st.config.profiles.clear();
        let state = Arc::new(Mutex::new(st));
        let node = ActionNode {
            name: "first".into(),
            kind: ActionKind::MenuSeparator,
            extra: vec![
                control(false, 40, 2),
                control(true, 0, 2),
                control(false, 0, 2),
            ],
            ..Default::default()
        };
        let lines = |state: &Arc<Mutex<EngineState>>| {
            let mut st = state.lock().unwrap();
            let n = st
                .ui_events
                .iter()
                .filter(|e| matches!(e, EngineUiEvent::Log(l) if l.contains("执行动作")))
                .count();
            st.ui_events.clear();
            n
        };
        lines(&state);
        let start = Instant::now();
        execute_action_node(&node, &state, &Arc::new(AtomicBool::new(false)));
        assert!(start.elapsed() >= Duration::from_millis(40));
        assert_eq!(lines(&state), 3);
        execute_action_node(&node, &state, &Arc::new(AtomicBool::new(true)));
        assert_eq!(lines(&state), 1);
    }

    #[test]
    fn variables_branches_and_repeats_run_as_written() {
        use crate::model::{CmpOp, Subject, Test, VarOp};
        let var = |name: &str, op, value: &str| ActionKind::SetVariable {
            name: name.into(),
            op,
            value: value.into(),
        };
        let test = Test {
            subject: Subject::Variable,
            name: "flow_n".into(),
            op: CmpOp::Eq,
            value: "3".into(),
            ..Default::default()
        };
        let steps = [
            ActionKind::Repeat { times: 3 },
            var("flow_n", VarOp::Add, "1"),
            ActionKind::End,
            ActionKind::If { test },
            var("flow_r", VarOp::Set, "yes %km_var{flow_n}"),
            ActionKind::Else,
            var("flow_r", VarOp::Set, "no"),
            ActionKind::End,
        ];
        let step = |kind| crate::model::ActionStep {
            kind,
            ..Default::default()
        };
        let node = ActionNode {
            kind: var("flow_n", VarOp::Set, "0"),
            extra: steps.into_iter().map(step).collect(),
            ..Default::default()
        };
        let state = Arc::new(Mutex::new(EngineState::new(AppConfig::default())));
        let go = AtomicBool::new(false);
        execute_action_node(&node, &state, &Arc::new(go));
        assert_eq!(flow::var("flow_n"), "3");
        assert_eq!(flow::var("flow_r"), "yes 3");
    }

    fn set_step(name: &str, value: &str) -> crate::model::ActionStep {
        crate::model::ActionStep {
            kind: ActionKind::SetVariable {
                name: name.into(),
                op: crate::model::VarOp::Set,
                value: value.into(),
            },
            ..Default::default()
        }
    }

    fn ask_kind(how: AskHow, var: &str) -> ActionKind {
        ActionKind::Ask {
            how,
            message: "问一下".into(),
            var: var.into(),
            options: String::new(),
            preset: String::new(),
            limit_s: 5,
        }
    }

    /// 执行到底，用 `reply` 回答途中的询问；返回日志和失败事件。
    fn run_answering(node: ActionNode, reply: Option<&str>) -> (Vec<String>, Vec<Failure>) {
        let state = Arc::new(Mutex::new(EngineState::new(AppConfig::default())));
        let (s, n) = (state.clone(), node.clone());
        let work = std::thread::spawn(move || {
            execute_action_node(&n, &s, &Arc::new(AtomicBool::new(false)));
        });
        let (mut logs, mut failed) = (Vec::new(), Vec::new());
        loop {
            let done = work.is_finished();
            let events: Vec<_> = state.lock().unwrap().ui_events.drain(..).collect();
            for e in events {
                match e {
                    EngineUiEvent::Ask(q) => q.answer(reply.map(|r| crate::vault::Secret::new(r.into()))),
                    EngineUiEvent::Failed(f) => failed.push(f),
                    EngineUiEvent::Log(l) => logs.push(l),
                    _ => {}
                }
            }
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(state.lock().unwrap().progress.is_none());
        (logs, failed)
    }

    #[test]
    fn only_the_chosen_part_runs() {
        let node = ActionNode {
            kind: set_step("part_a", "1").kind,
            extra: vec![
                set_step("part_b", "1"),
                crate::model::ActionStep { disabled: true, ..set_step("part_c", "1") },
                set_step("part_d", "1"),
            ],
            ..Default::default()
        };
        let part = |s: &[usize]| Some(Part { steps: s.to_vec(), walk: false });
        let run = |part| {
            let vars = ["part_a", "part_b", "part_c", "part_d"];
            vars.iter().for_each(|v| assert!(flow::set_var(v, "")));
            let state = Arc::new(Mutex::new(EngineState::new(AppConfig::default())));
            execute_part(&node, part, &state, &Arc::new(AtomicBool::new(false)));
            vars.map(flow::var).concat().len() * 10
                + vars.iter().position(|v| flow::var(v) == "1").unwrap_or(9)
        };
        // 十位是执行了几步，个位是从哪一步开始
        assert_eq!(run(None), 30);
        assert_eq!(run(part(&[1])), 11);
        assert_eq!(run(part(&[1, 2, 3])), 21);
        // 中间可以隔着没选的
        assert_eq!(run(part(&[0, 3])), 20);
        // 单独点名执行一个停用的步骤，就执行它
        assert_eq!(run(part(&[2])), 12);
    }

    /// 编组照常依次执行；停用编组整组不做；只点名里面一步也能执行。
    #[test]
    fn groups_run_through_or_not_at_all() {
        use crate::model::ActionStep;
        let kind = |kind| ActionStep { kind, ..Default::default() };
        let group = || kind(ActionKind::Group { name: "填表".into() });
        let mut node = ActionNode {
            kind: set_step("gr_a", "1").kind,
            extra: vec![group(), set_step("gr_b", "1"), set_step("gr_c", "1"), kind(ActionKind::End), set_step("gr_d", "1")],
            ..Default::default()
        };
        let vars = ["gr_a", "gr_b", "gr_c", "gr_d"];
        let run = |node: &ActionNode, steps: Option<Vec<usize>>| {
            vars.iter().for_each(|v| assert!(flow::set_var(v, "")));
            let state = Arc::new(Mutex::new(EngineState::new(AppConfig::default())));
            let part = steps.map(|steps| Part { steps, walk: false });
            execute_part(node, part, &state, &Arc::new(AtomicBool::new(false)));
            vars.map(|v| if flow::var(v).is_empty() { '-' } else { '1' }).iter().collect::<String>()
        };
        assert_eq!(run(&node, None), "1111");
        assert_eq!(run(&node, Some(vec![2])), "-1--");
        assert_eq!(run(&node, Some(vec![3, 4, 5])), "--11");
        node.extra[0].disabled = true;
        // 停用的编组里有没填完的，也不妨碍别的
        node.extra[2].kind = ActionKind::default_for_index(19);
        assert_eq!(run(&node, None), "1--1");
        assert_eq!(run(&node, Some(vec![2])), "-1--");
    }

    /// 断点处停下来：只走一步、继续、停止各是什么结果。
    #[test]
    fn breakpoints_stop_and_step() {
        let mark = |s: crate::model::ActionStep| crate::model::ActionStep { pause: true, ..s };
        let node = ActionNode {
            kind: set_step("bp_a", "1").kind,
            extra: vec![mark(set_step("bp_b", "1")), set_step("bp_c", "1"), mark(set_step("bp_d", "1"))],
            ..Default::default()
        };
        // 依次回答，空是停止；返回问了几次、做了哪些
        let run = |walk: bool, answers: &[Option<&str>]| {
            let vars = ["bp_a", "bp_b", "bp_c", "bp_d"];
            vars.iter().for_each(|v| assert!(flow::set_var(v, "")));
            let state = Arc::new(Mutex::new(EngineState::new(AppConfig::default())));
            let part = walk.then(|| Part { steps: (0..4).collect(), walk });
            let (s, n) = (state.clone(), node.clone());
            let work = std::thread::spawn(move || {
                execute_part(&n, part, &s, &Arc::new(AtomicBool::new(false)));
            });
            let (mut asked, mut answers) = (0, answers.iter());
            while !work.is_finished() {
                let events: Vec<_> = state.lock().unwrap().ui_events.drain(..).collect();
                for e in events {
                    if let EngineUiEvent::Ask(q) = e {
                        asked += 1;
                        assert!(q.detail.is_some());
                        let a = answers.next().copied().flatten();
                        q.answer(a.map(|a| crate::vault::Secret::new(a.into())));
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            work.join().unwrap();
            (asked, vars.map(flow::var).concat().len())
        };
        assert_eq!(run(false, &[Some(""), Some("")]), (2, 4));
        assert_eq!(run(false, &[None]), (1, 1));
        assert_eq!(run(false, &[Some(ask::ONE_STEP), Some(""), Some("")]), (3, 4));
        assert_eq!(run(true, &[Some(ask::ONE_STEP), None]), (2, 1));
    }

    #[test]
    fn logs_leave_out_what_was_typed_or_read() {
        let text = ActionKind::TypeText { text: "我的地址".into() };
        assert!(!log_name(&text).contains("地址"));
        let node = ActionNode { name: text.auto_name(&[], true), kind: text, ..Default::default() };
        assert!(node.name.contains("地址") && !log_title(&node).contains("地址"));
        let why = format!("第 2/3 步 核对: 没有通过{}机密”，后面的动作不再执行", SEEN[0]);
        assert_eq!(without_seen(&why), "第 2/3 步 核对: 没有通过，后面的动作不再执行");
        assert_eq!(without_query("https://a.b/c?token=1"), "https://a.b/c");
    }

    #[test]
    fn cancelling_a_question_stops_the_rest() {
        let node = |how, var: &str, after: &str| ActionNode {
            kind: ask_kind(how, var),
            extra: vec![set_step(after, "1")],
            ..Default::default()
        };
        let (_, failed) = run_answering(node(AskHow::Text, "ask_a", "ask_a2"), None);
        assert!(failed.is_empty(), "自己取消的不算出错");
        assert_eq!(flow::var("ask_a2"), "");
        run_answering(node(AskHow::Text, "ask_b", "ask_b2"), Some("好"));
        assert_eq!((flow::var("ask_b"), flow::var("ask_b2")), ("好".into(), "1".into()));
    }

    #[test]
    fn secret_answers_stay_out_of_logs_and_variables() {
        let node = ActionNode {
            kind: ask_kind(AskHow::Secret, "ask_code"),
            extra: vec![set_step("ask_leak", "%km_secret{ask_code}%km_var{ask_code}")],
            ..Default::default()
        };
        let (logs, failed) = run_answering(node, Some("Zx81-secret"));
        assert!(failed.is_empty());
        assert!(!logs.iter().any(|l| l.contains("Zx81")), "{logs:?}");
        assert_eq!(flow::var("ask_code"), "");
        assert_eq!(flow::var("ask_leak"), "%km_secret{ask_code}");
        assert!(crate::vault::get("ask_code").is_none(), "执行完就忘掉");
    }

    #[test]
    fn a_failed_check_stops_the_rest_and_says_why() {
        let check = |value: &str| ActionKind::Check {
            test: Test {
                subject: Subject::Variable,
                name: "chk_total".into(),
                op: crate::model::CmpOp::Eq,
                value: value.into(),
                ..Default::default()
            },
            limit_s: 0,
        };
        let node = |want: &str, after: &str| {
            let mut n = ActionNode {
                kind: set_step("chk_total", "¥12,000").kind,
                extra: vec![set_step("chk_x", "1"), set_step(after, "1")],
                ..Default::default()
            };
            n.extra[0].kind = check(want);
            n
        };
        let (_, failed) = run_answering(node("10000", "chk_bad"), None);
        assert_eq!(flow::var("chk_bad"), "");
        assert_eq!((failed[0].step, failed[0].steps, failed[0].began), (1, 3, true));
        assert!(failed[0].why.contains("¥12,000"));
        let (_, failed) = run_answering(node("12000", "chk_good"), None);
        assert!(failed.is_empty());
        assert_eq!(flow::var("chk_good"), "1");
    }

    #[test]
    fn a_rest_period_ignores_repeats_but_not_the_run_button() {
        // 不登记成全局引擎：并行的界面测试会新建引擎，把这里排队的动作停掉
        let shared = Shared::new(AppConfig::default());
        let mut n = ActionNode {
            id: 77,
            kind: ActionKind::SetVariable {
                name: "rest_n".into(),
                op: crate::model::VarOp::Add,
                value: "1".into(),
            },
            rest_s: 60,
            ..Default::default()
        };
        let mut go = |rest_s, by_hand| {
            n.rest_s = rest_s;
            let ok = shared.enqueue_action(Arc::new(n.clone()), by_hand);
            let end = Instant::now() + Duration::from_secs(5);
            let busy = || {
                let d = shared.dispatch.lock().unwrap();
                !d.queue.is_empty() || !d.running.is_empty()
            };
            while busy() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            ok
        };
        assert!(go(60, false));
        assert!(!go(60, false), "间隔内再触发不算");
        assert!(go(60, true), "界面里点的照样执行");
        assert!(go(0, false), "没设间隔的不受影响");
        assert_eq!(flow::var("rest_n"), "3");
    }

    /// 后面缺东西时，前面的也不执行。
    #[test]
    fn missing_secrets_are_found_before_anything_runs() {
        let mut node = ActionNode {
            kind: set_step("pre_x", "1").kind,
            extra: vec![set_step("pre_y", "1")],
            ..Default::default()
        };
        node.extra[0].kind = ActionKind::TypeText {
            text: "%km_secret{没存过 zxq}".into(),
        };
        let (_, failed) = run_answering(node.clone(), None);
        assert_eq!(flow::var("pre_x"), "");
        assert_eq!((failed[0].step, failed[0].began), (1, false));
        node.extra[0].disabled = true;
        assert!(run_answering(node, None).1.is_empty(), "停用的不看");
        assert_eq!(flow::var("pre_x"), "1");
    }

    /// 找不到目标就停下，除非选了继续。
    #[test]
    fn a_missing_target_stops_the_rest() {
        use crate::model::{ActionStep, VarOp};
        let run = |go: bool, var: &str| {
            let mut wait = ActionKind::default_for_index(22);
            if let ActionKind::WaitFor { target, limit_s, go_on, .. } = &mut wait {
                target.title = "没有这个窗口 zxq".into();
                target.name = "x".into();
                (*limit_s, *go_on) = (0, go);
            }
            let set = ActionKind::SetVariable {
                name: var.into(),
                op: VarOp::Set,
                value: "1".into(),
            };
            let node = ActionNode {
                kind: wait,
                extra: vec![ActionStep { kind: set, ..Default::default() }],
                ..Default::default()
            };
            let state = Arc::new(Mutex::new(EngineState::new(AppConfig::default())));
            execute_action_node(&node, &state, &Arc::new(AtomicBool::new(false)));
            flow::var(var)
        };
        assert_eq!(run(false, "miss_a"), "");
        assert_eq!(run(true, "miss_b"), "1");
    }

    #[test]
    fn repeat_policy_debounces_launch() {
        assert_eq!(
            repeat_policy(&ActionKind::LaunchProgram {
                path: "x".into(),
                params: String::new(),
                show_mode: Default::default(),
            }),
            RepeatPolicy::Debounce
        );
        assert_eq!(
            repeat_policy(&ActionKind::TypeText { text: "x".into() }),
            RepeatPolicy::CapPending(1)
        );
    }

    #[test]
    fn ui_wake_callback_fires_on_event() {
        use std::sync::atomic::AtomicUsize;
        let mut st = EngineState::new(AppConfig::default_with_samples());
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        st.set_ui_wake(Arc::new(move || {
            hits_cb.fetch_add(1, Ordering::Relaxed);
        }));
        st.push_ui_event(EngineUiEvent::SetPaused(true));
        st.push_log("hello".into());
        assert_eq!(hits.load(Ordering::Relaxed), 2);
    }
}
