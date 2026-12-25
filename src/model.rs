use crate::gesture::{Dir, MAX_STROKES};
use crate::keys::{InputKey, ModifierFlags};
use serde::{Deserialize, Serialize};

/// 鼠标长按单拍时长（毫秒），反编译自 FUN_00427a2b (`tacts * 100`)
pub const MOUSE_TACT_DURATION_MS: u64 = 100;
/// 键盘长按重复计数上限与回绕值，反编译自 FUN_00427a2b (`if (1000 < count) count = 800`)
pub const KB_REPEAT_CAP: u32 = 1000;
pub const KB_REPEAT_RESET: u32 = 800;
/// 自定义修饰键槽位数量（FUN_00428535: 0x61F1B4..0x61F2B4，固定 16 槽位）
pub const USER_MODIFIER_SLOTS: usize = 16;
/// 扩展剪贴板槽位数量
pub const EXTENDED_CLIPBOARD_SLOTS: usize = 10;
/// 当前配置 schema 版本。旧配置无此字段时反序列化为 0，加载时迁移到当前版本。
pub const CURRENT_SCHEMA_VERSION: u32 = 1;
/// 动作树最大嵌套深度（根节点为第 1 层）。超限视为损坏配置，走隔离流程，
/// 避免深层嵌套递归（反序列化/Drop）栈溢出。取 48 是为了让合法配置的
/// JSON 嵌套深度稳妥低于 serde_json 默认 128 层递归上限。
pub const MAX_ACTION_TREE_DEPTH: usize = 48;
/// 全部配置文件中动作节点总数上限（防损坏/恶意配置耗尽内存）
pub const MAX_ACTION_NODES: usize = 100_000;
/// 配置文件（Profile）数量上限
pub const MAX_PROFILES: usize = 1_000;
/// 例外规则数量上限
pub const MAX_EXCEPTION_RULES: usize = 10_000;

/// 界面语言
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiLanguage {
    Chinese,
    English,
}

impl Default for UiLanguage {
    fn default() -> Self {
        UiLanguage::Chinese
    }
}

/// 三态锁键条件（忽略 / 开启时 / 关闭时）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TriState {
    #[default]
    Ignore,
    On,
    Off,
}

/// 全屏模式条件
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScreenModeCondition {
    #[default]
    Ignore,
    Fullscreen,
    Windowed,
}

/// 应用范围（全局或引用某个例外规则）
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExceptionScope {
    #[default]
    Everywhere,
    Exception(u64),
}

/// 例外匹配模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExceptionMode {
    #[default]
    OnlyIn,
    ExceptIn,
}

/// 例外条目（应用程序路径、文件夹或窗口标题）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExceptionEntry {
    ExePath(String),
    AppFolder(String),
    WindowTitle(String),
}

/// 命名例外规则（对应 Dialog 317）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExceptionRule {
    pub id: u64,
    pub name: String,
    pub auto_name: bool,
    pub mode: ExceptionMode,
    pub entries: Vec<ExceptionEntry>,
}

impl Default for ExceptionRule {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            auto_name: true,
            mode: ExceptionMode::default(),
            entries: Vec::new(),
        }
    }
}

impl ExceptionRule {
    /// 界面上显示的名字：自动生成的英文前后缀换成当前语言。
    pub fn label(&self, zh: bool) -> String {
        let name = if self.name.trim().is_empty() {
            self.compute_auto_name()
        } else {
            self.name.clone()
        };
        if !zh {
            return name;
        }
        let body = |s: &str| match s {
            "(empty)" => "（空）".to_owned(),
            s => s.to_owned(),
        };
        if let Some(s) = name.strip_prefix("Only in ") {
            format!("仅在 {}", body(s))
        } else if let Some(s) = name.strip_prefix("Except ") {
            format!("除 {} 以外", body(s))
        } else {
            name
        }
    }

    pub fn compute_auto_name(&self) -> String {
        let prefix = match self.mode {
            ExceptionMode::OnlyIn => "Only in ",
            ExceptionMode::ExceptIn => "Except ",
        };
        if self.entries.is_empty() {
            return format!("{}(empty)", prefix);
        }
        let parts: Vec<String> = self
            .entries
            .iter()
            .take(3)
            .map(|e| match e {
                ExceptionEntry::ExePath(p) => std::path::Path::new(p)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(p)
                    .to_string(),
                ExceptionEntry::AppFolder(p) => format!("[{}]", p),
                ExceptionEntry::WindowTitle(t) => format!("\"{}\"", t),
            })
            .collect();
        let suffix = if self.entries.len() > 3 { ", ..." } else { "" };
        format!("{}{}{}", prefix, parts.join(", "), suffix)
    }
}

/// 用户自定义修饰键槽位（1..16，对应 Dialog 199）
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserModifier {
    pub name: String,
    pub key: Option<InputKey>,
    pub extended: bool,
}

/// 触发器规格（对应 Dialog 121 顶部区域）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TriggerSpec {
    pub key: Option<InputKey>,
    pub modifiers: ModifierFlags,
    pub extended: bool,
    pub second_press: Option<InputKey>,
    pub long_press: bool,
    /// 长按拍数 1..=50（对应原版 0x00448886）
    pub long_press_tacts: u32,
    /// 按住触发键（鼠标键）画出的方向；空表示不是手势
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gesture: Vec<Dir>,
    /// 按键以外的触发方式；有它时上面各项不起作用，`key` 为空
    #[serde(skip_serializing_if = "Option::is_none")]
    pub special: Option<Special>,
}

/// 按键以外的触发方式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Special {
    /// 快速按两下修饰键
    DoubleTap { key: ModKey, side: Side },
    /// 光标停在屏幕角落
    Corner { at: CornerAnchor, wait_ms: u32 },
    /// 按住鼠标键滚动滚轮
    HoldWheel { button: InputKey, up: bool },
    /// 打出一段文字
    Typed { text: String },
    /// 触控板多指手势
    Touch { fingers: u8, motion: TouchMotion },
    /// 只由命令行或网址触发
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModKey {
    Ctrl,
    Shift,
    Alt,
    Win,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Side {
    #[default]
    Any,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TouchMotion {
    Tap,
    Swipe(Dir),
}

/// 缩写最长多少字。
pub const MAX_TYPED: usize = 32;
/// 在角落最多等多久。
pub const MAX_CORNER_WAIT_MS: u32 = 5_000;

impl Special {
    /// 必填的都填了。
    pub fn is_ready(&self) -> bool {
        match self {
            Special::Typed { text } => text.trim().chars().count() >= 2,
            Special::HoldWheel { button, .. } => button.can_draw_gesture(),
            _ => true,
        }
    }

    pub fn summary(&self, zh: bool) -> String {
        let t = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        match self {
            Special::DoubleTap { key, side } => {
                let side = match side {
                    Side::Any => "",
                    Side::Left => t("左 ", "left "),
                    Side::Right => t("右 ", "right "),
                };
                format!("{}{side}{key:?}", t("双击 ", "Double-tap "))
            }
            Special::Corner { at, .. } => t(
                match at {
                    CornerAnchor::UpperLeft => "屏幕左上角",
                    CornerAnchor::UpperRight => "屏幕右上角",
                    CornerAnchor::LowerLeft => "屏幕左下角",
                    CornerAnchor::LowerRight => "屏幕右下角",
                },
                match at {
                    CornerAnchor::UpperLeft => "Top-left corner",
                    CornerAnchor::UpperRight => "Top-right corner",
                    CornerAnchor::LowerLeft => "Bottom-left corner",
                    CornerAnchor::LowerRight => "Bottom-right corner",
                },
            )
            .into(),
            Special::HoldWheel { button, up } => {
                let b = match button {
                    InputKey::MouseRight => t("右键", "Right"),
                    InputKey::MouseMiddle => t("中键", "Middle"),
                    InputKey::MouseX1 => t("侧键 1", "X1"),
                    InputKey::MouseX2 => t("侧键 2", "X2"),
                    _ => "?",
                };
                let w = match up {
                    true => t("滚轮向上", "wheel up"),
                    false => t("滚轮向下", "wheel down"),
                };
                format!("{b} + {w}")
            }
            Special::Typed { text } if text.trim().is_empty() => {
                t("输入缩写（未填）", "Typed text (empty)").into()
            }
            Special::Typed { text } => format!("{}{text}", t("输入 ", "Type ")),
            Special::Touch { fingers, motion } => match (motion, zh) {
                (TouchMotion::Tap, true) => format!("{fingers} 指轻点"),
                (TouchMotion::Tap, false) => format!("{fingers}-finger tap"),
                (TouchMotion::Swipe(d), true) => format!("{fingers} 指滑动 {}", d.arrow()),
                (TouchMotion::Swipe(d), false) => format!("{fingers}-finger swipe {}", d.arrow()),
            },
            Special::External => t("外部调用", "External call").into(),
        }
    }
}

impl Default for TriggerSpec {
    fn default() -> Self {
        Self {
            key: None,
            modifiers: ModifierFlags::default(),
            extended: false,
            second_press: None,
            long_press: false,
            long_press_tacts: 2,
            gesture: Vec::new(),
            special: None,
        }
    }
}

impl TriggerSpec {
    /// 已经选好触发方式。
    pub fn is_set(&self) -> bool {
        match &self.special {
            Some(s) => s.is_ready(),
            None => self.key.is_some(),
        }
    }

    pub fn display_summary(&self, user_mod_names: &[String]) -> String {
        if let Some(s) = &self.special {
            return s.summary(true);
        }
        let Some(k) = self.key else {
            return "(未定义)".to_string();
        };
        let mods = self.modifiers.format_with_user_names(user_mod_names);
        let mut base = if mods.is_empty() {
            k.display_name()
        } else {
            format!("{} + {}", mods, k.display_name())
        };
        if !self.gesture.is_empty() {
            base.push_str(&format!(" -> {}", crate::gesture::arrows(&self.gesture)));
        }
        if let Some(second) = self.second_press {
            base.push_str(&format!(" -> {}", second.display_name()));
        }
        if self.long_press {
            base.push_str(&format!(" [长按 {}t]", self.long_press_tacts));
        }
        base
    }
}

/// 生效条件规格（对应 Dialog 121 Apply 区域）
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConditionSpec {
    pub scope: ExceptionScope,
    /// 空字符串表示任意键盘布局
    pub keyboard_layout: String,
    pub caps_lock: TriState,
    pub num_lock: TriState,
    pub scroll_lock: TriState,
    pub fullscreen: ScreenModeCondition,
    /// 变量满足时才触发
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variable: Option<Test>,
}

/// 条件看的是什么
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Subject {
    #[default]
    Variable,
    App,
    Title,
    Clipboard,
    Running,
    File,
    Time,
    Window,
    Element,
    /// 控件上的文字，读不到时怎么比都不成立
    ElementText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CmpOp {
    #[default]
    Eq,
    Ne,
    Contains,
    Gt,
    Lt,
}

impl Subject {
    pub const ALL: [Subject; 10] = [
        Subject::Variable,
        Subject::App,
        Subject::Title,
        Subject::Window,
        Subject::Element,
        Subject::ElementText,
        Subject::Clipboard,
        Subject::Running,
        Subject::File,
        Subject::Time,
    ];

    pub fn label(self, zh: bool) -> &'static str {
        let (cn, en) = match self {
            Subject::Variable => ("变量", "Variable"),
            Subject::App => ("当前程序", "Active app"),
            Subject::Title => ("窗口标题", "Window title"),
            Subject::Clipboard => ("剪贴板文本", "Clipboard text"),
            Subject::Running => ("正在运行的程序", "Running app"),
            Subject::File => ("文件或文件夹", "File or folder"),
            Subject::Time => ("现在的时间", "Current time"),
            Subject::Window => ("打开着的窗口", "Open window"),
            Subject::Element => ("窗口里的控件", "Control in a window"),
            Subject::ElementText => ("控件上的文字", "Text of a control"),
        };
        if zh {
            cn
        } else {
            en
        }
    }

    /// 要指明是哪个控件。
    pub fn needs_target(self) -> bool {
        matches!(self, Subject::Element | Subject::ElementText)
    }

    /// 可用的比较方式；只有是和不是的，用 `Eq` 和 `Ne`。
    pub fn ops(self) -> &'static [CmpOp] {
        match self {
            Subject::Variable | Subject::Title | Subject::Clipboard | Subject::ElementText => {
                &[CmpOp::Eq, CmpOp::Ne, CmpOp::Contains, CmpOp::Gt, CmpOp::Lt]
            }
            _ => &[CmpOp::Eq, CmpOp::Ne],
        }
    }

    pub fn op_label(self, op: CmpOp, zh: bool) -> &'static str {
        let (cn, en) = match (self, op) {
            (Subject::Running, CmpOp::Ne) => ("没在运行", "is not running"),
            (Subject::Running, _) => ("在运行", "is running"),
            (Subject::File | Subject::Window | Subject::Element, CmpOp::Ne) => ("不存在", "does not exist"),
            (Subject::File | Subject::Window | Subject::Element, _) => ("存在", "exists"),
            (Subject::Time, CmpOp::Ne) => ("不在时段内", "is outside"),
            (Subject::Time, _) => ("在时段内", "is within"),
            (Subject::App, CmpOp::Ne) => ("不是", "is not"),
            (Subject::App, _) => ("是", "is"),
            (_, CmpOp::Eq) => ("等于", "equals"),
            (_, CmpOp::Ne) => ("不等于", "does not equal"),
            (_, CmpOp::Contains) => ("包含", "contains"),
            (_, CmpOp::Gt) => ("大于", "is greater than"),
            (_, CmpOp::Lt) => ("小于", "is less than"),
        };
        if zh {
            cn
        } else {
            en
        }
    }
}

/// 一个判断
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Test {
    pub subject: Subject,
    /// 变量名，只有判断变量时用
    pub name: String,
    pub op: CmpOp,
    pub value: String,
    /// 只有判断控件时用
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<UiTarget>,
}

impl Test {
    pub fn is_ready(&self) -> bool {
        match self.subject {
            Subject::Variable => crate::flow::valid_name(&self.name),
            Subject::Time => crate::flow::parse_span(&self.value).is_some(),
            s if s.needs_target() => self.target.as_ref().is_some_and(|t| t.is_ready(false)),
            _ => !self.value.trim().is_empty(),
        }
    }

    pub fn summary(&self, zh: bool) -> String {
        let what = match self.subject {
            Subject::Variable => self.name.trim(),
            s => s.label(zh),
        };
        let op = self.subject.op_label(self.op, zh);
        let value: String = self.value.chars().take(24).collect();
        match self.subject {
            Subject::Running | Subject::File | Subject::Window => format!("{value} {op}"),
            Subject::Element => {
                let t = self.target.as_ref().map(|t| t.label(zh)).unwrap_or_default();
                format!("{t} {op}")
            }
            Subject::ElementText => {
                let t = self.target.as_ref().map(|t| t.label(zh)).unwrap_or_default();
                format!("{t} {op} {value}")
            }
            _ => format!("{what} {op} {value}"),
        }
    }
}

/// 中途问用户什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AskHow {
    #[default]
    Text,
    /// 输入时遮住，只留在内存里，这次执行完就丢掉
    Secret,
    Choice,
    /// 只问要不要继续
    Confirm,
}

/// 靠什么认出目标。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FindBy {
    #[default]
    Control,
    /// 看画面上的文字，给不提供控件信息的程序用
    Text,
    /// 窗口里的固定位置
    Point,
}

/// 别的程序窗口里的一个控件。写了的线索都要对上，没写的不管。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiTarget {
    /// 程序文件名；和标题都空着就是当前窗口
    pub app: String,
    /// 窗口标题里含有的文字
    pub title: String,
    pub by: FindBy,
    /// 控件名称或画面上的文字，写一部分也行
    pub name: String,
    /// 旁边的文字，没有名称的输入框靠它认
    pub near: String,
    /// 程序内部的编号，同名时用来区分
    pub id: String,
    /// UI Automation 的控件类型，0 为不限
    pub role: i32,
    /// 同样的控件里的第几个，从 0 数起
    pub nth: u32,
    /// 离窗口左上角多远，按 100% 缩放计
    pub x: i32,
    pub y: i32,
}

impl UiTarget {
    /// `clicking`：点击时可以只有位置。
    pub fn is_ready(&self, clicking: bool) -> bool {
        match self.by {
            FindBy::Point => return clicking && self.has_window(),
            FindBy::Text => return !self.name.trim().is_empty(),
            FindBy::Control => {}
        }
        self.role != 0 || !self.name.trim().is_empty() || !self.id.trim().is_empty()
    }

    pub fn has_window(&self) -> bool {
        !self.app.trim().is_empty() || !self.title.trim().is_empty()
    }

    pub fn role_name(&self, zh: bool) -> &'static str {
        let (cn, en) = match self.role {
            50000 => ("按钮", "button"),
            50002 => ("复选框", "check box"),
            50003 => ("下拉框", "combo box"),
            50004 => ("输入框", "text box"),
            50005 => ("链接", "link"),
            50006 => ("图片", "image"),
            50007 => ("列表项", "list item"),
            50008 => ("列表", "list"),
            50009 => ("菜单", "menu"),
            50011 => ("菜单项", "menu item"),
            50013 => ("单选按钮", "radio button"),
            50015 => ("滑块", "slider"),
            50016 => ("数值框", "spinner"),
            50019 => ("标签页", "tab"),
            50020 => ("文字", "text"),
            50024 => ("树节点", "tree item"),
            50029 => ("表格行", "row"),
            50030 => ("文档", "document"),
            50031 => ("拆分按钮", "split button"),
            _ => ("控件", "control"),
        };
        if zh {
            cn
        } else {
            en
        }
    }

    fn short(s: &str) -> String {
        let s = s.trim();
        let cut: String = s.chars().take(24).collect();
        if cut.len() < s.len() {
            cut + "…"
        } else {
            cut
        }
    }

    /// 窗口的叫法，没指定时是当前窗口。
    pub fn window_label(&self, zh: bool) -> String {
        let app = self.app.trim();
        let app = app.strip_suffix(".exe").unwrap_or(app);
        match (self.title.trim(), app) {
            ("", "") if zh => "当前窗口".into(),
            ("", "") => "current window".into(),
            ("", a) => a.into(),
            (t, _) if zh => format!("“{}”", Self::short(t)),
            (t, _) => format!("\"{}\"", Self::short(t)),
        }
    }

    pub fn label(&self, zh: bool) -> String {
        if self.by == FindBy::Text {
            let n = Self::short(&self.name);
            return if zh { format!("画面上的“{n}”") } else { format!("on-screen \"{n}\"") };
        }
        if self.by == FindBy::Point {
            let w = self.window_label(zh);
            return match zh {
                true => format!("{w} 里的固定位置"),
                false => format!("Fixed point in {w}"),
            };
        }
        let role = self.role_name(zh);
        let name = match self.name.trim() {
            "" => self.id.trim(),
            n => n,
        };
        let near = Self::short(&self.near);
        match (name, zh) {
            ("", true) if !near.is_empty() => format!("“{near}”旁的{role}"),
            ("", false) if !near.is_empty() => format!("{role} by \"{near}\""),
            ("", true) => format!("第 {} 个{role}", self.nth + 1),
            ("", false) => format!("{role} #{}", self.nth + 1),
            (n, true) => format!("“{}”{role}", Self::short(n)),
            (n, false) => format!("\"{}\" {role}", Self::short(n)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Press {
    #[default]
    Click,
    Double,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WaitWhat {
    #[default]
    Appears,
    /// 看得见、没有灰掉，可以操作了
    Ready,
    Goes,
    WindowOpens,
    WindowCloses,
}

impl WaitWhat {
    pub fn is_window(self) -> bool {
        matches!(self, WaitWhat::WindowOpens | WaitWhat::WindowCloses)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VarOp {
    #[default]
    Set,
    Add,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScriptLang {
    #[default]
    PowerShell,
    Batch,
    Python,
}

impl ScriptLang {
    pub fn label(self) -> &'static str {
        match self {
            ScriptLang::PowerShell => "PowerShell",
            ScriptLang::Batch => "CMD",
            ScriptLang::Python => "Python",
        }
    }
}

/// 脚本的输出放到哪
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScriptOutput {
    #[default]
    Ignore,
    Paste,
    Clipboard,
    Variable,
}

/// 弹出菜单显示位置（对应 Dialog 156）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MenuPosition {
    AtCaret { dx: i32, dy: i32 },
    AtMouse { dx: i32, dy: i32 },
    Exact { x: i32, y: i32 },
}

impl Default for MenuPosition {
    fn default() -> Self {
        MenuPosition::AtMouse { dx: 0, dy: 0 }
    }
}

/// 光标移动模式（对应 Dialog 120）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CursorMoveMode {
    #[default]
    Screen,
    ActiveWindow,
    RelativeShift,
}

/// 光标定位四角锚点（对应 Dialog 120）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CornerAnchor {
    #[default]
    UpperLeft,
    UpperRight,
    LowerLeft,
    LowerRight,
}

/// 缺失按键字段的占位值（VK 0 为无效键，校验时会被清理）
fn default_input_key() -> InputKey {
    InputKey::VirtualKey(0)
}

/// 按键序列单步（对应 Dialog 120）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SequenceStep {
    KeyEvent {
        #[serde(default = "default_input_key")]
        key: InputKey,
        #[serde(default)]
        pressed: bool,
        #[serde(default)]
        extended: bool,
    },
    Delay {
        #[serde(default)]
        ms: u32,
    },
    CursorMove {
        #[serde(default)]
        mode: CursorMoveMode,
        #[serde(default)]
        anchor: CornerAnchor,
        #[serde(default)]
        x: i32,
        #[serde(default)]
        y: i32,
    },
}

/// 粘贴文本格式（对应 Dialog 200）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PasteFormat {
    #[default]
    PlainText,
    RtfText,
}

/// 启动程序/打开网页的 12 种 Win32 窗口显示方式（对应 0x1ad87c..0x1ad99c）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WindowShowMode {
    #[default]
    Normal,
    Hidden,
    Minimized,
    Maximized,
    Inactive,
    Show,
    Minimize,
    ShowMinNoActive,
    ShowNoActivate,
    Restore,
    ShowDefault,
    ForceMinimize,
}

impl WindowShowMode {
    pub const ALL: &'static [WindowShowMode] = &[
        WindowShowMode::Normal,
        WindowShowMode::Hidden,
        WindowShowMode::Minimized,
        WindowShowMode::Maximized,
        WindowShowMode::Inactive,
        WindowShowMode::Show,
        WindowShowMode::Minimize,
        WindowShowMode::ShowMinNoActive,
        WindowShowMode::ShowNoActivate,
        WindowShowMode::Restore,
        WindowShowMode::ShowDefault,
        WindowShowMode::ForceMinimize,
    ];

    pub fn label(self, zh: bool) -> &'static str {
        if zh {
            match self {
                WindowShowMode::Normal => "正常",
                WindowShowMode::Hidden => "隐藏",
                WindowShowMode::Minimized => "最小化",
                WindowShowMode::Maximized => "最大化",
                WindowShowMode::Inactive => "非活动",
                WindowShowMode::Show => "显示",
                WindowShowMode::Minimize => "最小化窗口",
                WindowShowMode::ShowMinNoActive => "最小化显示但不激活",
                WindowShowMode::ShowNoActivate => "显示但不激活",
                WindowShowMode::Restore => "还原",
                WindowShowMode::ShowDefault => "显示（默认）",
                WindowShowMode::ForceMinimize => "强制最小化",
            }
        } else {
            match self {
                WindowShowMode::Normal => "Normal",
                WindowShowMode::Hidden => "Hidden",
                WindowShowMode::Minimized => "Minimized",
                WindowShowMode::Maximized => "Maximized",
                WindowShowMode::Inactive => "Inactive",
                WindowShowMode::Show => "Show",
                WindowShowMode::Minimize => "Minimize",
                WindowShowMode::ShowMinNoActive => "Show minimized without activating",
                WindowShowMode::ShowNoActivate => "Show without activating",
                WindowShowMode::Restore => "Restore",
                WindowShowMode::ShowDefault => "Show (default)",
                WindowShowMode::ForceMinimize => "Force to minimize",
            }
        }
    }

    pub fn to_win32_sw(self) -> i32 {
        match self {
            WindowShowMode::Hidden => 0,
            WindowShowMode::Normal => 1,
            WindowShowMode::Minimized => 2,
            WindowShowMode::Maximized => 3,
            WindowShowMode::Inactive => 4,
            WindowShowMode::Show => 5,
            WindowShowMode::Minimize => 6,
            WindowShowMode::ShowMinNoActive => 7,
            WindowShowMode::ShowNoActivate => 8,
            WindowShowMode::Restore => 9,
            WindowShowMode::ShowDefault => 10,
            WindowShowMode::ForceMinimize => 11,
        }
    }

    pub fn from_win32_sw(sw: u32) -> Option<Self> {
        Some(match sw {
            0 => WindowShowMode::Hidden,
            1 => WindowShowMode::Normal,
            2 => WindowShowMode::Minimized,
            3 => WindowShowMode::Maximized,
            4 => WindowShowMode::Inactive,
            5 => WindowShowMode::Show,
            6 => WindowShowMode::Minimize,
            7 => WindowShowMode::ShowMinNoActive,
            8 => WindowShowMode::ShowNoActivate,
            9 => WindowShowMode::Restore,
            10 => WindowShowMode::ShowDefault,
            11 => WindowShowMode::ForceMinimize,
            _ => return None,
        })
    }
}

/// 截图来源（对应 Dialog 158）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScreenshotSource {
    #[default]
    FullScreen,
    ActiveWindow,
    SelectedRegion,
}

/// 截图文件格式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ImageFormatKind {
    #[default]
    Png,
    Jpeg,
    Bmp,
}

impl ImageFormatKind {
    pub fn ext(self) -> &'static str {
        match self {
            ImageFormatKind::Png => "png",
            ImageFormatKind::Jpeg => "jpg",
            ImageFormatKind::Bmp => "bmp",
        }
    }
}

/// 活动窗口子操作（对应 Dialog 127）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ActiveWindowOp {
    #[default]
    Close,
    Minimize,
    Maximize,
    MinimizeRestore,
    MinimizeMaximize,
    Hide,
    HideShow,
    Redraw,
    Move,
    Resize,
    MoveAndResize,
    /// 摆到当前屏幕的某个位置
    Place(Placement),
    /// 移到下一块屏幕，保持相对位置
    NextMonitor,
    /// 切换窗口置顶
    ToggleTopmost,
}

impl ActiveWindowOp {
    /// 单独看也能明白的名称。
    pub fn name(self, zh: bool) -> &'static str {
        let (cn, en) = match self {
            ActiveWindowOp::Close => ("关闭窗口", "Close window"),
            ActiveWindowOp::Minimize => ("最小化窗口", "Minimize window"),
            ActiveWindowOp::Maximize => ("最大化窗口", "Maximize window"),
            ActiveWindowOp::MinimizeRestore => ("最小化或还原窗口", "Minimize or restore window"),
            ActiveWindowOp::MinimizeMaximize => {
                ("最小化或最大化窗口", "Minimize or maximize window")
            }
            ActiveWindowOp::Hide => ("隐藏窗口", "Hide window"),
            ActiveWindowOp::HideShow => ("隐藏或显示窗口", "Hide or show window"),
            ActiveWindowOp::Redraw => ("重绘窗口", "Redraw window"),
            ActiveWindowOp::Move => ("移动窗口", "Move window"),
            ActiveWindowOp::Resize => ("调整窗口大小", "Resize window"),
            ActiveWindowOp::MoveAndResize => ("移动并调整窗口", "Move and resize window"),
            ActiveWindowOp::NextMonitor => ("窗口移到下一块屏幕", "Window to next display"),
            ActiveWindowOp::ToggleTopmost => ("切换窗口置顶", "Toggle always on top"),
            ActiveWindowOp::Place(p) => {
                return match p {
                    Placement::Center if zh => "窗口居中",
                    Placement::Center => "Center window",
                    _ => p.name(zh),
                }
            }
        };
        if zh {
            cn
        } else {
            en
        }
    }
}

/// 窗口在屏幕工作区里的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Placement {
    #[default]
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    LeftThird,
    CenterThird,
    RightThird,
    LeftTwoThirds,
    RightTwoThirds,
    /// 居中，不改变大小
    Center,
}

impl Placement {
    pub const ALL: [Placement; 14] = [
        Placement::LeftHalf,
        Placement::RightHalf,
        Placement::TopHalf,
        Placement::BottomHalf,
        Placement::TopLeft,
        Placement::TopRight,
        Placement::BottomLeft,
        Placement::BottomRight,
        Placement::LeftThird,
        Placement::CenterThird,
        Placement::RightThird,
        Placement::LeftTwoThirds,
        Placement::RightTwoThirds,
        Placement::Center,
    ];

    pub fn name(self, zh: bool) -> &'static str {
        let (cn, en) = match self {
            Placement::LeftHalf => ("左半屏", "Left half"),
            Placement::RightHalf => ("右半屏", "Right half"),
            Placement::TopHalf => ("上半屏", "Top half"),
            Placement::BottomHalf => ("下半屏", "Bottom half"),
            Placement::TopLeft => ("左上角", "Top left quarter"),
            Placement::TopRight => ("右上角", "Top right quarter"),
            Placement::BottomLeft => ("左下角", "Bottom left quarter"),
            Placement::BottomRight => ("右下角", "Bottom right quarter"),
            Placement::LeftThird => ("左侧三分之一", "Left third"),
            Placement::CenterThird => ("中间三分之一", "Center third"),
            Placement::RightThird => ("右侧三分之一", "Right third"),
            Placement::LeftTwoThirds => ("左侧三分之二", "Left two thirds"),
            Placement::RightTwoThirds => ("右侧三分之二", "Right two thirds"),
            Placement::Center => ("居中，大小不变", "Center, same size"),
        };
        if zh {
            cn
        } else {
            en
        }
    }

    /// 占工作区的比例；居中没有固定比例。
    pub fn area(self) -> Option<Area> {
        let (x, y, w, h) = match self {
            Placement::LeftHalf => (0, 0, 500, 1000),
            Placement::RightHalf => (500, 0, 500, 1000),
            Placement::TopHalf => (0, 0, 1000, 500),
            Placement::BottomHalf => (0, 500, 1000, 500),
            Placement::TopLeft => (0, 0, 500, 500),
            Placement::TopRight => (500, 0, 500, 500),
            Placement::BottomLeft => (0, 500, 500, 500),
            Placement::BottomRight => (500, 500, 500, 500),
            Placement::LeftThird => (0, 0, 333, 1000),
            Placement::CenterThird => (333, 0, 334, 1000),
            Placement::RightThird => (667, 0, 333, 1000),
            Placement::LeftTwoThirds => (0, 0, 667, 1000),
            Placement::RightTwoThirds => (333, 0, 667, 1000),
            Placement::Center => return None,
        };
        Some(Area { x, y, w, h })
    }
}

/// 屏幕工作区里的一块，单位千分之一。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Area {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Area {
    pub const MIN: u16 = 50;

    pub fn clamped(self) -> Self {
        let w = self.w.clamp(Self::MIN, 1000);
        let h = self.h.clamp(Self::MIN, 1000);
        Self {
            x: self.x.min(1000 - w),
            y: self.y.min(1000 - h),
            w,
            h,
        }
    }

    /// 换算成像素 (左, 上, 右, 下)。相邻的块共用同一条边，不留缝。
    pub fn to_px(self, (l, t, r, b): (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
        let at = |from: i32, to: i32, v: u16| from + ((to - from) * v as i32 + 500) / 1000;
        (
            at(l, r, self.x),
            at(t, b, self.y),
            at(l, r, self.x + self.w),
            at(t, b, self.y + self.h),
        )
    }
}

/// 拖动窗口时按住哪个键才显示吸附区域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SnapKey {
    #[default]
    Shift,
    Ctrl,
    Alt,
    /// 一拖动就显示
    Always,
}

/// 拖动窗口吸附
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapOptions {
    pub enabled: bool,
    pub key: SnapKey,
    pub areas: Vec<Area>,
}

/// 吸附区域数量上限
pub const MAX_SNAP_AREAS: usize = 12;

impl Default for SnapOptions {
    fn default() -> Self {
        let third = |p: Placement| p.area().unwrap_or_default();
        Self {
            enabled: false,
            key: SnapKey::default(),
            areas: vec![
                third(Placement::LeftThird),
                third(Placement::CenterThird),
                third(Placement::RightThird),
            ],
        }
    }
}

/// 主动作之后依次执行的一步
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ActionStep {
    pub disabled: bool,
    /// 上一步结束后等多久（毫秒）
    pub delay_ms: u32,
    /// 断点：走到这一步先停下来问
    #[serde(skip_serializing_if = "is_false")]
    pub pause: bool,
    /// “如果”“重复”在列表里收起来
    #[serde(skip_serializing_if = "is_false")]
    pub folded: bool,
    #[serde(flatten, with = "kind_format")]
    pub kind: ActionKind,
}

/// 一个触发器最多追加几步
pub const MAX_EXTRA_STEPS: usize = 255;
/// 编组名称的长度上限。
pub const MAX_GROUP_NAME: usize = 60;
/// 步与步之间最长等待
pub const MAX_STEP_DELAY_MS: u32 = 600_000;

/// 电源管理子操作
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PowerOp {
    #[default]
    Sleep,
    LightSleep,
    Hibernate,
    LogOut,
    Restart,
    ShutDown,
}

/// 显示器电源子操作
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MonitorOp {
    #[default]
    TurnOff,
    TurnOn,
}

/// 声音子操作
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SoundOp {
    #[default]
    ToggleMute,
    Mute,
    Unmute,
    SetVolume,
    VolumeDown,
    VolumeUp,
}

/// 系统命令种类（对应 Dialog 127）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysCommandKind {
    ActiveWindow {
        #[serde(default)]
        op: ActiveWindowOp,
        #[serde(default)]
        move_enabled: bool,
        #[serde(default)]
        left: i32,
        #[serde(default)]
        top: i32,
        #[serde(default)]
        resize_enabled: bool,
        #[serde(default)]
        width: i32,
        #[serde(default)]
        height: i32,
        #[serde(default)]
        redraw: bool,
    },
    MinimizeAllWindows,
    MinimizeOrRestoreAllWindows,
    StartScreensaver,
    Power {
        #[serde(default)]
        op: PowerOp,
        #[serde(default)]
        force: bool,
    },
    Monitor {
        #[serde(default)]
        op: MonitorOp,
    },
    Sound {
        #[serde(default)]
        op: SoundOp,
        #[serde(default)]
        volume_percent: u8,
    },
}

impl Default for SysCommandKind {
    fn default() -> Self {
        SysCommandKind::ActiveWindow {
            op: ActiveWindowOp::MinimizeRestore,
            move_enabled: false,
            left: 100,
            top: 100,
            resize_enabled: false,
            width: 1024,
            height: 768,
            redraw: true,
        }
    }
}

/// Key Manager 自身控制子操作（对应 Dialog 114）
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum KmControlKind {
    #[default]
    PauseToggle,
    Pause,
    Unpause,
    StopAction,
    PreviousProfile,
    NextProfile,
    SelectProfile(String),
}

/// 扩展剪贴板操作（对应 Dialog 115）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExtClipboardOp {
    #[default]
    CopyTo,
    CutTo,
    PasteFrom,
}

/// 13 种动作类型 + 菜单分隔符（完整覆盖原版全部动作类型）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionKind {
    PopupMenu {
        #[serde(default)]
        focus_menu: bool,
        #[serde(default)]
        position: MenuPosition,
    },
    MenuSeparator,
    KeyCombination {
        #[serde(default)]
        key: Option<InputKey>,
        #[serde(default)]
        modifiers: ModifierFlags,
        #[serde(default)]
        extended: bool,
        #[serde(default)]
        direct_global_remap: bool,
    },
    KeyBlocking {
        #[serde(default)]
        full_block: bool,
    },
    KeySequence {
        #[serde(default)]
        steps: Vec<SequenceStep>,
        #[serde(default)]
        return_cursor: bool,
    },
    TypeText {
        #[serde(default)]
        text: String,
    },
    PasteText {
        #[serde(default)]
        format: PasteFormat,
        #[serde(default)]
        text: String,
    },
    LaunchProgram {
        #[serde(default)]
        path: String,
        #[serde(default)]
        params: String,
        #[serde(default)]
        show_mode: WindowShowMode,
    },
    OpenWebPage {
        #[serde(default)]
        url: String,
        #[serde(default)]
        show_mode: WindowShowMode,
    },
    CreateEmail {
        #[serde(default)]
        to: String,
        #[serde(default)]
        cc: String,
        #[serde(default)]
        bcc: String,
        #[serde(default)]
        subject: String,
        #[serde(default)]
        body: String,
    },
    MakeScreenshot {
        #[serde(default)]
        source: ScreenshotSource,
        #[serde(default)]
        include_frame: bool,
        #[serde(default)]
        resize_enabled: bool,
        #[serde(default)]
        resize_w: u32,
        #[serde(default)]
        resize_h: u32,
        #[serde(default)]
        keep_aspect: bool,
        #[serde(default)]
        save_to_clipboard: bool,
        #[serde(default)]
        save_to_file: bool,
        #[serde(default)]
        format: ImageFormatKind,
        #[serde(default)]
        quality: u8,
        #[serde(default)]
        ask_path: bool,
        #[serde(default)]
        folder: String,
        #[serde(default)]
        prefix: String,
        #[serde(default)]
        include_date: bool,
        #[serde(default)]
        include_counter: bool,
        #[serde(default)]
        counter: u32,
        #[serde(default)]
        suffix: String,
    },
    SystemCommand {
        #[serde(default)]
        command: SysCommandKind,
    },
    KeyManagerControl {
        #[serde(default)]
        control: KmControlKind,
    },
    ExtendedClipboard {
        #[serde(default)]
        op: ExtClipboardOp,
        #[serde(default)]
        slot: usize,
    },
    // 从这里往下的种类 v0.1 不认识，写进配置时要绕开，见 `kind_format`
    RunScript {
        #[serde(default)]
        lang: ScriptLang,
        #[serde(default)]
        code: String,
        #[serde(default)]
        visible: bool,
        /// 最长运行多少秒，0 为不限
        #[serde(default)]
        limit_s: u32,
        #[serde(default)]
        output: ScriptOutput,
        /// 输出存进哪个变量
        #[serde(default)]
        var: String,
    },
    SetVariable {
        #[serde(default)]
        name: String,
        #[serde(default)]
        op: VarOp,
        #[serde(default)]
        value: String,
    },
    If {
        #[serde(default)]
        test: Test,
    },
    Else,
    Repeat {
        #[serde(default)]
        times: u32,
    },
    End,
    /// 起了名字的一组动作，到配对的 `End` 为止；只为了好整理，照常依次执行。
    Group { name: String },
    // 操作别的程序的窗口。`go_on`：没做成时照样执行后面的动作
    ClickElement {
        #[serde(default)]
        target: UiTarget,
        #[serde(default)]
        how: Press,
        #[serde(default)]
        wait_s: u32,
        #[serde(default)]
        go_on: bool,
    },
    FillElement {
        #[serde(default)]
        target: UiTarget,
        #[serde(default)]
        text: String,
        #[serde(default)]
        wait_s: u32,
        #[serde(default)]
        go_on: bool,
    },
    ReadElement {
        #[serde(default)]
        target: UiTarget,
        /// 读到的文字存进哪个变量
        #[serde(default)]
        var: String,
        #[serde(default)]
        wait_s: u32,
        #[serde(default)]
        go_on: bool,
    },
    WaitFor {
        #[serde(default)]
        what: WaitWhat,
        #[serde(default)]
        target: UiTarget,
        #[serde(default)]
        limit_s: u32,
        #[serde(default)]
        go_on: bool,
    },
    ActivateWindow {
        #[serde(default)]
        target: UiTarget,
        #[serde(default)]
        go_on: bool,
    },
    /// 停下来问用户，答了才往下走
    Ask {
        #[serde(default)]
        how: AskHow,
        #[serde(default)]
        message: String,
        /// 回答存成哪个变量；保密的回答不进变量，只在这一次执行里有效
        #[serde(default)]
        var: String,
        /// 可选的几项，一行一个
        #[serde(default)]
        options: String,
        /// 文本框里先填好的内容
        #[serde(default)]
        preset: String,
        #[serde(default)]
        limit_s: u32,
    },
    /// 限定时间内条件成立才往下走
    Check {
        #[serde(default)]
        test: Test,
        #[serde(default)]
        limit_s: u32,
    },
}

/// v0.1 碰到不认识的动作种类会整份配置都读不出来，而它和测试版共用一份配置。
/// 所以新种类写在 `more` 里，`kind` 留一个什么也不做的动作给旧版看。
mod kind_format {
    use super::ActionKind;
    use serde::ser::SerializeStruct;
    use serde::{de, ser, Deserialize, Deserializer, Serializer};
    use serde_json::Value;

    // 先过一道 `Value`：动作种类很多，每条读写路径各编译一份会让程序大上一截
    fn value<E: ser::Error>(kind: &ActionKind) -> Result<Value, E> {
        serde_json::to_value(kind).map_err(E::custom)
    }

    pub fn serialize<S: Serializer>(kind: &ActionKind, s: S) -> Result<S::Ok, S::Error> {
        let new = kind.is_new();
        let mut out = s.serialize_struct("Kind", 1 + usize::from(new))?;
        if new {
            out.serialize_field("kind", &value(&ActionKind::default())?)?;
            out.serialize_field("more", &value(kind)?)?;
        } else {
            out.serialize_field("kind", &value(kind)?)?;
        }
        out.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ActionKind, D::Error> {
        #[derive(Deserialize)]
        struct Both {
            #[serde(default)]
            kind: Option<Value>,
            #[serde(default)]
            more: Option<Value>,
        }
        let both = Both::deserialize(d)?;
        match both.more.or(both.kind) {
            Some(v) => serde_json::from_value(v).map_err(de::Error::custom),
            None => Ok(ActionKind::default()),
        }
    }
}

impl Default for ActionKind {
    /// 缺失/未知动作的惰性默认值：无按键的组合键，永不触发任何效果
    fn default() -> Self {
        ActionKind::KeyCombination {
            key: None,
            modifiers: ModifierFlags::default(),
            extended: false,
            direct_global_remap: false,
        }
    }
}

/// 商店应用没有固定的文件路径，用这个开头加上应用编号来启动。
pub const APPS_FOLDER: &str = r"shell:AppsFolder\";

/// 从 `OpenAI.Codex_2p2nqsd0c76g0!App` 里取出看得懂的名字。
fn store_name(id: &str) -> &str {
    let (package, app) = id.split_once('!').unwrap_or((id, ""));
    if !app.is_empty() && !app.eq_ignore_ascii_case("app") && !app.contains('.') {
        return app;
    }
    let package = package.split('_').next().unwrap_or(package);
    package.rsplit('.').next().filter(|s| !s.is_empty()).unwrap_or(id)
}

impl ActionKind {
    /// 种类总数，编号从 0 到这里（不含）。
    pub const COUNT: usize = 27;

    fn is_new(&self) -> bool {
        (13..Self::COUNT).contains(&self.type_index())
    }

    /// 只管走向，自己不做事。
    pub fn is_flow(&self) -> bool {
        matches!(
            self,
            ActionKind::If { .. }
                | ActionKind::Else
                | ActionKind::Repeat { .. }
                | ActionKind::End
                | ActionKind::Group { .. }
        )
    }

    /// 后面跟着一段，到配对的“结束”为止。
    pub fn is_opener(&self) -> bool {
        matches!(self, ActionKind::If { .. } | ActionKind::Repeat { .. } | ActionKind::Group { .. })
    }

    /// 只为了分段，不算一步。
    pub fn is_mark(&self) -> bool {
        matches!(self, ActionKind::Else | ActionKind::End | ActionKind::Group { .. })
    }

    /// 操作别的程序的窗口和控件。
    pub fn is_on_screen(&self) -> bool {
        (19..=23).contains(&self.type_index())
    }

    /// 做不成就让后面的动作停下，要逐步执行。
    pub fn is_step(&self) -> bool {
        self.is_on_screen() || matches!(self, ActionKind::Ask { .. } | ActionKind::Check { .. })
    }

    /// 能用 `%km_secret{名字}` 的文字；其他地方不认，免得保密内容流到剪贴板、网址或日志里。
    pub fn secret_text(&self) -> Option<&str> {
        match self {
            ActionKind::TypeText { text } | ActionKind::FillElement { text, .. } => Some(text),
            _ => None,
        }
    }

    /// 要操作的控件或窗口；`If` 判断控件时也算。
    pub fn target_mut(&mut self) -> Option<&mut UiTarget> {
        match self {
            ActionKind::ClickElement { target, .. }
            | ActionKind::FillElement { target, .. }
            | ActionKind::ReadElement { target, .. }
            | ActionKind::WaitFor { target, .. }
            | ActionKind::ActivateWindow { target, .. } => Some(target),
            ActionKind::If { test } | ActionKind::Check { test, .. } if test.subject.needs_target() => {
                Some(test.target.get_or_insert_with(UiTarget::default))
            }
            _ => None,
        }
    }

    /// 只有跟在“如果”后面才有意义，不能当第一个动作。
    pub fn needs_opening(idx: usize) -> bool {
        matches!(idx, 16 | 18)
    }

    pub fn type_index(&self) -> usize {
        match self {
            ActionKind::PopupMenu { .. } => 0,
            ActionKind::KeyCombination { .. } => 1,
            ActionKind::KeyBlocking { .. } => 2,
            ActionKind::KeySequence { .. } => 3,
            ActionKind::TypeText { .. } => 4,
            ActionKind::PasteText { .. } => 5,
            ActionKind::LaunchProgram { .. } => 6,
            ActionKind::OpenWebPage { .. } => 7,
            ActionKind::CreateEmail { .. } => 8,
            ActionKind::MakeScreenshot { .. } => 9,
            ActionKind::SystemCommand { .. } => 10,
            ActionKind::KeyManagerControl { .. } => 11,
            ActionKind::ExtendedClipboard { .. } => 12,
            ActionKind::RunScript { .. } => 13,
            ActionKind::SetVariable { .. } => 14,
            ActionKind::If { .. } => 15,
            ActionKind::Else => 16,
            ActionKind::Repeat { .. } => 17,
            ActionKind::End => 18,
            ActionKind::ClickElement { .. } => 19,
            ActionKind::FillElement { .. } => 20,
            ActionKind::ReadElement { .. } => 21,
            ActionKind::WaitFor { .. } => 22,
            ActionKind::ActivateWindow { .. } => 23,
            ActionKind::Ask { .. } => 24,
            ActionKind::Check { .. } => 25,
            ActionKind::Group { .. } => 26,
            ActionKind::MenuSeparator => 99,
        }
    }

    /// 关键内容还没填，执行了也没有效果。
    pub fn is_incomplete(&self) -> bool {
        let blank = |s: &str| s.trim().is_empty();
        match self {
            ActionKind::KeyCombination { key, .. } => key.is_none(),
            ActionKind::KeySequence { steps, .. } => steps.is_empty(),
            ActionKind::TypeText { text } | ActionKind::PasteText { text, .. } => blank(text),
            ActionKind::LaunchProgram { path, .. } => blank(path),
            ActionKind::OpenWebPage { url, .. } => {
                let u = url.trim();
                let bare = u.strip_prefix("https://").or(u.strip_prefix("http://"));
                blank(bare.unwrap_or(u))
            }
            ActionKind::CreateEmail { to, .. } => blank(to),
            ActionKind::RunScript {
                code, output, var, ..
            } => {
                let no_var = *output == ScriptOutput::Variable && !crate::flow::valid_name(var);
                blank(code) || no_var
            }
            ActionKind::SetVariable { name, .. } => !crate::flow::valid_name(name),
            ActionKind::If { test } => !test.is_ready(),
            ActionKind::ClickElement { target, .. } => !target.is_ready(true),
            ActionKind::FillElement { target, .. } => {
                target.by == FindBy::Text || !target.is_ready(false)
            }
            ActionKind::ReadElement { target, var, .. } => {
                !target.is_ready(false) || !crate::flow::valid_name(var)
            }
            ActionKind::WaitFor { what, target, .. } if what.is_window() => !target.has_window(),
            ActionKind::WaitFor { target, .. } => !target.is_ready(false),
            ActionKind::ActivateWindow { target, .. } => !target.has_window(),
            ActionKind::Ask { how, message, var, options, .. } => match how {
                AskHow::Confirm => blank(message),
                AskHow::Choice => blank(options) || !crate::flow::valid_name(var),
                _ => !crate::flow::valid_name(var),
            },
            ActionKind::Check { test, .. } => !test.is_ready(),
            _ => false,
        }
    }

    pub fn default_for_index(idx: usize) -> Self {
        match idx {
            0 => ActionKind::PopupMenu {
                focus_menu: true,
                position: MenuPosition::AtMouse { dx: 0, dy: 0 },
            },
            1 => ActionKind::KeyCombination {
                key: None,
                modifiers: ModifierFlags::default(),
                extended: false,
                direct_global_remap: false,
            },
            2 => ActionKind::KeyBlocking { full_block: false },
            3 => ActionKind::KeySequence {
                steps: Vec::new(),
                return_cursor: false,
            },
            4 => ActionKind::TypeText {
                text: String::new(),
            },
            5 => ActionKind::PasteText {
                format: PasteFormat::PlainText,
                text: String::new(),
            },
            6 => ActionKind::LaunchProgram {
                path: String::new(),
                params: String::new(),
                show_mode: WindowShowMode::Normal,
            },
            7 => ActionKind::OpenWebPage {
                url: "https://".to_string(),
                show_mode: WindowShowMode::Normal,
            },
            8 => ActionKind::CreateEmail {
                to: String::new(),
                cc: String::new(),
                bcc: String::new(),
                subject: String::new(),
                body: String::new(),
            },
            9 => ActionKind::MakeScreenshot {
                source: ScreenshotSource::FullScreen,
                include_frame: true,
                resize_enabled: false,
                resize_w: 1920,
                resize_h: 1080,
                keep_aspect: true,
                save_to_clipboard: true,
                save_to_file: false,
                format: ImageFormatKind::Png,
                quality: 90,
                ask_path: false,
                folder: String::new(),
                prefix: "screenshot_".to_string(),
                include_date: true,
                include_counter: true,
                counter: 1,
                suffix: String::new(),
            },
            10 => ActionKind::SystemCommand {
                command: SysCommandKind::default(),
            },
            11 => ActionKind::KeyManagerControl {
                control: KmControlKind::PauseToggle,
            },
            12 => ActionKind::ExtendedClipboard {
                op: ExtClipboardOp::CopyTo,
                slot: 0,
            },
            13 => ActionKind::RunScript {
                lang: ScriptLang::PowerShell,
                code: String::new(),
                visible: false,
                limit_s: 30,
                output: ScriptOutput::Ignore,
                var: String::new(),
            },
            14 => ActionKind::SetVariable {
                name: String::new(),
                op: VarOp::Set,
                value: String::new(),
            },
            15 => ActionKind::If {
                test: Test::default(),
            },
            16 => ActionKind::Else,
            17 => ActionKind::Repeat { times: 3 },
            18 => ActionKind::End,
            19 => ActionKind::ClickElement {
                target: UiTarget::default(),
                how: Press::Click,
                wait_s: 5,
                go_on: false,
            },
            20 => ActionKind::FillElement {
                target: UiTarget::default(),
                text: String::new(),
                wait_s: 5,
                go_on: false,
            },
            21 => ActionKind::ReadElement {
                target: UiTarget::default(),
                var: String::new(),
                wait_s: 5,
                go_on: false,
            },
            22 => ActionKind::WaitFor {
                what: WaitWhat::Appears,
                target: UiTarget::default(),
                limit_s: 30,
                go_on: false,
            },
            23 => ActionKind::ActivateWindow {
                target: UiTarget::default(),
                go_on: false,
            },
            24 => ActionKind::Ask {
                how: AskHow::Text,
                message: String::new(),
                var: String::new(),
                options: String::new(),
                preset: String::new(),
                limit_s: 300,
            },
            25 => ActionKind::Check {
                test: Test {
                    subject: Subject::ElementText,
                    ..Default::default()
                },
                limit_s: 10,
            },
            26 => ActionKind::Group { name: String::new() },
            _ => ActionKind::KeyCombination {
                key: None,
                modifiers: ModifierFlags::default(),
                extended: false,
                direct_global_remap: false,
            },
        }
    }

    pub fn type_name_by_index(idx: usize, zh: bool) -> &'static str {
        if zh {
            match idx {
                0 => "弹出菜单 / 文件夹",
                1 => "按键或组合键",
                2 => "屏蔽按键",
                3 => "按键序列",
                4 => "模拟输入文本",
                5 => "粘贴文本",
                6 => "启动程序或打开文件",
                7 => "打开网页",
                8 => "创建电子邮件",
                9 => "截取屏幕",
                10 => "系统命令",
                11 => "控制 Dction",
                12 => "扩展剪贴板",
                13 => "运行脚本",
                14 => "设置变量",
                15 => "如果",
                16 => "否则",
                17 => "重复",
                18 => "结束",
                19 => "点击控件",
                20 => "填写控件",
                21 => "读取控件",
                22 => "等待",
                23 => "切换到窗口",
                24 => "询问",
                25 => "核对",
                26 => "编组",
                _ => "动作",
            }
        } else {
            match idx {
                0 => "Popup menu/Folder",
                1 => "Key or shortcut",
                2 => "Key blocking",
                3 => "Key sequence",
                4 => "Type text",
                5 => "Paste text",
                6 => "Open app or file",
                7 => "Open a web page",
                8 => "Compose email",
                9 => "Make a screenshot",
                10 => "System command",
                11 => "Dction control",
                12 => "Extended Clipboard",
                13 => "Run script",
                14 => "Set variable",
                15 => "If",
                16 => "Else",
                17 => "Repeat",
                18 => "End",
                19 => "Click a control",
                20 => "Fill in a control",
                21 => "Read a control",
                22 => "Wait for",
                23 => "Switch to window",
                24 => "Ask me",
                25 => "Check",
                26 => "Group",
                _ => "Action",
            }
        }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self, ActionKind::PopupMenu { .. })
    }

    pub fn is_separator(&self) -> bool {
        matches!(self, ActionKind::MenuSeparator)
    }

    pub fn badge(&self) -> &'static str {
        match self {
            ActionKind::PopupMenu { .. } => "MENU",
            ActionKind::MenuSeparator => "---",
            ActionKind::KeyCombination { .. } => "KEY",
            ActionKind::KeyBlocking { .. } => "BLK",
            ActionKind::KeySequence { .. } => "SEQ",
            ActionKind::TypeText { .. } => "TYPE",
            ActionKind::PasteText { .. } => "PASTE",
            ActionKind::LaunchProgram { .. } => "RUN",
            ActionKind::OpenWebPage { .. } => "WEB",
            ActionKind::CreateEmail { .. } => "MAIL",
            ActionKind::MakeScreenshot { .. } => "SHOT",
            ActionKind::SystemCommand { .. } => "SYS",
            ActionKind::KeyManagerControl { .. } => "CTRL",
            ActionKind::ExtendedClipboard { .. } => "CLIP",
            ActionKind::RunScript { .. } => "PS",
            ActionKind::SetVariable { .. } => "VAR",
            ActionKind::If { .. } => "IF",
            ActionKind::Else => "ELSE",
            ActionKind::Repeat { .. } => "LOOP",
            ActionKind::End => "END",
            ActionKind::ClickElement { .. } => "CLICK",
            ActionKind::FillElement { .. } => "FILL",
            ActionKind::ReadElement { .. } => "READ",
            ActionKind::WaitFor { .. } => "WAIT",
            ActionKind::ActivateWindow { .. } => "WIN",
            ActionKind::Ask { .. } => "ASK",
            ActionKind::Check { .. } => "CHECK",
            ActionKind::Group { .. } => "GROUP",
        }
    }

    pub fn auto_name(&self, user_mod_names: &[String], zh: bool) -> String {
        match self {
            ActionKind::PopupMenu { .. } => {
                if zh {
                    "弹出菜单".into()
                } else {
                    "Popup menu".into()
                }
            }
            ActionKind::MenuSeparator => "──────────".into(),
            ActionKind::KeyCombination {
                key,
                modifiers,
                direct_global_remap,
                ..
            } => {
                let k = key
                    .map(|k| k.display_name())
                    .unwrap_or_else(|| "(none)".into());
                let m = modifiers.format_with_user_names(user_mod_names);
                let combo = if m.is_empty() {
                    k
                } else {
                    format!("{} + {}", m, k)
                };
                if *direct_global_remap {
                    format!("{} [Direct]", combo)
                } else if zh {
                    format!("按下 {}", combo)
                } else {
                    format!("Press {}", combo)
                }
            }
            ActionKind::KeyBlocking { full_block } => {
                if *full_block {
                    if zh {
                        "完全屏蔽".into()
                    } else {
                        "Fully blocked".into()
                    }
                } else if zh {
                    "屏蔽按键".into()
                } else {
                    "Blocked".into()
                }
            }
            ActionKind::KeySequence { steps, .. } => {
                if zh {
                    format!("按键序列（{} 步）", steps.len())
                } else {
                    format!("Key sequence ({} steps)", steps.len())
                }
            }
            ActionKind::TypeText { text } => {
                let preview: String = text.chars().take(24).collect();
                let preview = preview.replace('\n', " ");
                if zh {
                    format!("输入文本: {}", preview)
                } else {
                    format!("Type: {}", preview)
                }
            }
            ActionKind::PasteText { text, .. } => {
                let preview: String = text.chars().take(24).collect();
                let preview = preview.replace('\n', " ");
                if zh {
                    format!("粘贴文本: {}", preview)
                } else {
                    format!("Paste: {}", preview)
                }
            }
            ActionKind::LaunchProgram { path, .. } => {
                let file = match path.trim().strip_prefix(APPS_FOLDER) {
                    Some(id) => store_name(id),
                    None => std::path::Path::new(path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(path),
                };
                if zh {
                    format!("打开 {}", file)
                } else {
                    format!("Open {}", file)
                }
            }
            ActionKind::OpenWebPage { url, .. } => {
                if zh {
                    format!("网页 {}", url)
                } else {
                    format!("Page {}", url)
                }
            }
            ActionKind::CreateEmail { to, subject, .. } => {
                if !subject.is_empty() {
                    format!("Mail: {} ({})", to, subject)
                } else {
                    format!("Mail: {}", to)
                }
            }
            ActionKind::MakeScreenshot { source, .. } => match source {
                ScreenshotSource::FullScreen => {
                    if zh {
                        "截取全屏".into()
                    } else {
                        "Screenshot: Full screen".into()
                    }
                }
                ScreenshotSource::ActiveWindow => {
                    if zh {
                        "截取活动窗口".into()
                    } else {
                        "Screenshot: Active window".into()
                    }
                }
                ScreenshotSource::SelectedRegion => {
                    if zh {
                        "截取选定区域".into()
                    } else {
                        "Screenshot: Region".into()
                    }
                }
            },
            ActionKind::SystemCommand { command } => match command {
                SysCommandKind::ActiveWindow { op, .. } => op.name(zh).into(),
                SysCommandKind::MinimizeAllWindows => {
                    if zh {
                        "最小化所有窗口".into()
                    } else {
                        "Minimize all windows".into()
                    }
                }
                SysCommandKind::MinimizeOrRestoreAllWindows => {
                    if zh {
                        "最小化/还原所有窗口".into()
                    } else {
                        "Minimize/Restore all windows".into()
                    }
                }
                SysCommandKind::StartScreensaver => {
                    if zh {
                        "启动屏幕保护程序".into()
                    } else {
                        "Start screensaver".into()
                    }
                }
                SysCommandKind::Power { op, .. } => {
                    let (cn, en) = match op {
                        PowerOp::Sleep => ("睡眠", "Sleep"),
                        PowerOp::LightSleep => ("轻度睡眠", "Light sleep"),
                        PowerOp::Hibernate => ("休眠", "Hibernate"),
                        PowerOp::LogOut => ("注销", "Log out"),
                        PowerOp::Restart => ("重启", "Restart"),
                        PowerOp::ShutDown => ("关机", "Shut down"),
                    };
                    if zh { cn } else { en }.into()
                }
                SysCommandKind::Monitor { op } => match (op, zh) {
                    (MonitorOp::TurnOff, true) => "关闭显示器".into(),
                    (MonitorOp::TurnOff, false) => "Turn display off".into(),
                    (MonitorOp::TurnOn, true) => "打开显示器".into(),
                    (MonitorOp::TurnOn, false) => "Turn display on".into(),
                },
                SysCommandKind::Sound { op, volume_percent } => match op {
                    SoundOp::SetVolume if zh => format!("音量设为 {volume_percent}%"),
                    SoundOp::SetVolume => format!("Set volume to {volume_percent}%"),
                    _ => {
                        let (cn, en) = match op {
                            SoundOp::ToggleMute => ("切换静音", "Toggle mute"),
                            SoundOp::Mute => ("静音", "Mute"),
                            SoundOp::Unmute => ("取消静音", "Unmute"),
                            SoundOp::VolumeDown => ("调低音量", "Volume down"),
                            SoundOp::VolumeUp => ("调高音量", "Volume up"),
                            SoundOp::SetVolume => ("设为指定音量", "Set volume"),
                        };
                        if zh { cn } else { en }.into()
                    }
                },
            },
            ActionKind::KeyManagerControl { control } => match control {
                KmControlKind::PauseToggle => {
                    if zh {
                        "暂停/恢复 Dction".into()
                    } else {
                        "Pause/Resume".into()
                    }
                }
                KmControlKind::Pause => {
                    if zh {
                        "暂停 Dction".into()
                    } else {
                        "Pause".into()
                    }
                }
                KmControlKind::Unpause => {
                    if zh {
                        "恢复 Dction".into()
                    } else {
                        "Resume".into()
                    }
                }
                KmControlKind::StopAction => {
                    if zh {
                        "中止当前动作".into()
                    } else {
                        "Stop current action".into()
                    }
                }
                KmControlKind::PreviousProfile => {
                    if zh {
                        "上一个配置文件".into()
                    } else {
                        "Previous profile".into()
                    }
                }
                KmControlKind::NextProfile => {
                    if zh {
                        "下一个配置文件".into()
                    } else {
                        "Next profile".into()
                    }
                }
                KmControlKind::SelectProfile(p) => format!("Profile: {}", p),
            },
            ActionKind::ExtendedClipboard { op, slot } => {
                let op_s = match (op, zh) {
                    (ExtClipboardOp::CopyTo, true) => "复制到",
                    (ExtClipboardOp::CutTo, true) => "剪切到",
                    (ExtClipboardOp::PasteFrom, true) => "粘贴自",
                    (ExtClipboardOp::CopyTo, false) => "Copy to",
                    (ExtClipboardOp::CutTo, false) => "Cut to",
                    (ExtClipboardOp::PasteFrom, false) => "Paste from",
                };
                format!("{} #{}", op_s, slot + 1)
            }
            ActionKind::RunScript { lang, code, .. } => {
                let line = code.lines().map(str::trim).find(|l| !l.is_empty());
                let line: String = line.unwrap_or("").chars().take(24).collect();
                format!("{}: {line}", lang.label())
            }
            ActionKind::SetVariable { name, op, value } => {
                let value: String = value.chars().take(24).collect();
                let name = name.trim();
                match (op, zh) {
                    (VarOp::Set, _) => format!("{name} = {value}"),
                    (VarOp::Add, true) => format!("{name} 加 {value}"),
                    (VarOp::Add, false) => format!("Add {value} to {name}"),
                    (VarOp::Toggle, true) => format!("切换 {name}"),
                    (VarOp::Toggle, false) => format!("Toggle {name}"),
                }
            }
            ActionKind::If { test } => {
                let head = if zh { "如果" } else { "If" };
                format!("{head} {}", test.summary(zh))
            }
            ActionKind::ClickElement { target, how, .. } => {
                let t = target.label(zh);
                match (how, zh) {
                    (Press::Click, true) => format!("点击 {t}"),
                    (Press::Double, true) => format!("双击 {t}"),
                    (Press::Right, true) => format!("右键点击 {t}"),
                    (Press::Click, false) => format!("Click {t}"),
                    (Press::Double, false) => format!("Double-click {t}"),
                    (Press::Right, false) => format!("Right-click {t}"),
                }
            }
            // 填的内容不写进名字，免得出现在列表和日志里
            ActionKind::FillElement { target, .. } => {
                format!("{} {}", if zh { "填写" } else { "Fill in" }, target.label(zh))
            }
            ActionKind::ReadElement { target, var, .. } => {
                let (t, var) = (target.label(zh), var.trim());
                match zh {
                    true => format!("读取 {t} 到 {var}"),
                    false => format!("Read {t} into {var}"),
                }
            }
            ActionKind::WaitFor { what, target, .. } => {
                let t = match what.is_window() {
                    true => target.window_label(zh),
                    false => target.label(zh),
                };
                match (what, zh) {
                    (WaitWhat::Appears, true) => format!("等 {t} 出现"),
                    (WaitWhat::Ready, true) => format!("等 {t} 可以操作"),
                    (WaitWhat::Ready, false) => format!("Wait until {t} is ready"),
                    (WaitWhat::Goes, true) => format!("等 {t} 消失"),
                    (WaitWhat::WindowOpens, true) => format!("等窗口 {t} 打开"),
                    (WaitWhat::WindowCloses, true) => format!("等窗口 {t} 关闭"),
                    (WaitWhat::Appears, false) => format!("Wait for {t}"),
                    (WaitWhat::Goes, false) => format!("Wait until {t} is gone"),
                    (WaitWhat::WindowOpens, false) => format!("Wait for window {t}"),
                    (WaitWhat::WindowCloses, false) => format!("Wait until {t} closes"),
                }
            }
            ActionKind::ActivateWindow { target, .. } => {
                format!("{} {}", if zh { "切换到" } else { "Switch to" }, target.window_label(zh))
            }
            ActionKind::Ask { message, var, .. } => {
                let text = match message.trim() {
                    "" => var.trim(),
                    m => m.lines().next().unwrap_or(m),
                };
                let text = UiTarget::short(text);
                match zh {
                    true => format!("询问“{text}”"),
                    false => format!("Ask \"{text}\""),
                }
            }
            ActionKind::Check { test, .. } => {
                format!("{} {}", if zh { "核对" } else { "Check" }, test.summary(zh))
            }
            ActionKind::Repeat { times } if zh => format!("重复 {times} 次"),
            ActionKind::Repeat { times } => format!("Repeat {times} times"),
            ActionKind::Group { name } if !name.trim().is_empty() => name.trim().to_owned(),
            ActionKind::Else | ActionKind::End | ActionKind::Group { .. } => {
                Self::type_name_by_index(self.type_index(), zh).into()
            }
        }
    }
}

/// 动作树节点（文件夹/弹出菜单、普通动作或菜单分隔符）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActionNode {
    pub id: u64,
    pub enabled: bool,
    pub name: String,
    pub auto_name: bool,
    pub trigger: TriggerSpec,
    pub condition: ConditionSpec,
    #[serde(flatten, with = "kind_format")]
    pub kind: ActionKind,
    pub children: Vec<ActionNode>,
    pub expanded: bool,
    /// 主动作之后依次执行的动作
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra: Vec<ActionStep>,
    /// 执行完多少秒内不再执行，0 为不限
    #[serde(skip_serializing_if = "is_zero")]
    pub rest_s: u32,
    /// 第一个动作的断点和收起，含义同 `ActionStep`
    #[serde(skip_serializing_if = "is_false")]
    pub pause: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub folded: bool,
    /// AI 助手写的，用户还没看过；启用后就不算了
    #[serde(skip_serializing_if = "is_false")]
    pub draft: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Default for ActionNode {
    fn default() -> Self {
        Self {
            id: 0,
            // 缺失字段时默认禁用，避免未知动作被意外启用
            enabled: false,
            name: String::new(),
            auto_name: true,
            trigger: TriggerSpec::default(),
            condition: ConditionSpec::default(),
            kind: ActionKind::default(),
            children: Vec::new(),
            expanded: false,
            extra: Vec::new(),
            rest_s: 0,
            pause: false,
            folded: false,
            draft: false,
        }
    }
}

/// 迭代统计 (文件夹数, 动作数)，不递归，深层嵌套不栈溢出。
/// 非文件夹节点若带有 children（异常数据），其子节点也计入统计，
/// 使其存在对用户可见；数据本身保留不丢弃（引擎不应执行非文件夹的
/// 子节点，UI 应能呈现/清理这类节点）。
fn count_stats_iter<'a>(roots: impl Iterator<Item = &'a ActionNode>) -> (usize, usize) {
    let mut folders = 0usize;
    let mut actions = 0usize;
    let mut stack: Vec<&ActionNode> = roots.collect();
    while let Some(node) = stack.pop() {
        if node.kind.is_folder() {
            folders += 1;
        } else if !node.kind.is_separator() {
            actions += 1;
        }
        stack.extend(node.children.iter());
    }
    (folders, actions)
}

impl ActionNode {
    pub fn count_stats(&self) -> (usize, usize) {
        count_stats_iter(std::iter::once(self))
    }
}

/// 配置文件（Profile）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub id: u64,
    pub name: String,
    pub items: Vec<ActionNode>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            items: Vec::new(),
        }
    }
}

impl Profile {
    pub fn count_stats(&self) -> (usize, usize) {
        count_stats_iter(self.items.iter())
    }
}

/// 全局选项（完整对应原版 Dialog 164 与 settings.dat）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppOptions {
    /// 启动时随 Windows 自启
    pub launch_on_startup: bool,
    /// 在任务栏显示图标
    pub show_in_taskbar: bool,
    /// 恢复修饰键原始状态（Alt/Ctrl/Shift/Win）
    pub restore_modifiers: bool,
    /// 重映射内部程序模拟的键盘按键
    pub remap_programmatic_keys: bool,
    /// 重映射内部程序模拟的鼠标按键
    pub remap_programmatic_mouse: bool,
    /// 粘贴文本与获取选中文本后恢复原剪贴板内容
    pub restore_clipboard: bool,
    /// 粘贴/获取选中文本延时（默认 300ms，范围 0..=10000）
    pub paste_delay_ms: u32,
    /// 按键序列步间默认延时（默认 10ms，范围 0..=3000）
    pub key_sequence_delay_ms: u32,
    /// 模拟输入文本字间默认延时（默认 10ms，范围 0..=3000）
    pub type_text_delay_ms: u32,
    /// 开始录制按键序列热键（默认 F12 / VK=123）
    pub record_start_vk: u16,
    /// 停止录制按键序列热键（默认 F12 / VK=123）
    pub record_stop_vk: u16,
    /// 导出备份时是否默认包含扩展剪贴板内容（默认 false，更安全；
    /// 扩展剪贴板在主配置中为明文存储，导出前应由用户显式确认）
    pub export_clipboard: bool,
    /// 拖动窗口吸附
    pub snap: SnapOptions,
    /// 允许用 dction:// 网址触发
    pub allow_links: bool,
    /// 允许 AI 助手经 `--mcp` 查看和编排动作
    pub allow_ai: bool,
    /// AI 助手能自己启用、执行和删除动作，也能查看其他程序和系统的状态；`allow_ai` 关着时不算
    pub ai_full: bool,
    /// 动作没做成而停下时，在屏幕右下角提示
    pub tell_failures: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            launch_on_startup: false,
            show_in_taskbar: true,
            restore_modifiers: true,
            remap_programmatic_keys: false,
            remap_programmatic_mouse: false,
            restore_clipboard: true,
            paste_delay_ms: 300,
            key_sequence_delay_ms: 10,
            type_text_delay_ms: 10,
            record_start_vk: 0x7B, // VK_F12 (123)
            record_stop_vk: 0x7B,  // VK_F12 (123)
            export_clipboard: false,
            snap: SnapOptions::default(),
            allow_links: false,
            allow_ai: false,
            ai_full: false,
            tell_failures: true,
        }
    }
}

/// 顶层应用配置（可序列化到磁盘与导入/导出）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// 配置 schema 版本；旧配置缺失此字段时为 0，加载时迁移。
    /// 高于 CURRENT_SCHEMA_VERSION 表示由更新版本程序写入。
    #[serde(default)]
    pub schema_version: u32,
    pub next_id: u64,
    pub language: UiLanguage,
    pub paused: bool,
    pub active_profile_idx: usize,
    pub profiles: Vec<Profile>,
    pub exceptions: Vec<ExceptionRule>,
    pub user_modifiers: Vec<UserModifier>,
    pub user_modifiers_auto_name: bool,
    pub options: AppOptions,
    pub extended_clipboard: Vec<String>,
    /// 集中管理的参数，动作里按变量来用
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
}

/// 一个参数：没给同名变量赋过值时，变量就是它。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Param {
    pub name: String,
    pub value: String,
}

pub const MAX_PARAMS: usize = 200;
pub const MAX_PARAM_CHARS: usize = 10_000;

impl Default for AppConfig {
    /// 空的默认配置：一个空 Profile、无示例动作、无例外规则。
    /// 配置损坏且备份也不可用时返回此配置（绝不回退到带示例的配置）。
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            next_id: 2,
            language: UiLanguage::default(),
            paused: false,
            active_profile_idx: 0,
            profiles: vec![Profile {
                id: 1,
                name: "Default profile".into(),
                items: Vec::new(),
            }],
            exceptions: Vec::new(),
            user_modifiers: vec![UserModifier::default(); USER_MODIFIER_SLOTS],
            user_modifiers_auto_name: true,
            options: AppOptions::default(),
            extended_clipboard: vec![String::new(); EXTENDED_CLIPBOARD_SLOTS],
            params: Vec::new(),
        }
    }
}

impl ActionNode {
    /// 依次执行的每一个动作。
    pub fn kinds_mut(&mut self) -> impl Iterator<Item = &mut ActionKind> {
        std::iter::once(&mut self.kind).chain(self.extra.iter_mut().map(|s| &mut s.kind))
    }

    /// 自己和所有子项，按显示的顺序。
    pub fn each(&self, f: &mut dyn FnMut(&ActionNode)) {
        f(self);
        self.children.iter().for_each(|n| n.each(f));
    }

    pub fn each_mut(&mut self, f: &mut dyn FnMut(&mut ActionNode)) {
        f(self);
        self.children.iter_mut().for_each(|n| n.each_mut(f));
    }

    /// 把用到变量 `old` 的地方改成 `new`，返回改了几处。
    pub fn rename_var(&mut self, old: &str, new: &str) -> usize {
        let mut n: usize = self.kinds_mut().map(|k| k.rename_var(old, new)).sum();
        if let Some(t) = &mut self.condition.variable {
            n += swap_name(&mut t.name, old, new);
        }
        n
    }
}

fn swap_name(at: &mut String, old: &str, new: &str) -> usize {
    let hit = at.trim() == old;
    if hit {
        *at = new.to_owned();
    }
    usize::from(hit)
}

impl ActionKind {
    /// 用户自己填的各段文字，次序固定；变量名不算。
    pub fn texts_mut(&mut self) -> Vec<&mut String> {
        fn of(t: &mut UiTarget) -> Vec<&mut String> {
            vec![&mut t.app, &mut t.title, &mut t.name, &mut t.near]
        }
        match self {
            ActionKind::TypeText { text } | ActionKind::PasteText { text, .. } => vec![text],
            ActionKind::LaunchProgram { path, params, .. } => vec![path, params],
            ActionKind::OpenWebPage { url, .. } => vec![url],
            ActionKind::CreateEmail { to, cc, bcc, subject, body } => vec![to, cc, bcc, subject, body],
            ActionKind::MakeScreenshot { folder, prefix, suffix, .. } => vec![folder, prefix, suffix],
            ActionKind::RunScript { code, .. } => vec![code],
            ActionKind::Group { name } => vec![name],
            ActionKind::SetVariable { value, .. } => vec![value],
            ActionKind::If { test } | ActionKind::Check { test, .. } => {
                let mut v = vec![&mut test.value];
                v.extend(test.target.as_mut().map(of).into_iter().flatten());
                v
            }
            ActionKind::FillElement { target, text, .. } => {
                let mut v = vec![text];
                v.extend(of(target));
                v
            }
            ActionKind::ClickElement { target, .. }
            | ActionKind::ReadElement { target, .. }
            | ActionKind::WaitFor { target, .. }
            | ActionKind::ActivateWindow { target, .. } => of(target),
            ActionKind::Ask { message, options, preset, .. } => vec![message, options, preset],
            _ => Vec::new(),
        }
    }

    fn rename_var(&mut self, old: &str, new: &str) -> usize {
        let (from, to) = (format!("%km_var{{{old}}}"), format!("%km_var{{{new}}}"));
        let mut n = 0;
        for t in self.texts_mut() {
            let k = t.matches(&from).count();
            if k > 0 {
                *t = t.replace(&from, &to);
                n += k;
            }
        }
        n + match self {
            ActionKind::SetVariable { name, .. } => swap_name(name, old, new),
            ActionKind::ReadElement { var, .. } | ActionKind::RunScript { var, .. } => swap_name(var, old, new),
            ActionKind::Ask { how, var, .. } if *how != AskHow::Secret => swap_name(var, old, new),
            ActionKind::If { test } | ActionKind::Check { test, .. } if test.subject == Subject::Variable => {
                swap_name(&mut test.name, old, new)
            }
            _ => 0,
        }
    }
}

/// VK 码是否合法（1..=0xFE；0 与 0xFF 为无效/保留）
fn is_valid_vk(vk: u16) -> bool {
    (1..=0xFE).contains(&vk)
}

/// 若按键为无效 VK 则清除为 None
fn sanitize_key(key: &mut Option<InputKey>) {
    if let Some(InputKey::VirtualKey(vk)) = *key {
        if !is_valid_vk(vk) {
            *key = None;
        }
    }
}

/// “重复”最多几次
pub const MAX_REPEAT: u32 = 1_000;
/// 脚本最长限时（秒）
pub const MAX_SCRIPT_S: u32 = 86_400;
/// 等窗口或控件最多等多少秒。
pub const MAX_WAIT_S: u32 = 3_600;
/// 两次执行之间最多隔多少秒。
pub const MAX_REST_S: u32 = 86_400;
const MAX_COORD: i32 = 100_000;
const MAX_MENU_OFFSET: i32 = 10_000;
const MAX_WINDOW_SIZE: i32 = 100_000;
const MAX_SCREENSHOT_DIM: u32 = 16_384;
/// 按键序列单步延时上限（MECHANICS: 0x3B9ACA00）
const MAX_SEQUENCE_STEP_DELAY_MS: u32 = 1_000_000_000;

/// 对单个动作种类的参数做范围 clamp
fn clamp_action_kind(kind: &mut ActionKind) {
    match kind {
        ActionKind::PopupMenu { position, .. } => match position {
            MenuPosition::AtCaret { dx, dy } | MenuPosition::AtMouse { dx, dy } => {
                *dx = (*dx).clamp(-MAX_MENU_OFFSET, MAX_MENU_OFFSET);
                *dy = (*dy).clamp(-MAX_MENU_OFFSET, MAX_MENU_OFFSET);
            }
            MenuPosition::Exact { x, y } => {
                *x = (*x).clamp(-MAX_COORD, MAX_COORD);
                *y = (*y).clamp(-MAX_COORD, MAX_COORD);
            }
        },
        ActionKind::KeyCombination { key, .. } => sanitize_key(key),
        ActionKind::KeySequence { steps, .. } => {
            // 移除按键为无效 VK 的步（缺字段占位 VK 0 等），其余步保留
            steps.retain(|step| {
                !matches!(
                    step,
                    SequenceStep::KeyEvent {
                        key: InputKey::VirtualKey(vk),
                        ..
                    } if !is_valid_vk(*vk)
                )
            });
            for step in steps.iter_mut() {
                match step {
                    SequenceStep::Delay { ms } => {
                        *ms = (*ms).min(MAX_SEQUENCE_STEP_DELAY_MS);
                    }
                    SequenceStep::CursorMove { x, y, .. } => {
                        *x = (*x).clamp(-MAX_COORD, MAX_COORD);
                        *y = (*y).clamp(-MAX_COORD, MAX_COORD);
                    }
                    SequenceStep::KeyEvent { .. } => {}
                }
            }
        }
        ActionKind::MakeScreenshot {
            resize_w,
            resize_h,
            quality,
            ..
        } => {
            *resize_w = (*resize_w).clamp(1, MAX_SCREENSHOT_DIM);
            *resize_h = (*resize_h).clamp(1, MAX_SCREENSHOT_DIM);
            *quality = (*quality).min(100);
        }
        ActionKind::SystemCommand { command } => match command {
            SysCommandKind::ActiveWindow {
                left,
                top,
                width,
                height,
                ..
            } => {
                *left = (*left).clamp(-MAX_COORD, MAX_COORD);
                *top = (*top).clamp(-MAX_COORD, MAX_COORD);
                *width = (*width).clamp(1, MAX_WINDOW_SIZE);
                *height = (*height).clamp(1, MAX_WINDOW_SIZE);
            }
            SysCommandKind::Sound { volume_percent, .. } => {
                *volume_percent = (*volume_percent).min(100);
            }
            _ => {}
        },
        ActionKind::ExtendedClipboard { slot, .. } => {
            *slot = (*slot).min(EXTENDED_CLIPBOARD_SLOTS - 1);
        }
        ActionKind::Repeat { times } => *times = (*times).min(MAX_REPEAT),
        ActionKind::Group { name } => {
            if let Some((cut, _)) = name.char_indices().nth(MAX_GROUP_NAME) {
                name.truncate(cut);
            }
        }
        ActionKind::RunScript { limit_s, .. } => *limit_s = (*limit_s).min(MAX_SCRIPT_S),
        ActionKind::ClickElement { wait_s, .. }
        | ActionKind::FillElement { wait_s, .. }
        | ActionKind::ReadElement { wait_s, .. }
        | ActionKind::Check { limit_s: wait_s, .. }
        | ActionKind::WaitFor { limit_s: wait_s, .. } => *wait_s = (*wait_s).min(MAX_WAIT_S),
        // 没人回答时总要有个头，不能一直占着
        ActionKind::Ask { limit_s, .. } => *limit_s = (*limit_s).clamp(5, MAX_WAIT_S),
        _ => {}
    }
}

impl AppConfig {
    /// 分配新 ID。正常情况下单调递增且不与已有 ID 重复
    /// （前提是配置经过 validate_and_clamp，next_id 大于全部已有 ID）。
    /// next_id 耗尽（u64::MAX）时回绕查找最小未用 ID，不 panic、不重复；
    /// 调用方应把返回的 ID 立即写入配置，后续分配才能避开它。
    pub fn alloc_id(&mut self) -> u64 {
        if self.next_id == 0 {
            // 损坏/未初始化的 next_id：抬升到已有最大 ID 之后
            self.next_id = self.max_id_in_use().saturating_add(1).max(1);
        }
        if self.next_id < u64::MAX {
            let id = self.next_id;
            self.next_id += 1;
            return id;
        }
        // ID 空间耗尽（实际不可达）：找最小未用正 ID
        let used = self.all_ids();
        let mut candidate = 1u64;
        while used.contains(&candidate) {
            match candidate.checked_add(1) {
                Some(next) => candidate = next,
                // 全部 u64 都被占用在内存上不可能发生
                None => return u64::MAX,
            }
        }
        candidate
    }

    /// 全部已用 ID（例外规则 + Profile + 动作节点），迭代遍历
    fn all_ids(&self) -> std::collections::HashSet<u64> {
        let mut ids = std::collections::HashSet::new();
        for rule in &self.exceptions {
            ids.insert(rule.id);
        }
        for profile in &self.profiles {
            ids.insert(profile.id);
            let mut stack: Vec<&ActionNode> = profile.items.iter().collect();
            while let Some(node) = stack.pop() {
                ids.insert(node.id);
                stack.extend(node.children.iter());
            }
        }
        ids
    }

    /// 当前配置中最大的已用 ID（无任何 ID 时为 0）
    pub fn max_id_in_use(&self) -> u64 {
        self.all_ids().into_iter().max().unwrap_or(0)
    }

    /// 当前活动 Profile。profiles 为空时返回静态空 Profile，绝不 panic；
    /// 正常加载/导入后 validate_and_clamp 会保证至少有一个 Profile。
    pub fn active_profile(&self) -> &Profile {
        static EMPTY_PROFILE: std::sync::OnceLock<Profile> = std::sync::OnceLock::new();
        if self.profiles.is_empty() {
            return EMPTY_PROFILE.get_or_init(Profile::default);
        }
        let idx = self.active_profile_idx.min(self.profiles.len() - 1);
        &self.profiles[idx]
    }

    pub fn active_profile_mut(&mut self) -> &mut Profile {
        if self.profiles.is_empty() {
            let id = self.alloc_id();
            self.profiles.push(Profile {
                id,
                name: "Default profile".into(),
                items: Vec::new(),
            });
        }
        let idx = self.active_profile_idx.min(self.profiles.len() - 1);
        self.active_profile_idx = idx;
        &mut self.profiles[idx]
    }

    pub fn user_mod_names(&self) -> Vec<String> {
        self.user_modifiers
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if !m.name.trim().is_empty() {
                    m.name.clone()
                } else if let Some(k) = m.key {
                    k.display_name()
                } else {
                    format!("Mod{}", i + 1)
                }
            })
            .collect()
    }

    pub fn exception_name(&self, scope: &ExceptionScope, zh: bool) -> String {
        match scope {
            ExceptionScope::Everywhere => {
                if zh {
                    "所有程序".into()
                } else {
                    "Everywhere".into()
                }
            }
            ExceptionScope::Exception(id) => match self.exceptions.iter().find(|e| e.id == *id) {
                Some(rule) => rule.label(zh),
                // 悬空引用：明确标记失效，绝不伪装成「所有程序」（审计 P2 fail-open）。
                // 引擎对悬空引用必须 fail-closed（不匹配任何程序），见报告说明。
                None => {
                    if zh {
                        "（已失效的例外规则）".into()
                    } else {
                        "(missing exception rule)".into()
                    }
                }
            },
        }
    }

    /// 指向不存在例外规则的动作节点数量（悬空引用），迭代遍历
    pub fn dangling_exception_refs(&self) -> usize {
        let rule_ids: std::collections::HashSet<u64> =
            self.exceptions.iter().map(|e| e.id).collect();
        let mut count = 0usize;
        for profile in &self.profiles {
            let mut stack: Vec<&ActionNode> = profile.items.iter().collect();
            while let Some(node) = stack.pop() {
                if let ExceptionScope::Exception(id) = node.condition.scope {
                    if !rule_ids.contains(&id) {
                        count += 1;
                    }
                }
                stack.extend(node.children.iter());
            }
        }
        count
    }

    /// 检查动作树深度/节点数等结构上限。超限返回 Err，
    /// 调用方（存储层）应走损坏隔离/拒绝导入流程，而不是继续使用。
    pub fn check_tree_limits(&self) -> Result<(), String> {
        if self.profiles.len() > MAX_PROFILES {
            return Err(format!(
                "配置文件数量 {} 超过上限 {}",
                self.profiles.len(),
                MAX_PROFILES
            ));
        }
        if self.exceptions.len() > MAX_EXCEPTION_RULES {
            return Err(format!(
                "例外规则数量 {} 超过上限 {}",
                self.exceptions.len(),
                MAX_EXCEPTION_RULES
            ));
        }
        let mut total_nodes = 0usize;
        for profile in &self.profiles {
            let mut stack: Vec<(&ActionNode, usize)> =
                profile.items.iter().map(|n| (n, 1usize)).collect();
            while let Some((node, depth)) = stack.pop() {
                if depth > MAX_ACTION_TREE_DEPTH {
                    return Err(format!(
                        "动作树嵌套深度超过上限 {} 层",
                        MAX_ACTION_TREE_DEPTH
                    ));
                }
                total_nodes += 1;
                if total_nodes > MAX_ACTION_NODES {
                    return Err(format!("动作节点总数超过上限 {}", MAX_ACTION_NODES));
                }
                stack.extend(node.children.iter().map(|c| (c, depth + 1)));
            }
        }
        Ok(())
    }

    /// 修复重复/无效（0）ID：首个出现的 ID 保留，后续重复者重新分配
    /// 未用 ID。例外规则先处理，因此动作对例外规则的引用始终指向
    /// 首个同 ID 规则，与 find() 的既有语义一致。返回重新分配的数量。
    /// 同时保证 next_id 大于全部已用 ID。
    pub fn repair_duplicate_ids(&mut self) -> usize {
        let used = self.all_ids();
        let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let mut candidate = 1u64;
        let mut repaired = 0usize;

        fn fresh_id(
            used: &std::collections::HashSet<u64>,
            seen: &std::collections::HashSet<u64>,
            candidate: &mut u64,
        ) -> u64 {
            while used.contains(candidate) || seen.contains(candidate) {
                match candidate.checked_add(1) {
                    Some(next) => *candidate = next,
                    None => break,
                }
            }
            *candidate
        }

        for rule in self.exceptions.iter_mut() {
            if rule.id == 0 || seen.contains(&rule.id) {
                rule.id = fresh_id(&used, &seen, &mut candidate);
                repaired += 1;
            }
            seen.insert(rule.id);
        }
        for profile in self.profiles.iter_mut() {
            if profile.id == 0 || seen.contains(&profile.id) {
                profile.id = fresh_id(&used, &seen, &mut candidate);
                repaired += 1;
            }
            seen.insert(profile.id);
            let mut stack: Vec<&mut ActionNode> = profile.items.iter_mut().collect();
            while let Some(node) = stack.pop() {
                if node.id == 0 || seen.contains(&node.id) {
                    node.id = fresh_id(&used, &seen, &mut candidate);
                    repaired += 1;
                }
                seen.insert(node.id);
                stack.extend(node.children.iter_mut());
            }
        }

        let max_id = seen.into_iter().max().unwrap_or(0);
        let floor = max_id.saturating_add(1).max(1);
        if self.next_id < floor {
            self.next_id = floor;
        }
        repaired
    }

    /// 校验并 clamp 全部字段到 MECHANICS 规定的范围，并做结构规范化：
    /// - schema_version 旧版迁移到当前版本（未来版本保持原值，由存储层警告）
    /// - profiles 为空时补一个空 Profile（保留语言/选项/例外/剪贴板等其余字段）
    /// - user_modifiers 固定 16 槽、extended_clipboard 固定 10 槽（补齐且截断）
    /// - 重复/无效 ID 修复、next_id 抬升、active_profile_idx clamp
    /// - 长按拍数 1..=50、粘贴延时 0..=10000、序列/输入延时 0..=3000、
    ///   音量/画质 0..=100、坐标/尺寸/菜单偏移边界、扩展剪贴板 slot 合法、
    ///   触发键/组合键/自定义修饰键 VK 合法范围（无效清除）
    ///
    /// 加载与导入后都应调用。注意它可能重新分配重复 ID，
    /// 不应在编辑会话中途调用后还假设旧节点 ID 不变。
    pub fn validate_and_clamp(&mut self) {
        if self.schema_version < CURRENT_SCHEMA_VERSION {
            self.schema_version = CURRENT_SCHEMA_VERSION;
        }

        // 全局选项范围
        self.options.paste_delay_ms = self.options.paste_delay_ms.min(10_000);
        self.options.key_sequence_delay_ms = self.options.key_sequence_delay_ms.min(3_000);
        self.options.type_text_delay_ms = self.options.type_text_delay_ms.min(3_000);
        if !is_valid_vk(self.options.record_start_vk) {
            self.options.record_start_vk = 0x7B; // VK_F12
        }
        if !is_valid_vk(self.options.record_stop_vk) {
            self.options.record_stop_vk = 0x7B; // VK_F12
        }

        let snap = &mut self.options.snap;
        snap.areas.truncate(MAX_SNAP_AREAS);
        for a in &mut snap.areas {
            *a = a.clamped();
        }

        // 参数：名称要合规、不重复
        let mut known = std::collections::HashSet::new();
        self.params.retain_mut(|p| {
            p.name = p.name.trim().to_owned();
            if let Some((cut, _)) = p.value.char_indices().nth(MAX_PARAM_CHARS) {
                p.value.truncate(cut);
            }
            crate::flow::valid_name(&p.name) && known.insert(p.name.clone())
        });
        self.params.truncate(MAX_PARAMS);

        // 固定槽位数量
        self.user_modifiers
            .resize_with(USER_MODIFIER_SLOTS, UserModifier::default);
        self.user_modifiers.truncate(USER_MODIFIER_SLOTS);
        for modifier in self.user_modifiers.iter_mut() {
            sanitize_key(&mut modifier.key);
        }
        self.extended_clipboard
            .resize_with(EXTENDED_CLIPBOARD_SLOTS, String::new);
        self.extended_clipboard.truncate(EXTENDED_CLIPBOARD_SLOTS);

        // profiles 为空时只补空 Profile，不丢弃其余设置
        if self.profiles.is_empty() {
            self.profiles.push(Profile {
                id: 0, // 由 repair_duplicate_ids 分配
                name: "Default profile".into(),
                items: Vec::new(),
            });
        }

        self.repair_duplicate_ids();

        if self.active_profile_idx >= self.profiles.len() {
            self.active_profile_idx = self.profiles.len() - 1;
        }

        // 动作节点逐项 clamp（迭代遍历，深层嵌套不栈溢出）
        let mut stack: Vec<&mut ActionNode> = Vec::new();
        for profile in self.profiles.iter_mut() {
            stack.extend(profile.items.iter_mut());
        }
        while let Some(node) = stack.pop() {
            node.rest_s = node.rest_s.min(MAX_REST_S);
            node.trigger.long_press_tacts = node.trigger.long_press_tacts.clamp(1, 50);
            sanitize_key(&mut node.trigger.key);
            sanitize_key(&mut node.trigger.second_press);
            match &mut node.trigger.special {
                Some(Special::Corner { wait_ms, .. }) => {
                    *wait_ms = (*wait_ms).min(MAX_CORNER_WAIT_MS);
                }
                Some(Special::Typed { text }) if text.chars().count() > MAX_TYPED => {
                    *text = text.chars().take(MAX_TYPED).collect();
                }
                Some(Special::Touch { fingers, .. }) => {
                    use crate::touchpad::{MAX_FINGERS, MIN_FINGERS};
                    *fingers = (*fingers).clamp(MIN_FINGERS, MAX_FINGERS);
                }
                _ => {}
            }
            clamp_action_kind(&mut node.kind);
            node.trigger.gesture.truncate(MAX_STROKES);
            node.extra.truncate(MAX_EXTRA_STEPS);
            for step in &mut node.extra {
                step.delay_ms = step.delay_ms.min(MAX_STEP_DELAY_MS);
                clamp_action_kind(&mut step.kind);
            }
            stack.extend(node.children.iter_mut());
        }
    }

    /// 触发器归在哪条例外规则（应用）下；规则已不存在的算在“所有应用”里。
    pub fn app_of(&self, n: &ActionNode) -> Option<u64> {
        match n.condition.scope {
            ExceptionScope::Exception(i) if self.exceptions.iter().any(|e| e.id == i) => Some(i),
            _ => None,
        }
    }

    /// 创建包含典型示例动作的默认配置（首次运行使用）。
    /// 示例动作全部默认禁用、Caps Lock 修饰键默认不绑定，须由用户手动启用，
    /// 避免首次运行/配置恢复时意外劫持热键。
    pub fn default_with_samples() -> Self {
        let mut user_modifiers = vec![UserModifier::default(); USER_MODIFIER_SLOTS];
        // Caps Lock 自定义修饰键示例默认不绑定（不启用），需要时由用户自行绑定，
        // 避免首次运行就劫持 Caps Lock。
        user_modifiers[0] = UserModifier {
            name: "CapsMod".into(),
            key: None,
            extended: false,
        };

        let sample_exception = ExceptionRule {
            id: 100,
            name: "Only in notepad.exe".into(),
            auto_name: true,
            mode: ExceptionMode::OnlyIn,
            entries: vec![ExceptionEntry::ExePath("notepad.exe".into())],
        };

        let items = vec![
            ActionNode {
                id: 1,
                enabled: false,
                name: "常用快捷菜单 (&Quick Menu)".into(),
                auto_name: false,
                trigger: TriggerSpec {
                    key: Some(InputKey::MouseMiddle),
                    modifiers: ModifierFlags {
                        l_ctrl: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                condition: ConditionSpec::default(),
                kind: ActionKind::PopupMenu {
                    focus_menu: true,
                    position: MenuPosition::AtMouse { dx: 8, dy: 8 },
                },
                expanded: true,
                children: vec![
                    ActionNode {
                        id: 2,
                        enabled: false,
                        name: "插入当前日期时间 (&D)".into(),
                        auto_name: false,
                        trigger: TriggerSpec::default(),
                        condition: ConditionSpec::default(),
                        kind: ActionKind::TypeText {
                            text: "%km_YYYY-%km_0M-%km_0D %km_0H:%km_0m:%km_0s".into(),
                        },
                        children: vec![],
                        expanded: false,
                        extra: Vec::new(),
                        rest_s: 0,
                        pause: false,
                        folded: false,
                        draft: false,
                    },
                    ActionNode {
                        id: 3,
                        enabled: false,
                        name: "选中文本转大写 (&U)".into(),
                        auto_name: false,
                        trigger: TriggerSpec::default(),
                        condition: ConditionSpec::default(),
                        kind: ActionKind::PasteText {
                            format: PasteFormat::PlainText,
                            text: "%km_seltext_uc".into(),
                        },
                        children: vec![],
                        expanded: false,
                        extra: Vec::new(),
                        rest_s: 0,
                        pause: false,
                        folded: false,
                        draft: false,
                    },
                    ActionNode {
                        id: 4,
                        enabled: false,
                        name: "──────────".into(),
                        auto_name: true,
                        trigger: TriggerSpec::default(),
                        condition: ConditionSpec::default(),
                        kind: ActionKind::MenuSeparator,
                        children: vec![],
                        expanded: false,
                        extra: Vec::new(),
                        rest_s: 0,
                        pause: false,
                        folded: false,
                        draft: false,
                    },
                    ActionNode {
                        id: 5,
                        enabled: false,
                        name: "截取活动窗口到剪贴板 (&S)".into(),
                        auto_name: false,
                        trigger: TriggerSpec::default(),
                        condition: ConditionSpec::default(),
                        kind: ActionKind::MakeScreenshot {
                            source: ScreenshotSource::ActiveWindow,
                            include_frame: true,
                            resize_enabled: false,
                            resize_w: 1920,
                            resize_h: 1080,
                            keep_aspect: true,
                            save_to_clipboard: true,
                            save_to_file: false,
                            format: ImageFormatKind::Png,
                            quality: 90,
                            ask_path: false,
                            folder: String::new(),
                            prefix: "shot_".into(),
                            include_date: true,
                            include_counter: true,
                            counter: 1,
                            suffix: String::new(),
                        },
                        children: vec![],
                        expanded: false,
                        extra: Vec::new(),
                        rest_s: 0,
                        pause: false,
                        folded: false,
                        draft: false,
                    },
                ],
                extra: Vec::new(),
                rest_s: 0,
                pause: false,
                folded: false,
                draft: false,
            },
            ActionNode {
                id: 6,
                enabled: false,
                name: "侧键 X1 -> 浏览器后退 / 复制".into(),
                auto_name: false,
                trigger: TriggerSpec {
                    key: Some(InputKey::MouseX1),
                    modifiers: ModifierFlags {
                        l_ctrl: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                condition: ConditionSpec::default(),
                kind: ActionKind::KeyCombination {
                    key: Some(InputKey::VirtualKey(0x43)), // C
                    modifiers: ModifierFlags {
                        l_ctrl: true,
                        ..Default::default()
                    },
                    extended: false,
                    direct_global_remap: false,
                },
                children: vec![],
                expanded: false,
                extra: Vec::new(),
                rest_s: 0,
                pause: false,
                folded: false,
                draft: false,
            },
            ActionNode {
                id: 7,
                enabled: false,
                name: "长按 F9 -> 静音切换".into(),
                auto_name: false,
                trigger: TriggerSpec {
                    key: Some(InputKey::VirtualKey(0x78)), // F9
                    long_press: true,
                    long_press_tacts: 2,
                    ..Default::default()
                },
                condition: ConditionSpec::default(),
                kind: ActionKind::SystemCommand {
                    command: SysCommandKind::Sound {
                        op: SoundOp::ToggleMute,
                        volume_percent: 50,
                    },
                },
                children: vec![],
                expanded: false,
                extra: Vec::new(),
                rest_s: 0,
                pause: false,
                folded: false,
                draft: false,
            },
            ActionNode {
                id: 8,
                enabled: false,
                name: "扩展剪贴板 #1 复制".into(),
                auto_name: false,
                trigger: TriggerSpec {
                    key: Some(InputKey::VirtualKey(0x31)), // 1
                    modifiers: ModifierFlags {
                        l_ctrl: true,
                        l_alt: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                condition: ConditionSpec::default(),
                kind: ActionKind::ExtendedClipboard {
                    op: ExtClipboardOp::CopyTo,
                    slot: 0,
                },
                children: vec![],
                expanded: false,
                extra: Vec::new(),
                rest_s: 0,
                pause: false,
                folded: false,
                draft: false,
            },
            ActionNode {
                id: 9,
                enabled: false,
                name: "暂停 / 恢复 Dction".into(),
                auto_name: false,
                trigger: TriggerSpec {
                    key: Some(InputKey::VirtualKey(0x13)), // Pause
                    modifiers: ModifierFlags {
                        l_ctrl: true,
                        l_shift: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                condition: ConditionSpec::default(),
                kind: ActionKind::KeyManagerControl {
                    control: KmControlKind::PauseToggle,
                },
                children: vec![],
                expanded: false,
                extra: Vec::new(),
                rest_s: 0,
                pause: false,
                folded: false,
                draft: false,
            },
            ActionNode {
                id: 10,
                enabled: false,
                name: "禁用 Insert 键误触".into(),
                auto_name: false,
                trigger: TriggerSpec {
                    key: Some(InputKey::VirtualKey(0x2D)), // Insert
                    ..Default::default()
                },
                condition: ConditionSpec {
                    scope: ExceptionScope::Exception(100),
                    ..Default::default()
                },
                kind: ActionKind::KeyBlocking { full_block: false },
                children: vec![],
                expanded: false,
                extra: Vec::new(),
                rest_s: 0,
                pause: false,
                folded: false,
                draft: false,
            },
        ];

        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            next_id: 200,
            language: UiLanguage::Chinese,
            paused: false,
            active_profile_idx: 0,
            profiles: vec![
                Profile {
                    id: 101,
                    name: "默认配置 (Default)".into(),
                    items,
                },
                Profile {
                    id: 102,
                    name: "办公与写作".into(),
                    items: vec![],
                },
            ],
            exceptions: vec![sample_exception],
            user_modifiers,
            user_modifiers_auto_name: true,
            options: AppOptions::default(),
            extended_clipboard: vec![String::new(); EXTENDED_CLIPBOARD_SLOTS],
            params: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: u64, kind: ActionKind) -> ActionNode {
        ActionNode {
            id,
            kind,
            ..ActionNode::default()
        }
    }

    #[test]
    fn store_apps_get_readable_names() {
        let name = |id: &str| {
            let kind = ActionKind::LaunchProgram {
                path: format!("{APPS_FOLDER}{id}"),
                params: String::new(),
                show_mode: WindowShowMode::Normal,
            };
            kind.auto_name(&[], true)
        };
        assert_eq!(name("OpenAI.Codex_2p2nqsd0c76g0!App"), "打开 Codex");
        assert_eq!(name("Claude_pzs8sxrjxfjjc!Claude"), "打开 Claude");
        assert_eq!(name("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), "打开 WindowsCalculator");
    }

    #[test]
    fn samples_all_disabled_and_caps_unbound() {
        let cfg = AppConfig::default_with_samples();
        assert_eq!(cfg.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(cfg.user_modifiers[0].key.is_none());
        let mut stack: Vec<&ActionNode> =
            cfg.profiles.iter().flat_map(|p| p.items.iter()).collect();
        let mut seen = 0;
        while let Some(n) = stack.pop() {
            assert!(!n.enabled, "sample node {} must be disabled", n.id);
            seen += 1;
            stack.extend(n.children.iter());
        }
        assert!(seen >= 10);
    }

    #[test]
    fn active_profile_empty_does_not_panic() {
        let mut cfg = AppConfig::default();
        cfg.profiles.clear();
        assert!(cfg.active_profile().items.is_empty());
        // validate 补空 profile 且保留其余字段
        cfg.language = UiLanguage::English;
        cfg.options.paste_delay_ms = 123;
        cfg.extended_clipboard[0] = "keep".into();
        cfg.validate_and_clamp();
        assert_eq!(cfg.profiles.len(), 1);
        assert_eq!(cfg.language, UiLanguage::English);
        assert_eq!(cfg.options.paste_delay_ms, 123);
        assert_eq!(cfg.extended_clipboard[0], "keep");
    }

    #[test]
    fn alloc_id_overflow_wraps_to_unused() {
        let mut cfg = AppConfig::default(); // profile id 1
        cfg.next_id = u64::MAX;
        let id = cfg.alloc_id();
        assert_ne!(id, 1);
        assert_ne!(id, u64::MAX);
        // 写入后再次分配不重复
        cfg.profiles[0]
            .items
            .push(node(id, ActionKind::MenuSeparator));
        let id2 = cfg.alloc_id();
        assert_ne!(id2, id);
        assert_ne!(id2, 1);
        // 0 起点被修正（先把 id2 写入配置，分配结果应大于它）
        cfg.profiles[0]
            .items
            .push(node(id2, ActionKind::MenuSeparator));
        cfg.next_id = 0;
        assert!(cfg.alloc_id() > id2);
    }

    #[test]
    fn validate_clamps_ranges() {
        let mut cfg = AppConfig::default();
        cfg.options.paste_delay_ms = 999_999;
        cfg.options.key_sequence_delay_ms = 999_999;
        cfg.options.type_text_delay_ms = 999_999;
        cfg.options.record_start_vk = 0;
        cfg.user_modifiers = vec![UserModifier::default(); 20];
        cfg.extended_clipboard = vec!["x".to_string(); 3];
        let mut folder = node(
            10,
            ActionKind::PopupMenu {
                focus_menu: true,
                position: MenuPosition::AtMouse {
                    dx: 999_999,
                    dy: -999_999,
                },
            },
        );
        folder.trigger.long_press_tacts = 999;
        folder.trigger.key = Some(InputKey::VirtualKey(0xFF));
        let mut sound = node(
            11,
            ActionKind::SystemCommand {
                command: SysCommandKind::Sound {
                    op: SoundOp::SetVolume,
                    volume_percent: 200,
                },
            },
        );
        sound.trigger.long_press_tacts = 0;
        let clip = node(
            12,
            ActionKind::ExtendedClipboard {
                op: ExtClipboardOp::CopyTo,
                slot: 99,
            },
        );
        folder.children = vec![sound, clip];
        cfg.profiles[0].items = vec![folder];
        cfg.active_profile_idx = 99;
        cfg.validate_and_clamp();

        assert_eq!(cfg.options.paste_delay_ms, 10_000);
        assert_eq!(cfg.options.key_sequence_delay_ms, 3_000);
        assert_eq!(cfg.options.type_text_delay_ms, 3_000);
        assert_eq!(cfg.options.record_start_vk, 0x7B);
        assert_eq!(cfg.user_modifiers.len(), USER_MODIFIER_SLOTS);
        assert_eq!(cfg.extended_clipboard.len(), EXTENDED_CLIPBOARD_SLOTS);
        assert_eq!(cfg.active_profile_idx, 0);
        let folder = &cfg.profiles[0].items[0];
        assert_eq!(folder.trigger.long_press_tacts, 50);
        assert!(folder.trigger.key.is_none());
        match &folder.kind {
            ActionKind::PopupMenu { position, .. } => {
                assert_eq!(
                    *position,
                    MenuPosition::AtMouse {
                        dx: 10_000,
                        dy: -10_000
                    }
                );
            }
            _ => panic!("expected popup menu"),
        }
        assert_eq!(folder.children[0].trigger.long_press_tacts, 1);
        match &folder.children[0].kind {
            ActionKind::SystemCommand {
                command: SysCommandKind::Sound { volume_percent, .. },
            } => assert_eq!(*volume_percent, 100),
            _ => panic!("expected sound command"),
        }
        match &folder.children[1].kind {
            ActionKind::ExtendedClipboard { slot, .. } => {
                assert_eq!(*slot, EXTENDED_CLIPBOARD_SLOTS - 1)
            }
            _ => panic!("expected extended clipboard"),
        }
    }

    #[test]
    fn duplicate_ids_repaired_and_exception_ref_kept() {
        let mut cfg = AppConfig::default();
        cfg.exceptions = vec![
            ExceptionRule {
                id: 5,
                name: "first".into(),
                ..ExceptionRule::default()
            },
            ExceptionRule {
                id: 5,
                name: "second".into(),
                ..ExceptionRule::default()
            },
        ];
        let mut n = node(5, ActionKind::MenuSeparator);
        n.condition.scope = ExceptionScope::Exception(5);
        cfg.profiles[0].items = vec![n, node(5, ActionKind::MenuSeparator)];
        let repaired = cfg.repair_duplicate_ids();
        assert!(repaired >= 3);
        let ids = cfg.all_ids();
        // profile(1) + 2 rules + 2 nodes 全唯一
        assert_eq!(ids.len(), 5);
        assert_eq!(cfg.exceptions[0].id, 5);
        assert_eq!(
            cfg.exception_name(&ExceptionScope::Exception(5), true),
            "first"
        );
        assert!(cfg.next_id > cfg.max_id_in_use());
    }

    #[test]
    fn dangling_exception_name_is_explicit() {
        let cfg = AppConfig::default();
        assert_eq!(
            cfg.exception_name(&ExceptionScope::Exception(999), true),
            "（已失效的例外规则）"
        );
        assert_eq!(
            cfg.exception_name(&ExceptionScope::Everywhere, true),
            "所有程序"
        );
    }

    #[test]
    fn deep_tree_iterative_stats_and_limits() {
        // 深度 200 的文件夹链：迭代统计/校验不栈溢出，深度检查报错
        let mut current = node(1, ActionKind::TypeText { text: "x".into() });
        for i in 0..200u64 {
            let mut folder = node(
                100 + i,
                ActionKind::PopupMenu {
                    focus_menu: true,
                    position: MenuPosition::default(),
                },
            );
            folder.children = vec![current];
            current = folder;
        }
        assert_eq!(current.count_stats(), (200, 1));
        let mut cfg = AppConfig::default();
        cfg.profiles[0].items = vec![current];
        assert!(cfg.check_tree_limits().is_err());
        cfg.validate_and_clamp(); // 迭代实现，不应栈溢出
        assert_eq!(cfg.profiles[0].count_stats(), (200, 1));
    }

    /// v0.1 只认得原来的种类：把不认识的字段全去掉后，`kind` 仍要是它读得懂的。
    #[test]
    fn new_kinds_stay_readable_for_older_versions() {
        for i in 0..ActionKind::COUNT {
            let mut n = node(1, ActionKind::default_for_index(i));
            n.extra = vec![ActionStep {
                kind: n.kind.clone(),
                ..Default::default()
            }];
            let v = serde_json::to_value(&n).unwrap();
            for v in [&v, &v["extra"][0]] {
                let old: ActionKind = serde_json::from_value(v["kind"].clone()).unwrap();
                assert!(old.type_index() < 13);
                assert_eq!(v.get("more").is_some(), i >= 13);
            }
            assert_eq!(serde_json::from_value::<ActionNode>(v).unwrap(), n);
        }
        let old = r#"{"id":3,"kind":{"TypeText":{"text":"x"}},"unknown":[1]}"#;
        let n: ActionNode = serde_json::from_str(old).unwrap();
        assert_eq!(n.kind, ActionKind::TypeText { text: "x".into() });
        assert!(serde_json::from_str::<ActionNode>("{}").unwrap() == ActionNode::default());
    }

    #[test]
    fn special_triggers_round_trip_and_are_limited() {
        let mut n = node(1, ActionKind::default_for_index(1));
        n.trigger.special = Some(Special::Touch {
            fingers: 9,
            motion: TouchMotion::Swipe(Dir::Up),
        });
        let mut cfg = AppConfig::default();
        cfg.profiles[0].items = vec![n];
        cfg.validate_and_clamp();
        let text = serde_json::to_string(&cfg).unwrap();
        let cfg: AppConfig = serde_json::from_str(&text).unwrap();
        let t = &cfg.profiles[0].items[0].trigger;
        assert!(t.is_set() && t.key.is_none());
        assert_eq!(t.special.as_ref().unwrap().summary(true), "5 指滑动 ↑");
    }

    #[test]
    fn old_config_missing_fields_deserializes() {
        let json = r#"{"profiles":[{"id":7,"name":"P","items":[]}]}"#;
        let mut cfg: AppConfig = serde_json::from_str(json).expect("old config must parse");
        assert_eq!(cfg.schema_version, 0);
        cfg.validate_and_clamp();
        assert_eq!(cfg.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(cfg.options.paste_delay_ms, 300);
        assert!(!cfg.options.export_clipboard);
        assert_eq!(cfg.user_modifiers.len(), USER_MODIFIER_SLOTS);
        assert_eq!(cfg.extended_clipboard.len(), EXTENDED_CLIPBOARD_SLOTS);
        assert!(cfg.next_id > 7);
    }
}
