//! 动作编辑器里各种类型的参数。

use std::ops::Range;

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::{AppSlot, Pick};
use super::apps::Pic;
use super::dialogs::AppPicker;
use super::editor::{well, Ask, Ctx, Editor, Target};
use super::gfx::font;
use super::icons::Icon;
use super::text::TextOpt;
use super::target::Want;
use super::tr;
use super::steps::step_kinds;
use super::tree::find_node;
use super::widgets::Note;
use super::ui::{Look, MenuItem, Rows, Ui, CTRL_H};
use crate::keys::vk_name;
use crate::model::{
    ActionKind, ActiveWindowOp, AskHow, Test, MAX_WAIT_S, CornerAnchor, CursorMoveMode, ExtClipboardOp, ImageFormatKind,
    KmControlKind, MenuPosition, MonitorOp, PasteFormat, Placement, PowerOp, ScreenshotSource,
    Press, ScriptLang, ScriptOutput, Subject, SequenceStep, SoundOp, SysCommandKind, VarOp, WaitWhat, WindowShowMode,
    EXTENDED_CLIPBOARD_SLOTS, MAX_REPEAT, MAX_SCRIPT_S,
};
use crate::flow::valid_name;
use crate::templates::{expand_templates, preset_templates, secrets_in};
use crate::vault;

const COORD: (i64, i64) = (-32000, 32000);

/// 标签在上、输入在下的整行字段。
fn field(ui: &mut Ui, rows: &mut Rows, name: &str, value: &mut String, hint: &str) {
    let opt = TextOpt {
        hint,
        ..Default::default()
    };
    rows.y += ui.label(rows.at(), name);
    let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
    ui.text_box(name, r, value, opt);
    rows.y += CTRL_H + 12.0;
}

/// 多行文本框。
fn area(
    ui: &mut Ui,
    rows: &mut Rows,
    key: &str,
    value: &mut String,
    hint: &str,
    lines: f32,
    on: bool,
) {
    let r = Rect::from_min_size(rows.at(), vec2(rows.w, lines * 19.0 + 16.0));
    let opt = TextOpt {
        hint,
        multi: true,
        enabled: on,
        ..Default::default()
    };
    ui.text_box(key, r, value, opt);
    rows.y += r.height() + 12.0;
}

/// 并排的两个数。
fn pair<T: Copy + TryInto<i64> + TryFrom<i64>>(
    ui: &mut Ui,
    rows: &mut Rows,
    (a, av): (&str, &mut T),
    (b, bv): (&str, &mut T),
    range: (i64, i64),
) -> emath::Pos2 {
    let mut left = pos2(rows.x, rows.y + CTRL_H / 2.0);
    ui.labeled_int(a, &mut left, av, range, " px");
    left.x += 4.0;
    ui.labeled_int(b, &mut left, bv, range, " px");
    rows.y += CTRL_H + 12.0;
    left
}

fn choose<T: PartialEq + Copy>(
    ui: &mut Ui,
    rows: &mut Rows,
    title: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let w = (rows.w - 140.0).clamp(180.0, 248.0);
    let right = ui.row(rows, title, "", w + 8.0);
    let changed = ui.dropdown(title, right, w, value, options);
    if changed {
        ui.redo();
    }
    changed
}

/// 这一行放不下 `label` 这个复选框时换行。
fn wrap(ui: &mut Ui, rows: &mut Rows, left: &mut Pos2, label: &str) {
    let w = ui.g.text_width(label, font(14.0)) + 28.0;
    if left.x > rows.x && left.x + w > rows.x + rows.w {
        rows.y += CTRL_H;
        *left = pos2(rows.x, left.y + CTRL_H);
    }
}

fn toggle(ui: &mut Ui, rows: &mut Rows, title: &str, desc: &str, on: &mut bool) {
    if ui.switch_row(rows, title, desc, on) {
        ui.redo();
    }
}

fn show_mode(ui: &mut Ui, rows: &mut Rows, mode: &mut WindowShowMode, zh: bool) {
    let options: Vec<_> = WindowShowMode::ALL
        .iter()
        .map(|m| (*m, m.label(zh)))
        .collect();
    let mut sub = Rows::new(rows.at(), rows.w);
    choose(
        ui,
        &mut sub,
        tr(zh, "窗口打开方式", "Open window as"),
        mode,
        &options,
    );
    rows.y = sub.y;
}

impl Ctx<'_> {
    pub(super) fn kind(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor) {
        let zh = self.zh;
        // 先取出来，免得与编辑器的其他字段借用冲突
        let mut kind = std::mem::replace(&mut ed.node.kind, ActionKind::MenuSeparator);
        match &mut kind {
            ActionKind::PopupMenu {
                focus_menu,
                position,
            } => self.popup(ui, rows, focus_menu, position),
            ActionKind::KeyCombination {
                key,
                modifiers,
                extended,
                direct_global_remap,
            } => {
                rows.y += ui.label(rows.at(), tr(zh, "改为发送", "Send instead"));
                let hint = tr(zh, "点击录入目标按键", "Click to record the target");
                self.capture_row(ui, rows, ed, (Target::Combo, hint), (key, &*modifiers), 0.0);
                self.modifiers(ui, rows, modifiers);
                rows.y += 6.0;
                let mut sub = Rows::new(rows.at(), rows.w);
                let t = tr(zh, "扩展键", "Extended key");
                let d = tr(
                    zh,
                    "区分主键区与小键盘上的同名键",
                    "Tells apart keys that also exist on the numpad",
                );
                toggle(ui, &mut sub, t, d, extended);
                let t = tr(zh, "直接全局替换", "Replace globally");
                let d = tr(
                    zh,
                    "无论是否按着修饰键，原键都当作新按键",
                    "The original key always acts as the new one, with any modifiers",
                );
                toggle(ui, &mut sub, t, d, direct_global_remap);
                rows.y = sub.y;
            }
            ActionKind::KeyBlocking { full_block } => {
                for (v, name, desc) in [
                    (
                        false,
                        tr(zh, "只屏蔽触发组合", "Only the exact trigger"),
                        tr(
                            zh,
                            "配合其他修饰键按下时仍然有效",
                            "Still works with other modifiers",
                        ),
                    ),
                    (
                        true,
                        tr(zh, "完全屏蔽", "Block completely"),
                        tr(zh, "配合任何修饰键都不再响应", "Ignored with any modifiers"),
                    ),
                ] {
                    let r = Rect::from_min_size(rows.at(), vec2(rows.w, 48.0));
                    ui.radio(r, full_block, v, name, desc);
                    rows.y += 50.0;
                }
            }
            ActionKind::KeySequence {
                steps,
                return_cursor,
            } => self.sequence(ui, rows, ed, steps, return_cursor),
            ActionKind::TypeText { text } => self.text(ui, rows, ed, text, true, true),
            ActionKind::PasteText { format, text } => {
                let mut sub = Rows::new(rows.at(), rows.w);
                let right = ui.row(&mut sub, tr(zh, "粘贴格式", "Paste as"), "", 240.0);
                ui.segmented(
                    "format",
                    right,
                    format,
                    &[
                        (PasteFormat::PlainText, tr(zh, "纯文本", "Plain text")),
                        (PasteFormat::RtfText, tr(zh, "富文本 RTF", "RTF")),
                    ],
                );
                rows.y = sub.y + 4.0;
                self.text(ui, rows, ed, text, false, false);
            }
            ActionKind::LaunchProgram {
                path,
                params,
                show_mode: mode,
            } => {
                self.program(ui, rows, ed, path);
                field(
                    ui,
                    rows,
                    tr(zh, "命令行参数", "Arguments"),
                    params,
                    tr(zh, "可选", "Optional"),
                );
                show_mode(ui, rows, mode, zh);
            }
            ActionKind::OpenWebPage {
                url,
                show_mode: mode,
            } => {
                field(ui, rows, tr(zh, "网址", "Address"), url, "https://");
                let t = tr(
                    zh,
                    "%km_seltext 代表选中的文本，%km_cbtext 代表剪贴板内容。",
                    "%km_seltext inserts the selection, %km_cbtext the clipboard.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t) + 4.0;
                show_mode(ui, rows, mode, zh);
            }
            ActionKind::CreateEmail {
                to,
                cc,
                bcc,
                subject,
                body,
            } => {
                for (name, v) in [
                    (tr(zh, "收件人", "To"), to),
                    (tr(zh, "抄送", "Cc"), cc),
                    (tr(zh, "密送", "Bcc"), bcc),
                    (tr(zh, "主题", "Subject"), subject),
                ] {
                    let r = Rect::from_min_size(
                        rows.at() + vec2(64.0, 0.0),
                        vec2(rows.w - 64.0, CTRL_H),
                    );
                    let c = ui.pal.text_muted;
                    ui.text(pos2(rows.x, r.center().y), name, font(13.0), c, 60.0);
                    ui.text_box(name, r, v, TextOpt::default());
                    rows.y += CTRL_H + 8.0;
                }
                rows.y += ui.label(rows.at(), tr(zh, "正文", "Body"));
                area(ui, rows, "body", body, "", 6.0, true);
                rows.y -= 12.0;
            }
            ActionKind::MakeScreenshot { .. } => self.screenshot(ui, rows, ed, &mut kind),
            ActionKind::SystemCommand { command } => self.system(ui, rows, command),
            ActionKind::KeyManagerControl { control } => self.control(ui, rows, control),
            ActionKind::ExtendedClipboard { op, slot } => {
                ui.segmented_left(
                    "op",
                    pos2(rows.x, rows.y + CTRL_H / 2.0),
                    op,
                    &[
                        (ExtClipboardOp::CopyTo, tr(zh, "复制到槽位", "Copy to slot")),
                        (ExtClipboardOp::CutTo, tr(zh, "剪切到槽位", "Cut to slot")),
                        (
                            ExtClipboardOp::PasteFrom,
                            tr(zh, "从槽位粘贴", "Paste from slot"),
                        ),
                    ],
                    &[Icon::Copy, Icon::Cut, Icon::Paste],
                );
                rows.y += CTRL_H + 14.0;
                rows.y += ui.label(rows.at(), tr(zh, "槽位", "Slot"));
                let names: Vec<String> = (1..=EXTENDED_CLIPBOARD_SLOTS)
                    .map(|i| i.to_string())
                    .collect();
                let chips: Vec<_> = names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.as_str(), *slot == i))
                    .collect();
                let (hit, h) = ui.chips("slot", rows.at(), rows.w, &chips);
                if let Some(i) = hit {
                    *slot = i;
                    ui.redo();
                }
                rows.y += h + 14.0;
                rows.y += ui.label(rows.at(), tr(zh, "槽位里的内容", "Slot contents"));
                let mut s = self
                    .cfg
                    .extended_clipboard
                    .get(*slot)
                    .cloned()
                    .unwrap_or_default();
                let empty = tr(zh, "这个槽位是空的", "This slot is empty");
                area(ui, rows, "slot-text", &mut s, empty, 3.0, false);
                rows.y -= 12.0;
            }
            ActionKind::RunScript {
                lang,
                code,
                visible,
                limit_s,
                output,
                var,
            } => {
                let langs = [ScriptLang::PowerShell, ScriptLang::Batch, ScriptLang::Python]
                    .map(|l| (l, l.label()));
                let left = pos2(rows.x, rows.y + CTRL_H / 2.0);
                ui.name_next(tr(zh, "语言", "Language"));
                ui.segmented_left("lang", left, lang, &langs, &[]);
                rows.y += CTRL_H + 10.0;
                let hint = match lang {
                    ScriptLang::PowerShell => "Get-Date -Format 'yyyy-MM-dd'",
                    ScriptLang::Batch => "echo %DATE%",
                    ScriptLang::Python => "print('hello')",
                };
                ui.name_next(tr(zh, "脚本", "Script"));
                area(ui, rows, "code", code, hint, 9.0, true);
                rows.y -= 4.0;
                let (sel, clip, name) = match (*lang, zh) {
                    (ScriptLang::PowerShell, true) => {
                        ("$env:DCTION_SELECTION", "$env:DCTION_CLIPBOARD", "${env:DCTION_VAR_名称}")
                    }
                    (ScriptLang::PowerShell, false) => {
                        ("$env:DCTION_SELECTION", "$env:DCTION_CLIPBOARD", "${env:DCTION_VAR_name}")
                    }
                    (ScriptLang::Batch, true) => {
                        ("%DCTION_SELECTION%", "%DCTION_CLIPBOARD%", "%DCTION_VAR_名称%")
                    }
                    (ScriptLang::Batch, false) => {
                        ("%DCTION_SELECTION%", "%DCTION_CLIPBOARD%", "%DCTION_VAR_name%")
                    }
                    _ => (
                        "os.environ['DCTION_SELECTION']",
                        "os.environ['DCTION_CLIPBOARD']",
                        "os.environ['DCTION_VAR_…']",
                    ),
                };
                let t = if zh {
                    format!("选中的文本 {sel}\n剪贴板 {clip}\n变量 {name}")
                } else {
                    format!("Selected text {sel}\nClipboard {clip}\nVariable {name}")
                };
                rows.y += ui.hint(rows.at(), rows.w, &t) + 8.0;
                if *lang == ScriptLang::Python {
                    let t = tr(
                        zh,
                        "需要这台电脑装好 Python，并能在命令行里直接运行 python。",
                        "Needs Python installed and available as \"python\" on the command line.",
                    );
                    rows.y += ui.hint(rows.at(), rows.w, t) + 8.0;
                }
                let mut sub = Rows::new(rows.at(), rows.w);
                let outs = [
                    (ScriptOutput::Ignore, tr(zh, "不使用", "Ignore it")),
                    (ScriptOutput::Paste, tr(zh, "粘贴到当前位置", "Paste it")),
                    (ScriptOutput::Clipboard, tr(zh, "放进剪贴板", "Copy to clipboard")),
                    (ScriptOutput::Variable, tr(zh, "存进变量", "Store in a variable")),
                ];
                if *visible {
                    let t = tr(zh, "脚本的输出", "Script output");
                    let d = tr(zh, "显示窗口时收不到输出", "Not available while the window is shown");
                    ui.row(&mut sub, t, d, 0.0);
                } else {
                    choose(ui, &mut sub, tr(zh, "脚本的输出", "Script output"), output, &outs);
                }
                if *output == ScriptOutput::Variable {
                    let right = ui.row(&mut sub, tr(zh, "变量名", "Variable name"), "", 256.0);
                    let r = Rect::from_min_size(
                        pos2(right.x - 248.0, right.y - CTRL_H / 2.0),
                        vec2(248.0, CTRL_H),
                    );
                    ui.text_box("out-var", r, var, TextOpt::default());
                }
                let t = tr(zh, "显示控制台窗口", "Show the console window");
                toggle(ui, &mut sub, t, "", visible);
                let t = tr(zh, "最长运行", "Time limit");
                let d = tr(
                    zh,
                    "到时间就结束脚本，0 为不限；运行期间其他动作会排队",
                    "The script is ended after this; 0 means no limit. Other actions wait meanwhile",
                );
                let mut right = ui.row(&mut sub, t, d, 140.0);
                ui.number("limit", &mut right, limit_s, MAX_SCRIPT_S, tr(zh, " 秒", " s"));
                rows.y = sub.y;
            }
            ActionKind::SetVariable { name, op, value } => {
                field(ui, rows, tr(zh, "变量名", "Variable name"), name, tr(zh, "例如 计数", "e.g. count"));
                let left = pos2(rows.x, rows.y + CTRL_H / 2.0);
                let ops = [
                    (VarOp::Set, tr(zh, "设为", "Set to")),
                    (VarOp::Add, tr(zh, "加上", "Add")),
                    (VarOp::Toggle, tr(zh, "在 1 和 0 之间切换", "Toggle 1 and 0")),
                ];
                ui.name_next(tr(zh, "怎么改", "Operation"));
                if ui.segmented_left("var-op", left, op, &ops, &[]) {
                    ui.redo();
                }
                rows.y += CTRL_H + 12.0;
                if *op != VarOp::Toggle {
                    let hint = match op {
                        VarOp::Add => tr(zh, "数字，减去就写负数", "A number; negative to subtract"),
                        _ => tr(zh, "留空就是清除", "Blank clears it"),
                    };
                    field(ui, rows, tr(zh, "值", "Value"), value, hint);
                }
                let t = if zh {
                    "其他动作的文本里写 %km_var{变量名} 就能用到它。退出 Dction 后变量会清空。"
                } else {
                    "Use %km_var{name} in the text of other actions. Variables are cleared when Dction quits."
                };
                rows.y += ui.hint(rows.at(), rows.w, t);
            }
            ActionKind::If { test } => {
                self.test(ui, rows, test, &mut ed.asks, false);
                self.test_target(ui, rows, ed, test);
                let t = tr(
                    zh,
                    "成立时执行后面的动作，直到“否则”或“结束”；不成立时跳过它们。",
                    "If true, the following steps run up to Else or End; otherwise they are skipped.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t);
            }
            ActionKind::Repeat { times } => {
                let mut sub = Rows::new(rows.at(), rows.w);
                let mut right = ui.row(&mut sub, tr(zh, "重复次数", "Times"), "", 140.0);
                ui.number("times", &mut right, times, MAX_REPEAT, tr(zh, " 次", ""));
                rows.y = sub.y + 4.0;
                let t = tr(
                    zh,
                    "反复执行到“结束”为止的动作。中途想停，可以给“控制 Dction → 中止当前动作”设一个触发键。",
                    "Repeats the steps up to End. To stop midway, bind a key to Dction control, Stop current action.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t);
            }
            ActionKind::ClickElement { target, how, wait_s, go_on } => {
                self.target(ui, rows, ed, target, Want::Click);
                let mut sub = Rows::new(rows.at(), rows.w);
                let right = ui.row(&mut sub, tr(zh, "怎么点", "Click type"), "", 212.0);
                let ways = [
                    (Press::Click, tr(zh, "单击", "Click")),
                    (Press::Double, tr(zh, "双击", "Double")),
                    (Press::Right, tr(zh, "右键", "Right")),
                ];
                ui.segmented("how", right, how, &ways);
                rows.y = sub.y;
                self.patience(ui, rows, Some(wait_s), go_on);
            }
            ActionKind::FillElement { target, text, wait_s, go_on } => {
                self.target(ui, rows, ed, target, Want::Input);
                self.text(ui, rows, ed, text, false, true);
                rows.y += 8.0;
                let t = tr(
                    zh,
                    "会替换控件里原来的内容；下拉框填选项的文字，滑块填数字。密码、卡号不要直接写在这里，先存进“保密内容”，再用“插入模板”选。",
                    "Replaces what the control holds. For a list, enter the option; for a slider, a number. Do not write passwords or card numbers here: save them under Secrets and pick them from Insert template.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t) + 8.0;
                self.patience(ui, rows, Some(wait_s), go_on);
            }
            ActionKind::ReadElement { target, var, wait_s, go_on } => {
                self.target(ui, rows, ed, target, Want::Control);
                field(ui, rows, tr(zh, "存进变量", "Store in variable"), var, tr(zh, "例如 状态", "e.g. status"));
                self.patience(ui, rows, Some(wait_s), go_on);
            }
            ActionKind::WaitFor { what, target, limit_s, go_on } => {
                let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
                let all = [
                    (WaitWhat::Appears, tr(zh, "控件出现", "A control appears")),
                    (WaitWhat::Ready, tr(zh, "控件可以操作（看得见、没有灰掉）", "A control is ready (visible and enabled)")),
                    (WaitWhat::Goes, tr(zh, "控件消失", "A control goes away")),
                    (WaitWhat::WindowOpens, tr(zh, "窗口打开", "A window opens")),
                    (WaitWhat::WindowCloses, tr(zh, "窗口关闭", "A window closes")),
                ];
                ui.name_next(tr(zh, "等什么", "Wait for"));
                if ui.select("what", r, what, &all) {
                    ui.redo();
                }
                rows.y += CTRL_H + 12.0;
                let want = if what.is_window() { Want::Window } else { Want::Control };
                self.target(ui, rows, ed, target, want);
                self.patience(ui, rows, Some(limit_s), go_on);
            }
            ActionKind::Ask { how, message, var, options, preset, limit_s } => {
                let ways = [
                    (AskHow::Text, tr(zh, "填写", "Text")),
                    (AskHow::Secret, tr(zh, "保密填写", "Secret")),
                    (AskHow::Choice, tr(zh, "选择", "Choice")),
                    (AskHow::Confirm, tr(zh, "确认", "Confirm")),
                ];
                let t = tr(zh, "要我做什么", "What to ask for");
                rows.y += ui.label(rows.at(), t);
                let r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
                ui.name_next(t);
                if ui.select("how", r, how, &ways) {
                    ui.redo();
                }
                rows.y += CTRL_H + 12.0;
                let hint = match how {
                    AskHow::Confirm => tr(zh, "例如 确定要提交吗？", "e.g. Submit now?"),
                    _ => tr(zh, "例如 请输入安全码", "e.g. Enter the security code"),
                };
                field(ui, rows, tr(zh, "显示的问题", "Question"), message, hint);
                if *how == AskHow::Choice {
                    rows.y += ui.label(rows.at(), tr(zh, "可选的项，每行一个", "Options, one per line"));
                    area(ui, rows, "options", options, "", 4.0, true);
                }
                if *how == AskHow::Text {
                    field(ui, rows, tr(zh, "预先填好", "Filled in at first"), preset, tr(zh, "可以留空", "Optional"));
                }
                if *how != AskHow::Confirm {
                    let t = match how {
                        AskHow::Secret => tr(zh, "给它起个名字", "Name it"),
                        _ => tr(zh, "存进变量", "Store in variable"),
                    };
                    field(ui, rows, t, var, tr(zh, "例如 安全码", "e.g. code"));
                }
                let name = var.trim();
                let name = if name.is_empty() { tr(zh, "名称", "name") } else { name };
                let t = match (&how, zh) {
                    (AskHow::Confirm, true) => "点“继续”才往下执行，取消就停在这里。".to_owned(),
                    (AskHow::Confirm, false) => "Continues only if you confirm; cancelling stops here.".to_owned(),
                    (AskHow::Secret, true) => format!(
                        "后面的“填写控件”和“模拟输入文本”里写 %km_secret{{{name}}} 就能用。只用于这一次执行，不保存、不进日志。"
                    ),
                    (AskHow::Secret, false) => format!(
                        "Use %km_secret{{{name}}} in later Fill in a control or Type text steps. It lasts for this run only and is never saved or logged."
                    ),
                    (_, true) => format!("后面的动作里写 %km_var{{{name}}} 就能用。取消或到时间没回答，就停在这里。"),
                    (_, false) => format!("Use %km_var{{{name}}} in later steps. Cancelling, or no answer in time, stops here."),
                };
                rows.y += ui.hint(rows.at(), rows.w, &t) + 8.0;
                let mut sub = Rows::new(rows.at(), rows.w);
                let d = tr(zh, "到时间没有回答就停止", "Stops if there is no answer by then");
                let mut right = ui.row(&mut sub, tr(zh, "最多等", "Wait up to"), d, 140.0);
                ui.number("limit", &mut right, limit_s, 3600, tr(zh, " 秒", " s"));
                rows.y = sub.y;
            }
            ActionKind::Check { test, limit_s } => {
                self.test(ui, rows, test, &mut ed.asks, false);
                self.test_target(ui, rows, ed, test);
                let mut t = tr(
                    zh,
                    "成立才继续，到时间还不成立就停下，后面的动作都不执行。适合放在提交、付款、删除之前。",
                    "Continues only if this holds; otherwise the run stops here. Put it before submitting, paying or deleting.",
                )
                .to_owned();
                if test.subject == Subject::ElementText {
                    t += tr(
                        zh,
                        "比较金额时不管千分位和货币符号，¥10,000 等于 10000；读不到文字就算不成立。",
                        " Amounts ignore separators and currency signs, so ¥10,000 equals 10000. Unreadable text never passes.",
                    );
                }
                rows.y += ui.hint(rows.at(), rows.w, &t) + 8.0;
                let mut sub = Rows::new(rows.at(), rows.w);
                let d = tr(zh, "页面还没加载好时会反复看", "Keeps looking while the page loads");
                let mut right = ui.row(&mut sub, tr(zh, "最多等", "Wait up to"), d, 140.0);
                ui.number("limit", &mut right, limit_s, MAX_WAIT_S, tr(zh, " 秒", " s"));
                rows.y = sub.y;
            }
            ActionKind::ActivateWindow { target, go_on } => {
                self.target(ui, rows, ed, target, Want::Window);
                self.patience(ui, rows, None, go_on);
            }
            ActionKind::Group { name } => {
                let hint = tr(zh, "例如 填写收件人", "e.g. Fill in the recipient");
                field(ui, rows, tr(zh, "编组名称", "Group name"), name, hint);
                let t = tr(
                    zh,
                    "把相关的动作放在一起，方便收起、整组移动或停用。不影响执行顺序：还是从上到下，做完一个再做下一个。",
                    "Keeps related steps together so you can fold, move or disable them at once. The order does not change: steps still run top to bottom.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t);
            }
            ActionKind::Else => {
                let t = tr(
                    zh,
                    "上面的“如果”不成立时，从这里往下执行到“结束”。",
                    "When the If above is false, the steps from here to End run instead.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t);
            }
            ActionKind::End => {
                let t = tr(
                    zh,
                    "“如果”“重复”或编组到这里为止，后面的动作照常执行。",
                    "The If, Repeat or group ends here. Later steps run as usual.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t);
            }
            ActionKind::MenuSeparator => {
                let t = tr(
                    zh,
                    "在菜单中显示为一条分隔线。",
                    "Shown as a line in the menu.",
                );
                rows.y += ui.hint(rows.at(), rows.w, t);
            }
        }
        ed.node.kind = kind;
    }

    fn popup(&self, ui: &mut Ui, rows: &mut Rows, focus: &mut bool, position: &mut MenuPosition) {
        let zh = self.zh;
        let mut sub = Rows::new(rows.at(), rows.w);
        let t = tr(zh, "打开后接管键盘", "Take keyboard focus");
        let d = tr(
            zh,
            "可用方向键和助记键选择菜单项",
            "Navigate with arrow keys and mnemonics",
        );
        toggle(ui, &mut sub, t, d, focus);
        let mode = match position {
            MenuPosition::AtCaret { .. } => 0,
            MenuPosition::AtMouse { .. } => 1,
            MenuPosition::Exact { .. } => 2,
        };
        let d = if mode == 0 {
            tr(
                zh,
                "找不到文本光标时显示在鼠标处",
                "Falls back to the mouse when there is no caret",
            )
        } else {
            ""
        };
        let right = ui.row(&mut sub, tr(zh, "显示位置", "Position"), d, 296.0);
        let mut next = mode;
        let options = [
            (0, tr(zh, "文本光标", "Caret")),
            (1, tr(zh, "鼠标", "Mouse")),
            (2, tr(zh, "固定坐标", "Fixed")),
        ];
        if ui.segmented("position", right, &mut next, &options) {
            *position = match next {
                0 => MenuPosition::AtCaret { dx: 0, dy: 0 },
                2 => MenuPosition::Exact { x: 400, y: 300 },
                _ => MenuPosition::AtMouse { dx: 0, dy: 0 },
            };
            ui.redo();
        }
        rows.y = sub.y + 4.0;
        match position {
            MenuPosition::AtCaret { dx, dy } | MenuPosition::AtMouse { dx, dy } => pair(
                ui,
                rows,
                (tr(zh, "左右偏移", "Offset X"), dx),
                (tr(zh, "上下偏移", "Offset Y"), dy),
                COORD,
            ),
            MenuPosition::Exact { x, y } => pair(ui, rows, ("X", x), ("Y", y), COORD),
        };
        let t = tr(
            zh,
            "在动作名称的某个字符前加 & 可设助记键：“粘贴日期 (&D)”在菜单打开时按 D 执行。",
            "Put & before a letter in an action name to give it a mnemonic: Paste &date runs with D.",
        );
        rows.y += ui.hint(rows.at(), rows.w, t);
    }

    /// 标题在左、轻量操作在右；返回右端中点。
    fn titled(&self, ui: &mut Ui, rows: &mut Rows, title: &str) -> emath::Pos2 {
        let cy = rows.y + CTRL_H / 2.0;
        ui.text(
            pos2(rows.x, cy),
            title,
            font(13.0),
            ui.pal.text_muted,
            240.0,
        );
        rows.y += CTRL_H + 4.0;
        pos2(rows.x + rows.w, cy)
    }

    /// 要启动什么：从名单里选软件，或自己找文件；还没填时直接列出在运行的。
    fn program(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor, path: &mut String) {
        let zh = self.zh;
        let t = tr(zh, "程序、文件或文件夹", "Program, file or folder");
        rows.y += ui.label(rows.at(), t);
        let empty = path.trim().is_empty();
        let mut r = Rect::from_min_size(rows.at(), vec2(rows.w, CTRL_H));
        if !empty {
            let c = ui.pal.text_muted;
            ui.pic(Pic::App(path, Icon::Launch), pos2(r.min.x + 14.0, r.center().y), 28.0, c);
            r.min.x += 38.0;
        }
        let opt = TextOpt {
            hint: tr(zh, "从下面选，或直接填写路径", "Pick below, or enter a path"),
            ..Default::default()
        };
        ui.name_next(t);
        ui.text_box(t, r, path, opt);
        rows.y += CTRL_H + 10.0;
        let mut left = pos2(rows.x, rows.y + CTRL_H / 2.0);
        for (t, icon, ask) in [
            (tr(zh, "选择软件", "Choose app"), Icon::Apps, Ask::PickApp(AppSlot::Launch)),
            (tr(zh, "文件", "File"), Icon::Browse, Ask::Pick(Pick::LaunchFile)),
            (tr(zh, "文件夹", "Folder"), Icon::Folder, Ask::Pick(Pick::LaunchFolder)),
        ] {
            if ui.button_left(&mut left, t, Look::Secondary, Some(icon)) {
                ed.asks.push(ask);
            }
        }
        rows.y += CTRL_H + 14.0;
        if !empty {
            ed.running = None;
            return;
        }
        let wake = ui.icons.wake.clone();
        let p = ed.running.get_or_insert_with(|| AppPicker::running(wake));
        p.poll();
        if p.list.is_empty() {
            return;
        }
        rows.y += ui.label(rows.at(), tr(zh, "正在运行", "Running now"));
        // 宽的时候排成几列
        const H: f32 = 48.0;
        let cols = ((rows.w / 260.0) as usize).clamp(1, 3);
        let w = (rows.w - 8.0 * (cols - 1) as f32) / cols as f32;
        let shown = p.list.len().min(8);
        for (i, a) in p.list.iter().take(shown).enumerate() {
            let at = vec2((i % cols) as f32 * (w + 8.0), (i / cols) as f32 * H);
            let r = Rect::from_min_size(rows.at() + at, vec2(w, H - 2.0));
            let pic = Pic::App(&a.path, Icon::Window);
            let file = a.path.rsplit('\\').next().unwrap_or("");
            if ui.list_item(("run", &a.path), r, Some(pic), &a.name, file, false).clicked {
                *path = a.launch.clone();
                ui.redo();
            }
        }
        rows.y += shown.div_ceil(cols) as f32 * H + 10.0;
    }

    /// 判断控件时，接着选是哪个控件。
    fn test_target(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor, test: &mut Test) {
        if test.subject.needs_target() {
            let t = test.target.get_or_insert_with(Default::default);
            self.target(ui, rows, ed, t, Want::Control);
        }
    }

    /// 这个触发器里问到的：保密的和普通的名字。
    fn asked(&self, ed: &Editor) -> (Vec<String>, Vec<String>) {
        let node = find_node(&self.cfg.active_profile().items, ed.node.id);
        let (mut secret, mut plain) = (Vec::new(), Vec::new());
        for k in node.map(step_kinds).unwrap_or_default() {
            if let ActionKind::Ask { how, var, .. } = k {
                let out = match how {
                    AskHow::Confirm => continue,
                    AskHow::Secret => &mut secret,
                    _ => &mut plain,
                };
                let v = var.trim().to_owned();
                if valid_name(&v) && !out.contains(&v) {
                    out.push(v);
                }
            }
        }
        (secret, plain)
    }

    /// `keys`：能插入按键；`secret`：能用保密内容。
    fn text(
        &self,
        ui: &mut Ui,
        rows: &mut Rows,
        ed: &mut Editor,
        text: &mut String,
        keys: bool,
        secret: bool,
    ) {
        let zh = self.zh;
        let right = self.titled(ui, rows, tr(zh, "文本", "Text"));
        let r = Rect::from_min_size(pos2(right.x - 136.0, right.y - 16.0), vec2(136.0, CTRL_H));
        let resp = ui.drop_button("template", r, tr(zh, "插入模板", "Insert template"));
        let list = || {
            let (asked, vars) = self.asked(ed);
            let mut all: Vec<(String, String, Option<Icon>)> = Vec::new();
            if secret {
                let ask = asked.iter().map(|n| (n.clone(), Icon::Ask));
                let saved = vault::entries().into_iter().filter(|e| !asked.contains(&e.name));
                for (n, icon) in ask.chain(saved.map(|e| (e.name, Icon::Lock))) {
                    let t = format!("%km_secret{{{n}}}");
                    all.push((n, t, Some(icon)));
                }
            }
            for n in vars {
                let t = format!("%km_var{{{n}}}");
                all.push((n, t, Some(Icon::Ask)));
            }
            for p in &self.cfg.params {
                all.push((p.name.clone(), format!("%km_var{{{}}}", p.name), Some(Icon::Variable)));
            }
            let fixed = preset_templates(zh).into_iter();
            all.extend(
                fixed
                    .filter(|(_, t)| keys || !t.starts_with("%km_vk_"))
                    .map(|(n, t)| (n.to_owned(), t.to_owned(), None)),
            );
            all
        };
        let items = || {
            let item = |(n, t, i): (String, String, Option<Icon>)| {
                let m = MenuItem::new(n).note(&t);
                match i {
                    Some(i) => m.icon(i),
                    None => m,
                }
            };
            list().into_iter().map(item).collect()
        };
        if let Some((_, t, _)) = ui.menu(&resp, r, items, None, 384.0).and_then(|i| list().into_iter().nth(i)) {
            text.push_str(&t);
            ui.redo();
        }
        let hint = tr(
            zh,
            "输入要发送的文本，可插入日期、剪贴板等模板",
            "Text to send. Templates insert dates, the clipboard and more",
        );
        area(ui, rows, "text", text, hint, 6.0, true);
        let used = secrets_in(text);
        let note = if !secret && !used.is_empty() {
            Some(tr(
                zh,
                "这里不能用保密内容，会原样粘贴出去。请改用“模拟输入文本”或“填写控件”。",
                "Secrets do not work here and would be pasted as written. Use Type text or Fill in a control.",
            ).to_owned())
        } else {
            let known = if used.is_empty() { Vec::new() } else { self.asked(ed).0 };
            let lost = used.into_iter().find(|n| !known.contains(n) && !vault::saved(n));
            lost.map(|n| match zh {
                true => format!("没有名为“{n}”的保密内容，请到“保密内容”页保存，或在前面加一步“询问”。"),
                false => format!("No secret named \"{n}\". Save it on the Secrets page, or add an Ask me step before this."),
            })
        };
        if let Some(t) = note {
            rows.y += ui.banner(rows.at(), rows.w, Note::Warning, &t) + 12.0;
        }
        rows.y -= 4.0;
        let mut right = self.titled(ui, rows, tr(zh, "预览", "Preview"));
        let t = tr(zh, "重新读取剪贴板", "Reload clipboard");
        if ui.button(&mut right, t, Look::Ghost, None) {
            ed.clip = None;
        }
        let read = ui.clipboard.0;
        let clip = ed.clip.get_or_insert_with(|| read().unwrap_or_default());
        let sel = tr(zh, "〈选中的文本〉", "<selected text>");
        let mut preview = expand_templates(text, clip, sel);
        let hint = tr(
            zh,
            "输入文本后在这里查看展开结果",
            "The expanded text appears here",
        );
        area(ui, rows, "preview", &mut preview, hint, 3.0, false);
        rows.y -= 12.0;
    }

    fn screenshot(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor, kind: &mut ActionKind) {
        let zh = self.zh;
        let ActionKind::MakeScreenshot {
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
        } = kind
        else {
            return;
        };
        let mut sub = Rows::new(rows.at(), rows.w);
        let d = if *source == ScreenshotSource::SelectedRegion {
            tr(
                zh,
                "执行时拖动鼠标框选",
                "Drag to select when the action runs",
            )
        } else {
            ""
        };
        let right = ui.row(&mut sub, tr(zh, "截取", "Capture"), d, 320.0);
        let options = [
            (
                ScreenshotSource::FullScreen,
                tr(zh, "整个屏幕", "Full screen"),
            ),
            (ScreenshotSource::ActiveWindow, tr(zh, "活动窗口", "Window")),
            (
                ScreenshotSource::SelectedRegion,
                tr(zh, "框选区域", "Region"),
            ),
        ];
        if ui.segmented("source", right, source, &options) {
            ui.redo();
        }
        let t = tr(zh, "包含窗口边框", "Include window frame");
        toggle(ui, &mut sub, t, "", include_frame);
        toggle(
            ui,
            &mut sub,
            tr(zh, "缩放图片", "Resize image"),
            "",
            resize_enabled,
        );
        if *resize_enabled {
            let (w, h) = (tr(zh, "宽", "Width"), tr(zh, "高", "Height"));
            let at = pair(ui, &mut sub, (w, resize_w), (h, resize_h), (16, 16000));
            let t = tr(zh, "保持宽高比", "Keep aspect ratio");
            let mut at = at + vec2(4.0, 0.0);
            sub.y -= 12.0;
            wrap(ui, &mut sub, &mut at, t);
            sub.y += 12.0;
            ui.checkbox(at, keep_aspect, t);
        }
        let t = tr(zh, "复制到剪贴板", "Copy to clipboard");
        toggle(ui, &mut sub, t, "", save_to_clipboard);
        toggle(
            ui,
            &mut sub,
            tr(zh, "保存为文件", "Save as a file"),
            "",
            save_to_file,
        );
        rows.y = sub.y;
        if !*save_to_file {
            return;
        }
        let right = ui.row(&mut sub, tr(zh, "格式", "Format"), "", 208.0);
        let options = [
            (ImageFormatKind::Png, "PNG"),
            (ImageFormatKind::Jpeg, "JPEG"),
            (ImageFormatKind::Bmp, "BMP"),
        ];
        if ui.segmented("format", right, format, &options) {
            ui.redo();
        }
        if *format == ImageFormatKind::Jpeg {
            let right = ui.row(&mut sub, tr(zh, "质量", "Quality"), "", 280.0);
            ui.percent("quality", right, quality);
        }
        let t = tr(zh, "每次询问保存位置", "Ask where to save");
        toggle(ui, &mut sub, t, "", ask_path);
        rows.y = sub.y;
        if *ask_path {
            return;
        }
        rows.y += 4.0;
        rows.y += ui.label(rows.at(), tr(zh, "保存到", "Folder"));
        let mut right = pos2(rows.x + rows.w, rows.y + CTRL_H / 2.0);
        if ui.button(
            &mut right,
            tr(zh, "选择文件夹", "Choose folder"),
            Look::Secondary,
            None,
        ) {
            ed.asks.push(Ask::Pick(Pick::ShotFolder));
        }
        let r = Rect::from_min_max(rows.at(), pos2(right.x, rows.y + CTRL_H));
        ui.text_box("folder", r, folder, TextOpt::default());
        rows.y += CTRL_H + 12.0;
        let half = (rows.w - 16.0) / 2.0;
        let mut a = Rows::new(rows.at(), half);
        let mut b = Rows::new(rows.at() + vec2(half + 16.0, 0.0), half);
        field(
            ui,
            &mut a,
            tr(zh, "文件名前缀", "File name prefix"),
            prefix,
            "",
        );
        field(
            ui,
            &mut b,
            tr(zh, "文件名后缀", "File name suffix"),
            suffix,
            "",
        );
        rows.y = a.y;
        let mut left = pos2(rows.x, rows.y + CTRL_H / 2.0);
        left.x += ui
            .checkbox(left, include_date, tr(zh, "加入日期", "Add date"))
            .1
            + 16.0;
        let (changed, w) = ui.checkbox(left, include_counter, tr(zh, "加入编号", "Add number"));
        if changed {
            ui.redo();
        }
        left.x += w + 16.0;
        if *include_counter && left.x + 110.0 > rows.x + rows.w {
            rows.y += CTRL_H + 4.0;
            left = pos2(rows.x, left.y + CTRL_H + 4.0);
        }
        if *include_counter {
            ui.int("counter", &mut left, counter, (0, 999_999), "");
        }
        rows.y += CTRL_H;
    }

    fn control(&self, ui: &mut Ui, rows: &mut Rows, control: &mut KmControlKind) {
        let zh = self.zh;
        let mode = match control {
            KmControlKind::PauseToggle => 0,
            KmControlKind::Pause => 1,
            KmControlKind::Unpause => 2,
            KmControlKind::StopAction => 3,
            KmControlKind::PreviousProfile => 4,
            KmControlKind::NextProfile => 5,
            KmControlKind::SelectProfile(_) => 6,
        };
        let mut next = mode;
        for (i, name) in [
            tr(zh, "暂停或恢复", "Pause or resume"),
            tr(zh, "暂停", "Pause"),
            tr(zh, "恢复", "Resume"),
            tr(zh, "停止正在执行的动作", "Stop the running action"),
            tr(zh, "切换到上一个配置", "Previous profile"),
            tr(zh, "切换到下一个配置", "Next profile"),
            tr(zh, "切换到指定配置", "Switch to a profile"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(rows.at(), vec2(rows.w, 36.0));
            ui.radio(r, &mut next, i, name, "");
            rows.y += 38.0;
        }
        let profiles = &self.cfg.profiles;
        if next != mode {
            *control = match next {
                0 => KmControlKind::PauseToggle,
                1 => KmControlKind::Pause,
                2 => KmControlKind::Unpause,
                3 => KmControlKind::StopAction,
                4 => KmControlKind::PreviousProfile,
                5 => KmControlKind::NextProfile,
                _ => KmControlKind::SelectProfile(
                    profiles.first().map(|p| p.name.clone()).unwrap_or_default(),
                ),
            };
            ui.redo();
        }
        if let KmControlKind::SelectProfile(name) = control {
            let now = name.clone();
            let mut options: Vec<(&str, &str)> = profiles
                .iter()
                .map(|p| (p.name.as_str(), p.name.as_str()))
                .collect();
            // 指向的配置已经改名或删除时仍显示原来的名字
            if !options.iter().any(|(n, _)| *n == now) {
                options.push((&now, &now));
            }
            let mut v = now.as_str();
            let r = Rect::from_min_size(rows.at() + vec2(36.0, 0.0), vec2(264.0, CTRL_H));
            if ui.select("profile", r, &mut v, &options) {
                *name = v.to_owned();
            }
            rows.y += CTRL_H;
        }
    }

    fn system(&self, ui: &mut Ui, rows: &mut Rows, command: &mut SysCommandKind) {
        let zh = self.zh;
        let mut cat = match command {
            SysCommandKind::ActiveWindow { .. } => 0,
            SysCommandKind::MinimizeAllWindows => 1,
            SysCommandKind::MinimizeOrRestoreAllWindows => 2,
            SysCommandKind::StartScreensaver => 3,
            SysCommandKind::Power { .. } => 4,
            SysCommandKind::Monitor { .. } => 5,
            SysCommandKind::Sound { .. } => 6,
        };
        let options = [
            (0, tr(zh, "活动窗口", "Active window")),
            (1, tr(zh, "最小化所有窗口", "Minimize all windows")),
            (
                2,
                tr(
                    zh,
                    "最小化或还原所有窗口",
                    "Minimize or restore all windows",
                ),
            ),
            (3, tr(zh, "启动屏幕保护程序", "Start screensaver")),
            (4, tr(zh, "电脑电源", "Computer power")),
            (5, tr(zh, "显示器电源", "Display power")),
            (6, tr(zh, "音量", "Volume")),
        ];
        let mut sub = Rows::new(rows.at(), rows.w);
        if choose(ui, &mut sub, tr(zh, "命令", "Command"), &mut cat, &options) {
            *command = match cat {
                0 => SysCommandKind::default(),
                1 => SysCommandKind::MinimizeAllWindows,
                2 => SysCommandKind::MinimizeOrRestoreAllWindows,
                3 => SysCommandKind::StartScreensaver,
                4 => SysCommandKind::Power {
                    op: PowerOp::Sleep,
                    force: false,
                },
                5 => SysCommandKind::Monitor {
                    op: MonitorOp::TurnOff,
                },
                _ => SysCommandKind::Sound {
                    op: SoundOp::ToggleMute,
                    volume_percent: 50,
                },
            };
        }
        let title = tr(zh, "操作", "Action");
        match command {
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
                let place = match op {
                    ActiveWindowOp::Place(p) => *p,
                    _ => Placement::default(),
                };
                let options = [
                    (
                        ActiveWindowOp::Place(place),
                        tr(zh, "摆到屏幕的某一块", "Snap to part of the screen"),
                    ),
                    (
                        ActiveWindowOp::NextMonitor,
                        tr(zh, "移到下一块屏幕", "Move to next display"),
                    ),
                    (
                        ActiveWindowOp::ToggleTopmost,
                        tr(zh, "切换置顶", "Toggle always on top"),
                    ),
                    (ActiveWindowOp::Close, tr(zh, "关闭", "Close")),
                    (ActiveWindowOp::Minimize, tr(zh, "最小化", "Minimize")),
                    (ActiveWindowOp::Maximize, tr(zh, "最大化", "Maximize")),
                    (
                        ActiveWindowOp::MinimizeRestore,
                        tr(zh, "最小化或还原", "Minimize or restore"),
                    ),
                    (
                        ActiveWindowOp::MinimizeMaximize,
                        tr(zh, "最小化或最大化", "Minimize or maximize"),
                    ),
                    (ActiveWindowOp::Hide, tr(zh, "隐藏", "Hide")),
                    (
                        ActiveWindowOp::HideShow,
                        tr(zh, "隐藏或显示", "Hide or show"),
                    ),
                    (ActiveWindowOp::Redraw, tr(zh, "重绘", "Redraw")),
                    (ActiveWindowOp::Move, tr(zh, "移动", "Move")),
                    (ActiveWindowOp::Resize, tr(zh, "调整大小", "Resize")),
                    (
                        ActiveWindowOp::MoveAndResize,
                        tr(zh, "移动并调整大小", "Move and resize"),
                    ),
                ];
                choose(ui, &mut sub, title, op, &options);
                if let ActiveWindowOp::Place(p) = op {
                    let all: Vec<_> = Placement::ALL.iter().map(|p| (*p, p.name(zh))).collect();
                    choose(ui, &mut sub, tr(zh, "位置", "Position"), p, &all);
                }
                if matches!(
                    op,
                    ActiveWindowOp::Move | ActiveWindowOp::Resize | ActiveWindowOp::MoveAndResize
                ) {
                    let t = tr(zh, "移动到指定坐标", "Move to exact coordinates");
                    toggle(ui, &mut sub, t, "", move_enabled);
                    if *move_enabled {
                        let (l, t) = (tr(zh, "左", "Left"), tr(zh, "上", "Top"));
                        pair(ui, &mut sub, (l, left), (t, top), COORD);
                    }
                    let t = tr(zh, "调整到指定尺寸", "Resize to exact size");
                    toggle(ui, &mut sub, t, "", resize_enabled);
                    if *resize_enabled {
                        let (w, h) = (tr(zh, "宽", "Width"), tr(zh, "高", "Height"));
                        pair(ui, &mut sub, (w, width), (h, height), (0, 32000));
                    }
                    let t = tr(zh, "完成后重绘窗口", "Redraw the window afterwards");
                    let d = tr(
                        zh,
                        "建议开启，避免残留旧画面",
                        "Recommended, avoids stale content",
                    );
                    toggle(ui, &mut sub, t, d, redraw);
                }
            }
            SysCommandKind::Power { op, force } => {
                let options = [
                    (PowerOp::Sleep, tr(zh, "睡眠", "Sleep")),
                    (PowerOp::LightSleep, tr(zh, "轻度睡眠", "Light sleep")),
                    (PowerOp::Hibernate, tr(zh, "休眠", "Hibernate")),
                    (PowerOp::LogOut, tr(zh, "注销", "Log out")),
                    (PowerOp::Restart, tr(zh, "重启", "Restart")),
                    (PowerOp::ShutDown, tr(zh, "关机", "Shut down")),
                ];
                choose(ui, &mut sub, title, op, &options);
                let d = tr(
                    zh,
                    "不等待程序关闭，未保存的内容会丢失",
                    "Does not wait for programs to close; unsaved work is lost",
                );
                toggle(ui, &mut sub, tr(zh, "强制执行", "Force"), d, force);
            }
            SysCommandKind::Monitor { op } => {
                let right = ui.row(&mut sub, title, "", 256.0);
                let options = [
                    (MonitorOp::TurnOff, tr(zh, "关闭显示器", "Turn off")),
                    (MonitorOp::TurnOn, tr(zh, "打开显示器", "Turn on")),
                ];
                ui.segmented("monitor", right, op, &options);
            }
            SysCommandKind::Sound { op, volume_percent } => {
                let options = [
                    (SoundOp::ToggleMute, tr(zh, "切换静音", "Toggle mute")),
                    (SoundOp::Mute, tr(zh, "静音", "Mute")),
                    (SoundOp::Unmute, tr(zh, "取消静音", "Unmute")),
                    (SoundOp::SetVolume, tr(zh, "设为指定音量", "Set volume")),
                    (SoundOp::VolumeDown, tr(zh, "调低音量", "Volume down")),
                    (SoundOp::VolumeUp, tr(zh, "调高音量", "Volume up")),
                ];
                choose(ui, &mut sub, title, op, &options);
                if *op == SoundOp::SetVolume {
                    let right = ui.row(&mut sub, tr(zh, "音量", "Volume"), "", 280.0);
                    ui.percent("volume", right, volume_percent);
                }
            }
            _ => {}
        }
        rows.y = sub.y;
    }

    // ------------------------------------------------------------ 按键序列

    fn sequence(
        &self,
        ui: &mut Ui,
        rows: &mut Rows,
        ed: &mut Editor,
        steps: &mut Vec<SequenceStep>,
        return_cursor: &mut bool,
    ) {
        let zh = self.zh;
        let recording = self
            .engine
            .state
            .lock()
            .is_ok_and(|s| s.record_settings.active);
        let o = &self.cfg.options;
        let mut left = pos2(rows.x, rows.y + CTRL_H / 2.0);
        let (t, look) = if recording {
            (tr(zh, "停止录制", "Stop recording"), Look::Danger)
        } else {
            (tr(zh, "录制按键", "Record keys"), Look::Secondary)
        };
        let clicked = ui.button_left(&mut left, t, look, None);
        let hotkey = vk_name(if recording {
            o.record_stop_vk
        } else {
            o.record_start_vk
        });
        ui.keycaps(left, &hotkey, true);
        left.x += ui.keycaps_width(&hotkey) + 12.0;
        if recording {
            let n = steps.len();
            let t = if zh {
                format!("正在录制，已有 {n} 步")
            } else {
                format!("Recording, {n} steps so far")
            };
            let c = ui.pal.danger;
            ui.text(
                left,
                &t,
                font(12.0),
                c,
                (rows.x + rows.w - left.x).max(40.0),
            );
        }
        rows.y += CTRL_H + 8.0;

        let s = &mut ed.seq;
        let mut left = pos2(rows.x, rows.y + CTRL_H / 2.0);
        let mut sync = false;
        for (on, t) in [
            (&mut s.delays, tr(zh, "记录间隔", "Record delays")),
            (&mut s.mouse, tr(zh, "记录鼠标键", "Record mouse buttons")),
            (
                &mut s.pass_through,
                tr(zh, "录制时按键照常生效", "Let keys through while recording"),
            ),
        ] {
            wrap(ui, rows, &mut left, t);
            let (changed, w) = ui.checkbox(left, on, t);
            sync |= changed;
            left.x += w + 12.0;
        }
        rows.y += CTRL_H + 4.0;

        let modes = [
            (CursorMoveMode::Screen, tr(zh, "相对屏幕", "Screen")),
            (
                CursorMoveMode::ActiveWindow,
                tr(zh, "相对活动窗口", "Active window"),
            ),
            (
                CursorMoveMode::RelativeShift,
                tr(zh, "相对位移", "Relative shift"),
            ),
        ];
        let mut sub = Rows::new(rows.at(), rows.w);
        let mut options = vec![(None, tr(zh, "不录制", "Off"))];
        options.extend(modes.map(|(m, t)| (Some(m), t)));
        let t = tr(zh, "录制光标位置", "Record cursor position");
        let right = ui.row(&mut sub, t, "", 184.0);
        sync |= ui.dropdown("rec-cursor", right, 176.0, &mut s.cursor, &options);
        let t = tr(zh, "执行后把光标移回原处", "Return the cursor afterwards");
        toggle(ui, &mut sub, t, "", return_cursor);
        rows.y = sub.y + 4.0;

        let s = &mut ed.seq;
        if recording {
            s.from.get_or_insert(steps.len());
            s.nothing = false;
        } else if let Some(from) = s.from.take() {
            s.nothing = steps.len() <= from;
        }
        if s.nothing {
            let t = tr(
                zh,
                "没有录到按键。目标程序以管理员身份运行时，Dction 收不到它的按键，也要用管理员身份打开 Dction；点在 Dction 自己窗口里的操作不会录。",
                "Nothing was recorded. If the target app runs as administrator, run Dction as administrator too. Clicks inside Dction are not recorded.",
            );
            let c = ui.pal.warning;
            rows.y += ui.paragraph(rows.at(), t, font(12.0), c, rows.w) + 8.0;
        }
        let s = &mut ed.seq;

        if clicked || sync {
            if let Ok(mut st) = self.engine.state.lock() {
                if clicked && !recording {
                    // 先清掉残留，免得旧步骤混进来
                    st.recorded_steps.clear();
                    st.last_record_time = None;
                    st.last_record_cursor = None;
                }
                let r = &mut st.record_settings;
                r.active = recording != clicked;
                r.pass_through = s.pass_through;
                r.record_delays = s.delays;
                r.record_mouse = s.mouse;
                r.record_cursor_mode = s.cursor;
            }
            ui.redo();
        }

        self.steps(ui, rows, ed, steps);
        self.add_step(ui, rows, ed, steps, &modes);
    }

    fn steps(&self, ui: &mut Ui, rows: &mut Rows, ed: &mut Editor, steps: &mut Vec<SequenceStep>) {
        let zh = self.zh;
        let n = steps.len();
        let title = if zh {
            format!("步骤 {n}")
        } else {
            format!("Steps {n}")
        };
        let right = self.titled(ui, rows, &title);
        let rows_of = taps(steps);
        let sel = ed.seq.selected.and_then(|i| rows_of.iter().position(|t| t.at.contains(&i)));
        let waits = steps.iter().any(|s| matches!(s, SequenceStep::Delay { .. }));
        let mut hit = None;
        for (k, (icon, on, cn, en)) in [
            (Icon::Eraser, n > 0, "清空全部步骤", "Clear all steps"),
            (Icon::Clock, waits, "去掉所有等待", "Remove all waits"),
            (Icon::Trash, sel.is_some(), "删除步骤", "Delete step"),
            (
                Icon::ArrowDown,
                sel.is_some_and(|i| i + 1 < rows_of.len()),
                "下移",
                "Move down",
            ),
            (Icon::ArrowUp, sel.is_some_and(|i| i > 0), "上移", "Move up"),
        ]
        .into_iter()
        .enumerate()
        {
            let x = right.x - (CTRL_H + 2.0) * (k + 1) as f32;
            let r = Rect::from_min_size(pos2(x, right.y - 16.0), Vec2::splat(CTRL_H));
            if ui.tool(cn, r, icon, on, tr(zh, cn, en)) {
                hit = Some(k);
            }
        }
        if let Some(k) = hit {
            ed.seq.selected = match (k, sel) {
                (0, _) => {
                    steps.clear();
                    None
                }
                (1, _) => {
                    steps.retain(|s| !matches!(s, SequenceStep::Delay { .. }));
                    None
                }
                (2, Some(i)) => {
                    let at = rows_of[i].at.clone();
                    steps.drain(at.clone());
                    (!steps.is_empty()).then(|| at.start.min(steps.len() - 1))
                }
                (3 | 4, Some(i)) => {
                    // 相邻两行整行对换
                    let up = if k == 3 { i } else { i - 1 };
                    let (a, b) = (rows_of[up].at.clone(), rows_of[up + 1].at.clone());
                    steps[a.start..b.end].rotate_left(a.len());
                    Some(if k == 3 { a.start + b.len() } else { a.start })
                }
                (_, s) => s,
            };
            ui.redo();
        }

        const H: f32 = 36.0;
        let rows_of = taps(steps);
        let n = rows_of.len();
        let h = if n == 0 {
            56.0
        } else {
            (n as f32 * H).min(304.0)
        } + 8.0;
        let card = Rect::from_min_size(rows.at(), vec2(rows.w, h));
        well(ui, card);
        rows.y += h + 12.0;
        if n == 0 {
            let t = tr(
                zh,
                "还没有步骤，录制按键或在下面手动添加",
                "No steps yet. Record keys or add them below",
            );
            ui.text_center(card.center(), t, font(12.0), ui.pal.text_hint);
            return;
        }
        let view = card.shrink(4.0);
        ui.scroll_box("steps", view, |ui, top| {
            for (i, t) in rows_of.iter().enumerate() {
                let at = top + vec2(0.0, i as f32 * H);
                let r = Rect::from_min_size(at, vec2(view.width() - 8.0, H));
                if !view.intersects(r) {
                    continue;
                }
                let on = ed.seq.selected.is_some_and(|s| t.at.contains(&s));
                if ui.list_item(("step", i), r, None, "", "", on).clicked {
                    ed.seq.selected = Some(t.at.start);
                    ui.redo();
                }
                self.step(ui, r, i, &steps[t.at.start], t.held);
            }
            n as f32 * H
        });
    }

    /// 序号、图标、动作，再加键帽或数值。
    fn step(&self, ui: &mut Ui, r: Rect, i: usize, step: &SequenceStep, held: Option<u32>) {
        let zh = self.zh;
        let pal = ui.pal;
        let cy = r.center().y;
        let c = pal.text_hint;
        ui.text(
            pos2(r.min.x + 12.0, cy),
            &format!("{:02}", i + 1),
            font(11.0),
            c,
            28.0,
        );
        let (icon, text) = match step {
            SequenceStep::KeyEvent { .. } if held.is_some() => {
                (Icon::Keyboard, tr(zh, "敲一下", "Press").to_owned())
            }
            SequenceStep::KeyEvent { pressed: true, .. } => {
                (Icon::ArrowDown, tr(zh, "按下", "Down").to_owned())
            }
            SequenceStep::KeyEvent { .. } => (Icon::ArrowUp, tr(zh, "松开", "Up").to_owned()),
            SequenceStep::Delay { ms } => {
                (Icon::Clock, format!("{} {ms} ms", tr(zh, "等待", "Wait")))
            }
            SequenceStep::CursorMove { mode, anchor, x, y } => {
                let place = match mode {
                    CursorMoveMode::RelativeShift => tr(zh, "相对位移", "Shift by").to_owned(),
                    CursorMoveMode::Screen => {
                        format!("{} {}", tr(zh, "屏幕", "Screen"), anchor_name(*anchor, zh))
                    }
                    CursorMoveMode::ActiveWindow => {
                        format!(
                            "{} {}",
                            tr(zh, "活动窗口", "Window"),
                            anchor_name(*anchor, zh)
                        )
                    }
                };
                (Icon::Cursor, format!("{place}  {x}, {y}"))
            }
        };
        ui.icon(icon, pos2(r.min.x + 48.0, cy), 14.0, pal.text_muted);
        let w = ui.text(pos2(r.min.x + 64.0, cy), &text, font(14.0), pal.text, 320.0);
        if let Some(ms) = held.filter(|ms| *ms > 0) {
            let t = match zh {
                true => format!("按住 {ms} ms"),
                false => format!("held {ms} ms"),
            };
            ui.text_right(pos2(r.max.x - 12.0, cy), &t, font(11.0), pal.text_hint);
        }
        if let SequenceStep::KeyEvent { key, extended, .. } = step {
            let name = key.display_name();
            let x = r.min.x + 64.0 + w + 12.0;
            ui.keycaps(pos2(x, cy), &name, true);
            if *extended {
                let x = x + ui.keycaps_width(&name) + 8.0;
                ui.text(
                    pos2(x, cy),
                    tr(zh, "扩展", "extended"),
                    font(11.0),
                    pal.text_hint,
                    80.0,
                );
            }
        }
    }

    fn add_step(
        &self,
        ui: &mut Ui,
        rows: &mut Rows,
        ed: &mut Editor,
        steps: &mut Vec<SequenceStep>,
        modes: &[(CursorMoveMode, &str)],
    ) {
        let zh = self.zh;
        let s = &mut ed.seq;
        let t = tr(
            zh,
            "要输入一段文字，用“模拟输入文本”动作更省事，里面可以夹 Tab、回车和变量。",
            "To enter text, the Type text action is easier. It can include Tab, Enter and variables.",
        );
        rows.y += ui.hint(rows.at(), rows.w, t) + 10.0;
        rows.y += ui.label(rows.at(), tr(zh, "手动添加", "Add manually"));
        let kinds = [
            (0, tr(zh, "按键", "Key")),
            (1, tr(zh, "移动光标", "Move cursor")),
            (2, tr(zh, "等待", "Wait")),
        ];
        let at = pos2(rows.x, rows.y + CTRL_H / 2.0);
        if ui.segmented_left("adding", at, &mut s.adding, &kinds, &[Icon::Keyboard, Icon::Cursor, Icon::Clock]) {
            ui.redo();
        }
        // 添加按钮固定在这一行右端，不随下面的内容移动
        let can = s.adding != 0 || (s.key.is_some() && (s.down || s.up));
        let look = if can { Look::Secondary } else { Look::Disabled };
        let mut right = pos2(rows.x + rows.w, at.y);
        let add = ui.button(
            &mut right,
            tr(zh, "添加步骤", "Add step"),
            look,
            Some(Icon::Plus),
        );
        rows.y += CTRL_H + 10.0;

        let mut left = pos2(rows.x, rows.y + CTRL_H / 2.0);
        let slot =
            |x: f32, w: f32| Rect::from_min_size(pos2(x, left.y - CTRL_H / 2.0), vec2(w, CTRL_H));
        match s.adding {
            0 => {
                let r = slot(left.x, 160.0);
                let name = s.key.map(|k| k.display_name()).unwrap_or_default();
                ui.key_picker("step-key", r, &name, &mut s.key);
                left.x = r.max.x + 16.0;
                for (on, t) in [
                    (&mut s.down, tr(zh, "按下", "Down")),
                    (&mut s.up, tr(zh, "松开", "Up")),
                    (&mut s.extended, tr(zh, "扩展键", "Extended")),
                ] {
                    wrap(ui, rows, &mut left, t);
                    let (changed, w) = ui.checkbox(left, on, t);
                    left.x += w + 12.0;
                    if changed {
                        ui.redo();
                    }
                }
            }
            1 => {
                let r = slot(left.x, 136.0);
                if ui.select("step-mode", r, &mut s.mode, modes) {
                    ui.redo();
                }
                left.x = r.max.x + 8.0;
                if s.mode != CursorMoveMode::RelativeShift {
                    let anchors = [
                        CornerAnchor::UpperLeft,
                        CornerAnchor::UpperRight,
                        CornerAnchor::LowerLeft,
                        CornerAnchor::LowerRight,
                    ]
                    .map(|a| (a, anchor_name(a, zh)));
                    let r = slot(left.x, 112.0);
                    ui.select("step-anchor", r, &mut s.anchor, &anchors);
                    left.x = r.max.x + 12.0;
                }
                if left.x + 200.0 > rows.x + rows.w {
                    rows.y += CTRL_H + 8.0;
                    left = pos2(rows.x, left.y + CTRL_H + 8.0);
                }
                ui.labeled_int("X", &mut left, &mut s.x, (-16000, 16000), "");
                ui.labeled_int("Y", &mut left, &mut s.y, (-16000, 16000), "");
            }
            _ => {
                ui.int("step-wait", &mut left, &mut s.wait, (0, 600_000), " ms");
            }
        }
        rows.y += CTRL_H;
        if !add {
            return;
        }
        match (s.adding, s.key) {
            (0, Some(key)) => {
                for (on, pressed) in [(s.down, true), (s.up, false)] {
                    if on {
                        steps.push(SequenceStep::KeyEvent {
                            key,
                            pressed,
                            extended: s.extended,
                        });
                    }
                }
            }
            (0, None) => {}
            (1, _) => steps.push(SequenceStep::CursorMove {
                mode: s.mode,
                anchor: s.anchor,
                x: s.x,
                y: s.y,
            }),
            _ => steps.push(SequenceStep::Delay { ms: s.wait }),
        }
        ui.redo();
    }
}

/// 列表里的一行：单独一步，或同一个键的按下和松开。
struct Tap {
    at: Range<usize>,
    /// 按下和松开合成一行时，中间按住了多久
    held: Option<u32>,
}

fn taps(steps: &[SequenceStep]) -> Vec<Tap> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < steps.len() {
        let up = |j: usize| {
            matches!((&steps[i], steps.get(j)),
                (SequenceStep::KeyEvent { key: a, pressed: true, .. },
                 Some(SequenceStep::KeyEvent { key: b, pressed: false, .. })) if a == b)
        };
        let (len, held) = match steps.get(i + 1) {
            _ if up(i + 1) => (2, Some(0)),
            Some(SequenceStep::Delay { ms }) if up(i + 2) => (3, Some(*ms)),
            _ => (1, None),
        };
        out.push(Tap { at: i..i + len, held });
        i += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_and_release_share_a_row() {
        let key = |k, pressed| SequenceStep::KeyEvent {
            key: crate::keys::InputKey::VirtualKey(k),
            pressed,
            extended: false,
        };
        let wait = |ms| SequenceStep::Delay { ms };
        // Ctrl 按下、敲 C（按住 30）、等 50、Ctrl 松开
        let steps = [key(0xA2, true), key(0x43, true), wait(30), key(0x43, false), wait(50), key(0xA2, false)];
        let got: Vec<_> = taps(&steps).into_iter().map(|t| (t.at, t.held)).collect();
        assert_eq!(got, [(0..1, None), (1..4, Some(30)), (4..5, None), (5..6, None)]);
        assert_eq!(taps(&[key(1, true), key(1, false)])[0].held, Some(0));
        assert_eq!(taps(&[key(1, true), key(2, false)]).len(), 2);
    }
}

fn anchor_name(a: CornerAnchor, zh: bool) -> &'static str {
    match a {
        CornerAnchor::UpperLeft => tr(zh, "左上角", "Top left"),
        CornerAnchor::UpperRight => tr(zh, "右上角", "Top right"),
        CornerAnchor::LowerLeft => tr(zh, "左下角", "Bottom left"),
        CornerAnchor::LowerRight => tr(zh, "右下角", "Bottom right"),
    }
}
