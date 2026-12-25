//! 选动作的面板：按用途分类，可以搜索；常用的具体操作（静音、左半屏等）直接列出来。

use emath::{pos2, vec2, Rect};

use super::access::Role;
use super::gfx::font;
use super::icons::Icon;
use super::text::TextOpt;
use super::tr;
use super::ui::{vk, Ui, CTRL_H};
use crate::model::{
    ActionKind, ActiveWindowOp, KmControlKind, MonitorOp, Placement, PowerOp, ScreenshotSource,
    SoundOp, SysCommandKind,
};

/// 类型按用途分的组。
pub const GROUPS: [(&str, &str, &[usize]); 6] = [
    ("按键与文字", "Keys and text", &[1, 3, 4, 5, 12, 2]),
    ("打开", "Open", &[6, 7, 8, 0]),
    ("操作窗口", "Work in windows", &[19, 20, 21, 22, 23]),
    ("判断与脚本", "Logic and scripts", &[24, 25, 15, 16, 17, 26, 14, 13]),
    ("系统", "System", &[10, 9, 11]),
    ("收尾", "End", &[18]),
];

/// 一句话说明与额外的搜索词。
fn about(i: usize, zh: bool) -> (&'static str, &'static str) {
    match i {
        0 => (tr(zh, "弹出一个菜单再选动作", "Pick an action from a menu"), "menu folder 菜单"),
        1 => (tr(zh, "替你按下一个快捷键", "Press a shortcut for you"), "hotkey 快捷键 热键 映射"),
        2 => (tr(zh, "让触发键失去作用", "Make the trigger key do nothing"), "disable 禁用 block"),
        3 => (tr(zh, "录制并重放一串按键", "Record and replay key presses"), "macro 宏 录制"),
        4 => (tr(zh, "逐字打出一段文字", "Type text key by key"), "type 打字"),
        5 => (tr(zh, "一次粘贴一段文字", "Paste text at once"), "snippet 短语 模板 日期"),
        6 => (tr(zh, "启动软件，打开文件或文件夹", "Start an app, open a file or folder"), "run launch exe 软件 应用"),
        7 => (tr(zh, "用默认浏览器打开", "In the default browser"), "url link browser 链接 网址"),
        8 => (tr(zh, "打开写好收件人的新邮件", "Start a prepared email"), "mail 邮箱"),
        9 => (tr(zh, "截全屏、窗口或选区", "Screen, window or region"), "screenshot capture 截图"),
        10 => (tr(zh, "窗口、电源、显示器和声音", "Windows, power, display and sound"), "window power 电源"),
        11 => (tr(zh, "暂停、停止或切换配置", "Pause, stop or switch profile"), "profile 暂停 配置"),
        12 => (tr(zh, "多个独立的剪贴板格子", "Extra clipboard slots"), "copy 复制"),
        13 => ("PowerShell / CMD / Python", "script shell 命令 代码"),
        14 => (tr(zh, "记下一个值，后面再用", "Remember a value for later"), "variable toggle 开关"),
        15 => (tr(zh, "条件成立才执行", "Run only if a condition holds"), "if condition 条件 判断"),
        16 => (tr(zh, "条件不成立时执行", "Run when the condition fails"), "else"),
        17 => (tr(zh, "把几个动作重复多次", "Run some steps many times"), "loop repeat 循环"),
        19 => (tr(zh, "按名称找到按钮再点", "Find a button by name and click it"), "click button 按钮 鼠标 自动化"),
        20 => (tr(zh, "把文字填进输入框", "Put text into a text box"), "fill input form 输入框 表单"),
        21 => (tr(zh, "把控件上的文字存进变量", "Store a control's text in a variable"), "read text 文字 抓取"),
        22 => (tr(zh, "等窗口或控件出现、消失", "Until a window or control shows or goes"), "wait until 窗口 控件"),
        23 => (tr(zh, "把某个程序的窗口切到前面", "Bring an app's window to the front"), "activate focus 激活 前台"),
        24 => (tr(zh, "执行到这里停下来，让你填写、选择或确认", "Pause and let you type, choose or confirm"), "ask input prompt password 输入 密码 安全码 验证码 确认 弹窗"),
        25 => (tr(zh, "不符合就停下，后面的不执行", "Stop here unless a condition holds"), "check verify assert 校对 检查 金额 确认"),
        26 => (tr(zh, "给几个动作起个名字，方便收起和整理", "Name some steps so they are easy to fold and move"), "group folder section 分组 整理 归类"),
        _ => ("", ""),
    }
}

/// 给 AI 助手看的一句话说明。
pub fn kind_note(i: usize) -> &'static str {
    about(i, false).0
}

/// 选中的是一种类型，还是已经填好的动作。
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    Type(usize),
    Ready(ActionKind),
}

impl Choice {
    pub fn index(&self) -> usize {
        match self {
            Choice::Type(i) => *i,
            Choice::Ready(k) => k.type_index(),
        }
    }
    pub fn into_kind(self) -> ActionKind {
        match self {
            Choice::Type(i) => ActionKind::default_for_index(i),
            Choice::Ready(k) => k,
        }
    }
}

struct Entry {
    group: &'static str,
    icon: Icon,
    name: String,
    note: &'static str,
    /// 小写，中英文名称和搜索词都在里面。
    words: String,
    choice: Choice,
}

fn window(op: ActiveWindowOp) -> ActionKind {
    let mut command = SysCommandKind::default();
    if let SysCommandKind::ActiveWindow { op: o, .. } = &mut command {
        *o = op;
    }
    system(command)
}

fn system(command: SysCommandKind) -> ActionKind {
    let mut k = ActionKind::default_for_index(10);
    if let ActionKind::SystemCommand { command: c } = &mut k {
        *c = command;
    }
    k
}

/// 填好就能用的常用操作：组、名称、搜索词、动作。
fn ready() -> Vec<(usize, &'static str, &'static str, &'static str, ActionKind)> {
    use ActiveWindowOp as W;
    let sound = |op| {
        system(SysCommandKind::Sound {
            op,
            volume_percent: 50,
        })
    };
    let power = |op| system(SysCommandKind::Power { op, force: false });
    let shot = |s| {
        let mut k = ActionKind::default_for_index(9);
        if let ActionKind::MakeScreenshot { source, .. } = &mut k {
            *source = s;
        }
        k
    };
    let dction = |c| {
        let mut k = ActionKind::default_for_index(11);
        if let ActionKind::KeyManagerControl { control } = &mut k {
            *control = c;
        }
        k
    };
    let mut v = vec![
        (0, "最小化窗口", "Minimize window", "", window(W::Minimize)),
        (0, "最大化窗口", "Maximize window", "", window(W::Maximize)),
        (0, "关闭窗口", "Close window", "", window(W::Close)),
        (0, "切换置顶", "Toggle always on top", "topmost pin 固定", window(W::ToggleTopmost)),
        (0, "移到下一块屏幕", "Move to next display", "monitor 显示器", window(W::NextMonitor)),
        (
            0,
            "显示桌面",
            "Show desktop",
            "minimize all 全部最小化",
            system(SysCommandKind::MinimizeOrRestoreAllWindows),
        ),
    ];
    for p in Placement::ALL {
        v.push((0, p.name(true), p.name(false), "snap 分屏 吸附 窗口 window", window(W::Place(p))));
    }
    v.extend([
        (1, "调高音量", "Volume up", "sound 声音", sound(SoundOp::VolumeUp)),
        (1, "调低音量", "Volume down", "sound 声音", sound(SoundOp::VolumeDown)),
        (1, "切换静音", "Toggle mute", "sound 声音 音量", sound(SoundOp::ToggleMute)),
        (
            1,
            "关闭显示器",
            "Turn off display",
            "monitor 屏幕 熄屏",
            system(SysCommandKind::Monitor {
                op: MonitorOp::TurnOff,
            }),
        ),
        (1, "睡眠", "Sleep", "power 电源", power(PowerOp::Sleep)),
        (1, "重启", "Restart", "power reboot 电源", power(PowerOp::Restart)),
        (1, "关机", "Shut down", "power 电源", power(PowerOp::ShutDown)),
        (1, "屏幕保护程序", "Screensaver", "屏保", system(SysCommandKind::StartScreensaver)),
        (2, "截取全屏", "Capture full screen", "screenshot 截图", shot(ScreenshotSource::FullScreen)),
        (2, "截取当前窗口", "Capture window", "screenshot 截图", shot(ScreenshotSource::ActiveWindow)),
        (2, "截取选区", "Capture region", "screenshot 截图", shot(ScreenshotSource::SelectedRegion)),
        (3, "暂停或恢复 Dction", "Pause or resume Dction", "", dction(KmControlKind::PauseToggle)),
        (3, "中止当前动作", "Stop current action", "", dction(KmControlKind::StopAction)),
        (3, "下一个配置", "Next profile", "", dction(KmControlKind::NextProfile)),
    ]);
    v
}

fn entries(kinds: &[usize], zh: bool) -> Vec<Entry> {
    let mut out = Vec::new();
    for (cn, en, list) in GROUPS {
        for i in list.iter().copied().filter(|i| kinds.contains(i)) {
            let (note, words) = about(i, zh);
            let name = |zh| ActionKind::type_name_by_index(i, zh);
            out.push(Entry {
                group: tr(zh, cn, en),
                icon: Icon::for_action(&ActionKind::default_for_index(i)),
                name: name(zh).to_owned(),
                note,
                words: format!("{} {} {words} {note}", name(true), name(false)).to_lowercase(),
                choice: Choice::Type(i),
            });
        }
    }
    for (g, cn, en, words, kind) in ready() {
        if !kinds.contains(&kind.type_index()) {
            continue;
        }
        let (group, icon) = match g {
            0 => (tr(zh, "窗口", "Windows"), Icon::Window),
            1 => (tr(zh, "声音与电源", "Sound and power"), Icon::for_action(&kind)),
            2 => (tr(zh, "截图", "Screenshots"), Icon::for_action(&kind)),
            _ => ("Dction", Icon::for_action(&kind)),
        };
        out.push(Entry {
            group,
            icon,
            name: tr(zh, cn, en).to_owned(),
            note: "",
            words: format!("{cn} {en} {words}").to_lowercase(),
            choice: Choice::Ready(kind),
        });
    }
    out
}

fn find(all: &[Entry], q: &str) -> Vec<usize> {
    let q = q.to_lowercase();
    let hit = |e: &Entry| q.split_whitespace().all(|w| e.words.contains(w));
    let mut v: Vec<usize> = (0..all.len()).filter(|i| hit(&all[*i])).collect();
    // 名字就对得上的排在只有搜索词对得上的前面；没搜索时保持分组顺序
    if let Some(w) = q.split_whitespace().next() {
        v.sort_by_key(|i| !all[*i].name.to_lowercase().contains(w));
    }
    v
}

pub struct KindPicker {
    /// 给第几步换类型；`None` 是再加一个动作。
    pub step: Option<usize>,
    kinds: Vec<usize>,
    now: Option<usize>,
    search: String,
    /// 方向键停在第几个结果上。
    at: usize,
    fresh: bool,
}

impl KindPicker {
    pub fn new(step: Option<usize>, kinds: Vec<usize>, now: Option<usize>) -> Self {
        Self {
            step,
            kinds,
            now,
            search: String::new(),
            at: 0,
            fresh: true,
        }
    }

    /// 返回要不要关掉，以及选中了什么。
    pub fn show(&mut self, ui: &mut Ui, zh: bool) -> (bool, Option<Choice>) {
        const ROW: f32 = 48.0;
        const SLIM: f32 = 36.0;
        const HEAD: f32 = 34.0;
        let all = entries(&self.kinds, zh);
        let mut chosen = None;
        let title = if self.step.is_some() {
            tr(zh, "换成别的动作", "Change action")
        } else {
            tr(zh, "添加动作", "Add action")
        };
        let room = (ui.size.y - 220.0).clamp(240.0, 520.0);
        let close = ui.dialog("kinds", 640.0, (title, ""), tr(zh, "关闭", "Close"), |ui, at, w| {
            if std::mem::take(&mut self.fresh) {
                ui.focus_text("find");
            }
            let opt = TextOpt {
                hint: tr(zh, "搜索动作，例如 音量、截图、左半屏", "Search, e.g. volume, screenshot, left half"),
                icon: Some(Icon::Search),
                ..Default::default()
            };
            let r = Rect::from_min_size(at, vec2(w, CTRL_H));
            ui.name_next(tr(zh, "搜索动作", "Search actions"));
            let out = ui.text_box("find", r, &mut self.search, opt);
            if out.changed {
                self.at = 0;
                ui.scroll_home("kinds");
                ui.redo();
            }
            let hits = find(&all, &self.search);
            let searching = !self.search.trim().is_empty();
            let last = hits.len().saturating_sub(1);
            let mut reveal = false;
            for (key, down) in [(vk::DOWN, true), (vk::UP, false)] {
                if ui.input.take_if(|k| k.vk == key).is_some() {
                    self.at = if down { self.at + 1 } else { self.at.saturating_sub(1) }.min(last);
                    reveal = true;
                }
            }
            if out.submitted {
                chosen = hits.get(self.at).map(|i| all[*i].choice.clone());
            }
            let view = Rect::from_min_size(at + vec2(-4.0, CTRL_H + 8.0), vec2(w + 8.0, room));
            if hits.is_empty() {
                let t = tr(zh, "没有找到，换个词试试", "Nothing found. Try another word");
                ui.text_center(view.center(), t, font(13.0), ui.pal.text_hint);
            }
            ui.scroll_box("kinds", view, |ui, top| {
                let half = (view.width() - 14.0) / 2.0;
                let (mut y, mut col, mut tall) = (top.y, 0, 0.0f32);
                let mut group = "";
                for (n, i) in hits.iter().enumerate() {
                    let e = &all[*i];
                    if !searching && e.group != group {
                        group = e.group;
                        if col > 0 {
                            y += tall;
                        }
                        let p = pos2(top.x + 12.0, y + HEAD / 2.0 + 2.0);
                        ui.text(p, group, font(12.0), ui.pal.text_muted, w);
                        y += HEAD;
                        (col, tall) = (0, 0.0);
                    }
                    let h = if e.note.is_empty() && !searching { SLIM } else { ROW };
                    if col == 2 {
                        y += tall;
                        (col, tall) = (0, 0.0);
                    }
                    let r = Rect::from_min_size(
                        pos2(top.x + half * col as f32, y),
                        vec2(half - 4.0, h - 2.0),
                    );
                    col += 1;
                    tall = tall.max(h);
                    let now = matches!(e.choice, Choice::Type(i) if self.now == Some(i));
                    let on = now && !searching && self.at == 0 || n == self.at && (searching || self.at > 0);
                    if reveal && n == self.at {
                        ui.reveal_in(r, 24.0);
                    }
                    // 搜索时不分组，改为在下面写出它属于哪一组
                    let sub = if searching && e.note.is_empty() { e.group } else { e.note };
                    if !view.intersects(r) && !ui.acc.on {
                        continue;
                    }
                    let resp = ui.list_item(("kind", *i), r, Some(e.icon.into()), &e.name, sub, on);
                    ui.acc.set(resp.id, |n| n.role = Role::ListItem);
                    if resp.clicked {
                        chosen = Some(e.choice.clone());
                    }
                }
                y + tall - top.y
            });
            view.max.y - at.y
        });
        (close || chosen.is_some(), chosen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_type_is_listed_once() {
        let mut v: Vec<usize> = GROUPS.iter().flat_map(|g| g.2.iter().copied()).collect();
        v.sort_unstable();
        assert_eq!(v, (0..ActionKind::COUNT).collect::<Vec<_>>());
    }

    #[test]
    fn search_works_in_both_languages() {
        let kinds: Vec<usize> = (0..ActionKind::COUNT).collect();
        for zh in [true, false] {
            let all = entries(&kinds, zh);
            let first = |q: &str| {
                let hits = find(&all, q);
                all[hits[0]].choice.clone()
            };
            assert_eq!(first("左半屏"), Choice::Ready(window(ActiveWindowOp::Place(Placement::LeftHalf))));
            assert_eq!(first("LEFT half"), first("左半屏"));
            assert_eq!(first("循环"), Choice::Type(17));
            assert_eq!(first("macro"), Choice::Type(3));
            assert!(find(&all, "没有这种动作").is_empty());
        }
    }

    #[test]
    fn ready_made_actions_are_complete() {
        for (_, cn, _, _, kind) in ready() {
            assert!(!kind.is_incomplete(), "{cn}");
        }
        let only_keys = entries(&[1], true);
        assert_eq!(only_keys.len(), 1);
    }
}
