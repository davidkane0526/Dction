//! AI 助手经 MCP 提的要求，在主窗口这边执行。
//!
//! AI 写的动作一律停用，标成待确认，由用户打开；用户给了完全权限时它能自己启用、执行和删除。
//! AI 写成文件（`.dction`）的流程也在这里加进来，同样停用。

use serde_json::{json, Value};

use super::app::App;
use super::tr;
use super::tree::{find_node, find_node_mut, node_has_parent};
use super::validate::validate_action;
use crate::flow::same_app;
use crate::logs;
use crate::model::{
    ActionNode, AppConfig, ExceptionEntry, ExceptionMode, ExceptionRule, ExceptionScope,
};
use crate::remote::{AiCall, Call, Reply, Request};
use crate::storage;
use crate::vault;

const MAX_NAME: usize = 100;
const MAX_COOLDOWN_S: u64 = 86_400;
const NEED_FULL: &str = "this needs full access. Only the user can grant it: \"Full access\" (完全权限) in Dction under Options, AI and links.";
const BUSY: &str = "the user has a dialog open in Dction; try again in a moment";

/// 这个程序专用的例外规则，没有就建一条。
fn rule_for(cfg: &mut AppConfig, app: &str) -> u64 {
    let only = |r: &&ExceptionRule| {
        r.mode == ExceptionMode::OnlyIn
            && matches!(&r.entries[..], [ExceptionEntry::ExePath(p)] if same_app(p, app))
    };
    if let Some(r) = cfg.exceptions.iter().find(only) {
        return r.id;
    }
    let mut r = ExceptionRule {
        id: cfg.alloc_id(),
        entries: vec![ExceptionEntry::ExePath(app.to_owned())],
        ..Default::default()
    };
    r.name = r.compute_auto_name();
    let id = r.id;
    cfg.exceptions.push(r);
    id
}

/// 把 AI 写的内容填进节点，没写的不动。
fn fill(n: &mut ActionNode, cfg: &mut AppConfig, v: &Value) -> Result<(), String> {
    let o = v.as_object().ok_or("arguments must be an object")?;
    for (k, v) in o {
        match k.as_str() {
            "name" => {
                let name = v.as_str().unwrap_or_default().trim();
                if name.is_empty()
                    || name.chars().count() > MAX_NAME
                    || name.contains(char::is_control)
                {
                    return Err(format!(
                        "name must be 1 to {MAX_NAME} characters on one line"
                    ));
                }
                n.name = name.to_owned();
                n.auto_name = false;
            }
            "trigger" if v.is_null() => {}
            "trigger" => n.trigger = crate::ai::trigger_in(v)?,
            "steps" => (n.kind, n.extra) = crate::ai::steps_in(v)?,
            "cooldown_s" => {
                let s = v.as_u64().filter(|s| *s <= MAX_COOLDOWN_S);
                n.rest_s = s.ok_or(format!("cooldown_s must be 0 to {MAX_COOLDOWN_S}"))? as u32;
            }
            "app" => {
                let app = v.as_str().ok_or("app must be text")?.trim();
                n.condition.scope = if app.is_empty() {
                    ExceptionScope::Everywhere
                } else if app.contains(['*', '?', '"', '<', '>', '|'])
                    || !app.to_lowercase().ends_with(".exe")
                {
                    return Err("app must be an exe file name such as chrome.exe".into());
                } else {
                    ExceptionScope::Exception(rule_for(cfg, app))
                };
            }
            // 由调用的一方处理
            "enabled" => {}
            _ => return Err(format!("unknown field \"{k}\"")),
        }
    }
    Ok(())
}

/// 一个新触发器，内容照 AI 写的填。
fn new_node(cfg: &mut AppConfig, v: &Value) -> Result<ActionNode, String> {
    for need in ["name", "steps"] {
        if v.get(need).is_none() {
            return Err(format!("{need} is missing"));
        }
    }
    let mut n = ActionNode {
        id: cfg.alloc_id(),
        expanded: true,
        ..Default::default()
    };
    fill(&mut n, cfg, v)?;
    Ok(n)
}

/// 逐步检查，返回提醒。
fn check(n: &ActionNode, cfg: &AppConfig, in_menu: bool, zh: bool) -> Result<Vec<String>, String> {
    let mut notes = validate_action(n, cfg, in_menu || !n.trigger.is_set(), zh)
        .map_err(|e| format!("steps[0] or trigger: {e}"))?;
    for (i, s) in n.extra.iter().enumerate() {
        let one = ActionNode {
            kind: s.kind.clone(),
            ..Default::default()
        };
        let more = validate_action(&one, cfg, true, zh)
            .map_err(|e| format!("steps[{}]: {e}", i + 1))?;
        notes.extend(more);
    }
    if !in_menu && !n.trigger.is_set() {
        let t = tr(
            zh,
            "还没有触发方式，要自己选一个。",
            "No trigger yet: the user has to choose one in Dction.",
        );
        notes.push(t.into());
    }
    // 停用着的不查冲突，这里提前告诉 AI
    let on = ActionNode {
        enabled: true,
        ..n.clone()
    };
    for w in validate_action(&on, cfg, true, zh).unwrap_or_default() {
        if !notes.contains(&w) {
            notes.push(w);
        }
    }
    Ok(notes)
}

/// 从流程文件里加进来的。
pub struct Added {
    /// 第一个的编号，导入后选中它。
    pub first: u64,
    pub count: usize,
    /// 逐个列出名称和提醒。
    pub report: String,
    pub has_notes: bool,
}

/// 把流程文件里的触发器加到当前配置，一律停用、等用户确认。
/// 有一处写错就整个不导入，`cfg` 不变。
pub fn add_flows(cfg: &mut AppConfig, bytes: &[u8], zh: bool) -> Result<Added, String> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    storage::check_json_nesting(bytes)?;
    let file: Value = serde_json::from_slice(bytes).map_err(|e| {
        let t = tr(zh, "不是有效的 JSON", "not valid JSON");
        format!("{t}: {e}")
    })?;
    let bad = || {
        tr(
            zh,
            "这不是 Dction 流程文件，开头应该有 \"dction\": 1 和 \"flows\"。",
            "this is not a Dction flow file; it needs \"dction\": 1 and \"flows\".",
        )
        .to_owned()
    };
    let top = file.as_object().ok_or_else(bad)?;
    match top.get("dction").and_then(Value::as_u64) {
        Some(crate::ai::FILE_VERSION) => {}
        Some(v) if v > crate::ai::FILE_VERSION => {
            let t = tr(
                zh,
                "这个流程文件要用更新版本的 Dction 打开。",
                "this flow file needs a newer version of Dction.",
            );
            return Err(t.into());
        }
        _ => return Err(bad()),
    }
    if let Some(k) = top.keys().find(|k| !matches!(k.as_str(), "dction" | "flows")) {
        return Err(format!("unknown field \"{k}\""));
    }
    let flows = top.get("flows").and_then(Value::as_array).ok_or_else(bad)?;
    if flows.is_empty() {
        return Err(tr(zh, "文件里没有流程。", "the file has no flows.").into());
    }

    let mut next = cfg.clone();
    let (mut first, mut lines, mut has_notes) = (None, Vec::new(), false);
    for (i, v) in flows.iter().enumerate() {
        let at = |e| format!("flows[{i}]: {e}");
        if v.get("enabled").is_some() {
            return Err(at("unknown field \"enabled\"".into()));
        }
        let mut n = new_node(&mut next, v).map_err(at)?;
        n.enabled = false;
        n.draft = true;
        let notes = check(&n, &next, false, zh).map_err(at)?;
        has_notes |= !notes.is_empty();
        lines.push(format!("- {}", n.name));
        lines.extend(notes.iter().map(|t| format!("    {t}")));
        first.get_or_insert(n.id);
        next.active_profile_mut().items.push(n);
    }
    next.check_tree_limits()?;
    next.validate_and_clamp();
    *cfg = next;
    Ok(Added {
        first: first.unwrap_or_default(),
        count: flows.len(),
        report: lines.join("\n"),
        has_notes,
    })
}

impl App {
    /// 在动作页里选中刚加进来的触发器，并让它看得见。
    pub(super) fn reveal_new(&mut self, i: u64) {
        self.actions.search.clear();
        self.actions.filter = Default::default();
        self.actions.app = self.ai_node(i).ok().and_then(|n| self.config.app_of(n));
        self.actions.selected = Some(i);
        self.actions.reveal = true;
    }

    pub fn ai(&mut self, call: AiCall) -> Result<Value, String> {
        if !self.config.options.allow_ai {
            return Err("AI access is off. Ask the user to turn on \"Let AI assistants build actions\" (允许 AI 助手编排动作) in Dction under Options.".into());
        }
        match call {
            AiCall::Hello => Ok(json!({ "full": self.ai_full() })),
            AiCall::List => Ok(self.ai_list()),
            AiCall::Get(i) => self.ai_node(i).map(|n| self.ai_show(n)),
            AiCall::Create(v) => self.ai_write(None, &v),
            AiCall::Update(i, v) => self.ai_write(Some(i), &v),
            AiCall::Run(i) => self.ai_run(i),
            AiCall::Enable(..) | AiCall::Delete(_) if !self.ai_full() => Err(NEED_FULL.into()),
            AiCall::Enable(i, on) => self.ai_write(Some(i), &json!({ "enabled": on })),
            AiCall::Delete(i) => self.ai_delete(i),
        }
    }

    fn ai_full(&self) -> bool {
        self.config.options.allow_ai && self.config.options.ai_full
    }

    fn ai_delete(&mut self, i: u64) -> Result<Value, String> {
        if self.modal() || self.capturing() {
            return Err(BUSY.into());
        }
        let n = self.ai_node(i)?;
        let (name, inside) = (n.name.clone(), n.children.len());
        self.flush_edits();
        logs::info("AI", format!("删除“{name}”"));
        self.delete_node(i);
        Ok(json!({ "deleted": name, "menu_items_deleted": inside, "next": "The user can undo this in Dction." }))
    }

    fn ai_node(&self, i: u64) -> Result<&ActionNode, String> {
        find_node(&self.config.active_profile().items, i)
            .filter(|n| !n.kind.is_separator())
            .ok_or_else(|| {
                format!("there is no trigger {i} in the active profile; see list_triggers")
            })
    }

    fn ai_show(&self, n: &ActionNode) -> Value {
        let mut v = crate::ai::node_out(n);
        v["app"] = self.config.exception_name(&n.condition.scope, false).into();
        if n.kind.is_folder() {
            v["menu_items"] = n
                .children
                .iter()
                .map(|c| json!({ "id": c.id, "name": c.name }))
                .collect();
        }
        v
    }

    fn ai_list(&self) -> Value {
        let mods = self.config.user_mod_names();
        let mut out = Vec::new();
        let mut stack: Vec<(&ActionNode, Option<u64>)> = self
            .config
            .active_profile()
            .items
            .iter()
            .rev()
            .map(|n| (n, None))
            .collect();
        while let Some((n, menu)) = stack.pop() {
            stack.extend(n.children.iter().rev().map(|c| (c, Some(n.id))));
            if n.kind.is_separator() {
                continue;
            }
            let trigger = match (&n.trigger.special, n.trigger.is_set()) {
                (Some(s), _) => s.summary(false),
                (_, true) => n.trigger.display_summary(&mods),
                _ => String::new(),
            };
            let mut v = json!({
                "id": n.id,
                "name": n.name,
                "enabled": n.enabled,
                "trigger": trigger,
                "app": self.config.exception_name(&n.condition.scope, false),
                "steps": n.extra.len() + 1,
            });
            if n.draft {
                v["waiting_for_user"] = true.into();
            }
            if let Some(m) = menu {
                v["in_menu"] = m.into();
            }
            out.push(v);
        }
        let names = |all: Vec<&str>| all.into_iter().map(Value::from).collect::<Value>();
        let secrets = vault::entries();
        json!({
            "triggers": out,
            "paused": self.config.paused,
            "profile": self.config.active_profile().name,
            "profiles": names(self.config.profiles.iter().map(|p| p.name.as_str()).collect()),
            "parameters": names(self.config.params.iter().map(|p| p.name.as_str()).collect()),
            "secrets": names(secrets.iter().map(|e| e.name.as_str()).collect()),
        })
    }

    fn ai_write(&mut self, target: Option<u64>, v: &Value) -> Result<Value, String> {
        if self.modal() || self.capturing() {
            return Err(BUSY.into());
        }
        let full = self.ai_full();
        let wanted = match v.get("enabled") {
            None => None,
            Some(_) if !full => return Err(NEED_FULL.into()),
            Some(on) => Some(on.as_bool().ok_or("enabled must be true or false")?),
        };
        self.flush_edits();
        let zh = self.zh();
        let mut next = self.config.clone();
        let (mut n, in_menu) = match target {
            Some(i) => {
                let mut n = self.ai_node(i)?.clone();
                if n.kind.is_folder() && v.get("steps").is_some() {
                    return Err("this is a menu; its items can only be edited by the user".into());
                }
                fill(&mut n, &mut next, v)?;
                (n, node_has_parent(&self.config.active_profile().items, i))
            }
            None => (new_node(&mut next, v)?, false),
        };
        // 有完全权限时，改动开着的触发器不会把它关掉
        n.enabled = wanted.unwrap_or(full && target.is_some() && n.enabled);
        n.draft = !n.enabled && (wanted.is_none() || n.draft);
        let notes = check(&n, &next, in_menu, false)?;
        let (i, name, on) = (n.id, n.name.clone(), n.enabled);
        let items = &mut next.active_profile_mut().items;
        match target {
            Some(i) => *find_node_mut(items, i).ok_or("the trigger is gone")? = n,
            None => items.push(n),
        }
        next.check_tree_limits()?;
        next.validate_and_clamp();

        let (cn, en) = match target {
            Some(_) if v.as_object().is_some_and(|o| o.len() == 1) && wanted.is_some() => match on {
                true => ("AI 启用了", "AI turned on"),
                false => ("AI 停用了", "AI turned off"),
            },
            Some(_) => ("AI 改了", "AI changed"),
            None => ("AI 新建了", "AI added"),
        };
        let what = if zh {
            format!("{cn}“{name}”")
        } else {
            format!("{en} \"{name}\"")
        };
        logs::info("AI", what.clone());
        self.push_undo(what.clone());
        self.config = next;
        if target.is_none() && self.page == super::state::Page::Actions {
            self.reveal_new(i);
        }
        if !self.persist_and_sync() {
            return Err("Dction could not save the change to disk".into());
        }
        let draft = self.ai_node(i).is_ok_and(|n| n.draft);
        let more = match draft {
            true => tr(zh, "，看过后再启用", ". Review it, then turn it on"),
            false => "",
        };
        self.toast_undo(format!("{what}{more}"));
        let saved = self.ai_show(self.ai_node(i)?);
        Ok(json!({
            "saved": saved,
            "notes": notes,
            "next": match (on, full) {
                (true, _) => "It is on.",
                (_, true) => "It is off. Turn it on with set_trigger_enabled when it is ready.",
                _ => "It is off. Ask the user to review it in Dction and turn it on.",
            },
        }))
    }

    fn ai_run(&mut self, i: u64) -> Result<Value, String> {
        let n = self.ai_node(i)?;
        if n.kind.is_folder() {
            return Err("this is a menu; run one of its items".into());
        }
        if !n.enabled && !self.ai_full() {
            return Err("this trigger is off; only the user can turn it on in Dction".into());
        }
        logs::info("AI", format!("执行“{}”", n.name));
        if !n.enabled {
            // 和用户自己点“试一下”一样，不必先启用
            return match self.engine.run_by_hand(n.clone()) {
                true => Ok(json!({ "started": true })),
                false => Err("it is already running".into()),
            };
        }
        let r = Request {
            call: Call::Run(format!("#{i}")),
            web: false,
        };
        match self.engine.call(&r) {
            Reply::Done => Ok(json!({ "started": true })),
            r => Err(r.message().into()),
        }
    }
}
