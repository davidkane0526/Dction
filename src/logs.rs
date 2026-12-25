//! 运行日志与崩溃报告，存在配置目录的 `logs` 文件夹里。
//!
//! 记日志的线程只把一行放进内存，由专门的线程写盘，所以钩子回调里也能用。
//! 保密内容、打字内容和从别的程序读到的文字不写进日志。

use std::backtrace::Backtrace;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use windows_sys::Win32::Foundation::{CloseHandle, HMODULE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    MiniDumpNormal, MiniDumpWriteDump, RtlCaptureStackBackTrace, SetUnhandledExceptionFilter,
    EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, SetThreadStackGuarantee,
};

/// 单个文件写到这么大就换一个。
const MAX_FILE: u64 = 1024 * 1024;
/// 旧文件留这么多个。
const OLD_FILES: usize = 4;
const MAX_REPORTS: usize = 10;
/// 界面里能看到的条数。
const MAX_RECENT: usize = 300;
/// 写盘跟不上时最多攒这么多。
const MAX_QUEUE: usize = 5_000;
const STAMP: &str = "%Y-%m-%d %H:%M:%S%.3f";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Info => "INFO ",
            Level::Warn => "WARN ",
            Level::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub at: DateTime<Local>,
    pub level: Level,
    pub area: String,
    pub text: String,
}

impl Line {
    /// 存进文件的样子；续行缩进，读回来时能接上。
    pub fn full(&self) -> String {
        let text = self
            .text
            .trim_end()
            .replace('\r', "")
            .replace('\n', "\n    ");
        format!(
            "{} {} [{}] {text}",
            self.at.format(STAMP),
            self.level.tag(),
            self.area
        )
    }

    fn parse(s: &str) -> Option<Self> {
        let at = NaiveDateTime::parse_from_str(s.get(..23)?, STAMP).ok()?;
        let level = match s.get(24..29)? {
            "INFO " => Level::Info,
            "WARN " => Level::Warn,
            "ERROR" => Level::Error,
            _ => return None,
        };
        let (area, text) = s.get(30..)?.strip_prefix('[')?.split_once("] ")?;
        Some(Self {
            at: Local.from_local_datetime(&at).earliest()?,
            level,
            area: area.to_owned(),
            text: text.to_owned(),
        })
    }
}

struct State {
    dir: Option<PathBuf>,
    queue: VecDeque<String>,
    /// 正在写盘的那一批，写完才清掉，这时崩溃也不会丢
    writing: Vec<String>,
    recent: VecDeque<Line>,
}

static LOG: Mutex<State> = Mutex::new(State {
    dir: None,
    queue: VecDeque::new(),
    writing: Vec::new(),
    recent: VecDeque::new(),
});
static MORE: Condvar = Condvar::new();
static STARTED: OnceLock<DateTime<Local>> = OnceLock::new();

fn state() -> MutexGuard<'static, State> {
    LOG.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn info(area: &str, text: impl Into<String>) {
    add(Level::Info, area, text.into());
}

pub fn warn(area: &str, text: impl Into<String>) {
    add(Level::Warn, area, text.into());
}

pub fn error(area: &str, text: impl Into<String>) {
    add(Level::Error, area, text.into());
}

pub fn add(level: Level, area: &str, text: String) {
    let line = Line {
        at: Local::now(),
        level,
        area: area.to_owned(),
        text,
    };
    let mut s = state();
    if s.dir.is_some() {
        if s.queue.len() >= MAX_QUEUE {
            s.queue.pop_front();
        }
        s.queue.push_back(line.full());
        MORE.notify_one();
    }
    s.recent.push_front(line);
    s.recent.truncate(MAX_RECENT);
}

/// 最近的记录，最新的在前。
pub fn recent(problems_only: bool) -> Vec<Line> {
    let s = state();
    let keep = |l: &&Line| !problems_only || l.level != Level::Info;
    s.recent.iter().filter(keep).cloned().collect()
}

/// 存下来的最近记录，新的在前；不在主进程里也能看。
pub fn saved() -> Vec<Line> {
    tail(&dir()).into()
}

pub fn crash_reports() -> Vec<(SystemTime, PathBuf)> {
    reports(&dir())
}

/// 清掉界面里的记录和日志文件；崩溃报告留着。
pub fn clear() {
    let mut s = state();
    s.recent.clear();
    s.queue.clear();
    if let Some(dir) = &s.dir {
        for i in 0..=OLD_FILES {
            let _ = fs::remove_file(file(dir, i));
        }
    }
}

pub fn dir() -> PathBuf {
    crate::storage::config_dir().join("logs")
}

/// 第 0 个是正在写的。
fn file(dir: &Path, i: usize) -> PathBuf {
    match i {
        0 => dir.join("dction.log"),
        i => dir.join(format!("dction.{i}.log")),
    }
}

fn append(dir: &Path, lines: &[String]) -> std::io::Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let now = file(dir, 0);
    if fs::metadata(&now).is_ok_and(|m| m.len() >= MAX_FILE) {
        let _ = fs::remove_file(file(dir, OLD_FILES));
        for i in (0..OLD_FILES).rev() {
            let _ = fs::rename(file(dir, i), file(dir, i + 1));
        }
    }
    let mut all = lines.join("\r\n");
    all += "\r\n";
    let mut f = OpenOptions::new().create(true).append(true).open(now)?;
    f.write_all(all.as_bytes())
}

/// 上次留下的最后几十 KB，让人看得到崩溃之前发生了什么。
fn tail(dir: &Path) -> VecDeque<Line> {
    let mut buf = Vec::new();
    if let Ok(mut f) = File::open(file(dir, 0)) {
        let len = f.metadata().map_or(0, |m| m.len());
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(48 * 1024)));
        let _ = f.read_to_end(&mut buf);
    }
    let mut out: VecDeque<Line> = VecDeque::new();
    for s in String::from_utf8_lossy(&buf).lines() {
        match (Line::parse(s), out.front_mut()) {
            (Some(l), _) => out.push_front(l),
            (None, Some(last)) => {
                last.text += "\n";
                last.text += s.trim_start();
            }
            _ => {}
        }
    }
    out.truncate(MAX_RECENT / 2);
    out
}

/// 把还没写盘的写完。`try_only`：崩溃时锁可能正被别人拿着，拿不到就算了。
fn flush(try_only: bool) {
    let taken = if try_only {
        LOG.try_lock().ok()
    } else {
        Some(state())
    };
    let Some(mut s) = taken else { return };
    let mut lines = std::mem::take(&mut s.writing);
    lines.extend(s.queue.drain(..));
    if let Some(dir) = &s.dir {
        let _ = append(dir, &lines);
    }
}

fn write_loop() {
    loop {
        let (dir, lines) = {
            let mut s = state();
            while s.queue.is_empty() {
                s = MORE.wait(s).unwrap_or_else(|p| p.into_inner());
            }
            let all: Vec<String> = s.queue.drain(..).collect();
            s.writing = all.clone();
            (s.dir.clone(), all)
        };
        if let Some(d) = dir {
            // 写不进去（磁盘满、被占用）时只留在内存里
            let _ = append(&d, &lines);
        }
        state().writing.clear();
        // 一阵一阵地写，不为每一行开一次文件
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// 留在文件夹里表示正在运行；正常退出时删掉。
fn marker(dir: &Path) -> PathBuf {
    dir.join("running")
}

/// 上次是怎么结束的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Last {
    Clean,
    /// 崩溃了，报告在这里
    Crashed(PathBuf),
    /// 没留下报告：断电、被结束进程，或者崩得太彻底
    Lost,
}

fn how_it_ended(dir: &Path) -> Last {
    let Ok(began) = fs::metadata(marker(dir)).and_then(|m| m.modified()) else {
        return Last::Clean;
    };
    let newest = reports(dir).into_iter().next();
    match newest.filter(|(t, _)| *t >= began) {
        Some((_, p)) => Last::Crashed(p),
        None => Last::Lost,
    }
}

/// 崩溃报告，新的在前。
fn reports(dir: &Path) -> Vec<(SystemTime, PathBuf)> {
    let mut all: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("crash-") && n.ends_with(".txt")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    all.sort_by(|a, b| b.cmp(a));
    all
}

/// 正式运行时打开日志，返回上次是怎么结束的。预览、截图和测试不写文件。
pub fn start() -> Last {
    let _ = STARTED.set(Local::now());
    let dir = dir();
    if fs::create_dir_all(&dir).is_err() {
        return Last::Clean;
    }
    let last = how_it_ended(&dir);
    for (_, p) in reports(&dir).into_iter().skip(MAX_REPORTS) {
        let _ = fs::remove_file(p.with_extension("dmp"));
        let _ = fs::remove_file(p);
    }
    let old = tail(&dir);
    let _ = fs::write(marker(&dir), std::process::id().to_string());
    {
        let mut s = state();
        s.recent.extend(old);
        s.dir = Some(dir);
    }
    let _ = std::thread::Builder::new()
        .name("log".into())
        .spawn(write_loop);
    watch();
    info(
        "启动",
        format!("Dction v{}，{}", env!("CARGO_PKG_VERSION"), system()),
    );
    match &last {
        Last::Clean => {}
        Last::Crashed(p) => error("启动", format!("上次运行时崩溃了，报告：{}", p.display())),
        Last::Lost => warn("启动", "上次没有正常退出，可能是断电、被结束进程或崩溃"),
    }
    last
}

/// 正常退出。
pub fn stop() {
    info("退出", "正常退出");
    flush(false);
    if let Some(d) = &state().dir {
        let _ = fs::remove_file(marker(d));
    }
}

fn system() -> String {
    use windows_sys::Win32::System::Registry::*;
    let read = |name: &str| {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let mut buf = [0u16; 64];
        let mut size = std::mem::size_of_val(&buf) as u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion").as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        let n = (size as usize / 2).saturating_sub(1).min(buf.len());
        if rc == 0 {
            String::from_utf16_lossy(&buf[..n])
        } else {
            "?".into()
        }
    };
    format!(
        "Windows {} ({})",
        read("CurrentBuildNumber"),
        read("DisplayVersion")
    )
}

// ---------------------------------------------------------------- 崩溃

/// 崩溃报告只写一次：系统会为同一次崩溃再通知一遍。
static CRASHED: AtomicBool = AtomicBool::new(false);

fn watch() {
    unsafe {
        // 栈用完时也要留出写报告的地方
        let mut keep = 64 * 1024u32;
        SetThreadStackGuarantee(&mut keep);
        SetUnhandledExceptionFilter(Some(on_crash));
    }
    let old = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        let text = p.payload();
        let text = text
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| text.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let at = p
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let t = std::thread::current();
        let name = t.name().unwrap_or("?").to_owned();
        let what = format!("内部错误：{text}（{at}，线程 {name}）");
        error("崩溃", format!("{what}\n{}", stack().join("\n")));
        // 主线程出错，或者错在系统回调里，程序都活不下去；别的线程会被接住
        if name == "main" || text.contains("cannot unwind") {
            if !CRASHED.swap(true, Ordering::SeqCst) {
                report(&what, &stack(), std::ptr::null());
            }
        }
        flush(true);
        old(p);
    }));
}

unsafe extern "system" fn on_crash(p: *const EXCEPTION_POINTERS) -> i32 {
    const SEARCH_ON: i32 = 0;
    if p.is_null() || CRASHED.swap(true, Ordering::SeqCst) {
        return SEARCH_ON;
    }
    if let Some(r) = (*p).ExceptionRecord.as_ref() {
        let mut what = format!(
            "{}（{:#010x}）在 {}",
            meaning(r.ExceptionCode as u32),
            r.ExceptionCode as u32,
            place(r.ExceptionAddress as usize)
        );
        if r.ExceptionCode as u32 == 0xC000_0005 && r.NumberParameters >= 2 {
            let how = match r.ExceptionInformation[0] {
                0 => "读取",
                1 => "写入",
                _ => "执行",
            };
            what += &format!("，{how}地址 {:#x}", r.ExceptionInformation[1]);
        }
        report(&what, &stack(), p);
    }
    // 交还给系统，Windows 自己的错误记录照旧
    SEARCH_ON
}

fn meaning(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "访问了无效的内存",
        0xC000_00FD => "栈用完了",
        0xC000_001D => "非法指令",
        0xC000_0094 => "除以零",
        0xC000_0374 => "堆被写坏",
        0xE06D_7363 => "C++ 异常",
        _ => "系统异常",
    }
}

/// 地址落在哪个模块的什么位置，如 `dction.exe+0x16c685`。
fn place(addr: usize) -> String {
    unsafe {
        let mut m: HMODULE = std::ptr::null_mut();
        let flags =
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        if GetModuleHandleExW(flags, addr as *const u16, &mut m) == 0 {
            return format!("{addr:#x}");
        }
        let mut buf = [0u16; 512];
        let n = GetModuleFileNameW(m, buf.as_mut_ptr(), buf.len() as u32) as usize;
        let path = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        let name = path.rsplit('\\').next().unwrap_or("?");
        format!("{name}+{:#x}", addr - m as usize)
    }
}

fn stack() -> Vec<String> {
    // 开发时有符号，直接看函数名
    if cfg!(debug_assertions) {
        return Backtrace::force_capture()
            .to_string()
            .lines()
            .map(str::to_owned)
            .collect();
    }
    let mut at = [std::ptr::null_mut(); 48];
    let n = unsafe { RtlCaptureStackBackTrace(1, 48, at.as_mut_ptr(), std::ptr::null_mut()) };
    at[..n as usize]
        .iter()
        .map(|a| place(*a as usize))
        .collect()
}

/// 写一份给人看的说明，再加一份只含调用栈的转储。
fn report(what: &str, stack: &[String], p: *const EXCEPTION_POINTERS) {
    let dir = dir();
    let now = Local::now();
    let base = dir.join(format!("crash-{}", now.format("%Y%m%d-%H%M%S")));
    let up = STARTED.get().map_or(0, |t| (now - *t).num_seconds());
    let mut s = format!(
        "Dction v{} 崩溃报告\r\n时间：{}\r\n已运行：{up} 秒\r\n系统：{}\r\n线程：{} ({})\r\n原因：{what}\r\n\r\n调用栈：\r\n",
        env!("CARGO_PKG_VERSION"),
        now.format(STAMP),
        system(),
        std::thread::current().name().unwrap_or("?"),
        unsafe { GetCurrentThreadId() },
    );
    for l in stack {
        s += "  ";
        s += l;
        s += "\r\n";
    }
    s += "\r\n崩溃前的记录（新的在前）：\r\n";
    if let Ok(st) = LOG.try_lock() {
        for l in st.recent.iter().take(60) {
            s += &l.full();
            s += "\r\n";
        }
    }
    let _ = fs::write(base.with_extension("txt"), s);
    unsafe { dump(&base.with_extension("dmp"), p) };
    flush(true);
}

unsafe fn dump(path: &Path, p: *const EXCEPTION_POINTERS) {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let f = CreateFileW(
        wide.as_ptr(),
        FILE_GENERIC_WRITE,
        0,
        std::ptr::null(),
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        std::ptr::null_mut(),
    );
    if f as isize == -1 {
        return;
    }
    let info = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: GetCurrentThreadId(),
        ExceptionPointers: p.cast_mut(),
        ClientPointers: 0,
    };
    let info = if p.is_null() {
        std::ptr::null()
    } else {
        &info as *const _
    };
    MiniDumpWriteDump(
        GetCurrentProcess(),
        GetCurrentProcessId(),
        f,
        MiniDumpNormal,
        info,
        std::ptr::null(),
        std::ptr::null(),
    );
    CloseHandle(f);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dction-logs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn line(level: Level, text: &str) -> Line {
        let at = Local::now().format(STAMP).to_string();
        let mut l = Line::parse(&format!("{at} INFO  [动作] 甲")).unwrap();
        (l.level, l.text) = (level, text.to_owned());
        l
    }

    #[test]
    fn lines_survive_a_round_trip() {
        let d = temp("trip");
        let all = [
            line(Level::Info, "甲"),
            line(Level::Error, "乙\n第二行"),
            line(Level::Warn, "丙"),
        ];
        append(&d, &all.each_ref().map(|l| l.full())).unwrap();
        let mut back = Vec::from(tail(&d));
        back.reverse();
        assert_eq!(back, all);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn files_rotate_and_old_ones_go() {
        let d = temp("rotate");
        let big = "x".repeat(MAX_FILE as usize);
        for i in 0..OLD_FILES + 4 {
            append(&d, &[format!("{i}"), big.clone()]).unwrap();
        }
        assert_eq!(fs::read_dir(&d).unwrap().count(), OLD_FILES + 1);
        let last = fs::read_to_string(file(&d, 0)).unwrap();
        assert!(last.starts_with(&format!("{}\r\n", OLD_FILES + 3)));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_last_ending_is_told_apart() {
        let d = temp("ending");
        assert_eq!(how_it_ended(&d), Last::Clean);
        fs::write(marker(&d), "1").unwrap();
        assert_eq!(how_it_ended(&d), Last::Lost);
        let p = d.join("crash-20260101-000000.txt");
        fs::write(&p, "").unwrap();
        assert_eq!(how_it_ended(&d), Last::Crashed(p));
        fs::remove_dir_all(d).unwrap();
    }

    /// 在另一个进程里真的崩一次，看报告写没写出来。
    #[test]
    fn a_real_crash_leaves_a_report() {
        const KEY: &str = "DCTION_CRASH_TEST";
        if let Ok(how) = std::env::var(KEY) {
            unsafe {
                use windows_sys::Win32::System::Diagnostics::Debug::{
                    SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX,
                };
                SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
            }
            start();
            info("动作", "崩溃之前");
            if how == "panic" {
                let t = std::thread::Builder::new().name("main".into());
                let _ = t.spawn(|| panic!("故意出错")).unwrap().join();
            } else {
                unsafe { std::ptr::read_volatile(2 as *const u8) };
            }
            return;
        }
        for (how, want) in [("read", "读取地址 0x2"), ("panic", "故意出错")] {
            let d = temp(how);
            let me = std::env::current_exe().unwrap();
            let _ = std::process::Command::new(me)
                .args(["logs::tests::a_real_crash_leaves_a_report", "--exact"])
                .env(KEY, how)
                .env("APPDATA", &d)
                .output();
            let dir = d.join("Dction").join("logs");
            let Last::Crashed(p) = how_it_ended(&dir) else {
                panic!("{how} 没有报告")
            };
            let s = fs::read_to_string(&p).unwrap();
            assert!(
                s.contains(want) && s.contains("崩溃之前") && s.contains("调用栈"),
                "{s}"
            );
            assert!(fs::metadata(p.with_extension("dmp")).unwrap().len() > 1_000);
            assert!(fs::read_to_string(file(&dir, 0))
                .unwrap()
                .contains("崩溃之前"));
            fs::remove_dir_all(d).unwrap();
        }
    }
}
