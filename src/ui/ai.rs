//! AI 助手经 MCP 提的要求，在主窗口这边执行。
//!
//! AI 写的动作一律停用，标成待确认；只有用户能打开。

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
use crate::vault;

const MAX_NAME: usize = 100;
const MAX_COOLDOWN_S: u64 = 86_400;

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
            _ => return Err(format!("unknown field \"{k}\"")),
        }
    }
    Ok(())
}

/// 逐步检查，返回提醒。
fn check(n: &ActionNode, cfg: &AppConfig, in_menu: bool) -> Result<Vec<String>, String> {
    let mut notes = validate_action(n, cfg, in_menu || !n.trigger.is_set(), false)
        .map_err(|e| format!("steps[0] or trigger: {e}"))?;
    for (i, s) in n.extra.iter().enumerate() {
        let one = ActionNode {
            kind: s.kind.clone(),
            ..Default::default()
        };
        let more = validate_action(&one, cfg, true, false)
            .map_err(|e| format!("steps[{}]: {e}", i + 1))?;
        notes.extend(more);
    }
    if !in_menu && !n.trigger.is_set() {
        notes.push("No trigger yet: the user has to choose one in Dction.".into());
    }
    // 停用着的不查冲突，这里提前告诉 AI
    let on = ActionNode {
        enabled: true,
        ..n.clone()
    };
    for w in validate_action(&on, cfg, true, false).unwrap_or_default() {
        if !notes.contains(&w) {
            notes.push(w);
        }
    }
    Ok(notes)
}

impl App {
    pub fn ai(&mut self, call: AiCall) -> Result<Value, String> {
        if !self.config.options.allow_ai {
            return Err("AI access is off. Ask the user to turn on \"Let AI assistants build actions\" (允许 AI 助手编排动作) in Dction under Options.".into());
        }
        match call {
            AiCall::Hello => Ok(json!({})),
            AiCall::List => Ok(self.ai_list()),
            AiCall::Get(i) => self.ai_node(i).map(|n| self.ai_show(n)),
            AiCall::Create(v) => self.ai_write(None, &v),
            AiCall::Update(i, v) => self.ai_write(Some(i), &v),
            AiCall::Run(i) => self.ai_run(i),
        }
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
            return Err("the user has a dialog open in Dction; try again in a moment".into());
        }
        self.flush_edits();
        let zh = self.zh();
        let mut next = self.config.clone();
        let (mut n, in_menu) = match target {
            Some(i) => {
                let n = self.ai_node(i)?.clone();
                if n.kind.is_folder() && v.get("steps").is_some() {
                    return Err("this is a menu; its items can only be edited by the user".into());
                }
                (n, node_has_parent(&self.config.active_profile().items, i))
            }
            None => {
                for need in ["name", "steps"] {
                    if v.get(need).is_none() {
                        return Err(format!("{need} is missing"));
                    }
                }
                (
                    ActionNode {
                        id: next.alloc_id(),
                        expanded: true,
                        ..Default::default()
                    },
                    false,
                )
            }
        };
        fill(&mut n, &mut next, v)?;
        n.enabled = false;
        n.draft = true;
        let notes = check(&n, &next, in_menu)?;
        let (i, name) = (n.id, n.name.clone());
        let items = &mut next.active_profile_mut().items;
        match target {
            Some(i) => *find_node_mut(items, i).ok_or("the trigger is gone")? = n,
            None => items.push(n),
        }
        next.check_tree_limits()?;
        next.validate_and_clamp();

        let (cn, en) = match target {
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
            self.actions.search.clear();
            self.actions.filter = Default::default();
            self.actions.app = self.ai_node(i).ok().and_then(|n| self.config.app_of(n));
            self.actions.selected = Some(i);
            self.actions.reveal = true;
        }
        if !self.persist_and_sync() {
            return Err("Dction could not save the change to disk".into());
        }
        self.toast_undo(format!(
            "{what}{}",
            tr(zh, "，看过后再启用", ". Review it, then turn it on")
        ));
        let saved = self.ai_show(self.ai_node(i)?);
        Ok(json!({
            "saved": saved,
            "notes": notes,
            "next": "It is off. Ask the user to review it in Dction and turn it on.",
        }))
    }

    fn ai_run(&mut self, i: u64) -> Result<Value, String> {
        let n = self.ai_node(i)?;
        if !n.enabled {
            return Err("this trigger is off; only the user can turn it on in Dction".into());
        }
        if n.kind.is_folder() {
            return Err("this is a menu; run one of its items".into());
        }
        logs::info("AI", format!("执行“{}”", n.name));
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
