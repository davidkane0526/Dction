//! 内置 GitHub Releases 更新通道（davidkane0526/Dction）。
//!
//! 特性：
//! - 零第三方 HTTP 依赖：Windows 使用系统 WinHTTP（自动遵循系统代理，TLS 1.2/1.3）
//! - 稳定版优先探测 `releases/latest` 302 重定向避免 API 速率限制，失败时回退 REST API；
//!   GitHub 的 latest 不含预发布，所以稳定版通道看不到测试版
//! - 测试版读 Release 列表，在正式版和测试版里取最高的版本；受限流时改读 `releases.atom`
//! - 强制校验 `dction.exe.sha256`（FIPS 180-4）与 PE `MZ` 头和文件大小上限
//! - PowerShell 原子替换脚本：等待旧 PID 退出、`.old.exe` 备份、失败回滚、带 `--updated` 重启

#![allow(dead_code)]

use crate::sha256::verify_sha256_hex;
use serde::Deserialize;
use std::path::Path;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_REPO: &str = "davidkane0526/Dction";
pub const ASSET_NAME: &str = "dction.exe";
pub const CHECKSUM_ASSET_NAME: &str = "dction.exe.sha256";
pub const AFTER_UPDATE_ARG: &str = "--updated";

const MIN_EXE_BYTES: usize = 256 * 1024;
const MAX_EXE_BYTES: usize = 100 * 1024 * 1024;

/// 更新通道。测试版以 GitHub 预发布的形式发布，版本号形如 `0.2.0-beta.3`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateChannel {
    Stable,
    Beta,
}

impl UpdateChannel {
    /// 没存过选择时跟着当前程序走：装的是测试版就继续收测试版。
    pub fn from_key(key: &str) -> Self {
        match key {
            "beta" => Self::Beta,
            "stable" => Self::Stable,
            _ if is_prerelease(CURRENT_VERSION) => Self::Beta,
            _ => Self::Stable,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub release_url: String,
    pub download_url: String,
    pub checksum_url: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate,
    Available(UpdateInfo),
}

#[derive(Debug, Clone)]
pub struct UpdateProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub phase: String,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

/// 解析语义版本号 `v1.2.3` / `1.2.3-beta.4`。
/// 最后一项是预发布序号，正式版取最大值，这样元组可以直接比大小。
pub fn parse_version(raw: &str) -> Option<(u64, u64, u64, u64)> {
    let s = raw.trim();
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    let s = s.split('+').next()?;
    let (core, pre) = match s.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (s, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let pre = match pre {
        Some(p) => p.rsplit('.').next()?.parse::<u64>().unwrap_or(0),
        None => u64::MAX,
    };
    Some((major, minor, patch, pre))
}

pub fn is_prerelease(raw: &str) -> bool {
    parse_version(raw).is_some_and(|v| v.3 != u64::MAX)
}

pub fn is_newer(remote: &str, current: &str) -> bool {
    match (parse_version(remote), parse_version(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

pub fn extract_tag_from_redirect_location(location: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let idx = location.find(marker)?;
    let tail = &location[idx + marker.len()..];
    let tag = tail.split(['?', '#', '/']).next()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

pub fn parse_release_json(bytes: &[u8]) -> Result<Option<UpdateInfo>, String> {
    let rel: GhRelease =
        serde_json::from_slice(bytes).map_err(|e| format!("解析 Release 元数据失败: {e}"))?;
    Ok(release_info(rel))
}

/// Release 列表里版本号最高、文件齐全的一个。
pub fn parse_release_list(bytes: &[u8]) -> Result<Option<UpdateInfo>, String> {
    let list: Vec<GhRelease> =
        serde_json::from_slice(bytes).map_err(|e| format!("解析 Release 列表失败: {e}"))?;
    Ok(list
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(release_info)
        .filter(|i| i.checksum_url.is_some() && parse_version(&i.tag).is_some())
        .max_by_key(|i| parse_version(&i.tag)))
}

/// `releases.atom` 里最高的版本标签。
pub fn newest_tag_in_feed(feed: &str) -> Option<String> {
    feed.split("/releases/tag/")
        .skip(1)
        .filter_map(|s| s.split(['"', '<', '?', '#', '/', '&']).next())
        .filter(|t| parse_version(t).is_some())
        .max_by_key(|t| parse_version(t))
        .map(str::to_owned)
}

/// 只知道标签时，按固定的文件名拼出下载地址。
fn info_from_tag(tag: &str) -> UpdateInfo {
    let base = format!("https://github.com/{GITHUB_REPO}/releases");
    UpdateInfo {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        tag: tag.to_string(),
        release_url: format!("{base}/tag/{tag}"),
        download_url: format!("{base}/download/{tag}/{ASSET_NAME}"),
        checksum_url: Some(format!("{base}/download/{tag}/{CHECKSUM_ASSET_NAME}")),
        notes: String::new(),
    }
}

fn release_info(rel: GhRelease) -> Option<UpdateInfo> {
    let exe_asset = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(ASSET_NAME));
    let exe = exe_asset?;
    let checksum_url = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(CHECKSUM_ASSET_NAME))
        .map(|a| a.browser_download_url.clone());
    let version = rel
        .tag_name
        .trim_start_matches(['v', 'V'])
        .to_string();
    Some(UpdateInfo {
        version,
        tag: rel.tag_name,
        release_url: rel.html_url,
        download_url: exe.browser_download_url.clone(),
        checksum_url,
        notes: rel.body.unwrap_or_default(),
    })
}

pub fn parse_sha256_file(text: &str, asset_name: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(trimmed.to_ascii_lowercase());
    }
    let mut fallback: Option<String> = None;
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut iter = line.split_whitespace();
        let Some(hash) = iter.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if let Some(name) = iter.next() {
            let clean_name = name.trim_start_matches('*');
            if clean_name.eq_ignore_ascii_case(asset_name) {
                return Some(hash.to_ascii_lowercase());
            }
        }
        if fallback.is_none() {
            fallback = Some(hash.to_ascii_lowercase());
        }
    }
    fallback
}

pub fn validate_exe_bytes(bytes: &[u8], expected_sha256: &str) -> Result<(), String> {
    if bytes.len() < MIN_EXE_BYTES {
        return Err(format!("安装包体积异常过小 ({} bytes)", bytes.len()));
    }
    if bytes.len() > MAX_EXE_BYTES {
        return Err(format!("安装包超出大小上限 ({} bytes)", bytes.len()));
    }
    if bytes.len() < 2 || bytes[0] != b'M' || bytes[1] != b'Z' {
        return Err("下载文件不是有效的 Windows 可执行文件（缺少 MZ 头）".into());
    }
    if !verify_sha256_hex(bytes, expected_sha256) {
        return Err("SHA-256 校验失败，安装包可能已损坏或被篡改".into());
    }
    Ok(())
}

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// 更新换下来的旧程序：`dction.exe.old.exe` 或 `dction.exe.数字.old.exe`。
fn is_old_copy(name: &str, head: &str) -> bool {
    let mid = name.strip_prefix(head).and_then(|r| r.strip_suffix("old.exe"));
    mid.is_some_and(|m| m.is_empty() || m.strip_suffix('.').is_some_and(|n| n.parse::<u32>().is_ok()))
}

pub fn build_swap_script(old_exe: &Path, new_exe: &Path, pid: u32) -> String {
    let old_s = ps_quote(&old_exe.to_string_lossy());
    let new_s = ps_quote(&new_exe.to_string_lossy());
    let bak_s = ps_quote(&format!("{}.old.exe", old_exe.to_string_lossy()));
    // AI 助手开着的 `--mcp` 会占住旧文件：删不掉就换个名字，运行中的程序可以改名
    let spare_s = ps_quote(&format!("{}.{pid}.old.exe", old_exe.to_string_lossy()));
    format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         $old = {old_s}\r\n\
         $new = {new_s}\r\n\
         $bak = {bak_s}\r\n\
         $procId = {pid}\r\n\
         for ($i = 0; $i -lt 150; $i++) {{\r\n\
           if (-not (Get-Process -Id $procId -ErrorAction SilentlyContinue)) {{ break }}\r\n\
           Start-Sleep -Milliseconds 200\r\n\
         }}\r\n\
         $moved = $false\r\n\
         try {{\r\n\
           for ($attempt = 0; $attempt -lt 5; $attempt++) {{\r\n\
             try {{\r\n\
               if (Test-Path -LiteralPath $bak) {{ try {{ Remove-Item -LiteralPath $bak -Force }} catch {{ $bak = {spare_s} }} }}\r\n\
               if (Test-Path -LiteralPath $old) {{ Move-Item -LiteralPath $old -Destination $bak -Force }}\r\n\
               Move-Item -LiteralPath $new -Destination $old -Force\r\n\
               $moved = $true\r\n\
               break\r\n\
             }} catch {{\r\n\
               if (-not $moved -and (Test-Path -LiteralPath $bak) -and -not (Test-Path -LiteralPath $old)) {{\r\n\
                 Move-Item -LiteralPath $bak -Destination $old -Force -ErrorAction SilentlyContinue\r\n\
               }}\r\n\
               if ($attempt -eq 4) {{ throw }}\r\n\
               Start-Sleep -Milliseconds 300\r\n\
             }}\r\n\
           }}\r\n\
           Start-Process -FilePath $old -ArgumentList '{AFTER_UPDATE_ARG}'\r\n\
         }} catch {{\r\n\
           if (-not $moved -and (Test-Path -LiteralPath $bak) -and -not (Test-Path -LiteralPath $old)) {{\r\n\
             Move-Item -LiteralPath $bak -Destination $old -Force -ErrorAction SilentlyContinue\r\n\
           }}\r\n\
         }} finally {{\r\n\
           Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\r\n\
         }}\r\n"
    )
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
        WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_OPTION_SECURE_PROTOCOLS,
        WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    struct HttpHandle(*mut c_void);
    impl Drop for HttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn parse_https_url(url: &str) -> Result<(String, u16, String), String> {
        let rest = url
            .strip_prefix("https://")
            .ok_or_else(|| format!("仅支持 HTTPS 更新链接: {url}"))?;
        let (host_port, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = match host_port.rsplit_once(':') {
            Some((h, p)) => (
                h.to_string(),
                p.parse::<u16>()
                    .map_err(|_| format!("无效端口: {p}"))?,
            ),
            None => (host_port.to_string(), 443),
        };
        if host.is_empty() {
            return Err("更新 URL 主机名为空".into());
        }
        Ok((host, port, path.to_string()))
    }

    fn query_header_string(hreq: *mut c_void, level: u32) -> Option<String> {
        let mut size: u32 = 0;
        unsafe {
            let _ = WinHttpQueryHeaders(
                hreq,
                level,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
            );
            if size == 0 {
                return None;
            }
            let mut buf = vec![0u16; (size as usize + 1) / 2 + 1];
            let mut out_bytes = (buf.len() * 2) as u32;
            if WinHttpQueryHeaders(
                hreq,
                level,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut c_void,
                &mut out_bytes,
                std::ptr::null_mut(),
            ) == 0
            {
                return None;
            }
            let units = (out_bytes as usize) / 2;
            let s = String::from_utf16_lossy(&buf[..units.min(buf.len())]);
            Some(s.trim_end_matches('\0').trim().to_string())
        }
    }

    fn winhttp_get(
        url: &str,
        follow_redirects: bool,
        accept: Option<&str>,
        max_bytes: usize,
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<(u32, Option<String>, Vec<u8>), String> {
        let (host, port, path) = parse_https_url(url)?;
        let ua = to_wide(&format!("Dction-Updater/{CURRENT_VERSION}"));
        let session = unsafe {
            let s = WinHttpOpen(
                ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            );
            if s.is_null() {
                WinHttpOpen(
                    ua.as_ptr(),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                )
            } else {
                s
            }
        };
        if session.is_null() {
            return Err("初始化 WinHTTP 失败".into());
        }
        let session = HttpHandle(session);
        unsafe {
            let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 60_000);
            let protos: u32 =
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            let _ = WinHttpSetOption(
                session.0,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                &protos as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }

        let whost = to_wide(&host);
        let conn = unsafe { WinHttpConnect(session.0, whost.as_ptr(), port, 0) };
        if conn.is_null() {
            return Err(format!("连接 {host} 失败"));
        }
        let conn = HttpHandle(conn);

        let verb = to_wide("GET");
        let wpath = to_wide(&path);
        let req = unsafe {
            WinHttpOpenRequest(
                conn.0,
                verb.as_ptr(),
                wpath.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if req.is_null() {
            return Err("创建 HTTP 请求失败".into());
        }
        let req = HttpHandle(req);

        unsafe {
            let policy: u32 = if follow_redirects {
                WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
            } else {
                WINHTTP_OPTION_REDIRECT_POLICY_NEVER
            };
            let _ = WinHttpSetOption(
                req.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                &policy as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }

        let headers_wide = accept.map(|a| to_wide(&format!("Accept: {a}\r\n")));
        let (headers_ptr, headers_len) = match &headers_wide {
            Some(h) => (h.as_ptr(), (h.len() - 1) as u32),
            None => (std::ptr::null(), 0),
        };
        let sent = unsafe {
            WinHttpSendRequest(
                req.0,
                headers_ptr,
                headers_len,
                std::ptr::null(),
                0,
                0,
                0,
            )
        };
        if sent == 0 {
            return Err("发送更新请求失败（请检查网络连接）".into());
        }
        let recvd = unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) };
        if recvd == 0 {
            return Err("接收更新响应失败（请检查网络或代理）".into());
        }

        let mut status: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        unsafe {
            let _ = WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut status_len,
                std::ptr::null_mut(),
            );
        }

        let location = query_header_string(req.0, WINHTTP_QUERY_LOCATION);
        if !follow_redirects && (300..400).contains(&status) {
            return Ok((status, location, Vec::new()));
        }

        let total = query_header_string(req.0, WINHTTP_QUERY_CONTENT_LENGTH)
            .and_then(|s| s.parse::<u64>().ok());

        let mut body = Vec::new();
        loop {
            let mut avail: u32 = 0;
            let ok = unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) };
            if ok == 0 {
                return Err("读取响应长度失败".into());
            }
            if avail == 0 {
                break;
            }
            if body.len().saturating_add(avail as usize) > max_bytes {
                return Err("响应体积超过安全上限".into());
            }
            let start = body.len();
            body.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            let ok = unsafe {
                WinHttpReadData(
                    req.0,
                    body[start..].as_mut_ptr() as *mut c_void,
                    avail,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err("读取响应数据失败".into());
            }
            body.truncate(start + read as usize);
            on_progress(body.len() as u64, total);
        }
        Ok((status, location, body))
    }

    pub fn check_for_updates(channel: UpdateChannel) -> Result<CheckOutcome, String> {
        let found = match channel {
            UpdateChannel::Stable => return check_stable(),
            UpdateChannel::Beta => newest_release()?,
        };
        Ok(match found {
            Some(info) if is_newer(&info.tag, CURRENT_VERSION) => CheckOutcome::Available(info),
            _ => CheckOutcome::UpToDate,
        })
    }

    /// 正式版和测试版里最新的一个。
    pub(super) fn newest_release() -> Result<Option<UpdateInfo>, String> {
        let api = format!("https://api.github.com/repos/{GITHUB_REPO}/releases?per_page=30");
        let accept = Some("application/vnd.github+json");
        if let Ok((200, _, body)) = winhttp_get(&api, true, accept, 4 * 1024 * 1024, |_, _| {}) {
            if let Ok(found) = parse_release_list(&body) {
                return Ok(found);
            }
        }
        newest_in_feed()
    }

    pub(super) fn newest_in_feed() -> Result<Option<UpdateInfo>, String> {
        let feed = format!("https://github.com/{GITHUB_REPO}/releases.atom");
        let (status, _, body) = winhttp_get(&feed, true, None, 4 * 1024 * 1024, |_, _| {})?;
        if status != 200 {
            return Err(format!("检查更新失败 (HTTP {status})"));
        }
        let tag = newest_tag_in_feed(&String::from_utf8_lossy(&body));
        Ok(tag.map(|t| info_from_tag(&t)))
    }

    fn check_stable() -> Result<CheckOutcome, String> {
        let latest_web = format!("https://github.com/{GITHUB_REPO}/releases/latest");
        if let Ok((status, Some(loc), _)) =
            winhttp_get(&latest_web, false, None, 1024 * 1024, |_, _| {})
        {
            if (300..400).contains(&status) {
                if let Some(tag) = extract_tag_from_redirect_location(&loc) {
                    if !is_newer(&tag, CURRENT_VERSION) {
                        return Ok(CheckOutcome::UpToDate);
                    }
                    let mut info = info_from_tag(&tag);
                    // 可选：拉取 Release 说明（失败不影响更新检测）
                    let api_tag =
                        format!("https://api.github.com/repos/{GITHUB_REPO}/releases/tags/{tag}");
                    if let Ok((200, _, body)) = winhttp_get(
                        &api_tag,
                        true,
                        Some("application/vnd.github+json"),
                        4 * 1024 * 1024,
                        |_, _| {},
                    ) {
                        if let Ok(Some(meta)) = parse_release_json(&body) {
                            info = meta;
                        }
                    }
                    return Ok(CheckOutcome::Available(info));
                }
            } else if status == 404 {
                return Ok(CheckOutcome::UpToDate);
            }
        }

        // 回退 GitHub REST API
        let api_url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
        let (status, _, body) = winhttp_get(
            &api_url,
            true,
            Some("application/vnd.github+json"),
            4 * 1024 * 1024,
            |_, _| {},
        )?;
        if status == 404 {
            return Ok(CheckOutcome::UpToDate);
        }
        if status != 200 {
            return Err(format!("检查更新失败 (HTTP {status})"));
        }
        match parse_release_json(&body)? {
            Some(info) if is_newer(&info.tag, CURRENT_VERSION) => Ok(CheckOutcome::Available(info)),
            _ => Ok(CheckOutcome::UpToDate),
        }
    }

    pub fn download_and_install(
        info: &UpdateInfo,
        on_progress: impl Fn(UpdateProgress),
    ) -> Result<(), String> {
        let checksum_url = info
            .checksum_url
            .as_deref()
            .ok_or_else(|| "该版本缺少 SHA-256 校验文件，已取消自动安装".to_string())?;

        on_progress(UpdateProgress {
            downloaded: 0,
            total: None,
            phase: "校验元数据".into(),
        });
        let (cs_status, _, cs_body) =
            winhttp_get(checksum_url, true, None, 64 * 1024, |_, _| {})?;
        if cs_status != 200 {
            return Err(format!("下载校验文件失败 (HTTP {cs_status})"));
        }
        let cs_text = String::from_utf8_lossy(&cs_body);
        let expected_sha = parse_sha256_file(&cs_text, ASSET_NAME)
            .ok_or_else(|| "校验文件格式无效".to_string())?;

        on_progress(UpdateProgress {
            downloaded: 0,
            total: None,
            phase: "下载安装包".into(),
        });
        let (exe_status, _, exe_bytes) =
            winhttp_get(&info.download_url, true, None, MAX_EXE_BYTES, |dl, total| {
                on_progress(UpdateProgress {
                    downloaded: dl,
                    total,
                    phase: "下载安装包".into(),
                });
            })?;
        if exe_status != 200 {
            return Err(format!("下载更新包失败 (HTTP {exe_status})"));
        }

        on_progress(UpdateProgress {
            downloaded: exe_bytes.len() as u64,
            total: Some(exe_bytes.len() as u64),
            phase: "校验完整性".into(),
        });
        validate_exe_bytes(&exe_bytes, &expected_sha)?;

        let current_exe =
            std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
        let dir = current_exe
            .parent()
            .ok_or_else(|| "无法确定程序目录".to_string())?;
        let new_exe = dir.join("dction.new.exe");
        let script_path = dir.join("dction.update.ps1");

        std::fs::write(&new_exe, &exe_bytes)
            .map_err(|e| format!("写入临时更新包失败（请检查目录写权限）: {e}"))?;
        let script = build_swap_script(&current_exe, &new_exe, std::process::id());
        if let Err(e) = std::fs::write(&script_path, script.as_bytes()) {
            let _ = std::fs::remove_file(&new_exe);
            return Err(format!("写入更新脚本失败: {e}"));
        }

        std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
            .arg(&script_path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| {
                let _ = std::fs::remove_file(&new_exe);
                let _ = std::fs::remove_file(&script_path);
                format!("启动更新脚本失败: {e}")
            })?;

        Ok(())
    }

    pub fn cleanup_stale_update_files() {
        let Ok(current_exe) = std::env::current_exe() else {
            return;
        };
        let Some(dir) = current_exe.parent() else {
            return;
        };
        let head = current_exe.file_name().map(|n| format!("{}.", n.to_string_lossy()));
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            // 还被占着的删不掉，下次启动再试
            if head.as_ref().is_some_and(|h| is_old_copy(&name, h)) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        let _ = std::fs::remove_file(dir.join("dction.new.exe"));
        let _ = std::fs::remove_file(dir.join("dction.update.ps1"));
    }

    /// 软件内更新只换程序，安装目录里给快捷方式用的 `dction.ico` 在这里跟着换。
    /// 没有这个文件的是免安装的，图标在程序里，刚更新完也要让系统重读。
    pub fn refresh_icon(updated: bool) {
        let new = crate::ui::mark::ICO;
        let ico = std::env::current_exe().map(|p| p.with_file_name("dction.ico"));
        let stale = ico.is_ok_and(|p| {
            std::fs::read(&p).is_ok_and(|old| old != new) && std::fs::write(&p, new).is_ok()
        });
        if stale || updated {
            std::thread::spawn(reload_icons);
        }
    }

    /// 让系统重读图标。固定在任务栏的不理会总的通知，要等系统清掉旧图后对快捷方式逐个说。
    pub fn reload_icons() {
        use windows_sys::Win32::UI::Shell::{
            SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNE_UPDATEITEM, SHCNF_FLUSH, SHCNF_IDLIST,
            SHCNF_PATHW,
        };
        let none = std::ptr::null();
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST | SHCNF_FLUSH, none, none) };
        std::thread::sleep(std::time::Duration::from_secs(3));
        let Some(data) = std::env::var_os("APPDATA").map(std::path::PathBuf::from) else {
            return;
        };
        for dir in [
            r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar",
            r"Microsoft\Windows\Start Menu\Programs",
        ] {
            for f in std::fs::read_dir(data.join(dir)).into_iter().flatten().flatten() {
                let path = f.path();
                if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
                    let path = to_wide(&path.to_string_lossy());
                    let (event, how) = (SHCNE_UPDATEITEM as i32, SHCNF_PATHW | SHCNF_FLUSH);
                    unsafe { SHChangeNotify(event, how, path.as_ptr().cast(), none) };
                }
            }
        }
    }

    pub fn open_release_page(url: &str) {
        if !url.starts_with("https://") {
            return;
        }
        let op = to_wide("open");
        let wurl = to_wide(url);
        unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                wurl.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            );
        }
    }
}

#[cfg(windows)]
pub use win::{
    check_for_updates, cleanup_stale_update_files, download_and_install, open_release_page,
    refresh_icon, reload_icons,
};

#[cfg(not(windows))]
pub fn check_for_updates(_channel: UpdateChannel) -> Result<CheckOutcome, String> {
    Err("自动更新仅支持 Windows 构建".into())
}

#[cfg(not(windows))]
pub fn download_and_install(
    _info: &UpdateInfo,
    _on_progress: impl Fn(UpdateProgress),
) -> Result<(), String> {
    Err("自动更新仅支持 Windows 构建".into())
}

#[cfg(not(windows))]
pub fn cleanup_stale_update_files() {}

#[cfg(not(windows))]
pub fn refresh_icon(_updated: bool) {}

#[cfg(not(windows))]
pub fn reload_icons() {}

#[cfg(not(windows))]
pub fn open_release_page(_url: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_and_compare() {
        assert_eq!(parse_version("v0.1.0"), Some((0, 1, 0, u64::MAX)));
        assert_eq!(parse_version("1.2.3"), Some((1, 2, 3, u64::MAX)));
        assert_eq!(parse_version("V2.4"), Some((2, 4, 0, u64::MAX)));
        assert_eq!(parse_version("v1.2.3-beta.12"), Some((1, 2, 3, 12)));
        assert_eq!(parse_version("invalid"), None);
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.0.9", "0.1.0"));
        // 测试版：序号按数字比，正式版高于同号的测试版
        assert!(is_newer("v0.2.0-beta.10", "0.2.0-beta.9"));
        assert!(is_newer("v0.2.0", "0.2.0-beta.10"));
        assert!(!is_newer("v0.2.0-beta.1", "0.2.0"));
        assert!(is_newer("v0.2.0-beta.1", "0.1.99"));
        assert!(!is_newer("v0.1.99", "0.2.0-beta.1"));
    }

    #[test]
    fn beta_channel_takes_the_highest_complete_release() {
        let rel = |tag: &str, draft: bool, sum: bool| {
            let sum = if sum {
                r#",{"name":"dction.exe.sha256","browser_download_url":"https://e/s"}"#
            } else {
                ""
            };
            format!(
                r#"{{"tag_name":"{tag}","draft":{draft},"body":null,"assets":[{{"name":"dction.exe","browser_download_url":"https://e/x"}}{sum}]}}"#
            )
        };
        let list = [
            rel("v0.1.9", false, true),
            rel("v0.2.0-beta.9", false, true),
            rel("v0.2.0-beta.10", false, true),
            rel("v0.2.0-beta.11", false, false),
            rel("v0.3.0-beta.1", true, true),
        ];
        let json = format!("[{}]", list.join(","));
        let got = parse_release_list(json.as_bytes()).unwrap().unwrap();
        assert_eq!(got.tag, "v0.2.0-beta.10");
        assert_eq!(parse_release_list(b"[]").unwrap(), None);

        let feed = r#"<link href="https://github.com/o/r/releases/tag/v0.1.9"/>
            <link href="https://github.com/o/r/releases/tag/v0.2.0-beta.2"/>
            <link href="https://github.com/o/r/releases/tag/nightly"/>"#;
        assert_eq!(newest_tag_in_feed(feed).as_deref(), Some("v0.2.0-beta.2"));
    }

    /// 真的连 GitHub，两条路都要能读到带校验文件的版本。
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn beta_channel_reads_github() {
        let api = win::newest_release().unwrap().unwrap();
        let feed = win::newest_in_feed().unwrap().unwrap();
        println!("{} {}", api.tag, feed.tag);
        assert_eq!(api.tag, feed.tag);
        assert_eq!(api.download_url, feed.download_url);
        assert_eq!(api.checksum_url, feed.checksum_url);
    }

    #[test]
    fn redirect_and_release_json_parsing() {
        assert_eq!(
            extract_tag_from_redirect_location(
                "https://github.com/davidkane0526/Dction/releases/tag/v0.2.0"
            ),
            Some("v0.2.0".into())
        );
        let sample = br#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/davidkane0526/Dction/releases/tag/v0.2.0",
            "body": "Notes here",
            "assets": [
                {"name": "dction.exe", "browser_download_url": "https://example.com/dction.exe"},
                {"name": "dction.exe.sha256", "browser_download_url": "https://example.com/dction.exe.sha256"}
            ]
        }"#;
        let info = parse_release_json(sample).unwrap().unwrap();
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.tag, "v0.2.0");
        assert!(info.checksum_url.is_some());
    }

    #[test]
    fn sha256_file_and_exe_validation() {
        let mut fake = vec![0u8; MIN_EXE_BYTES + 16];
        fake[0] = b'M';
        fake[1] = b'Z';
        let hex = crate::sha256::sha256_hex(&fake);
        let formatted = format!("{hex}  dction.exe\n");
        assert_eq!(parse_sha256_file(&formatted, ASSET_NAME).as_deref(), Some(hex.as_str()));
        assert_eq!(parse_sha256_file(&hex, ASSET_NAME).as_deref(), Some(hex.as_str()));
        assert!(validate_exe_bytes(&fake, &hex).is_ok());

        fake[0] = b'X';
        assert!(validate_exe_bytes(&fake, &hex).is_err());
        assert!(validate_exe_bytes(&[b'M', b'Z'], &hex).is_err());
    }

    #[test]
    fn swap_script_escapes_single_quotes() {
        let script = build_swap_script(
            Path::new(r"C:\Program's\Dction\dction.exe"),
            Path::new(r"C:\Program's\Dction\dction.new.exe"),
            42,
        );
        assert!(script.contains("Program''s"));
        assert!(script.contains("--updated"));
        assert!(script.contains("$procId = 42"));
        assert!(script.contains("dction.exe.42.old.exe'"));
        for (name, old) in [
            ("dction.exe.old.exe", true),
            ("dction.exe.42.old.exe", true),
            ("dction.exe", false),
            ("dction.exe.mine.old.exe", false),
            ("other.exe.old.exe", false),
        ] {
            assert_eq!(is_old_copy(name, "dction.exe."), old, "{name}");
        }
    }
}
