//! 保存前的校验与按键摘要拆分：与界面实现无关，两套界面共用。

use crate::keys::InputKey;
use crate::model::{
    ActionKind, ActionNode, AppConfig, AskHow, ExceptionEntry, ExceptionRule, ExceptionScope,
    KmControlKind, Special, Subject, UserModifier, EXTENDED_CLIPBOARD_SLOTS,
};

/// 启用后鼠标左键会在所有程序里失灵，不能不声不响地生效。
pub fn takes_left_click(n: &ActionNode) -> bool {
    n.trigger.key == Some(InputKey::MouseLeft)
        && n.trigger.modifiers.is_empty()
        && n.trigger.second_press.is_none()
        && !n.trigger.long_press
        && n.condition.scope == ExceptionScope::Everywhere
}

/// 校验动作；Ok(warnings) 中 warnings 非空时需用户确认后保存。
pub fn validate_action(
    node: &ActionNode,
    cfg: &AppConfig,
    in_menu: bool,
    zh: bool,
) -> Result<Vec<String>, String> {
    let err = |zh_msg: &str, en_msg: &str| -> String {
        if zh {
            zh_msg.into()
        } else {
            en_msg.into()
        }
    };
    let mut warnings: Vec<String> = Vec::new();

    // 触发键必填规则：根级动作必填；菜单内子项可选；分隔符不进编辑器。
    if let Some(Special::Typed { text }) = &node.trigger.special {
        if !node.trigger.is_set() {
            return Err(if text.trim().is_empty() {
                err("请填写要识别的缩写。", "Enter the text to watch for.")
            } else {
                err("缩写至少要两个字。", "Use at least two characters.")
            });
        }
    }
    if !in_menu && !node.trigger.is_set() {
        return Err(err(
            "请先定义触发按键或鼠标按钮（根级动作必须有触发键；菜单内子项可不填）。",
            "Define a trigger key or mouse button (required for root actions).",
        ));
    }
    if node.condition.variable.as_ref().is_some_and(|t| !t.is_ready()) {
        return Err(err(
            "生效条件里还没填变量名。",
            "Enter the variable name in the conditions.",
        ));
    }
    if node.trigger.second_press.is_some() && node.trigger.key.is_none() {
        return Err(err(
            "已设置二次按键，但主触发键为空。",
            "Second press is set but the primary trigger is empty.",
        ));
    }
    if node.trigger.long_press {
        if let Some(k) = node.trigger.key {
            if k.is_mouse_wheel() {
                return Err(err(
                    "不能为鼠标滚轮旋转分配长按动作。",
                    "You cannot assign a long press to mouse wheel rotation.",
                ));
            }
            if k.is_standard_modifier() {
                return Err(err(
                    "不能为修饰键 (Alt, Ctrl, Shift, Win) 分配长按动作。",
                    "It is not allowed to assign a long press to modifier keys.",
                ));
            }
        }
        if !(1..=50).contains(&node.trigger.long_press_tacts) {
            return Err(err(
                "长按拍数须在 1~50 之间。",
                "Long press tacts must be within 1..=50.",
            ));
        }
    }
    if node.trigger.second_press.is_some() {
        if let Some(k) = node.trigger.key {
            if k.is_standard_modifier() {
                return Err(err(
                    "不能在修饰键 (Alt, Ctrl, Shift, Win) 之后使用二次按键。",
                    "You cannot use second press after modifier keys.",
                ));
            }
        }
    }

    match &node.kind {
        ActionKind::KeyBlocking { .. } => {
            if node.trigger.second_press.is_some() {
                return Err(err(
                    "不能屏蔽二次按键序列。",
                    "Cannot block a sequence of presses.",
                ));
            }
            if node.trigger.key.is_none() {
                return Err(err(
                    "请先定义需要屏蔽的按键或鼠标按钮。",
                    "The key to be blocked is not defined.",
                ));
            }
        }
        ActionKind::KeyCombination {
            key,
            modifiers,
            direct_global_remap,
            ..
        } => {
            let Some(target) = key else {
                return Err(err(
                    "请定义要模拟按下的目标按键或组合键。",
                    "Define the target key, mouse button or combination.",
                ));
            };
            if *direct_global_remap && node.trigger.key.map_or(false, |k| k.is_mouse_wheel()) {
                return Err(err(
                    "不能为鼠标滚轮旋转设置直接全局替换。",
                    "Cannot define a direct replacement for mouse wheel rotation.",
                ));
            }
            if node.trigger.key == Some(*target) && node.trigger.modifiers == *modifiers {
                warnings.push(err(
                    "目标组合键与触发键完全相同，可能造成按键循环。",
                    "Target combination equals the trigger; this may loop.",
                ));
            }
        }
        ActionKind::KeySequence { steps, .. } => {
            if steps.is_empty() {
                return Err(err(
                    "按键序列为空，请至少添加一个步骤或录制按键。",
                    "Key sequence has not been defined.",
                ));
            }
        }
        ActionKind::TypeText { text } | ActionKind::PasteText { text, .. } => {
            if text.trim().is_empty() {
                return Err(err("文本内容不能为空。", "Text cannot be empty."));
            }
        }
        ActionKind::LaunchProgram { path, .. } => {
            if path.trim().is_empty() {
                return Err(err(
                    "请指定要打开的程序、文件或文件夹路径。",
                    "Please specify the application, file, or folder to launch.",
                ));
            }
        }
        ActionKind::OpenWebPage { url, .. } => {
            let u = url.trim();
            let bare = u
                .strip_prefix("https://")
                .or_else(|| u.strip_prefix("http://"))
                .unwrap_or(u);
            if u.is_empty() || bare.trim().is_empty() {
                return Err(err("请填写要打开的网址。", "Please enter a URL."));
            }
            if !bare.contains('.') && !bare.contains("%km_") && !bare.starts_with("localhost") {
                warnings.push(err(
                    "网址似乎不完整（缺少域名后缀），确认保存吗？",
                    "The URL looks incomplete (no domain suffix). Save anyway?",
                ));
            }
        }
        ActionKind::CreateEmail { to, cc, bcc, .. } => {
            if to.trim().is_empty() {
                return Err(err("请填写收件人邮箱。", "Please enter a recipient."));
            }
            for (label, field) in [("To", to), ("Cc", cc), ("Bcc", bcc)] {
                for addr in field.split([',', ';']) {
                    let addr = addr.trim();
                    if addr.is_empty() || addr.contains("%km_") {
                        continue;
                    }
                    let valid = match addr.split_once('@') {
                        Some((local, domain)) => {
                            !local.is_empty() && domain.contains('.') && !domain.starts_with('.')
                        }
                        None => false,
                    };
                    if !valid {
                        return Err(if zh {
                            format!("{label} 中的邮箱地址“{addr}”格式不正确。")
                        } else {
                            format!("Invalid email address \"{addr}\" in {label}.")
                        });
                    }
                }
            }
        }
        ActionKind::MakeScreenshot {
            save_to_clipboard,
            save_to_file,
            ask_path,
            folder,
            resize_enabled,
            resize_w,
            resize_h,
            ..
        } => {
            if !save_to_clipboard && !save_to_file {
                return Err(err(
                    "截图至少需要一个保存目标（剪贴板或文件）。",
                    "Choose at least one screenshot destination (clipboard or file).",
                ));
            }
            if *save_to_file && !ask_path && folder.trim().is_empty() {
                return Err(err(
                    "已选择保存到文件，请填写保存目录，或开启“执行时询问路径”。",
                    "Enter a folder for screenshot files, or enable ask-path.",
                ));
            }
            if *resize_enabled && (*resize_w < 16 || *resize_h < 16) {
                return Err(err(
                    "缩放尺寸不能小于 16 像素。",
                    "Resize dimensions must be at least 16 px.",
                ));
            }
        }
        ActionKind::RunScript { code, .. } if code.trim().is_empty() => {
            return Err(err("请填写要运行的脚本。", "Enter the script to run."));
        }
        ActionKind::RunScript { .. } | ActionKind::SetVariable { .. }
            if node.kind.is_incomplete() =>
        {
            return Err(err(
                "请填写变量名，不能含有 { } =。",
                "Enter a variable name without { } or =.",
            ));
        }
        ActionKind::If { test } | ActionKind::Check { test, .. } if !test.is_ready() => {
            return Err(match test.subject {
                Subject::Variable => err("请填写变量名。", "Enter a variable name."),
                Subject::Time => err(
                    "时段写成 9:00-18:00 这样，可以跨过零点。",
                    "Write the time span like 9:00-18:00. It may cross midnight.",
                ),
                s if s.needs_target() && !test.target.as_ref().is_some_and(|t| t.is_ready(false)) => err("请选取要判断的控件。", "Pick the control to check."),
                _ => err("请填写要比较的内容。", "Enter a value to compare with."),
            });
        }
        ActionKind::ReadElement { target, .. } if target.is_ready(false) && node.kind.is_incomplete() => {
            return Err(err(
                "请填写变量名，不能含有 { } =。",
                "Enter a variable name without { } or =.",
            ));
        }
        ActionKind::ActivateWindow { .. } if node.kind.is_incomplete() => {
            return Err(err("请选取窗口，或填写程序名。", "Pick a window or enter an app name."));
        }
        ActionKind::WaitFor { what, .. } if what.is_window() && node.kind.is_incomplete() => {
            return Err(err("请选取窗口，或填写程序名。", "Pick a window or enter an app name."));
        }
        ActionKind::Ask { how, .. } if node.kind.is_incomplete() => {
            return Err(match how {
                AskHow::Confirm => err("请填写要显示的问题。", "Enter the question to show."),
                AskHow::Choice => err("请填写可选的项和变量名。", "Enter the options and a variable name."),
                _ => err("请填写名称，不能含有 { } =。", "Enter a name without { } or =."),
            });
        }
        kind if kind.is_on_screen() && kind.is_incomplete() => {
            return Err(err("请选取控件，或填写控件名称。", "Pick a control or enter its name."));
        }
        ActionKind::ExtendedClipboard { slot, .. } => {
            if *slot >= EXTENDED_CLIPBOARD_SLOTS {
                return Err(err(
                    "扩展剪贴板槽位超出范围。",
                    "Clipboard slot out of range.",
                ));
            }
        }
        ActionKind::KeyManagerControl { control } => {
            if let KmControlKind::SelectProfile(name) = control {
                if name.trim().is_empty() || !cfg.profiles.iter().any(|p| p.name == *name) {
                    return Err(err(
                        "请选择一个存在的配置文件。",
                        "Select an existing profile.",
                    ));
                }
            }
        }
        _ => {}
    }

    // 全局左键重映射警告
    if takes_left_click(node)
        && matches!(
            node.kind,
            ActionKind::KeyCombination { .. } | ActionKind::KeyBlocking { .. }
        )
    {
        warnings.push(err(
            "警告：正在全局重映射鼠标左键，可能失去鼠标点击控制！建议在“生效范围”中指定例外程序。",
            "Warning: remapping the left mouse button globally risks losing pointer control.",
        ));
    }

    // 重复触发键冲突（同配置内、启用中、范围重叠）
    let shared = node.trigger.special != Some(Special::External);
    if node.enabled && node.trigger.is_set() && shared {
        let mut stack: Vec<&ActionNode> = cfg.active_profile().items.iter().collect();
        while let Some(other) = stack.pop() {
            for c in &other.children {
                stack.push(c);
            }
            if other.id == node.id || !other.enabled || other.kind.is_separator() {
                continue;
            }
            let same_trigger = other.trigger.key == node.trigger.key
                && other.trigger.modifiers == node.trigger.modifiers
                && other.trigger.second_press == node.trigger.second_press
                && other.trigger.gesture == node.trigger.gesture
                && other.trigger.special == node.trigger.special
                && other.trigger.long_press == node.trigger.long_press;
            if !same_trigger {
                continue;
            }
            let scope_overlap = other.condition.scope == ExceptionScope::Everywhere
                || node.condition.scope == ExceptionScope::Everywhere
                || other.condition.scope == node.condition.scope;
            if scope_overlap {
                warnings.push(if zh {
                    format!(
                        "触发键与已有动作“{}”冲突，两者范围重叠，可能只有一个会生效。",
                        other.name
                    )
                } else {
                    format!(
                        "Trigger conflicts with existing action \"{}\" (overlapping scope).",
                        other.name
                    )
                });
                break;
            }
        }
    }

    Ok(warnings)
}

/// 例外规则校验：条目非空、名称非空且不与其它规则重名、条目不重复。
pub fn validate_exception(
    rule: &ExceptionRule,
    cfg: &AppConfig,
    zh: bool,
) -> Result<(), String> {
    if rule.entries.is_empty() {
        return Err(if zh {
            "例外规则至少需要一个条目（程序、文件夹或窗口标题），空规则不能保存。".into()
        } else {
            "An exception needs at least one entry; empty rules cannot be saved.".into()
        });
    }
    let name = rule.name.trim();
    if name.is_empty() {
        return Err(if zh {
            "例外规则名称不能为空。".into()
        } else {
            "Exception name cannot be empty.".into()
        });
    }
    if cfg
        .exceptions
        .iter()
        .any(|e| e.id != rule.id && e.name.trim().eq_ignore_ascii_case(name))
    {
        return Err(if zh {
            format!("已有同名例外规则“{name}”，请改名。")
        } else {
            format!("An exception named \"{name}\" already exists.")
        });
    }
    for i in 0..rule.entries.len() {
        for j in (i + 1)..rule.entries.len() {
            if entry_eq(&rule.entries[i], &rule.entries[j]) {
                return Err(if zh {
                    "规则中存在重复条目，请删除重复项。".into()
                } else {
                    "The rule contains duplicate entries.".into()
                });
            }
        }
    }
    Ok(())
}

pub fn entry_eq(a: &ExceptionEntry, b: &ExceptionEntry) -> bool {
    match (a, b) {
        (ExceptionEntry::ExePath(x), ExceptionEntry::ExePath(y))
        | (ExceptionEntry::AppFolder(x), ExceptionEntry::AppFolder(y)) => x.eq_ignore_ascii_case(y),
        (ExceptionEntry::WindowTitle(x), ExceptionEntry::WindowTitle(y)) => x == y,
        _ => false,
    }
}

/// 修饰键校验：重复绑定、重名（忽略空槽）。
pub fn validate_modifiers(slots: &[UserModifier], zh: bool) -> Result<(), String> {
    for i in 0..slots.len() {
        for j in (i + 1)..slots.len() {
            if let (Some(a), Some(b)) = (slots[i].key, slots[j].key) {
                if a == b && slots[i].extended == slots[j].extended {
                    return Err(if zh {
                        format!(
                            "槽位 {} 与 {} 绑定了同一个按键（{}），请改掉其一。",
                            i + 1,
                            j + 1,
                            a.display_name()
                        )
                    } else {
                        format!(
                            "Slots {} and {} are both bound to {}.",
                            i + 1,
                            j + 1,
                            a.display_name()
                        )
                    });
                }
            }
            let (na, nb) = (slots[i].name.trim(), slots[j].name.trim());
            if !na.is_empty() && na.eq_ignore_ascii_case(nb) {
                return Err(if zh {
                    format!("槽位 {} 与 {} 名称重复（“{na}”）。", i + 1, j + 1)
                } else {
                    format!("Slots {} and {} share the name \"{na}\".", i + 1, j + 1)
                });
            }
        }
    }
    Ok(())
}

/// 触发键摘要拆分后的片段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyPart {
    Cap(String),
    /// 二次按键的分隔
    Then,
    /// 长按等附注
    Note(String),
}

fn cap_name(raw: &str) -> String {
    raw.strip_suffix(" Button").unwrap_or(raw).to_owned()
}

/// 拆分 `TriggerSpec::display_summary`：`LCtrl + X -> Y [长按 2t]`。
pub fn split_keys(summary: &str) -> Vec<KeyPart> {
    let mut out = Vec::new();
    let (keys, note) = match summary.rfind(" [") {
        Some(i) if summary.ends_with(']') => {
            (&summary[..i], Some(&summary[i + 2..summary.len() - 1]))
        }
        _ => (summary, None),
    };
    for (i, stage) in keys.split(" -> ").enumerate() {
        if i > 0 {
            out.push(KeyPart::Then);
        }
        for k in stage.split(" + ").filter(|k| !k.is_empty()) {
            out.push(KeyPart::Cap(cap_name(k)));
        }
    }
    if let Some(n) = note.filter(|n| !n.is_empty()) {
        // 模型摘要里的 “长按 2t” 换成界面用语
        let text = match (n.strip_prefix("长按 "), n.strip_suffix('t')) {
            (Some(_), Some(n)) => format!("{n} 拍"),
            _ => n.to_owned(),
        };
        out.push(KeyPart::Note(text));
    }
    out
}
