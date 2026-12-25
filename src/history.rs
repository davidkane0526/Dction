//! 配置的版本历史，存在配置目录的 `history` 文件夹里。
//!
//! 改动之前的样子每隔几分钟记一份；也可以随时存一份带名字的。
//! 扩展剪贴板的内容和全局选项不在里面，恢复时保持现在的样子。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, NaiveDateTime, TimeDelta, TimeZone};
use serde::{Deserialize, Serialize};

use crate::logs;
use crate::model::{ActionNode, AppConfig, AppOptions};
use crate::storage::{check_json_nesting, read_capped, read_json, write_atomic};

/// 自动记的最多这么多份，隔这么久才记下一份。
const MAX_AUTO: usize = 60;
const MAX_KEPT: usize = 100;
const GAP: TimeDelta = TimeDelta::minutes(5);
const STAMP: &str = "%Y%m%d-%H%M%S-%3f";
/// 用户自己存的，文件名带这个尾巴，不会被自动清掉。
const KEPT: &str = "-kept";

#[derive(Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    note: String,
    config: AppConfig,
}

#[derive(Debug, Clone)]
pub struct Version {
    pub at: DateTime<Local>,
    pub note: String,
    pub kept: bool,
    pub config: AppConfig,
    file: PathBuf,
}

#[cfg(test)]
impl Version {
    pub fn fake(at: DateTime<Local>, note: &str, config: AppConfig) -> Self {
        Self {
            at,
            note: note.into(),
            kept: !note.is_empty(),
            config,
            file: PathBuf::new(),
        }
    }
}

fn folder(dir: &Path) -> PathBuf {
    dir.join("history")
}

fn parse_name(file: &Path) -> Option<(DateTime<Local>, bool)> {
    let name = file.file_name()?.to_str()?.strip_suffix(".json")?;
    let (stamp, kept) = match name.strip_suffix(KEPT) {
        Some(s) => (s, true),
        None => (name, false),
    };
    let at = NaiveDateTime::parse_from_str(stamp, STAMP).ok()?;
    Some((Local.from_local_datetime(&at).earliest()?, kept))
}

/// 新的在前。
fn files(dir: &Path) -> Vec<(DateTime<Local>, bool, PathBuf)> {
    let Ok(all) = fs::read_dir(folder(dir)) else {
        return Vec::new();
    };
    let one = |e: fs::DirEntry| {
        let file = e.path();
        parse_name(&file).map(|(at, kept)| (at, kept, file))
    };
    let mut v: Vec<_> = all.flatten().filter_map(one).collect();
    v.sort_by(|a, b| b.2.cmp(&a.2));
    v
}

/// 只留版本里管的内容，展开、收起、暂停这些不算改动。
fn essence(cfg: &AppConfig) -> AppConfig {
    let mut c = cfg.clone();
    c.extended_clipboard.clear();
    c.options = AppOptions::default();
    (c.paused, c.active_profile_idx, c.next_id) = (false, 0, 0);
    c.language = Default::default();
    for n in c.profiles.iter_mut().flat_map(|p| &mut p.items) {
        n.each_mut(&mut |n| {
            (n.expanded, n.folded) = (false, false);
            n.extra.iter_mut().for_each(|s| s.folded = false);
        });
    }
    c
}

pub fn same(a: &AppConfig, b: &AppConfig) -> bool {
    text(&essence(a)) == text(&essence(b))
}

fn write(
    dir: &Path,
    at: DateTime<Local>,
    cfg: &AppConfig,
    note: Option<&str>,
) -> Result<(), String> {
    let to = folder(dir);
    fs::create_dir_all(&to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut config = cfg.clone();
    config.extended_clipboard.clear();
    let saved = Saved {
        note: note.unwrap_or_default().to_owned(),
        config,
    };
    let json = serde_json::to_value(&saved).and_then(|v| serde_json::to_vec(&v)).map_err(|e| e.to_string())?;
    let tail = if note.is_some() { KEPT } else { "" };
    let file = to.join(format!("{}{tail}.json", at.format(STAMP)));
    write_atomic(&file, &json)
}

/// 保存新配置时调用：内容真的变了、离上次又有一会儿，就把改动前的记下来。
/// 记不下来不影响保存。
pub fn before_change(dir: &Path, old: &AppConfig, new: &AppConfig) {
    let now = Local::now();
    let recent = files(dir).into_iter().find(|f| !f.1).map(|f| f.0);
    // 时钟往回拨过时也照记
    if recent.is_some_and(|t| t <= now && now - t < GAP) || same(old, new) {
        return;
    }
    record(dir, now, old);
}

fn record(dir: &Path, at: DateTime<Local>, cfg: &AppConfig) {
    let newest = files(dir).first().and_then(|f| read(&f.2).ok());
    if newest.is_some_and(|s| same(&s.config, cfg)) {
        return;
    }
    if let Err(e) = write(dir, at, cfg, None) {
        return logs::warn("历史", format!("没能记下这个版本：{e}"));
    }
    for (_, _, f) in files(dir).into_iter().filter(|f| !f.1).skip(MAX_AUTO) {
        let _ = fs::remove_file(f);
    }
}

/// 恢复旧版本之前，先把现在的记下来。
pub fn before_restore(dir: &Path, now: &AppConfig) {
    record(dir, Local::now(), now);
}

/// 用户自己存一份。
pub fn keep(dir: &Path, cfg: &AppConfig, note: &str) -> Result<(), String> {
    if files(dir).iter().filter(|f| f.1).count() >= MAX_KEPT {
        return Err(crate::flow::say(
            "自己存的版本太多了，请先删掉一些",
            "Too many saved versions. Delete some first",
        ));
    }
    write(dir, Local::now(), cfg, Some(note.trim()))
}

pub fn remove(v: &Version) -> Result<(), String> {
    fs::remove_file(&v.file).map_err(|e| e.to_string())
}

fn read(file: &Path) -> Result<Saved, String> {
    let bytes = read_capped(file, "历史版本")?;
    check_json_nesting(&bytes)?;
    let mut s: Saved = read_json(&bytes).map_err(|e| e.to_string())?;
    s.config.check_tree_limits()?;
    s.config.validate_and_clamp();
    Ok(s)
}

/// 所有版本，新的在前；读不出来的跳过。
pub fn list(dir: &Path) -> Vec<Version> {
    let one = |(at, kept, file): (DateTime<Local>, bool, PathBuf)| {
        let s = read(&file)
            .map_err(|e| logs::warn("历史", format!("{} 读不出来：{e}", file.display())))
            .ok()?;
        Some(Version {
            at,
            kept,
            note: s.note,
            config: s.config,
            file,
        })
    };
    files(dir).into_iter().filter_map(one).collect()
}

/// 恢复：剪贴板内容、选项和语言保持现在的。
pub fn restored(now: &AppConfig, v: &AppConfig) -> AppConfig {
    let mut out = AppConfig {
        profiles: v.profiles.clone(),
        exceptions: v.exceptions.clone(),
        user_modifiers: v.user_modifiers.clone(),
        user_modifiers_auto_name: v.user_modifiers_auto_name,
        params: v.params.clone(),
        next_id: now.next_id.max(v.next_id),
        ..now.clone()
    };
    // 正用着的配置还在就接着用它
    let id = now.active_profile().id;
    out.active_profile_idx = out.profiles.iter().position(|p| p.id == id).unwrap_or(0);
    out.validate_and_clamp();
    out
}

/// 恢复到某个版本后会有哪些不同。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// 会回来的触发器
    pub back: Vec<String>,
    /// 会变回去的
    pub other: Vec<String>,
    /// 会消失的
    pub gone: Vec<String>,
    pub rules: bool,
    pub modifiers: bool,
    pub params: bool,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn new(now: &AppConfig, then: &AppConfig) -> Self {
        let (a, b) = (essence(now), essence(then));
        let (mine, old) = (flat(&a), flat(&b));
        let names = |v: Vec<&ActionNode>| v.into_iter().map(|n| n.name.clone()).collect();
        Self {
            back: names(
                old.iter()
                    .filter(|(i, _)| !mine.contains_key(*i))
                    .map(|n| *n.1)
                    .collect(),
            ),
            gone: names(
                mine.iter()
                    .filter(|(i, _)| !old.contains_key(*i))
                    .map(|n| *n.1)
                    .collect(),
            ),
            other: names(
                old.iter()
                    .filter(|(i, n)| mine.get(*i).is_some_and(|m| !alike(m, n)))
                    .map(|n| *n.1)
                    .collect(),
            ),
            rules: text(&a.exceptions) != text(&b.exceptions),
            modifiers: text(&a.user_modifiers) != text(&b.user_modifiers),
            params: a.params != b.params,
        }
    }
}

fn text<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).unwrap_or_default().to_string()
}

fn flat(c: &AppConfig) -> BTreeMap<u64, &ActionNode> {
    fn add<'a>(out: &mut BTreeMap<u64, &'a ActionNode>, all: &'a [ActionNode]) {
        for n in all {
            out.insert(n.id, n);
            add(out, &n.children);
        }
    }
    let mut out = BTreeMap::new();
    c.profiles.iter().for_each(|p| add(&mut out, &p.items));
    out
}

/// 子项另外比，这里只看它自己和子项的顺序。
fn alike(a: &ActionNode, b: &ActionNode) -> bool {
    let bare = |n: &ActionNode| ActionNode {
        children: Vec::new(),
        ..n.clone()
    };
    let ids = |n: &ActionNode| n.children.iter().map(|c| c.id).collect::<Vec<_>>();
    bare(a) == bare(b) && ids(a) == ids(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ActionKind, Param};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dction-history-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn config(names: &[(u64, &str)]) -> AppConfig {
        let mut c = AppConfig::default();
        c.profiles[0].items = names
            .iter()
            .map(|(id, n)| ActionNode {
                id: *id,
                name: (*n).into(),
                auto_name: false,
                kind: ActionKind::default_for_index(4),
                ..Default::default()
            })
            .collect();
        c.next_id = 100;
        c.extended_clipboard[0] = "私人内容".into();
        c
    }

    #[test]
    fn versions_are_kept_apart_and_without_the_clipboard() {
        let dir = temp("keep");
        let (a, b, c) = (
            config(&[(2, "甲")]),
            config(&[(2, "乙")]),
            config(&[(2, "丙")]),
        );
        before_change(&dir, &a, &b);
        // 刚记过，接着改的算同一次
        before_change(&dir, &b, &c);
        let all = list(&dir);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].config.profiles[0].items[0].name, "甲");
        let text = fs::read_to_string(&all[0].file).unwrap();
        assert!(!text.contains("私人内容"));
        keep(&dir, &c, " 发布前 ").unwrap();
        let all = list(&dir);
        assert_eq!(
            (all.len(), all[0].note.as_str(), all[0].kept),
            (2, "发布前", true)
        );
        remove(&all[0]).unwrap();
        assert_eq!(list(&dir).len(), 1);
        // 展开和收起不算改动
        let mut open = a.clone();
        open.profiles[0].items[0].expanded = true;
        open.paused = true;
        assert!(same(&a, &open) && !same(&a, &b));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_automatic_versions_make_room() {
        let dir = temp("room");
        let base = Local::now() - TimeDelta::days(3);
        for i in 0..MAX_AUTO as i64 + 5 {
            write(
                &dir,
                base + TimeDelta::minutes(i),
                &config(&[(2, "旧")]),
                None,
            )
            .unwrap();
        }
        write(
            &dir,
            base - TimeDelta::days(9),
            &config(&[(2, "留")]),
            Some("留着"),
        )
        .unwrap();
        before_change(&dir, &config(&[(2, "新")]), &config(&[]));
        let all = files(&dir);
        assert_eq!(all.len(), MAX_AUTO + 1);
        assert!(all.last().unwrap().1, "自己存的不清");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restoring_brings_back_triggers_only() {
        let mut then = config(&[(2, "甲"), (3, "乙")]);
        then.params = vec![Param {
            name: "地址".into(),
            value: "旧".into(),
        }];
        let mut now = config(&[(3, "乙改"), (4, "丁")]);
        now.options.paste_delay_ms = 777;
        now.extended_clipboard[0] = "现在的".into();
        let d = Changes::new(&now, &then);
        assert_eq!(
            (d.back.clone(), d.other.clone(), d.gone.clone()),
            (vec!["甲".into()], vec!["乙".into()], vec!["丁".into()])
        );
        assert!(d.params && !d.rules && !d.modifiers);
        let out = restored(&now, &then);
        assert!(Changes::new(&out, &then).is_empty());
        assert_eq!(
            (
                out.options.paste_delay_ms,
                out.extended_clipboard[0].as_str()
            ),
            (777, "现在的")
        );
    }
}
