//! 运行用户写的脚本：写进临时文件交给解释器，收集输出，可中止，可限时。
//!
//! 选中的文本、剪贴板和变量经环境变量传入，绝不拼进脚本正文，
//! 免得网页上复制来的文字被当成命令执行。

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};

use crate::model::ScriptLang;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 只留输出的前这么多字节，多的读掉不存。
const MAX_OUTPUT: usize = 1024 * 1024;
/// 单个环境变量的上限是 32767 个字符，留点余量。
const MAX_ENV_CHARS: usize = 30_000;

pub struct Script<'a> {
    pub lang: ScriptLang,
    pub code: &'a str,
    pub env: Vec<(String, String)>,
    /// 显示控制台窗口；这时收不到输出。
    pub visible: bool,
    /// 最长运行多久，`None` 不限。
    pub limit: Option<Duration>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Exit(i32),
    Stopped,
    TimedOut,
}

#[derive(Debug)]
pub struct Outcome {
    pub end: End,
    pub out: String,
    pub err: String,
}

/// 用完就删的脚本文件。
struct Temp(PathBuf);

impl Temp {
    fn new(ext: &str, text: &[u8]) -> Result<Self, String> {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join("Dction");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for _ in 0..100 {
            let n = N.fetch_add(1, Ordering::Relaxed);
            let at = Instant::now().elapsed().as_nanos() ^ u128::from(n);
            let path = dir.join(format!("run-{}-{n}-{at:x}.{ext}", std::process::id()));
            let mut f = match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            };
            let temp = Temp(path);
            f.write_all(text).map_err(|e| e.to_string())?;
            return Ok(temp);
        }
        Err("临时文件都被占用".into())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 脚本连同它启动的程序，中止时一起结束。
struct Group(HANDLE);

impl Group {
    fn of(child: &Child) -> Self {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
            }
            Group(job)
        }
    }
    fn kill(&self, child: &mut Child) {
        if !self.0.is_null() {
            unsafe { TerminateJobObject(self.0, 1) };
        }
        let _ = child.kill();
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        // 只是关掉句柄，脚本启动的程序照常运行
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn source(s: &Script) -> (&'static str, Vec<u8>) {
    let code = s.code.replace("\r\n", "\n").replace('\n', "\r\n");
    match s.lang {
        // Windows PowerShell 要有 BOM 才按 UTF-8 读
        ScriptLang::PowerShell => (
            "ps1",
            format!("\u{feff}[Console]::OutputEncoding=[Text.Encoding]::UTF8\r\n{code}\r\n").into(),
        ),
        ScriptLang::Batch => (
            "cmd",
            format!("@echo off\r\nchcp 65001>nul\r\n{code}\r\n").into(),
        ),
        ScriptLang::Python => ("py", code.into()),
    }
}

fn command(s: &Script, file: &Path) -> Command {
    let mut c;
    match s.lang {
        ScriptLang::PowerShell => {
            c = Command::new("powershell.exe");
            c.args(["-NoLogo", "-NoProfile", "-ExecutionPolicy", "Bypass"]);
            if !s.visible {
                c.arg("-NonInteractive");
            }
            c.arg("-File").arg(file);
        }
        ScriptLang::Batch => {
            c = Command::new("cmd.exe");
            c.raw_arg(format!("/d /s /c \"\"{}\"\"", file.display()));
        }
        ScriptLang::Python => {
            c = Command::new("python.exe");
            c.arg(file).env("PYTHONUTF8", "1");
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        c.current_dir(home);
    }
    for (k, v) in &s.env {
        let v: String = v
            .chars()
            .filter(|c| *c != '\0')
            .take(MAX_ENV_CHARS)
            .collect();
        c.env(k, v);
    }
    c.stdin(Stdio::null());
    if !s.visible {
        c.creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }
    c
}

fn collect(from: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    let (tx, rx) = channel();
    if let Some(mut from) = from {
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                if tx.send(buf[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
    }
    rx
}

/// 取出已经读到的；脚本留下的后台程序可能一直占着管道，所以只等一小会儿。
fn drain(rx: &Receiver<Vec<u8>>, into: &mut Vec<u8>, wait: Duration) {
    let until = Instant::now() + wait;
    while let Ok(part) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        let room = MAX_OUTPUT.saturating_sub(into.len());
        into.extend_from_slice(&part[..part.len().min(room)]);
    }
}

pub fn run(s: &Script, stop: &AtomicBool) -> Result<Outcome, String> {
    let (ext, text) = source(s);
    let file = Temp::new(ext, &text)?;
    let mut child = command(s, &file.0).spawn().map_err(|e| e.to_string())?;
    let group = Group::of(&child);
    let (rx_out, rx_err) = (collect(child.stdout.take()), collect(child.stderr.take()));
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let started = Instant::now();
    let end = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break End::Exit(status.code().unwrap_or(-1));
        }
        let end = if stop.load(Ordering::SeqCst) {
            End::Stopped
        } else if s.limit.is_some_and(|l| started.elapsed() >= l) {
            End::TimedOut
        } else {
            // 边跑边读，输出多时不会堵住脚本
            drain(&rx_out, &mut out, Duration::ZERO);
            drain(&rx_err, &mut err, Duration::ZERO);
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        group.kill(&mut child);
        let _ = child.wait();
        break end;
    };
    drain(&rx_out, &mut out, Duration::from_millis(500));
    drain(&rx_err, &mut err, Duration::from_millis(200));
    let text = |b: &[u8]| {
        let s = String::from_utf8_lossy(b);
        s.trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
            .trim_end()
            .to_owned()
    };
    Ok(Outcome {
        end,
        out: text(&out),
        err: text(&err),
    })
}

/// 上次异常退出时没删掉的脚本文件。
pub fn clean_up() {
    let old = |f: &File| {
        let at = f.metadata().and_then(|m| m.modified()).ok()?;
        at.elapsed()
            .ok()
            .map(|d| d > Duration::from_secs(24 * 3600))
    };
    let Ok(dir) = std::fs::read_dir(std::env::temp_dir().join("Dction")) else {
        return;
    };
    for e in dir.flatten() {
        let ours = e.file_name().to_string_lossy().starts_with("run-");
        if ours && File::open(e.path()).is_ok_and(|f| old(&f) == Some(true)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(lang: ScriptLang, code: &str) -> Script<'_> {
        Script {
            lang,
            code,
            env: vec![("DCTION_SELECTION".into(), "选中 & calc | $(1+1)".into())],
            visible: false,
            limit: Some(Duration::from_secs(30)),
        }
    }

    #[test]
    fn powershell_reads_input_from_the_environment() {
        let code = "$x = '中文'\nWrite-Output \"$x|$env:DCTION_SELECTION\"\nexit 3";
        let r = run(
            &script(ScriptLang::PowerShell, code),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(r.end, End::Exit(3));
        assert_eq!(r.out, "中文|选中 & calc | $(1+1)");
    }

    #[test]
    fn batch_runs_and_reports_errors() {
        let code = "echo 你好\necho oops 1>&2\nexit /b 2";
        let r = run(&script(ScriptLang::Batch, code), &AtomicBool::new(false)).unwrap();
        assert_eq!(
            (r.end, r.out.as_str(), r.err.as_str()),
            (End::Exit(2), "你好", "oops")
        );
    }

    #[test]
    fn long_scripts_can_be_cut_short() {
        let mut s = script(ScriptLang::Batch, "ping -n 20 127.0.0.1 >nul");
        s.limit = Some(Duration::from_millis(300));
        let t = Instant::now();
        assert_eq!(run(&s, &AtomicBool::new(false)).unwrap().end, End::TimedOut);
        s.limit = None;
        assert_eq!(run(&s, &AtomicBool::new(true)).unwrap().end, End::Stopped);
        assert!(t.elapsed() < Duration::from_secs(8));
    }

    #[test]
    fn script_files_are_removed() {
        let path = Temp::new("txt", b"x").unwrap().0.clone();
        assert!(!path.exists());
    }
}
