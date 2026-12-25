//! 给 AI 助手看的写法与配置之间的转换。
//!
//! 配置文件里的写法要照顾旧版本，对 AI 来说又绕又容易写错；这里换成平铺的
//! `{"type": "ClickElement", "target": {…}, "delay_ms": 500}`，按键写成 `Ctrl+Shift+T`。
//! 不认识的字段会报错，不会悄悄丢掉。

use serde_json::{json, Map, Value};

use crate::flow::Blocks;
use crate::keys::{is_valid_vk, vk_name, InputKey, ModifierFlags};
use crate::model::{
    ActionKind, ActionNode, ActionStep, TriggerSpec, MAX_EXTRA_STEPS, MAX_STEP_DELAY_MS,
};

// ---------------------------------------------------------------- 按键

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, ' ' | '_'))
        .collect::<String>()
        .to_lowercase()
}

const MOUSE: [(&str, InputKey); 9] = [
    ("MouseLeft", InputKey::MouseLeft),
    ("MouseRight", InputKey::MouseRight),
    ("MouseMiddle", InputKey::MouseMiddle),
    ("MouseX1", InputKey::MouseX1),
    ("MouseX2", InputKey::MouseX2),
    ("MouseWheelUp", InputKey::MouseWheelUp),
    ("MouseWheelDown", InputKey::MouseWheelDown),
    ("MouseWheelLeft", InputKey::MouseWheelLeft),
    ("MouseWheelRight", InputKey::MouseWheelRight),
];

fn key_name(k: InputKey) -> String {
    match (MOUSE.iter().find(|m| m.1 == k), k) {
        (Some(m), _) => m.0.to_owned(),
        (_, InputKey::VirtualKey(vk)) => vk_name(vk),
        _ => String::new(),
    }
}

fn parse_key(name: &str) -> Option<InputKey> {
    let n = squash(name);
    if let Some(m) = MOUSE.iter().find(|m| m.0.to_lowercase() == n) {
        return Some(m.1);
    }
    let vk = match n.as_str() {
        "esc" => 0x1B,
        "return" => 0x0D,
        "del" => 0x2E,
        "ins" => 0x2D,
        "pgup" => 0x21,
        "pgdn" => 0x22,
        "printscreen" => 0x2C,
        "win" => 0x5B,
        "menu" | "apps" => 0x5D,
        "plus" => 0xBB,
        "minus" => 0xBD,
        "comma" => 0xBC,
        "period" => 0xBE,
        "" => return None,
        _ => match n.strip_prefix("vk") {
            Some(hex) if hex.len() == 2 => u16::from_str_radix(hex, 16).ok()?,
            _ => (0x08..=0xFE).find(|vk| squash(&vk_name(*vk)) == n)?,
        },
    };
    is_valid_vk(vk).then_some(InputKey::VirtualKey(vk))
}

/// 主键盘上这些键带扩展标记，小键盘上同名的不带；不写明时按主键盘算。
fn usually_extended(k: InputKey) -> bool {
    let InputKey::VirtualKey(vk) = k else {
        return false;
    };
    matches!(vk, 0x21..=0x28 | 0x2C..=0x2E | 0x5B..=0x5D | 0x6F | 0x90 | 0xA3 | 0xA5 | 0xA6..=0xB7)
}

fn combo_text(k: InputKey, m: &ModifierFlags) -> String {
    let mut out = String::new();
    for (on, name) in [
        (m.l_ctrl, "Ctrl"),
        (m.r_ctrl, "RCtrl"),
        (m.l_alt, "Alt"),
        (m.r_alt, "RAlt"),
        (m.l_shift, "Shift"),
        (m.r_shift, "RShift"),
        (m.l_win, "Win"),
        (m.r_win, "RWin"),
    ] {
        if on {
            out += name;
            out.push('+');
        }
    }
    for i in 0..16 {
        if m.user_mods & (1 << i) != 0 {
            out += &format!("Mod{}+", i + 1);
        }
    }
    out + &key_name(k)
}

fn parse_combo(s: &str) -> Result<(InputKey, ModifierFlags), String> {
    let bad = |what: &str| {
        format!("unknown key \"{what}\" in \"{s}\"; write keys like Ctrl+Shift+T, F5, Enter, Page Up, Numpad 1, MouseX1")
    };
    let mut parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let last = parts.pop().unwrap_or_default();
    // “Ctrl++”最后那个加号就是键
    let last = if last.is_empty() && parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
        "="
    } else {
        last
    };
    let mut m = ModifierFlags::default();
    for p in parts {
        let n = squash(p);
        match n.as_str() {
            "ctrl" | "control" | "lctrl" => m.l_ctrl = true,
            "rctrl" => m.r_ctrl = true,
            "alt" | "lalt" => m.l_alt = true,
            "ralt" => m.r_alt = true,
            "shift" | "lshift" => m.l_shift = true,
            "rshift" => m.r_shift = true,
            "win" | "lwin" => m.l_win = true,
            "rwin" => m.r_win = true,
            _ => {
                let i = n.strip_prefix("mod").and_then(|i| i.parse::<u32>().ok());
                match i {
                    Some(i @ 1..=16) => m.user_mods |= 1 << (i - 1),
                    _ => return Err(bad(p)),
                }
            }
        }
    }
    Ok((parse_key(last).ok_or_else(|| bad(last))?, m))
}

fn to_value(v: impl serde::Serialize) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// 把按键的写法换成配置里的。
fn keys_in(v: &mut Value) -> Result<(), String> {
    match v {
        Value::Array(a) => a.iter_mut().try_for_each(keys_in),
        Value::Object(o) => {
            if let Some(s) = o.remove("keys") {
                let (k, m) = match s {
                    Value::Null => (None, ModifierFlags::default()),
                    Value::String(s) if s.trim().is_empty() => (None, ModifierFlags::default()),
                    Value::String(s) => parse_combo(&s).map(|(k, m)| (Some(k), m))?,
                    _ => return Err("\"keys\" must be text such as Ctrl+Shift+T".into()),
                };
                o.insert("key".into(), to_value(k));
                o.insert("modifiers".into(), to_value(m));
                o.entry("extended")
                    .or_insert(k.is_some_and(usually_extended).into());
            }
            for name in ["key", "button", "second_press"] {
                let Some(Value::String(s)) = o.get(name) else {
                    continue;
                };
                let k = parse_key(s).ok_or_else(|| format!("unknown key \"{s}\""))?;
                o.insert(name.into(), to_value(k));
                if name == "key" {
                    o.entry("extended").or_insert(usually_extended(k).into());
                }
            }
            // 双击修饰键的 `key` 只有四种，不是普通按键
            o.iter_mut()
                .filter(|(k, _)| *k != "DoubleTap")
                .try_for_each(|(_, v)| keys_in(v))
        }
        _ => Ok(()),
    }
}

/// 反过来，换成 AI 看得懂的。
fn keys_out(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(keys_out),
        Value::Object(o) => {
            let key = |v: &Value| serde_json::from_value::<InputKey>(v.clone()).ok();
            let main = o.get("key").and_then(key);
            if o.contains_key("modifiers") && o.contains_key("key") {
                let m = o
                    .remove("modifiers")
                    .and_then(|m| serde_json::from_value(m).ok());
                o.remove("key");
                o.insert(
                    "keys".into(),
                    main.map(|k| combo_text(k, &m.unwrap_or_default())).into(),
                );
            }
            // 和按键平常的样子一致就不必写
            let usual = main.is_some_and(usually_extended);
            if main.is_none() || o.get("extended") == Some(&usual.into()) {
                o.remove("extended");
            }
            for name in ["key", "button", "second_press"] {
                if let Some(k) = o.get(name).and_then(key) {
                    o.insert(name.into(), key_name(k).into());
                }
            }
            o.iter_mut()
                .filter(|(k, _)| *k != "DoubleTap")
                .for_each(|(_, v)| keys_out(v));
        }
        _ => {}
    }
}

/// 写了却没被认出来的字段。
fn stray(given: &Value, kept: &Value, at: &str) -> Option<String> {
    match (given, kept) {
        (Value::Object(g), Value::Object(k)) => g.iter().find_map(|(name, v)| {
            let path = if at.is_empty() {
                name.clone()
            } else {
                format!("{at}.{name}")
            };
            match k.get(name) {
                Some(kept) => stray(v, kept, &path),
                // 空的默认值存的时候会省掉
                None if matches!(v, Value::Null | Value::Bool(false)) || *v == json!([]) => None,
                None => Some(path),
            }
        }),
        (Value::Array(g), Value::Array(k)) => {
            (g.iter().zip(k).enumerate()).find_map(|(i, (g, k))| stray(g, k, &format!("{at}[{i}]")))
        }
        _ => None,
    }
}

fn read<T: serde::de::DeserializeOwned + serde::Serialize>(mut v: Value) -> Result<T, String> {
    keys_in(&mut v)?;
    let out: T = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
    match stray(&v, &to_value(&out), "") {
        Some(f) => Err(format!("unknown field \"{f}\"")),
        None => Ok(out),
    }
}

// ---------------------------------------------------------------- 步骤

fn step_out(kind: &ActionKind, delay_ms: u32, disabled: bool) -> Value {
    let (name, fields) = match to_value(kind) {
        Value::Object(o) => o.into_iter().next().unwrap_or_default(),
        Value::String(s) => (s, Value::Null),
        _ => Default::default(),
    };
    let mut out = Map::new();
    out.insert("type".into(), name.into());
    if let Value::Object(f) = fields {
        out.extend(f);
    }
    if delay_ms > 0 {
        out.insert("delay_ms".into(), delay_ms.into());
    }
    if disabled {
        out.insert("disabled".into(), true.into());
    }
    let mut out = Value::Object(out);
    keys_out(&mut out);
    out
}

fn step_in(v: &Value) -> Result<ActionStep, String> {
    let mut o = v
        .as_object()
        .ok_or("each step must be an object with a \"type\"")?
        .clone();
    let Some(Value::String(name)) = o.remove("type") else {
        return Err("\"type\" is missing".into());
    };
    let delay_ms = match o.remove("delay_ms") {
        None | Some(Value::Null) => 0,
        Some(d) => (d.as_u64())
            .filter(|d| *d <= MAX_STEP_DELAY_MS as u64)
            .ok_or(format!("delay_ms must be 0 to {MAX_STEP_DELAY_MS}"))? as u32,
    };
    let disabled = match o.remove("disabled") {
        None | Some(Value::Null) => false,
        Some(d) => d.as_bool().ok_or("disabled must be true or false")?,
    };
    let plain = matches!(name.as_str(), "Else" | "End" | "MenuSeparator");
    let kind: ActionKind = if plain && o.is_empty() {
        read(name.into())?
    } else {
        read(json!({ name: o }))?
    };
    if kind.is_folder() || kind.is_separator() {
        return Err("menus can only be edited by the user in Dction".into());
    }
    Ok(ActionStep {
        disabled,
        delay_ms,
        kind,
        ..Default::default()
    })
}

/// 整串步骤：第一个是主动作，其余跟在后面。
pub fn steps_in(v: &Value) -> Result<(ActionKind, Vec<ActionStep>), String> {
    let all = v.as_array().ok_or("steps must be a list")?;
    if all.is_empty() || all.len() > MAX_EXTRA_STEPS + 1 {
        return Err(format!("write 1 to {} steps", MAX_EXTRA_STEPS + 1));
    }
    let mut steps = Vec::new();
    for (i, s) in all.iter().enumerate() {
        let s = step_in(s).map_err(|e| format!("steps[{i}]: {e}"))?;
        if i > 0 && matches!(s.kind, ActionKind::KeyBlocking { .. }) {
            return Err(format!(
                "steps[{i}]: KeyBlocking can only be the first step"
            ));
        }
        steps.push(s);
    }
    let kinds: Vec<&ActionKind> = steps.iter().map(|s| &s.kind).collect();
    if Blocks::new(&kinds).loose > 0 {
        return Err("If, Repeat and Group each need a matching {\"type\":\"End\"}; Else belongs inside an If".into());
    }
    let first = steps.remove(0);
    if first.delay_ms > 0 || first.disabled {
        return Err("steps[0]: the first step cannot have delay_ms or disabled".into());
    }
    Ok((first.kind, steps))
}

// ---------------------------------------------------------------- 触发器

pub fn trigger_in(v: &Value) -> Result<TriggerSpec, String> {
    let t: TriggerSpec = read(v.clone()).map_err(|e| format!("trigger: {e}"))?;
    let keyed =
        t.key.is_some() || t.long_press || t.second_press.is_some() || !t.gesture.is_empty();
    if t.special.is_some() && keyed {
        return Err("trigger: use either keys or special, not both".into());
    }
    Ok(t)
}

fn trigger_out(t: &TriggerSpec) -> Value {
    if let Some(s) = &t.special {
        let mut v = json!({ "special": s });
        keys_out(&mut v);
        return v;
    }
    let mut v = to_value(t);
    keys_out(&mut v);
    if let Value::Object(o) = &mut v {
        if !t.long_press {
            o.remove("long_press");
            o.remove("long_press_tacts");
        }
        if t.second_press.is_none() {
            o.remove("second_press");
        }
    }
    v
}

/// 一个触发器的全部内容；`app` 由调用方填。
pub fn node_out(n: &ActionNode) -> Value {
    let mut steps = vec![step_out(&n.kind, 0, false)];
    steps.extend(
        n.extra
            .iter()
            .map(|s| step_out(&s.kind, s.delay_ms, s.disabled)),
    );
    json!({
        "id": n.id,
        "name": n.name,
        "enabled": n.enabled,
        "waiting_for_user": n.draft,
        "trigger": trigger_out(&n.trigger),
        "cooldown_s": n.rest_s,
        "steps": steps,
    })
}

// ---------------------------------------------------------------- 说明

/// 报错里会列出可选的值，借它得到清单，这样永远和代码一致。
fn choices(e: &str) -> Vec<String> {
    match e
        .split_once("unknown variant")
        .and_then(|(_, r)| r.split_once(", expected"))
    {
        Some((_, r)) => r.split('`').skip(1).step_by(2).map(str::to_owned).collect(),
        None => Vec::new(),
    }
}

fn probe(whole: &Value, path: &mut Vec<String>, out: &mut Map<String, Value>) {
    let mut at = whole;
    for p in path.iter() {
        at = &at[p.as_str()];
    }
    if path.len() > 1 {
        let mut v = whole.clone();
        let mut hole = &mut v;
        for p in path.iter() {
            hole = &mut hole[p.as_str()];
        }
        *hole = "?".into();
        if let Err(e) = serde_json::from_value::<ActionKind>(v) {
            let all = choices(&e.to_string());
            if !all.is_empty() {
                out.insert(path[1..].join("."), all.into());
            }
        }
    }
    if let Value::Object(o) = at {
        for k in o.keys().filter(|k| *k != "key" && *k != "modifiers") {
            path.push(k.clone());
            probe(whole, path, out);
            path.pop();
        }
    }
}

const TARGET: &str = "A target names a control in a window. app = exe file name, title = part of the window title; leave both empty for the current window. by: Control (name / id / role / near), Text (text seen on screen, found by OCR) or Point (x, y from the window's corner at 100% scale). Copy targets from list_controls instead of guessing. near = text beside a control that has no name. Prefer name and near over nth.";

const TEXT: &str = "Text fields accept tokens: %km_var{name} = variable, parameter or an earlier Ask answer; %km_cbtext = clipboard; %km_seltext = selected text; %km_YYYY %km_MM %km_DD %km_hh %km_mm %km_ss = date and time. %km_secret{name} = a saved secret or a Secret answer, only in TypeText.text and FillElement.text. Never put passwords, card numbers or codes in a step: use %km_secret{name} and tell the user which name to save on the Secrets page, or use Ask with how=Secret.";

const FLOW: &str = "Steps run top to bottom. If / Repeat / Group open a block that must be closed by {\"type\":\"End\"}; an If may contain one {\"type\":\"Else\"}. Any step after the first may have delay_ms (wait before it). If a step cannot be done, everything after it is skipped unless go_on is true. Between actions in another program use WaitFor (what=Ready) rather than fixed delays, and Check before anything that cannot be undone, such as submitting or paying. Put related steps in a Group with a short name.";

pub const TRIGGER: &str = "One of: {\"keys\":\"Ctrl+Alt+T\"}, optionally with \"long_press\":true, \"second_press\":\"K\", or (mouse buttons only) \"gesture\":[\"Down\",\"Right\"]; or {\"special\":…} with \"External\" (only run_trigger or the command line), {\"DoubleTap\":{\"key\":\"Ctrl\",\"side\":\"Any\"}}, {\"Typed\":{\"text\":\"abbreviation\"}}, {\"Corner\":{\"at\":\"UpperLeft\",\"wait_ms\":300}}, {\"HoldWheel\":{\"button\":\"MouseRight\",\"up\":true}} or {\"Touch\":{\"fingers\":3,\"motion\":\"Tap\"}}. Ctrl, Alt, Shift and Win mean the left key; write RCtrl and so on for the right one.";

/// 每种步骤的说明；`tests` 保证里面的例子真的能用。
const EXAMPLES: &[(usize, &str)] = &[
    (1, r#"{"type":"KeyCombination","keys":"Ctrl+S"}"#),
    (
        3,
        r#"{"type":"KeySequence","steps":[{"KeyEvent":{"key":"A","pressed":true}},{"KeyEvent":{"key":"A","pressed":false}},{"Delay":{"ms":100}}]}"#,
    ),
    (
        10,
        r#"{"type":"SystemCommand","command":{"ActiveWindow":{"op":{"Place":"LeftHalf"}}}}"#,
    ),
    (
        15,
        r#"{"type":"If","test":{"subject":"Running","op":"Eq","value":"chrome.exe"}}"#,
    ),
    (
        22,
        r#"{"type":"WaitFor","what":"Ready","target":{"app":"notepad.exe","name":"Save","role":50000},"limit_s":10}"#,
    ),
    (
        24,
        r#"{"type":"Ask","how":"Choice","message":"Which one?","options":"A\nB","var":"answer"}"#,
    ),
];

/// 所有步骤的写法。
pub fn catalog() -> Value {
    let mut steps = Vec::new();
    for i in (0..ActionKind::COUNT).filter(|i| *i != 0) {
        let kind = ActionKind::default_for_index(i);
        if kind.is_separator() {
            continue;
        }
        let whole = to_value(&kind);
        let mut one = Map::new();
        one.insert("what".into(), crate::ui::kind_note(i).into());
        one.insert("default".into(), step_out(&kind, 0, false));
        if let Some(name) = whole.as_object().and_then(|o| o.keys().next()) {
            let mut all = Map::new();
            probe(&whole, &mut vec![name.clone()], &mut all);
            if !all.is_empty() {
                one.insert("choices".into(), all.into());
            }
        }
        if let Some((_, e)) = EXAMPLES.iter().find(|e| e.0 == i) {
            one.insert(
                "example".into(),
                serde_json::from_str(e).unwrap_or_default(),
            );
        }
        steps.push(Value::Object(one));
    }
    json!({ "flow": FLOW, "text": TEXT, "targets": TARGET, "triggers": TRIGGER, "steps": steps })
}

// ---------------------------------------------------------------- 流程文件

/// 流程文件开头 `dction` 一项的值；写法有不兼容的改动时加一。
pub const FILE_VERSION: u64 = 1;

/// 给 AI 看的例子；`tests` 保证它真的能导入。
pub const FILE_EXAMPLE: &str = r#"{
  "dction": 1,
  "flows": [
    {
      "name": "Save and stamp",
      "trigger": { "keys": "Ctrl+Alt+S" },
      "app": "notepad.exe",
      "steps": [
        { "type": "KeyCombination", "keys": "Ctrl+S" },
        { "type": "TypeText", "text": "%km_YYYY-%km_MM-%km_DD", "delay_ms": 200 }
      ]
    }
  ]
}"#;

const FILE: &str = "Dction is a Windows automation app: a trigger (hotkey, mouse gesture, ...) runs a list of steps. Write what the user asks for as one Dction flow file: plain JSON in UTF-8, saved with the extension .dction. The user imports it in Dction under Options, Updates and backup, Import, Flow file. Imported flows are added to what is already there and stay off until the user turns them on.

Each entry of \"flows\" takes:
- name (required): short, in the user's language.
- steps (required): list of steps, see the reference below.
- trigger: see \"triggers\" below. Leave it out to let the user choose one.
- app: only work while this program is in front, e.g. chrome.exe. Leave it out for every program.
- cooldown_s: ignore repeats for this many seconds after a run.
Any other field is an error, and one mistake rejects the whole file. If the user pastes an error from Dction, fix it and give them the whole file again.

You cannot see the user's screen from here, so there is no list_controls or list_windows. Ask for the program, window title and button names you need instead of guessing them.";

/// 一份能直接发给任何 AI 的说明，让它写出流程文件。
pub fn file_guide() -> String {
    format!(
        "{FILE}\n\nExample:\n{FILE_EXAMPLE}\n\nReference:\n{}\n",
        catalog()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_read_back_the_same() {
        for (given, shown) in [
            ("Ctrl+Shift+T", "Ctrl+Shift+T"),
            ("control + rshift + page up", "Ctrl+RShift+Page Up"),
            ("Ctrl++", "Ctrl+="),
            ("win", "LWin"),
            ("Win+E", "Win+E"),
            ("Mod2+numpad 5", "Mod2+Numpad 5"),
            ("mousex1", "MouseX1"),
            ("F13", "F13"),
        ] {
            let (k, m) = parse_combo(given).unwrap();
            assert_eq!(combo_text(k, &m), shown);
            assert_eq!(parse_combo(shown).unwrap(), (k, m), "{shown}");
        }
        for bad in ["", "Ctrl+", "Hyper+A", "Ctrl+Nope", "Mod17+A", "VK_01"] {
            assert!(parse_combo(bad).is_err(), "{bad}");
        }
        // 每个键的名字都能认回来
        for vk in 0x08..=0xFEu16 {
            let k = InputKey::VirtualKey(vk);
            assert_eq!(parse_key(&key_name(k)), Some(k), "{vk:02X} {}", key_name(k));
        }
    }

    #[test]
    fn arrow_keys_mean_the_main_keyboard() {
        let t = trigger_in(&json!({ "keys": "Ctrl+Left" })).unwrap();
        assert!(t.extended);
        assert_eq!(trigger_out(&t), json!({ "keys": "Ctrl+Left" }));
        let t = trigger_in(&json!({ "keys": "Left", "extended": false })).unwrap();
        assert!(!t.extended, "小键盘上的");
        assert_eq!(trigger_out(&t)["extended"], false);
    }

    #[test]
    fn every_kind_survives_the_round_trip() {
        for i in 1..ActionKind::COUNT {
            let kind = ActionKind::default_for_index(i);
            if kind.is_separator() {
                continue;
            }
            let v = step_out(&kind, 250, true);
            let s = step_in(&v).unwrap_or_else(|e| panic!("{v}: {e}"));
            assert_eq!((s.kind, s.delay_ms, s.disabled), (kind, 250, true));
        }
    }

    #[test]
    fn triggers_survive_the_round_trip() {
        for v in [
            json!({ "keys": "Ctrl+Alt+T" }),
            json!({ "keys": "MouseRight", "gesture": ["Down", "Right"] }),
            json!({ "keys": "Ctrl+K", "second_press": "S" }),
            json!({ "special": "External" }),
            json!({ "special": { "DoubleTap": { "key": "Ctrl", "side": "Any" } } }),
            json!({ "special": { "Typed": { "text": "addr" } } }),
            json!({ "special": { "HoldWheel": { "button": "MouseRight", "up": true } } }),
            json!({ "special": { "Corner": { "at": "UpperLeft", "wait_ms": 300 } } }),
            json!({ "special": { "Touch": { "fingers": 3, "motion": "Tap" } } }),
        ] {
            let t = trigger_in(&v).unwrap_or_else(|e| panic!("{v}: {e}"));
            assert_eq!(trigger_out(&t), v);
        }
        assert!(trigger_in(&json!({ "keys": "A", "special": "External" })).is_err());
    }

    #[test]
    fn mistakes_are_named_instead_of_dropped() {
        let e = |v: Value| steps_in(&v).unwrap_err();
        assert!(e(json!([{ "type": "TypeText", "txt": "a" }])).contains("TypeText.txt"));
        let nested = json!([{ "type": "ClickElement", "target": { "label": "OK" } }]);
        assert!(e(nested).contains("target.label"));
        assert!(
            e(json!([{ "type": "Clik" }])).contains("ClickElement"),
            "要列出能用的种类"
        );
        assert!(e(json!([{ "type": "Repeat", "times": 2 }])).contains("End"));
        assert!(e(json!([{ "type": "PopupMenu" }])).contains("menus"));
        assert!(e(json!([])).contains("1 to"));
        assert!(
            e(json!([{ "type": "TypeText", "text": "a", "delay_ms": 5 }])).contains("first step")
        );
        let late = json!([{ "type": "TypeText", "text": "a" }, { "type": "KeyBlocking" }]);
        assert!(e(late).contains("steps[1]"));
    }

    #[test]
    fn the_guide_matches_the_code() {
        let c = catalog();
        let steps = c["steps"].as_array().unwrap();
        assert_eq!(steps.len(), ActionKind::COUNT - 1, "除了弹出菜单都有");
        let one = |t: &str| steps.iter().find(|s| s["default"]["type"] == t).unwrap();
        assert_eq!(
            one("ClickElement")["choices"]["how"],
            json!(["Click", "Double", "Right"])
        );
        let subjects = one("If")["choices"]["test.subject"]
            .as_array()
            .unwrap()
            .len();
        assert_eq!(subjects, crate::model::Subject::ALL.len());
        for (_, e) in EXAMPLES {
            step_in(&serde_json::from_str(e).unwrap()).unwrap_or_else(|x| panic!("{e}: {x}"));
        }
        for s in steps {
            assert!(
                !s["what"].as_str().unwrap().is_empty() || s["default"]["type"] == "End",
                "{s}"
            );
        }
        for t in TEXT.split_whitespace().filter(|t| t.starts_with("%km_")) {
            let t = t.trim_end_matches([';', ',']);
            assert!(t.contains('{') || crate::templates::known(t), "{t}");
        }
    }
}
