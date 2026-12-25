//! 配置存储：原子写 + 上一版本备份 + 损坏隔离恢复 + 事务性导入导出。
//!
//! 修复审计 P0-3（配置损坏静默回退示例后被保存覆盖）与 P1（导入非事务性、
//! ID 碰撞）：
//! - 保存：写临时文件 → flush/sync → 原子重命名替换；替换前把上一版本
//!   主配置（且仅当它本身可解析时）轮换为 `.bak` 备份。保存失败返回 Err。
//! - 加载：主配置损坏时先尝试 `.bak` 恢复；都不可用时把坏文件隔离改名
//!   （`*.corrupt-<时间戳>`）保留可人工修复，返回空配置（无示例热键）
//!   并通过 [`LoadReport::notice`] 告知用户，绝不静默回退示例。
//! - 导入：全部解析校验到临时结构，全部成功才一次性替换，失败时
//!   当前配置原样不动。
//!
//! 多实例写保护：存储层记录本进程上次加载/保存时主配置的
//! (mtime, 大小) 指纹，保存前若发现文件已被外部（另一实例）改动则
//! 返回 Err 而非覆盖。这不是完整文件锁（检查与写入之间仍有竞态窗口），
//! 单实例仍应由 UI 层保证。
//!
//! 扩展剪贴板内容在主配置（及 .bak）中以 Windows DPAPI（当前用户范围）
//! 加密后带 `dpapi:v1:` 前缀存储，内存中始终明文，只在序列化边界转换；
//! 旧明文配置加载时自动识别、下次保存时迁移为密文。DPAPI 失败时保存
//! 报错，绝不回退明文。导出备份默认不包含剪贴板，显式包含时为明文
//! （可跨机器导入），须由用户选择（见 `AppOptions::export_clipboard`）。
//!
//! 原版 ATNSOFT Key Manager 配置（`profiles.kps` / `settings.dat`）由
//! `crate::legacy_import` 模块负责只读解析与事务性迁移导入；
//! 本模块负责本程序 JSON 备份（`profiles_backup.json` / `settings_backup.json`）
//! 的原子读写、备份轮换与导入导出。

use crate::model::{
    AppConfig, AppOptions, ExceptionRule, Param, Profile, UserModifier, CURRENT_SCHEMA_VERSION,
    EXTENDED_CLIPBOARD_SLOTS, USER_MODIFIER_SLOTS,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::SystemTime;

/// 配置/备份文件大小上限（防损坏或恶意文件耗尽内存）
pub const MAX_CONFIG_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// JSON 嵌套深度预检上限（在 serde 解析前拦截，防深层嵌套栈溢出）
const MAX_JSON_NESTING: usize = 256;
/// 本程序备份格式当前版本（v1 为旧版导出，导入时自动迁移）
const BACKUP_FORMAT_VERSION: u32 = 2;
const CONFIG_FILE_NAME: &str = "dction_config.json";
const LEGACY_CONFIG_FILE_NAME: &str = "keymanager_config.json";

/// 解析配置目录。APPDATA 优先（Windows），其次 HOME。
/// 两者都缺失/为空时明确报错，绝不悄悄写当前目录。
fn resolve_config_dir(appdata: Option<&str>, home: Option<&str>) -> Result<PathBuf, String> {
    if let Some(appdata) = appdata.filter(|v| !v.trim().is_empty()) {
        return Ok(PathBuf::from(appdata).join("Dction"));
    }
    if let Some(home) = home.filter(|v| !v.trim().is_empty()) {
        return Ok(PathBuf::from(home).join(".config").join("dction"));
    }
    Err("APPDATA 与 HOME 环境变量均未设置".to_string())
}

fn resolve_legacy_config_dir(appdata: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(appdata) = appdata.filter(|v| !v.trim().is_empty()) {
        return Some(PathBuf::from(appdata).join("KeyManagerRust"));
    }
    if let Some(home) = home.filter(|v| !v.trim().is_empty()) {
        return Some(PathBuf::from(home).join(".config").join("keymanager_rust"));
    }
    None
}

pub(crate) fn config_dir_checked() -> Result<PathBuf, String> {
    let appdata = std::env::var("APPDATA").ok();
    let home = std::env::var("HOME").ok();
    resolve_config_dir(appdata.as_deref(), home.as_deref())
}

fn legacy_config_dir() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok();
    let home = std::env::var("HOME").ok();
    resolve_legacy_config_dir(appdata.as_deref(), home.as_deref())
}

/// 获取默认配置存储目录（%APPDATA%\Dction）。
/// 环境变量缺失时回退到系统临时目录仅供路径展示/截图等用途；
/// 配置的实际加载/保存会明确报错，不会写入该回退目录。
pub fn config_dir() -> PathBuf {
    config_dir_checked().unwrap_or_else(|_| std::env::temp_dir().join("Dction"))
}

pub fn config_file_path() -> PathBuf {
    config_dir().join(CONFIG_FILE_NAME)
}

/// 上一版本备份文件路径（dction_config.json.bak）
pub fn config_backup_path() -> PathBuf {
    backup_path(&config_file_path())
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".bak");
    path.with_file_name(name)
}

/// 加载提示级别，UI 据此选择 Toast 样式与自动消失策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// 加载结果：配置 + 可选的用户提示（中文）与严重级别，UI 应展示 notice。
#[derive(Debug)]
pub struct LoadReport {
    pub config: AppConfig,
    pub notice: Option<String>,
    pub notice_level: NoticeLevel,
}

// ---------------------------------------------------------------------------
// 文件指纹（多实例写保护的存储侧支持）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn stamp_of(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

/// 本进程已知的各配置文件指纹：None 值表示已知文件不存在。
static KNOWN_STAMPS: Mutex<Option<HashMap<PathBuf, Option<FileStamp>>>> = Mutex::new(None);

fn remember_stamp(path: &Path, stamp: Option<FileStamp>) {
    let mut guard = KNOWN_STAMPS.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), stamp);
}

fn check_not_externally_modified(path: &Path) -> Result<(), String> {
    let guard = KNOWN_STAMPS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_ref() {
        if let Some(known) = map.get(path) {
            if stamp_of(path) != *known {
                return Err(
                    "配置文件已被其他程序实例修改，已取消保存以免覆盖对方的更改。\
                     请关闭其他实例后重新启动本程序再保存。"
                        .to_string(),
                );
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 原子写与限界读
// ---------------------------------------------------------------------------

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn tmp_path_for(path: &Path) -> PathBuf {
    let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(format!(".tmp-{}-{}", std::process::id(), counter));
    path.with_file_name(name)
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) {}

/// 原子写：同目录临时文件 → flush/sync → 重命名替换。
/// 失败时清理临时文件并返回 Err，原文件保持不变。
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
        }
    }
    let tmp = tmp_path_for(path);
    let result = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("创建临时文件 {} 失败: {e}", tmp.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("写入临时文件失败: {e}"))?;
        file.flush().map_err(|e| format!("刷新临时文件失败: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("同步临时文件失败: {e}"))?;
        drop(file);
        fs::rename(&tmp, path).map_err(|e| format!("替换文件 {} 失败: {e}", path.display()))?;
        sync_parent_dir(path);
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// 限界读取：超过大小上限直接报错，不无界分配内存。
pub(crate) fn read_capped(path: &Path, what: &str) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("读取{what}失败: {e}"))?;
    if meta.len() > MAX_CONFIG_FILE_BYTES {
        return Err(format!(
            "{what}过大（{} 字节，上限 {} 字节），拒绝读取",
            meta.len(),
            MAX_CONFIG_FILE_BYTES
        ));
    }
    let file = fs::File::open(path).map_err(|e| format!("打开{what}失败: {e}"))?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_CONFIG_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取{what}失败: {e}"))?;
    if buf.len() as u64 > MAX_CONFIG_FILE_BYTES {
        return Err(format!("{what}过大，拒绝读取"));
    }
    Ok(buf)
}

/// JSON 嵌套深度预检（忽略字符串内部的括号），在 serde 解析前拦截
/// 深层嵌套，避免反序列化递归栈溢出。
pub(crate) fn check_json_nesting(bytes: &[u8]) -> Result<(), String> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_JSON_NESTING {
                    return Err(format!(
                        "JSON 嵌套深度超过上限 {} 层，疑似损坏配置",
                        MAX_JSON_NESTING
                    ));
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

/// 把损坏文件隔离改名为 `*.corrupt-<时间戳>` 保留，返回隔离后路径。
fn quarantine(path: &Path) -> Result<PathBuf, String> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let base = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| CONFIG_FILE_NAME.to_string());
    let mut dest = path.with_file_name(format!("{base}.corrupt-{stamp}"));
    let mut suffix = 1u32;
    while dest.exists() {
        dest = path.with_file_name(format!("{base}.corrupt-{stamp}-{suffix}"));
        suffix += 1;
    }
    fs::rename(path, &dest).map_err(|e| format!("隔离损坏文件 {} 失败: {e}", path.display()))?;
    Ok(dest)
}

// ---------------------------------------------------------------------------
// 扩展剪贴板加密（主配置序列化边界；内存中始终明文）
// ---------------------------------------------------------------------------

const DPAPI_PREFIX: &str = "dpapi:v1:";
const PLAIN_PREFIX: &str = "plain:v1:";

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Result<u8, String> {
        match c {
            b'A'..=b'Z' => Ok(c - b'A'),
            b'a'..=b'z' => Ok(c - b'a' + 26),
            b'0'..=b'9' => Ok(c - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("扩展剪贴板密文 base64 无效".to_string()),
        }
    }
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err("扩展剪贴板密文 base64 长度无效".to_string());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (i, chunk) in bytes.chunks(4).enumerate() {
        let last = (i + 1) * 4 == bytes.len();
        let pad = chunk.iter().filter(|&&c| c == b'=').count();
        if pad > 0 && (!last || pad > 2 || chunk[..4 - pad].contains(&b'=')) {
            return Err("扩展剪贴板密文 base64 填充无效".to_string());
        }
        let v = [
            val(chunk[0])?,
            val(chunk[1])?,
            if pad >= 2 { 0 } else { val(chunk[2])? },
            if pad >= 1 { 0 } else { val(chunk[3])? },
        ];
        out.push((v[0] << 2) | (v[1] >> 4));
        if pad < 2 {
            out.push(((v[1] & 0x0f) << 4) | (v[2] >> 2));
        }
        if pad < 1 {
            out.push(((v[2] & 0x03) << 6) | v[3]);
        }
    }
    Ok(out)
}

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
        fn GetLastError() -> u32;
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    fn run(protect: bool, input: &[u8]) -> Result<Vec<u8>, String> {
        let in_blob = DataBlob {
            cb_data: input.len() as u32,
            pb_data: input.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &in_blob,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out_blob,
                )
            } else {
                CryptUnprotectData(
                    &in_blob,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out_blob,
                )
            }
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!(
                "DPAPI {}失败（错误码 {err}）",
                if protect { "加密" } else { "解密" }
            ));
        }
        let out = unsafe {
            std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize).to_vec()
        };
        unsafe { LocalFree(out_blob.pb_data as *mut c_void) };
        Ok(out)
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        run(true, plain)
    }

    pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
        run(false, cipher)
    }
}

/// 明文槽位 → 主配置存储字符串。空串保持空串。
/// Windows 上真 DPAPI，失败返回 Err（调用方保存报错，不回退明文）；
/// 非 Windows 用明确标记的 plain 编码（仅供开发/测试，非加密）。
fn encrypt_clipboard_slot(plain: &str) -> Result<String, String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    #[cfg(windows)]
    {
        let cipher = dpapi::protect(plain.as_bytes())?;
        Ok(format!("{DPAPI_PREFIX}{}", base64_encode(&cipher)))
    }
    #[cfg(not(windows))]
    {
        Ok(format!("{PLAIN_PREFIX}{}", base64_encode(plain.as_bytes())))
    }
}

/// 加密一段要长期保存的文字。
pub(crate) fn seal(plain: &str) -> Result<String, String> {
    encrypt_clipboard_slot(plain)
}

/// 解开 `seal` 的结果；没加密过的一律不认。
pub(crate) fn unseal(stored: &str) -> Result<String, String> {
    if cfg!(windows) && !stored.starts_with(DPAPI_PREFIX) {
        return Err("不是加密过的内容".into());
    }
    decrypt_clipboard_slot(stored)
}

/// 主配置存储字符串 → 明文槽位。无前缀视为旧版明文（自动迁移：
/// 本次加载明文，下次保存加密）。解密失败返回 Err，由加载流程走
/// 备份恢复/隔离，密文文件不被静默覆盖。
fn decrypt_clipboard_slot(stored: &str) -> Result<String, String> {
    if stored.is_empty() {
        return Ok(String::new());
    }
    if let Some(b64) = stored.strip_prefix(DPAPI_PREFIX) {
        let cipher = base64_decode(b64)?;
        #[cfg(windows)]
        {
            let plain = dpapi::unprotect(&cipher)?;
            return String::from_utf8(plain)
                .map_err(|_| "扩展剪贴板解密结果不是有效 UTF-8".to_string());
        }
        #[cfg(not(windows))]
        {
            let _ = cipher;
            return Err("扩展剪贴板为 Windows DPAPI 密文，当前平台无法解密".to_string());
        }
    }
    if let Some(b64) = stored.strip_prefix(PLAIN_PREFIX) {
        let plain = base64_decode(b64)?;
        return String::from_utf8(plain)
            .map_err(|_| "扩展剪贴板 plain 编码不是有效 UTF-8".to_string());
    }
    Ok(stored.to_string())
}

/// 序列化主配置：克隆后把扩展剪贴板槽位加密再写 JSON，
/// 内存中的 `cfg` 不受影响（始终明文）。
fn serialize_config_for_disk(cfg: &AppConfig) -> Result<String, String> {
    let mut to_save = cfg.clone();
    if to_save.schema_version < CURRENT_SCHEMA_VERSION {
        to_save.schema_version = CURRENT_SCHEMA_VERSION;
    }
    for slot in &mut to_save.extended_clipboard {
        *slot = encrypt_clipboard_slot(slot)?;
    }
    write_json(&to_save).map_err(|e| format!("序列化配置失败: {e}"))
}

// ---------------------------------------------------------------------------
// 配置解析（迁移 + 校验）
// ---------------------------------------------------------------------------

/// 解析配置字节：嵌套预检 → 反序列化（字段级 serde(default) 容忍
/// 新增/缺失字段；未知枚举变体仍会使整份解析失败，由调用方走备份
/// 恢复/隔离流程保留原文件，避免静默丢弃未知数据）→ 结构上限检查
/// → validate_and_clamp。返回配置与提示列表。
fn parse_config_bytes(bytes: &[u8]) -> Result<(AppConfig, Vec<String>, NoticeLevel), String> {
    check_json_nesting(bytes)?;
    let mut cfg: AppConfig =
        read_json(bytes).map_err(|e| format!("解析配置失败: {e}"))?;
    // 扩展剪贴板：密文解密 / 旧明文原样载入（下次保存自动加密迁移）
    for slot in &mut cfg.extended_clipboard {
        *slot = decrypt_clipboard_slot(slot)?;
    }
    let mut notices = Vec::new();
    let mut level = NoticeLevel::Info;
    if cfg.schema_version > CURRENT_SCHEMA_VERSION {
        level = NoticeLevel::Warning;
        notices.push(format!(
            "配置文件由更新版本的程序写入（schema {}，当前支持 {}），已尽量读取；\
             保存可能丢失新版本字段，建议先备份配置文件或升级程序。",
            cfg.schema_version, CURRENT_SCHEMA_VERSION
        ));
    } else if cfg.schema_version < CURRENT_SCHEMA_VERSION {
        notices.push(format!(
            "已将旧版配置（schema {}）迁移到当前格式。",
            cfg.schema_version
        ));
    }
    cfg.check_tree_limits()?;
    cfg.validate_and_clamp();
    let dangling = cfg.dangling_exception_refs();
    if dangling > 0 {
        level = NoticeLevel::Warning;
        notices.push(format!(
            "有 {dangling} 个动作引用了已不存在的例外规则，已标记为失效\
             （不会全局生效），请检查这些动作的生效范围。"
        ));
    }
    Ok((cfg, notices, level))
}

fn join_notices(notices: Vec<String>) -> Option<String> {
    if notices.is_empty() {
        None
    } else {
        Some(notices.join("\n"))
    }
}

// ---------------------------------------------------------------------------
// 加载
// ---------------------------------------------------------------------------

fn load_config_from(path: &Path) -> LoadReport {
    let bak = backup_path(path);
    let main_exists = path.exists();
    let bak_exists = bak.exists();

    // 首次运行：主配置与备份都不存在 → 示例配置（全部默认禁用）
    if !main_exists && !bak_exists {
        remember_stamp(path, None);
        return LoadReport {
            config: AppConfig::default_with_samples(),
            notice: Some(
                "首次运行：已载入示例动作（全部默认禁用，请手动启用需要的动作）。".to_string(),
            ),
            notice_level: NoticeLevel::Info,
        };
    }

    if main_exists {
        match read_capped(path, "配置文件").and_then(|b| parse_config_bytes(&b)) {
            Ok((cfg, notices, level)) => {
                remember_stamp(path, stamp_of(path));
                return LoadReport {
                    config: cfg,
                    notice: join_notices(notices),
                    notice_level: level,
                };
            }
            Err(main_err) => {
                // 主配置损坏：先尝试备份恢复
                if bak_exists {
                    if let Ok(bak_bytes) = read_capped(&bak, "备份配置") {
                        if let Ok((cfg, mut notices, _)) = parse_config_bytes(&bak_bytes) {
                            let quarantine_note = match quarantine(path) {
                                Ok(q) => format!(
                                    "损坏的主配置已隔离保留为 {}，可人工修复。",
                                    q.display()
                                ),
                                Err(e) => format!("损坏的主配置隔离失败（{e}）。"),
                            };
                            let restore_note = match write_atomic(path, &bak_bytes) {
                                Ok(()) => "主配置已从备份还原。".to_string(),
                                Err(e) => {
                                    format!("主配置还原写入失败（{e}），本次先使用备份内容。")
                                }
                            };
                            remember_stamp(path, stamp_of(path));
                            notices.insert(
                                0,
                                format!(
                                    "主配置文件损坏（{main_err}），已从上一版本备份恢复。{quarantine_note}{restore_note}"
                                ),
                            );
                            return LoadReport {
                                config: cfg,
                                notice: join_notices(notices),
                                notice_level: NoticeLevel::Warning,
                            };
                        }
                    }
                }
                // 备份也不可用：隔离坏文件，返回空配置（无示例热键）
                let mut notes = Vec::new();
                let main_quarantined = match quarantine(path) {
                    Ok(q) => {
                        notes.push(format!(
                            "损坏的配置文件已隔离保留为 {}，未被覆盖，可人工修复后改回原名。",
                            q.display()
                        ));
                        true
                    }
                    Err(e) => {
                        notes.push(format!(
                            "损坏的配置文件隔离失败（{e}），文件仍在原处，后续保存可能覆盖它，请先手动备份。"
                        ));
                        false
                    }
                };
                if bak_exists {
                    if let Ok(q) = quarantine(&bak) {
                        notes.push(format!("损坏的备份文件已隔离保留为 {}。", q.display()));
                    }
                }
                if main_quarantined {
                    remember_stamp(path, None);
                } else {
                    remember_stamp(path, stamp_of(path));
                }
                return LoadReport {
                    config: AppConfig::default(),
                    notice: Some(format!(
                        "配置文件损坏且无可用备份（{main_err}）。{}当前以空配置启动（无示例热键），请重新配置。",
                        notes.join("")
                    )),
                    notice_level: NoticeLevel::Error,
                };
            }
        }
    }

    // 主配置缺失但备份存在（例如保存中途崩溃）：从备份恢复
    match read_capped(&bak, "备份配置").and_then(|b| {
        let parsed = parse_config_bytes(&b)?;
        Ok((b, parsed))
    }) {
        Ok((bak_bytes, (cfg, mut notices, _))) => {
            let restore_note = match write_atomic(path, &bak_bytes) {
                Ok(()) => "主配置已从备份还原。".to_string(),
                Err(e) => format!("主配置还原写入失败（{e}），本次先使用备份内容。"),
            };
            remember_stamp(path, stamp_of(path));
            notices.insert(
                0,
                format!("主配置文件缺失，已从上一版本备份恢复。{restore_note}"),
            );
            LoadReport {
                config: cfg,
                notice: join_notices(notices),
                notice_level: NoticeLevel::Warning,
            }
        }
        Err(bak_err) => {
            let mut note = String::new();
            if let Ok(q) = quarantine(&bak) {
                note = format!("损坏的备份文件已隔离保留为 {}。", q.display());
            }
            remember_stamp(path, None);
            LoadReport {
                config: AppConfig::default(),
                notice: Some(format!(
                    "主配置文件缺失且备份损坏（{bak_err}）。{note}当前以空配置启动（无示例热键），请重新配置。"
                )),
                notice_level: NoticeLevel::Error,
            }
        }
    }
}

fn migrate_legacy_config_if_needed(new_dir: &Path, legacy_dir: &Path) -> Option<LoadReport> {
    if new_dir == legacy_dir {
        return None;
    }
    let new_path = new_dir.join(CONFIG_FILE_NAME);
    if new_path.exists() || backup_path(&new_path).exists() {
        return None;
    }
    let legacy_path = legacy_dir.join(LEGACY_CONFIG_FILE_NAME);
    if !legacy_path.is_file() {
        return None;
    }
    let bytes = read_capped(&legacy_path, "旧版配置文件").ok()?;
    let (cfg, mut notices, _) = parse_config_bytes(&bytes).ok()?;
    if let Err(e) = save_config_to(&new_path, &cfg) {
        notices.insert(
            0,
            format!("检测到旧版 Key Manager 配置，但自动迁移写入 Dction 失败：{e}。本次先只读加载旧版配置。"),
        );
        return Some(LoadReport {
            config: cfg,
            notice: join_notices(notices),
            notice_level: NoticeLevel::Warning,
        });
    }
    // 同步拷贝 ui_state.json（保留旧目录不动作为回滚备份）
    let legacy_ui = legacy_dir.join("ui_state.json");
    let new_ui = new_dir.join("ui_state.json");
    if legacy_ui.is_file() && !new_ui.exists() {
        let _ = fs::copy(&legacy_ui, &new_ui);
    }
    notices.insert(0, "已从旧版配置目录自动迁移配置至 Dction。".to_string());
    Some(LoadReport {
        config: cfg,
        notice: join_notices(notices),
        notice_level: NoticeLevel::Info,
    })
}

/// 加载配置并返回用户提示（首次运行/备份恢复/损坏隔离/版本迁移等）。
/// UI 应使用此入口并展示 notice。
pub fn load_config_detailed() -> LoadReport {
    match config_dir_checked() {
        Ok(dir) => {
            if let Some(legacy_dir) = legacy_config_dir() {
                if let Some(report) = migrate_legacy_config_if_needed(&dir, &legacy_dir) {
                    return report;
                }
            }
            load_config_from(&dir.join(CONFIG_FILE_NAME))
        }
        Err(e) => LoadReport {
            config: AppConfig::default(),
            notice: Some(format!(
                "无法确定配置目录：{e}。当前以空配置启动且保存将失败；\
                 请设置 APPDATA（Windows）或 HOME 环境变量后重启。"
            )),
            notice_level: NoticeLevel::Error,
        },
    }
}

/// 加载配置（丢弃提示的包装）。新代码请用 [`load_config_detailed`]
/// 并向用户展示 notice，否则损坏恢复等重要信息会被吞掉。
pub fn load_config() -> AppConfig {
    load_config_detailed().config
}

// ---------------------------------------------------------------------------
// 保存
// ---------------------------------------------------------------------------

fn save_config_to(path: &Path, cfg: &AppConfig) -> Result<(), String> {
    check_not_externally_modified(path)?;

    // 先序列化（含 DPAPI 加密）：失败在此报错，原配置与备份均未改动，
    // 绝不回退明文保存。
    let json = serialize_config_for_disk(cfg)?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建配置目录 {} 失败: {e}", parent.display()))?;
        }
    }

    // 轮换上一版本备份：仅当现有主配置本身可解析时才覆盖 .bak，
    // 避免把损坏的主配置复制过去毁掉好备份；主配置已损坏时先隔离保留。
    let mut before = None;
    if path.exists() {
        match read_capped(path, "现有配置文件").and_then(|b| parse_config_bytes(&b)) {
            Ok((old_cfg, _, _)) => {
                // 备份同样加密重写：旧明文配置迁移后 .bak 不残留明文剪贴板。
                let old_json = serialize_config_for_disk(&old_cfg).map_err(|e| {
                    format!("备份上一版本配置失败，已取消保存（原配置未改动）: {e}")
                })?;
                write_atomic(&backup_path(path), old_json.as_bytes()).map_err(|e| {
                    format!("备份上一版本配置失败，已取消保存（原配置未改动）: {e}")
                })?;
                before = Some(old_cfg);
            }
            Err(_) => {
                quarantine(path).map_err(|e| {
                    format!("现有配置文件已损坏且隔离失败，已取消保存以免覆盖它: {e}")
                })?;
            }
        }
    }

    write_atomic(path, json.as_bytes())?;
    remember_stamp(path, stamp_of(path));
    if let (Some(old), Some(dir)) = (before, path.parent()) {
        crate::history::before_change(dir, &old, cfg);
    }
    Ok(())
}

/// 保存配置到磁盘（原子写 + 上一版本备份）。失败返回 Err，调用方必须提示用户。
pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let dir = config_dir_checked().map_err(|e| format!("无法确定配置目录：{e}，未保存任何内容"))?;
    save_config_to(&dir.join(CONFIG_FILE_NAME), cfg)
}

// ---------------------------------------------------------------------------
// 导入 / 导出（本程序 JSON 备份；不支持原版 settings.dat）
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct ProfilesBackupFile {
    /// 备份格式版本：1=旧版导出，2=当前。缺失（0）或未来版本拒绝导入。
    version: u32,
    /// 导出时的 next_id（v1 无此字段为 0，导入时按最大 ID 重算）
    next_id: u64,
    /// 备份是否包含扩展剪贴板内容。v1 无此字段且当时总是导出内容，
    /// 故默认 true；v2 导出时按 include_clipboard 写入。
    clipboard_included: bool,
    profiles: Vec<Profile>,
    exceptions: Vec<ExceptionRule>,
    user_modifiers: Vec<UserModifier>,
    user_modifiers_auto_name: bool,
    extended_clipboard: Vec<String>,
    /// 旧的备份没有这一项，导入时保留现有的
    params: Option<Vec<Param>>,
}

impl Default for ProfilesBackupFile {
    fn default() -> Self {
        Self {
            version: 0,
            next_id: 0,
            clipboard_included: true,
            profiles: Vec::new(),
            exceptions: Vec::new(),
            user_modifiers: Vec::new(),
            user_modifiers_auto_name: true,
            extended_clipboard: Vec::new(),
            params: None,
        }
    }
}

/// 导出本程序备份到指定目录（对应原版 Dialog 305 的位置，但格式为本程序 JSON）。
///
/// - `include_settings`：是否同时导出全局设置 `settings_backup.json`；
///   为 false 时会删除目标目录中残留的旧 settings 文件，避免日后误导入过期设置。
/// - `include_clipboard`：是否导出扩展剪贴板内容；为 false 时导出空槽，
///   内容不离开本机。UI 应以 `cfg.options.export_clipboard`（默认 false）
///   作为该选项的初始值。
///
/// 返回给用户看的中文摘要。
pub fn export_to_folder(
    cfg: &AppConfig,
    folder: &Path,
    include_settings: bool,
    include_clipboard: bool,
) -> Result<String, String> {
    fs::create_dir_all(folder)
        .map_err(|e| format!("无法创建导出目录 {}: {e}", folder.display()))?;

    let mut user_modifiers = cfg.user_modifiers.clone();
    user_modifiers.resize_with(USER_MODIFIER_SLOTS, UserModifier::default);
    user_modifiers.truncate(USER_MODIFIER_SLOTS);

    let extended_clipboard = if include_clipboard {
        let mut slots = cfg.extended_clipboard.clone();
        slots.resize_with(EXTENDED_CLIPBOARD_SLOTS, String::new);
        slots.truncate(EXTENDED_CLIPBOARD_SLOTS);
        slots
    } else {
        vec![String::new(); EXTENDED_CLIPBOARD_SLOTS]
    };

    let backup = ProfilesBackupFile {
        version: BACKUP_FORMAT_VERSION,
        next_id: cfg.next_id,
        clipboard_included: include_clipboard,
        profiles: cfg.profiles.clone(),
        exceptions: cfg.exceptions.clone(),
        user_modifiers,
        user_modifiers_auto_name: cfg.user_modifiers_auto_name,
        extended_clipboard,
        params: Some(cfg.params.clone()),
    };
    let profiles_json =
        write_json(&backup).map_err(|e| format!("序列化备份失败: {e}"))?;
    write_atomic(
        &folder.join("profiles_backup.json"),
        profiles_json.as_bytes(),
    )?;

    let settings_path = folder.join("settings_backup.json");
    if include_settings {
        let settings_json = write_json(&cfg.options)
            .map_err(|e| format!("序列化设置失败: {e}"))?;
        write_atomic(&settings_path, settings_json.as_bytes())?;
    } else if settings_path.exists() {
        // 删除残留的旧设置文件，避免日后导入时误用过期设置
        fs::remove_file(&settings_path).map_err(|e| {
            format!("配置备份已导出，但删除目录中残留的旧 settings_backup.json 失败: {e}")
        })?;
    }

    Ok(format!(
        "已导出 {} 个配置文件到 {}（{}全局设置，{}扩展剪贴板内容）。",
        cfg.profiles.len(),
        folder.display(),
        if include_settings { "包含" } else { "不含" },
        if include_clipboard {
            "包含"
        } else {
            "不含"
        },
    ))
}

/// 从指定目录导入本程序备份。**事务性**：全部解析校验成功后才一次性
/// 替换 `cfg`，任一步失败 `cfg` 原样不动。
///
/// 语义约定（UI 文案须与此一致）：
/// - 备份 profiles 为空 → 视为无效备份，报错，不做任何替换。
/// - 备份不含扩展剪贴板（`clipboard_included=false`）→ 保留当前剪贴板内容；
///   含剪贴板时以备份槽位为准（空槽即清空）。
/// - `include_settings=true` 但设置文件缺失/损坏 → 报错且不替换任何内容；
///   为 false 时忽略设置文件、保留当前全局设置。
/// - 例外规则/自定义修饰键以备份为准（空即清空/重置）。
/// - 备份内重复 ID 自动重新分配，例外引用指向首个同 ID 规则；
///   悬空例外引用保留并标记失效，不会变成全局生效。
/// - 导入后 next_id = max(当前 next_id, 备份 next_id, 最大已用 ID + 1)。
///
/// 返回给用户看的中文摘要。
pub fn import_from_folder(
    cfg: &mut AppConfig,
    folder: &Path,
    include_settings: bool,
) -> Result<String, String> {
    let profiles_path = folder.join("profiles_backup.json");
    if !profiles_path.exists() {
        return Err(
            "在指定文件夹中未找到本程序备份文件 (profiles_backup.json)。\
             如需从原版 Key Manager 迁移，请在导入对话框中选择 profiles.kps / settings.dat 文件。"
                .to_string(),
        );
    }

    // ---- 阶段 1：全部解析校验，cfg 不动 ----
    let bytes = read_capped(&profiles_path, "备份文件")?;
    check_json_nesting(&bytes)?;
    let backup: ProfilesBackupFile =
        read_json(&bytes).map_err(|e| format!("解析备份失败: {e}"))?;
    match backup.version {
        1 | BACKUP_FORMAT_VERSION => {}
        0 => {
            return Err(
                "备份文件缺少版本字段，不是有效的本程序备份，已取消导入（当前配置未改动）。"
                    .to_string(),
            )
        }
        v => {
            return Err(format!(
                "备份格式版本 {v} 高于当前支持的 {BACKUP_FORMAT_VERSION}，\
                 请升级程序后再导入，已取消导入（当前配置未改动）。"
            ))
        }
    }
    if backup.profiles.is_empty() {
        return Err(
            "备份中没有任何配置文件，视为无效备份，已取消导入（当前配置未改动）。".to_string(),
        );
    }

    let imported_options: Option<AppOptions> = if include_settings {
        let settings_path = folder.join("settings_backup.json");
        if !settings_path.exists() {
            return Err(
                "选择了导入全局设置，但备份目录中没有 settings_backup.json，\
                 已取消导入（当前配置未改动）。"
                    .to_string(),
            );
        }
        let sbytes = read_capped(&settings_path, "设置备份")?;
        check_json_nesting(&sbytes)?;
        Some(
            read_json(&sbytes)
                .map_err(|e| format!("解析设置备份失败，已取消导入（当前配置未改动）: {e}"))?,
        )
    } else {
        None
    };

    // ---- 阶段 2：在候选副本上组装并校验 ----
    let mut candidate = cfg.clone();
    candidate.profiles = backup.profiles;
    candidate.exceptions = backup.exceptions;
    candidate.user_modifiers = backup.user_modifiers;
    candidate.user_modifiers_auto_name = backup.user_modifiers_auto_name;
    candidate.active_profile_idx = 0;
    candidate.schema_version = CURRENT_SCHEMA_VERSION;
    candidate.next_id = cfg.next_id.max(backup.next_id);
    if let Some(p) = backup.params {
        candidate.params = p;
    }
    let clipboard_applied = backup.clipboard_included;
    if clipboard_applied {
        candidate.extended_clipboard = backup.extended_clipboard;
    }
    if let Some(mut options) = imported_options {
        // 给 AI 的完全权限只能在这台电脑上亲手打开，不能随文件带进来
        options.ai_full &= cfg.options.ai_full;
        candidate.options = options;
    }
    candidate
        .check_tree_limits()
        .map_err(|e| format!("备份内容超出结构上限，已取消导入（当前配置未改动）: {e}"))?;
    let repaired_ids = candidate.repair_duplicate_ids();
    candidate.validate_and_clamp();
    let dangling = candidate.dangling_exception_refs();
    let profile_count = candidate.profiles.len();

    // ---- 阶段 3：一次性替换 ----
    *cfg = candidate;

    let mut summary = format!(
        "已导入 {profile_count} 个配置文件（{}全局设置，{}扩展剪贴板内容）。",
        if include_settings {
            "已替换"
        } else {
            "保留当前"
        },
        if clipboard_applied {
            "已替换"
        } else {
            "备份不含、保留当前"
        },
    );
    if repaired_ids > 0 {
        summary.push_str(&format!("修复了 {repaired_ids} 个重复/无效 ID。"));
    }
    if dangling > 0 {
        summary.push_str(&format!(
            "有 {dangling} 个动作引用了已不存在的例外规则，已标记为失效（不会全局生效），请检查。"
        ));
    }
    Ok(summary)
}

/// 读写配置都从这里走，先过一道 `Value`：同一套结构只编译一份，程序小不少。
pub fn read_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    serde_json::from_value(serde_json::from_slice(bytes)?)
}

pub fn write_json<T: serde::Serialize>(v: &T) -> serde_json::Result<String> {
    serde_json::to_string_pretty(&serde_json::to_value(v)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "keymanager-storage-test-{}-{name}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn config_json(cfg: &AppConfig) -> String {
        serde_json::to_string(cfg).expect("serialize")
    }

    #[test]
    fn config_dir_resolution() {
        assert!(resolve_config_dir(None, None).is_err());
        assert!(resolve_config_dir(Some(""), Some("  ")).is_err());
        let dir = resolve_config_dir(None, Some("/home/tester")).expect("home fallback");
        assert!(dir.ends_with("dction"));
        let dir = resolve_config_dir(Some("/appdata"), Some("/home/tester")).expect("appdata");
        assert!(dir.ends_with("Dction"));
        let legacy = resolve_legacy_config_dir(Some("/appdata"), Some("/home/tester")).unwrap();
        assert!(legacy.ends_with("KeyManagerRust"));
        let legacy_home = resolve_legacy_config_dir(None, Some("/home/tester")).unwrap();
        assert!(legacy_home.ends_with("keymanager_rust"));
    }

    #[test]
    fn migrates_legacy_config_dir_automatically() {
        let root = temp_dir("legacy-migrate");
        let legacy_dir = root.join("KeyManagerRust");
        let new_dir = root.join("Dction");
        fs::create_dir_all(&legacy_dir).expect("create legacy dir");
        let mut cfg = AppConfig::default();
        cfg.profiles[0].name = "Migrated Profile".into();
        fs::write(legacy_dir.join(LEGACY_CONFIG_FILE_NAME), config_json(&cfg))
            .expect("write legacy config");
        fs::write(legacy_dir.join("ui_state.json"), r#"{"theme_mode":"dark"}"#)
            .expect("write legacy ui_state");

        let report = migrate_legacy_config_if_needed(&new_dir, &legacy_dir)
            .expect("should migrate legacy config");
        assert_eq!(report.config.profiles[0].name, "Migrated Profile");
        assert_eq!(report.notice_level, NoticeLevel::Info);
        assert!(report
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("自动迁移配置至 Dction"));
        assert!(new_dir.join(CONFIG_FILE_NAME).is_file());
        assert!(new_dir.join("ui_state.json").is_file());
        assert!(legacy_dir.join(LEGACY_CONFIG_FILE_NAME).is_file());

        // 二次调用不再重复迁移
        assert!(migrate_legacy_config_if_needed(&new_dir, &legacy_dir).is_none());
    }

    #[test]
    fn atomic_save_and_backup_rotation() {
        let dir = temp_dir("atomic");
        let path = dir.join(CONFIG_FILE_NAME);
        let mut cfg = AppConfig::default();
        cfg.profiles[0].name = "first".into();
        save_config_to(&path, &cfg).expect("save first");
        cfg.profiles[0].name = "second".into();
        save_config_to(&path, &cfg).expect("save second");

        let loaded = load_config_from(&path);
        assert_eq!(loaded.config.profiles[0].name, "second");
        let bak_text = fs::read_to_string(backup_path(&path)).expect("bak exists");
        assert!(bak_text.contains("first"), "bak holds previous version");
        // 无残留临时文件
        for entry in fs::read_dir(&dir).expect("read dir") {
            let name = entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned();
            assert!(!name.contains(".tmp-"), "leftover tmp file: {name}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_run_samples_disabled() {
        let dir = temp_dir("first-run");
        let report = load_config_from(&dir.join(CONFIG_FILE_NAME));
        assert!(report.notice.is_some());
        assert_eq!(report.notice_level, NoticeLevel::Info);
        let mut stack: Vec<&crate::model::ActionNode> = report
            .config
            .profiles
            .iter()
            .flat_map(|p| p.items.iter())
            .collect();
        assert!(!stack.is_empty());
        while let Some(node) = stack.pop() {
            assert!(!node.enabled);
            stack.extend(node.children.iter());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_main_recovers_from_backup_and_quarantines() {
        let dir = temp_dir("recover");
        let path = dir.join(CONFIG_FILE_NAME);
        let mut cfg = AppConfig::default();
        cfg.profiles[0].name = "good".into();
        save_config_to(&path, &cfg).expect("save good");
        cfg.profiles[0].name = "newer".into();
        save_config_to(&path, &cfg).expect("save newer"); // bak = good
        fs::write(&path, b"{not json").expect("corrupt main");

        let report = load_config_from(&path);
        assert_eq!(report.config.profiles[0].name, "good");
        assert!(report.notice.as_deref().unwrap_or("").contains("备份恢复"));
        assert_eq!(report.notice_level, NoticeLevel::Warning);
        // 主配置已还原为备份内容
        let main_text = fs::read_to_string(&path).expect("main restored");
        assert!(main_text.contains("good"));
        // 损坏文件被隔离保留
        let quarantined: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(quarantined.len(), 1);
        assert_eq!(
            fs::read_to_string(quarantined[0].path()).expect("quarantine content"),
            "{not json"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn both_corrupt_quarantines_and_returns_empty_not_samples() {
        let dir = temp_dir("both-corrupt");
        let path = dir.join(CONFIG_FILE_NAME);
        fs::write(&path, b"garbage-main").expect("write main");
        fs::write(backup_path(&path), b"garbage-bak").expect("write bak");

        let report = load_config_from(&path);
        assert!(report.notice.is_some());
        assert_eq!(report.notice_level, NoticeLevel::Error);
        // 空配置：一个空 profile，无示例动作
        assert_eq!(report.config.profiles.len(), 1);
        assert!(report.config.profiles[0].items.is_empty());
        assert!(!path.exists(), "corrupt main quarantined away");

        // 随后保存新配置不覆盖隔离文件
        save_config_to(&path, &report.config).expect("save after recovery");
        let quarantine_contents: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .map(|e| fs::read_to_string(e.path()).expect("read quarantine"))
            .collect();
        assert!(quarantine_contents.iter().any(|c| c == "garbage-main"));
        assert!(quarantine_contents.iter().any(|c| c == "garbage-bak"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_config_and_empty_profiles_preserve_other_fields() {
        let dir = temp_dir("old-config");
        let path = dir.join(CONFIG_FILE_NAME);
        // 旧版配置：无 schema_version、profiles 为空、其余字段齐全
        let json = r#"{
            "next_id": 50,
            "language": "English",
            "profiles": [],
            "exceptions": [{"id": 9, "name": "rule", "auto_name": false,
                            "mode": "OnlyIn", "entries": []}],
            "options": {"paste_delay_ms": 123},
            "extended_clipboard": ["keep-me"]
        }"#;
        fs::write(&path, json).expect("write old config");
        let report = load_config_from(&path);
        assert_eq!(report.notice_level, NoticeLevel::Info);
        let cfg = report.config;
        assert_eq!(cfg.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(
            cfg.profiles.len(),
            1,
            "empty profiles gets one empty profile"
        );
        assert_eq!(cfg.language, crate::model::UiLanguage::English);
        assert_eq!(cfg.options.paste_delay_ms, 123);
        assert_eq!(cfg.exceptions.len(), 1);
        assert_eq!(cfg.extended_clipboard[0], "keep-me");
        assert_eq!(cfg.extended_clipboard.len(), EXTENDED_CLIPBOARD_SLOTS);
        assert!(cfg.next_id >= 50);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_modification_blocks_save() {
        let dir = temp_dir("external");
        let path = dir.join(CONFIG_FILE_NAME);
        let cfg = AppConfig::default();
        save_config_to(&path, &cfg).expect("initial save");
        // 模拟另一实例改写了文件
        let mut other = AppConfig::default();
        other.profiles[0].name = "other instance".into();
        fs::write(&path, config_json(&other)).expect("external write");
        let err = save_config_to(&path, &cfg).expect_err("must refuse to overwrite");
        assert!(err.contains("其他程序实例"));
        // 重新加载后可正常保存
        let report = load_config_from(&path);
        save_config_to(&path, &report.config).expect("save after reload");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_is_transactional_on_settings_failure() {
        let dir = temp_dir("import-tx");
        let mut cfg = AppConfig::default();
        cfg.profiles[0].name = "original".into();
        let before = config_json(&cfg);

        // 有效 profiles 备份 + 损坏 settings，include_settings=true 必须整体失败
        let mut exported = AppConfig::default();
        exported.profiles[0].name = "imported".into();
        export_to_folder(&exported, &dir, true, false).expect("export");
        fs::write(dir.join("settings_backup.json"), b"{broken").expect("break settings");

        let err = import_from_folder(&mut cfg, &dir, true).expect_err("import must fail");
        assert!(err.contains("未改动"));
        assert_eq!(config_json(&cfg), before, "cfg untouched on failed import");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_repairs_id_collisions_and_next_id() {
        let dir = temp_dir("import-ids");
        // 手工构造含重复 ID、悬空例外引用的 v1 备份（无 next_id 字段）
        let backup = r#"{
            "version": 1,
            "profiles": [{"id": 3, "name": "P", "items": [
                {"id": 3, "name": "a", "kind": "MenuSeparator",
                 "condition": {"scope": {"Exception": 42}}},
                {"id": 3, "name": "b", "kind": "MenuSeparator"}
            ]}],
            "exceptions": [],
            "user_modifiers": [],
            "user_modifiers_auto_name": true,
            "extended_clipboard": ["slot0"]
        }"#;
        fs::write(dir.join("profiles_backup.json"), backup).expect("write backup");
        let mut cfg = AppConfig::default();
        cfg.next_id = 10;
        let summary = import_from_folder(&mut cfg, &dir, false).expect("import v1");
        assert!(summary.contains("修复"));
        let mut ids = vec![cfg.profiles[0].id];
        ids.extend(cfg.profiles[0].items.iter().map(|n| n.id));
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 3, "all ids unique after import");
        assert!(cfg.next_id > cfg.max_id_in_use());
        assert!(cfg.next_id >= 10);
        // v1 备份含剪贴板内容
        assert_eq!(cfg.extended_clipboard[0], "slot0");
        // 悬空例外引用被标记而非伪装
        assert_eq!(cfg.dangling_exception_refs(), 1);
        assert_eq!(
            cfg.exception_name(&crate::model::ExceptionScope::Exception(42), true),
            "（已失效的例外规则）"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_rejects_empty_profiles_and_future_version() {
        let dir = temp_dir("import-reject");
        let mut cfg = AppConfig::default();
        let before = config_json(&cfg);

        fs::write(
            dir.join("profiles_backup.json"),
            r#"{"version": 2, "profiles": []}"#,
        )
        .expect("write empty backup");
        assert!(import_from_folder(&mut cfg, &dir, false).is_err());
        assert_eq!(config_json(&cfg), before);

        fs::write(
            dir.join("profiles_backup.json"),
            r#"{"version": 99, "profiles": [{"id": 1, "name": "P", "items": []}]}"#,
        )
        .expect("write future backup");
        assert!(import_from_folder(&mut cfg, &dir, false).is_err());
        assert_eq!(config_json(&cfg), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_clipboard_gating_and_import_semantics() {
        let dir = temp_dir("clipboard-gate");
        let mut cfg = AppConfig::default();
        cfg.extended_clipboard[0] = "secret-content".into();

        // 不含剪贴板导出：文件里不得出现内容
        export_to_folder(&cfg, &dir, false, false).expect("export without clipboard");
        let text = fs::read_to_string(dir.join("profiles_backup.json")).expect("read backup");
        assert!(!text.contains("secret-content"));

        // 导入不含剪贴板的备份：保留当前剪贴板
        let mut target = AppConfig::default();
        target.extended_clipboard[0] = "keep-me".into();
        import_from_folder(&mut target, &dir, false).expect("import without clipboard");
        assert_eq!(target.extended_clipboard[0], "keep-me");

        // 含剪贴板导出后导入：内容被替换
        export_to_folder(&cfg, &dir, false, true).expect("export with clipboard");
        import_from_folder(&mut target, &dir, false).expect("import with clipboard");
        assert_eq!(target.extended_clipboard[0], "secret-content");

        // 含剪贴板但槽位为空：导入即清空
        cfg.extended_clipboard = vec![String::new(); EXTENDED_CLIPBOARD_SLOTS];
        export_to_folder(&cfg, &dir, false, true).expect("export empty clipboard");
        import_from_folder(&mut target, &dir, false).expect("import empty clipboard");
        assert!(target.extended_clipboard.iter().all(|s| s.is_empty()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deep_json_nesting_rejected_without_crash() {
        let mut deep = String::new();
        for _ in 0..400 {
            deep.push('[');
        }
        for _ in 0..400 {
            deep.push(']');
        }
        assert!(check_json_nesting(deep.as_bytes()).is_err());
        // 字符串内的括号不计深度
        assert!(check_json_nesting(br#"{"a": "[[[[{{{{"}"#).is_ok());

        let dir = temp_dir("deep-json");
        let path = dir.join(CONFIG_FILE_NAME);
        fs::write(&path, &deep).expect("write deep config");
        let report = load_config_from(&path);
        assert!(report.notice.is_some());
        assert!(report.config.profiles[0].items.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_saved_encrypted_and_roundtrips() {
        let dir = temp_dir("clipboard-encrypted");
        let path = dir.join(CONFIG_FILE_NAME);
        let mut cfg = AppConfig::default();
        cfg.extended_clipboard[0] = "top-secret-token-123".into();
        cfg.extended_clipboard[1] = "中文机密内容".into();
        // 其余槽位保持空串
        save_config_to(&path, &cfg).expect("save");
        let text = fs::read_to_string(&path).expect("read saved");
        assert!(
            !text.contains("top-secret-token-123"),
            "no plaintext on disk"
        );
        assert!(!text.contains("中文机密内容"), "no plaintext on disk");
        #[cfg(windows)]
        assert!(text.contains(DPAPI_PREFIX), "windows must use DPAPI");
        #[cfg(not(windows))]
        assert!(text.contains(PLAIN_PREFIX), "non-windows marked fallback");
        // 内存中仍为明文（加密只在序列化边界）
        assert_eq!(cfg.extended_clipboard[0], "top-secret-token-123");

        let loaded = load_config_from(&path);
        assert_eq!(loaded.config.extended_clipboard[0], "top-secret-token-123");
        assert_eq!(loaded.config.extended_clipboard[1], "中文机密内容");
        assert!(loaded.config.extended_clipboard[2].is_empty());

        // 再次保存后 .bak 同样不含明文
        save_config_to(&path, &loaded.config).expect("save again");
        let bak = fs::read_to_string(backup_path(&path)).expect("read bak");
        assert!(!bak.contains("top-secret-token-123"), "bak no plaintext");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_plaintext_clipboard_migrates_on_save() {
        let dir = temp_dir("clipboard-legacy");
        let path = dir.join(CONFIG_FILE_NAME);
        let mut cfg = AppConfig::default();
        cfg.extended_clipboard[0] = "legacy-plain-secret".into();
        // 旧版明文主配置（直接序列化，无加密）
        fs::write(&path, config_json(&cfg)).expect("write legacy");
        let loaded = load_config_from(&path);
        assert_eq!(loaded.config.extended_clipboard[0], "legacy-plain-secret");

        save_config_to(&path, &loaded.config).expect("save migrates");
        let text = fs::read_to_string(&path).expect("read migrated");
        assert!(!text.contains("legacy-plain-secret"), "migrated to cipher");
        let bak = fs::read_to_string(backup_path(&path)).expect("read bak");
        assert!(!bak.contains("legacy-plain-secret"), "bak migrated too");

        let reloaded = load_config_from(&path);
        assert_eq!(reloaded.config.extended_clipboard[0], "legacy-plain-secret");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_slot_codec_edges() {
        assert_eq!(encrypt_clipboard_slot("").expect("empty"), "");
        assert_eq!(decrypt_clipboard_slot("").expect("empty"), "");
        // 无前缀 = 旧明文原样
        assert_eq!(
            decrypt_clipboard_slot("plain old").expect("legacy"),
            "plain old"
        );
        // 损坏密文报错而非静默清空
        assert!(decrypt_clipboard_slot("dpapi:v1:not!base64").is_err());
        assert!(decrypt_clipboard_slot("plain:v1:%%%").is_err());
        // base64 往返（含填充各情形）
        for data in [&b""[..], b"a", b"ab", b"abc", b"abcd", "中文".as_bytes()] {
            assert_eq!(base64_decode(&base64_encode(data)).expect("b64"), data);
        }
        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("ab=c").is_err());
    }
}
