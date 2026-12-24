//! 保密内容：用户自己填的密码、卡号之类，执行动作时才取出来用。
//!
//! 长期保存的用 Windows DPAPI 加密，放在单独的文件里，不进主配置，也不随配置导出；
//! 中途询问得到的只留在内存里，这一次执行完就清掉。
//! 只有“填写控件”和“模拟输入文本”会来取，日志、变量、脚本里都不会出现。

use std::collections::BTreeMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::storage::{config_dir_checked, read_capped, seal, unseal, write_atomic};

const FILE: &str = "secrets.json";
const MAX_ITEMS: usize = 200;
pub const MAX_CHARS: usize = 4_096;

/// 用完就从内存里抹掉的文字。
#[derive(Default)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: String) -> Self {
        Self(s)
    }
    /// 预留空间不够时换一块新的，旧的那块也要抹掉。
    pub fn push(&mut self, s: &str) {
        if self.0.capacity() - self.0.len() < s.len() {
            let mut new = String::with_capacity((self.0.len() + s.len()).max(64) * 2);
            new.push_str(&self.0);
            wipe(&mut self.0);
            self.0 = new;
        }
        self.0.push_str(s);
    }
}

impl Deref for Secret {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// 把内容写成零再清空。
pub fn wipe(s: &mut String) {
    // 全是零仍是合法的 UTF-8
    for b in unsafe { s.as_mut_vec() } {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    s.clear();
}

#[derive(Clone, Serialize, Deserialize)]
struct Item {
    name: String,
    /// 密文
    value: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Vault {
    items: Vec<Item>,
}

/// 保存着的一项，不含内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// 能在这台电脑上打开；换了电脑或系统账户就打不开了
    pub ok: bool,
}

#[derive(Default)]
struct Store {
    vault: Option<Vault>,
    entries: Vec<Entry>,
    /// 中途询问得到的。
    once: BTreeMap<String, Secret>,
}

static STORE: Mutex<Store> = Mutex::new(Store {
    vault: None,
    entries: Vec::new(),
    once: BTreeMap::new(),
});

fn path() -> Result<PathBuf, String> {
    // 测试绝不碰用户自己的文件
    if cfg!(test) {
        let dir = format!("dction-test-{}", std::process::id());
        return Ok(std::env::temp_dir().join(dir).join(FILE));
    }
    Ok(config_dir_checked()?.join(FILE))
}

fn read(path: &Path) -> Result<Vault, String> {
    if !path.exists() {
        return Ok(Vault::default());
    }
    let bytes = read_capped(path, "保密内容")?;
    serde_json::from_slice(&bytes).map_err(|e| format!("保密内容文件已损坏: {e}"))
}

fn write(path: &Path, v: &Vault) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    write_atomic(path, &bytes)
}

fn store() -> MutexGuard<'static, Store> {
    let mut s = STORE.lock().unwrap_or_else(|p| p.into_inner());
    if s.vault.is_none() {
        s.load();
    }
    s
}

impl Store {
    fn load(&mut self) {
        let v = path().and_then(|p| read(&p)).unwrap_or_default();
        self.keep(v);
    }
    fn keep(&mut self, v: Vault) {
        let open = |i: &Item| Entry {
            name: i.name.clone(),
            ok: unseal(&i.value).map(Secret::new).is_ok(),
        };
        self.entries = v.items.iter().map(open).collect();
        self.vault = Some(v);
    }
    fn change(&mut self, f: impl FnOnce(&mut Vault) -> Result<(), String>) -> Result<(), String> {
        let path = path()?;
        // 读不出来的文件不能直接盖掉，先挪到一边
        let mut v = match read(&path) {
            Ok(v) => v,
            Err(e) => {
                std::fs::rename(&path, path.with_extension("json.bad")).map_err(|_| e)?;
                Vault::default()
            }
        };
        f(&mut v)?;
        write(&path, &v)?;
        self.keep(v);
        Ok(())
    }
}

/// 保存着的各项，按添加的先后。
pub fn entries() -> Vec<Entry> {
    store().entries.clone()
}

/// 新增一项，或者换掉同名的内容。
pub fn save(name: &str, value: &str) -> Result<(), String> {
    let name = name.trim();
    if !crate::flow::valid_name(name) || value.is_empty() || value.chars().count() > MAX_CHARS {
        return Err("名称或内容不能用".into());
    }
    let value = seal(value)?;
    store().change(|v| {
        if let Some(i) = v.items.iter_mut().find(|i| i.name == name) {
            i.value = value;
        } else if v.items.len() >= MAX_ITEMS {
            return Err("保密内容太多了".into());
        } else {
            v.items.push(Item {
                name: name.to_owned(),
                value,
            });
        }
        Ok(())
    })
}

pub fn remove(name: &str) -> Result<(), String> {
    store().change(|v| {
        v.items.retain(|i| i.name != name);
        Ok(())
    })
}

/// 先看这次执行中问到的，再看保存着的。
pub fn get(name: &str) -> Option<Secret> {
    let s = store();
    if let Some(v) = s.once.get(name) {
        return Some(Secret::new(v.0.clone()));
    }
    let item = s.vault.as_ref()?.items.iter().find(|i| i.name == name)?;
    unseal(&item.value).ok().map(Secret::new)
}

/// 有没有保存着、并且打得开。
pub fn saved(name: &str) -> bool {
    store().entries.iter().any(|e| e.ok && e.name == name)
}

/// 记下中途问到的，只在这次执行里有效。
pub fn remember(name: &str, value: Secret) {
    store().once.insert(name.trim().to_owned(), value);
}

pub fn forget() {
    store().once.clear();
}

/// 离开作用域时忘掉问到的内容，中途停下也不会漏。
pub struct Forget;

impl Drop for Forget {
    fn drop(&mut self) {
        forget();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_values_are_sealed_and_come_back() {
        save(" 往返卡号 ", "4111-测试").unwrap();
        assert_eq!(get("往返卡号").as_deref(), Some("4111-测试"));
        let raw = std::fs::read_to_string(path().unwrap()).unwrap();
        assert!(
            raw.contains("往返卡号") && !raw.contains("4111"),
            "内容不能是明文"
        );
        save("往返卡号", "2").unwrap();
        assert_eq!(get("往返卡号").as_deref(), Some("2"));
        assert_eq!(entries().iter().filter(|e| e.name == "往返卡号").count(), 1);
        remove("往返卡号").unwrap();
        assert!(get("往返卡号").is_none() && !saved("往返卡号"));
        assert!(save("a}", "1").is_err() && save("a", "").is_err());
    }

    #[test]
    fn debug_output_hides_the_value() {
        let mut s = Secret::new("abc".into());
        s.push("defghijkl");
        assert_eq!(&*s, "abcdefghijkl");
        assert!(!format!("{s:?}").contains("abc"));
    }

    #[test]
    fn unopenable_items_are_kept_but_unusable() {
        let v = Vault {
            items: vec![Item {
                name: "别的电脑".into(),
                value: "dpapi:v1:AAAA".into(),
            }],
        };
        let mut s = Store::default();
        s.keep(v);
        assert_eq!(
            s.entries,
            [Entry {
                name: "别的电脑".into(),
                ok: false
            }]
        );
        assert!(unseal("明文").is_err(), "没加密的不认");
    }
}
