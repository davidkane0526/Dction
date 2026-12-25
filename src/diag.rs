//! 给 AI 助手看的诊断：进程占用、系统内存、日志和崩溃记录。只读，在 `--mcp` 进程里做。
//!
//! 全部走系统公开的查询接口，不装驱动；权限不够看的进程会照实说明。

use std::collections::{HashMap, HashSet};
use std::ptr::null_mut;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, FILETIME, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::EventLog::{
    EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender,
    EvtRenderEventXml,
};
use windows_sys::Win32::System::ProcessStatus::{
    GetPerformanceInfo, GetProcessMemoryInfo, PERFORMANCE_INFORMATION, PROCESS_MEMORY_COUNTERS,
    PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetGuiResources, GetProcessHandleCount, GetProcessTimes, OpenProcess,
    GR_GDIOBJECTS, GR_USEROBJECTS, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::logs;

type Out = Result<Value, String>;

const MAX_WATCH_S: u64 = 30;
const MAX_PROCESSES: usize = 20;
const MAX_EVENTS: usize = 60;
const MAX_LINES: usize = 150;
const MAX_REPORT: usize = 12_000;

fn mb(bytes: usize) -> f64 {
    (bytes as f64 / 1_048_576.0 * 10.0).round() / 10.0
}

// ---------------------------------------------------------------- 进程

struct Proc {
    pid: u32,
    threads: u32,
    name: String,
}

fn processes() -> Vec<Proc> {
    let mut out = Vec::new();
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if all == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(all, &mut e) != 0;
        while more {
            let n = e
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(e.szExeFile.len());
            out.push(Proc {
                pid: e.th32ProcessID,
                threads: e.cntThreads,
                name: String::from_utf16_lossy(&e.szExeFile[..n]),
            });
            more = Process32NextW(all, &mut e) != 0;
        }
        CloseHandle(all);
    }
    out
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// 只要查询权限；拿不到完整的就用受限的那种，少几项。
fn open(pid: u32) -> Option<Handle> {
    [PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION]
        .into_iter()
        .map(|how| unsafe { OpenProcess(how, 0, pid) })
        .find(|h| !h.is_null())
        .map(Handle)
}

fn memory(h: &Handle) -> Option<PROCESS_MEMORY_COUNTERS_EX> {
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = std::mem::size_of_val(&m) as u32;
        let at = (&mut m as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>();
        (GetProcessMemoryInfo(h.0, at, size) != 0).then_some(m)
    }
}

fn ticks(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// (用掉的处理器秒数, 已运行秒数)
fn times(h: &Handle) -> Option<(f64, u64)> {
    unsafe {
        let mut t: [FILETIME; 4] = std::mem::zeroed();
        let [born, dead, kernel, user] = &mut t;
        if GetProcessTimes(h.0, born, dead, kernel, user) == 0 {
            return None;
        }
        // FILETIME 从 1601 年算起，单位 100 纳秒
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?;
        let up = (now.as_secs() + 11_644_473_600).saturating_sub(ticks(t[0]) / 10_000_000);
        Some(((ticks(t[2]) + ticks(t[3])) as f64 / 1e7, up))
    }
}

fn describe(p: &Proc) -> Value {
    let mut v = json!({ "pid": p.pid, "name": p.name, "threads": p.threads });
    if p.pid == unsafe { GetCurrentProcessId() } {
        v["role"] = "the MCP connection you are using, not the main app".into();
    }
    let Some(h) = open(p.pid) else {
        v["note"] = "Windows does not let this user look inside this process".into();
        return v;
    };
    if let Some(m) = memory(&h) {
        v["private_mb"] = mb(m.PrivateUsage).into();
        v["working_set_mb"] = mb(m.WorkingSetSize).into();
        v["peak_working_set_mb"] = mb(m.PeakWorkingSetSize).into();
        v["kernel_paged_pool_kb"] = (m.QuotaPagedPoolUsage / 1024).into();
        v["kernel_nonpaged_pool_kb"] = (m.QuotaNonPagedPoolUsage / 1024).into();
        v["page_faults"] = m.PageFaultCount.into();
    }
    if let Some((cpu, up)) = times(&h) {
        v["cpu_seconds"] = cpu.into();
        v["running_seconds"] = up.into();
    }
    unsafe {
        let mut n = 0;
        if GetProcessHandleCount(h.0, &mut n) != 0 {
            v["handles"] = n.into();
        }
        v["gdi_objects"] = GetGuiResources(h.0, GR_GDIOBJECTS).into();
        v["user_objects"] = GetGuiResources(h.0, GR_USEROBJECTS).into();
    }
    v
}

/// 隔一秒看一次，好看出是不是一直在涨。
fn watch(found: &[Proc], seconds: u64) -> HashMap<u32, Value> {
    let open: Vec<(u32, Handle)> = found
        .iter()
        .filter_map(|p| Some((p.pid, open(p.pid)?)))
        .collect();
    let mut seen: HashMap<u32, Vec<f64>> = HashMap::new();
    let cpu = |h: &Handle| times(h).map_or(0.0, |t| t.0);
    let before: Vec<f64> = open.iter().map(|(_, h)| cpu(h)).collect();
    for i in 0..=seconds {
        if i > 0 {
            std::thread::sleep(Duration::from_secs(1));
        }
        for (pid, h) in &open {
            if let Some(m) = memory(h) {
                seen.entry(*pid).or_default().push(mb(m.PrivateUsage));
            }
        }
    }
    let mut out = HashMap::new();
    for ((pid, h), was) in open.iter().zip(before) {
        let Some(all) = seen.remove(pid) else {
            continue;
        };
        let grown = all.last().unwrap_or(&0.0) - all.first().unwrap_or(&0.0);
        let used = (cpu(h) - was).max(0.0) / seconds as f64 * 100.0;
        out.insert(
            *pid,
            json!({
                "seconds": seconds,
                "private_mb": all,
                "change_mb": (grown * 10.0).round() / 10.0,
                "cpu_percent_of_one_core": used.round(),
            }),
        );
    }
    out
}

/// `app` 留空就是 Dction 自己。
pub fn check_process(app: &str, pid: Option<u64>, seconds: u64) -> Out {
    let app = if app.is_empty() && pid.is_none() {
        "dction.exe"
    } else {
        app
    };
    let mut found = processes();
    found.retain(|p| match pid {
        Some(i) => p.pid as u64 == i,
        None => crate::flow::same_app(&p.name, app),
    });
    if found.is_empty() {
        return Err("no such process is running; see check_system for the biggest ones".into());
    }
    let count = found.len();
    // 太多时先看占得多的
    let size = |p: &Proc| {
        open(p.pid)
            .and_then(|h| memory(&h))
            .map_or(0, |m| m.PrivateUsage)
    };
    found.sort_by_cached_key(|p| std::cmp::Reverse(size(p)));
    let total: usize = found.iter().map(size).sum();
    found.truncate(MAX_PROCESSES);
    let mut watched = match seconds.min(MAX_WATCH_S) {
        0 => HashMap::new(),
        s => watch(&found, s),
    };
    let list: Vec<Value> = found
        .iter()
        .map(|p| {
            let mut v = describe(p);
            if let Some(w) = watched.remove(&p.pid) {
                v["watched"] = w;
            }
            v
        })
        .collect();
    Ok(json!({ "count": count, "total_private_mb": mb(total), "processes": list }))
}

pub fn check_system() -> Out {
    let mut p: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&p) as u32;
    if unsafe { GetPerformanceInfo(&mut p, size) } == 0 {
        return Err(format!("Windows error {}", unsafe { GetLastError() }));
    }
    let pages = |n: usize| mb(n * p.PageSize);
    // 同名的合在一起，浏览器有几十个进程
    let mut by: HashMap<String, (usize, usize)> = HashMap::new();
    let mut hidden = 0;
    for q in processes() {
        match open(q.pid).and_then(|h| memory(&h)) {
            Some(m) => {
                let e = by.entry(q.name).or_default();
                e.0 += m.PrivateUsage;
                e.1 += 1;
            }
            None => hidden += 1,
        }
    }
    let mut top: Vec<_> = by.into_iter().collect();
    top.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    let top: Vec<Value> = top
        .into_iter()
        .take(MAX_PROCESSES)
        .map(|(name, (n, c))| json!({ "name": name, "private_mb": mb(n), "processes": c }))
        .collect();
    Ok(json!({
        "memory_mb": { "total": pages(p.PhysicalTotal), "available": pages(p.PhysicalAvailable) },
        "commit_mb": { "used": pages(p.CommitTotal), "limit": pages(p.CommitLimit), "peak": pages(p.CommitPeak) },
        "kernel_mb": { "paged_pool": pages(p.KernelPaged), "nonpaged_pool": pages(p.KernelNonpaged) },
        "system_cache_mb": pages(p.SystemCache),
        "processes": p.ProcessCount,
        "threads": p.ThreadCount,
        "handles": p.HandleCount,
        "running_seconds": unsafe { GetTickCount64() } / 1000,
        "biggest": top,
        "not_visible": hidden,
    }))
}

// ---------------------------------------------------------------- 日志与崩溃

pub fn read_log(problems: bool, find: &str) -> Out {
    let find = find.to_lowercase();
    let mut lines: Vec<String> = logs::saved()
        .into_iter()
        .filter(|l| !problems || l.level != logs::Level::Info)
        .map(|l| l.full())
        .filter(|l| find.is_empty() || l.to_lowercase().contains(&find))
        .collect();
    lines.truncate(MAX_LINES);
    Ok(json!({ "newest_first": lines, "folder": logs::dir().display().to_string() }))
}

/// 事件里的一段文字；`from` 之后第一个 `<tag ...>` 的属性和内容。
fn element<'a>(xml: &'a str, tag: &str) -> Option<(&'a str, &'a str, &'a str)> {
    let mut from = 0;
    loop {
        let at = from + xml[from..].find(&format!("<{tag}"))?;
        let rest = &xml[at + 1 + tag.len()..];
        from = at + 1;
        if !rest.starts_with([' ', '>', '/']) {
            continue;
        }
        let end = rest.find('>')?;
        let attrs = &rest[..end];
        let after = &rest[end + 1..];
        if attrs.ends_with('/') {
            return Some((attrs, "", after));
        }
        let close = after.find(&format!("</{tag}>"))?;
        return Some((attrs, &after[..close], &after[close..]));
    }
}

fn attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let at = attrs.find(&format!("{name}="))? + name.len() + 1;
    let quote = attrs[at..].chars().next()?;
    attrs[at + 1..].split(quote).next()
}

fn plain(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn event(xml: &str) -> Option<Value> {
    let source = attr(element(xml, "Provider")?.0, "Name")?.to_owned();
    let code: u32 = element(xml, "EventID")?.1.trim().parse().ok()?;
    let at = attr(element(xml, "TimeCreated")?.0, "SystemTime")?;
    let at = DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Local);
    let what = match (source.as_str(), code) {
        ("Application Error", _) => "program crashed",
        ("Application Hang", _) => "program stopped responding",
        (".NET Runtime", _) => "unhandled .NET exception",
        ("Microsoft-Windows-WER-SystemErrorReporting", _) => "blue screen",
        ("Microsoft-Windows-Kernel-Power", _) => {
            "restarted without shutting down (power loss, reset or freeze)"
        }
        ("Microsoft-Windows-Resource-Exhaustion-Detector", _) => "Windows ran low on memory",
        ("Microsoft-Windows-WHEA-Logger", _) => "hardware error",
        _ => "other",
    };
    let mut details = serde_json::Map::new();
    let mut rest = xml;
    while let Some((attrs, text, after)) = element(rest, "Data") {
        rest = after;
        let text: String = plain(text.trim()).chars().take(600).collect();
        if !text.is_empty() && details.len() < 24 {
            let name =
                attr(attrs, "Name").map_or_else(|| format!("{}", details.len() + 1), str::to_owned);
            details.insert(name, text.into());
        }
    }
    Some(json!({
        "time": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        "what": what,
        "source": source,
        "event_id": code,
        "details": details,
    }))
}

struct Evt(isize);

impl Drop for Evt {
    fn drop(&mut self) {
        unsafe { EvtClose(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// 某个日志里最近的事件，新的在前。
fn events(
    channel: &str,
    sources: &[(&str, &str)],
    days: u64,
    keep: &dyn Fn(&str) -> bool,
) -> Result<Vec<Value>, u32> {
    let one = |(name, ids): &(&str, &str)| match *ids {
        "" => format!("Provider[@Name='{name}']"),
        ids => format!("(Provider[@Name='{name}'] and ({ids}))"),
    };
    let any: Vec<String> = sources.iter().map(one).collect();
    let q = format!(
        "*[System[({}) and TimeCreated[timediff(@SystemTime) <= {}]]]",
        any.join(" or "),
        days * 86_400_000
    );
    let mut out = Vec::new();
    unsafe {
        let how = EvtQueryChannelPath | EvtQueryReverseDirection;
        let all = EvtQuery(0, wide(channel).as_ptr(), wide(&q).as_ptr(), how as u32);
        if all == 0 {
            return Err(GetLastError());
        }
        let all = Evt(all);
        let mut buf: Vec<u16> = Vec::new();
        while out.len() < MAX_EVENTS {
            let (mut h, mut got) = (0isize, 0);
            if EvtNext(all.0, 1, &mut h, 2000, 0, &mut got) == 0 || got == 0 {
                break;
            }
            let h = Evt(h);
            let (mut used, mut props) = (0, 0);
            EvtRender(
                0,
                h.0,
                EvtRenderEventXml as u32,
                0,
                null_mut(),
                &mut used,
                &mut props,
            );
            buf.resize(used as usize / 2 + 1, 0);
            let size = buf.len() as u32 * 2;
            if EvtRender(
                0,
                h.0,
                EvtRenderEventXml as u32,
                size,
                buf.as_mut_ptr().cast(),
                &mut used,
                &mut props,
            ) == 0
            {
                continue;
            }
            let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            let xml = String::from_utf16_lossy(&buf[..n]);
            if keep(&xml) {
                out.extend(event(&xml));
            }
        }
    }
    Ok(out)
}

fn stamp(t: SystemTime) -> String {
    DateTime::<Local>::from(t)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// Dction 自己的崩溃报告，最新的一份带正文。
fn own_reports(since: SystemTime) -> Vec<Value> {
    let mut all = logs::crash_reports();
    all.retain(|(t, _)| *t >= since);
    let mut out = Vec::new();
    for (i, (t, p)) in all.into_iter().enumerate() {
        let mut v = json!({ "time": stamp(t), "file": p.display().to_string() });
        if i == 0 {
            let text = std::fs::read(&p).unwrap_or_default();
            let text: String = String::from_utf8_lossy(&text)
                .chars()
                .take(MAX_REPORT)
                .collect();
            v["text"] = text.into();
        }
        out.push(v);
    }
    out
}

fn dumps(since: SystemTime, notes: &mut Vec<String>) -> Vec<Value> {
    let var = |v: &str| std::env::var(v).unwrap_or_default();
    let mut out = Vec::new();
    for dir in [
        format!("{}\\Minidump", var("SystemRoot")),
        format!("{}\\CrashDumps", var("LOCALAPPDATA")),
    ] {
        let all = match std::fs::read_dir(&dir) {
            Ok(all) => all,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                notes.push(format!("{dir} can only be read by an administrator"));
                continue;
            }
            Err(_) => continue,
        };
        for f in all.flatten() {
            let Ok(m) = f.metadata() else { continue };
            let Some(t) = m.modified().ok().filter(|t| *t >= since && m.is_file()) else {
                continue;
            };
            out.push((t, json!({ "time": stamp(t), "file": f.path().display().to_string(), "mb": mb(m.len() as usize) })));
        }
    }
    out.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    out.into_iter().take(MAX_EVENTS).map(|(_, v)| v).collect()
}

/// `everything` 为假时只看 Dction 自己的。
pub fn list_crashes(app: &str, days: u64, everything: bool) -> Out {
    let days = days.clamp(1, 90);
    let since = SystemTime::now() - Duration::from_secs(days * 86_400);
    let app = if everything {
        app.to_lowercase()
    } else {
        "dction.exe".to_owned()
    };
    let mut notes = Vec::new();
    let mut read = |channel: &str, sources: &[(&str, &str)], keep: &dyn Fn(&str) -> bool| {
        events(channel, sources, days, keep).unwrap_or_else(|e| {
            notes.push(format!(
                "could not read the {channel} event log (Windows error {e})"
            ));
            Vec::new()
        })
    };
    let programs = read(
        "Application",
        &[
            ("Application Error", "EventID=1000"),
            ("Application Hang", "EventID=1002"),
            (".NET Runtime", "EventID=1026"),
        ],
        &|xml| app.is_empty() || xml.to_lowercase().contains(&app),
    );
    let mut v = json!({ "days": days, "programs": programs, "dction_reports": own_reports(since) });
    if everything {
        v["system"] = read(
            "System",
            &[
                ("Microsoft-Windows-WER-SystemErrorReporting", "EventID=1001"),
                ("Microsoft-Windows-Kernel-Power", "EventID=41"),
                (
                    "Microsoft-Windows-Resource-Exhaustion-Detector",
                    "EventID=2004",
                ),
                (
                    "Microsoft-Windows-WHEA-Logger",
                    "Level=1 or Level=2 or Level=3",
                ),
            ],
            &|_| true,
        )
        .into();
        v["dump_files"] = dumps(since, &mut notes).into();
    }
    // 同一个程序反复崩溃时一眼看得出来
    let names: HashSet<String> = v["programs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e["details"]["AppName"].as_str()?.to_owned()))
        .collect();
    let count = |n: &String| {
        let same = |e: &&Value| e["details"]["AppName"].as_str() == Some(n);
        v["programs"]
            .as_array()
            .map_or(0, |a| a.iter().filter(same).count())
    };
    let times: serde_json::Map<String, Value> =
        names.iter().map(|n| (n.clone(), count(n).into())).collect();
    v["times"] = times.into();
    v["checked_at"] = Utc::now()
        .with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
        .into();
    if !notes.is_empty() {
        v["notes"] = notes.into();
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_read_from_their_xml() {
        let xml = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Application Error' Guid='{a}'/><EventID Qualifiers='0'>1000</EventID><TimeCreated SystemTime='2026-12-25T01:02:03.4567890Z'/></System><EventData><Data Name='AppName'>a&amp;b.exe</Data><Data></Data><Data>0xc0000005</Data></EventData></Event>";
        let v = event(xml).unwrap();
        assert_eq!(
            (v["event_id"].as_u64(), v["what"].as_str()),
            (Some(1000), Some("program crashed"))
        );
        assert_eq!(v["details"]["AppName"], "a&b.exe");
        assert_eq!(v["details"]["2"], "0xc0000005");
        assert!(event("<Event/>").is_none());
        assert!(event("<Event><Provider Name='x'").is_none(), "截断的不出错");
    }

    #[test]
    fn processes_are_measured() {
        let me = std::process::id();
        let v = check_process("", Some(me as u64), 1).unwrap();
        let p = &v["processes"][0];
        assert_eq!(p["pid"], me);
        assert!(p["private_mb"].as_f64().unwrap() > 0.5, "{p}");
        assert!(
            p["handles"].as_u64().unwrap() > 0 && p["running_seconds"].as_u64().unwrap() < 86_400,
            "{p}"
        );
        assert_eq!(p["watched"]["private_mb"].as_array().unwrap().len(), 2);
        assert!(check_process("no-such-program.exe", None, 0).is_err());
    }

    #[test]
    fn the_system_is_measured() {
        let v = check_system().unwrap();
        let total = v["memory_mb"]["total"].as_f64().unwrap();
        assert!(
            total > 500.0 && v["memory_mb"]["available"].as_f64().unwrap() < total,
            "{v}"
        );
        assert!(v["kernel_mb"]["nonpaged_pool"].as_f64().unwrap() > 1.0);
        assert!(!v["biggest"].as_array().unwrap().is_empty());
    }

    #[test]
    fn crash_lists_can_be_read() {
        // 普通用户就能读这两份日志
        let v = list_crashes("", 7, true).unwrap();
        let bad = |n: &Value| n.as_str().is_some_and(|n| n.contains("event log"));
        assert!(
            !v["notes"].as_array().into_iter().flatten().any(bad),
            "{}",
            v["notes"]
        );
        let v = list_crashes("chrome.exe", 1, false).unwrap();
        assert!(v.get("system").is_none(), "没有完全权限只看自己的");
    }
}
