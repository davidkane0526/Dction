//! 从外面使唤正在运行的 Dction：命令行 `--run`、`--set`，以及 `dction://run/名称` 网址。
//!
//! 新进程把要求用 `WM_COPYDATA` 交给主窗口，等它答复后退出。网址谁都能放进网页里，
//! 所以默认关着，打开后也只能执行触发方式选了“外部调用”的动作。

use std::ptr::{null, null_mut};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COPYDATA,
};

pub const SCHEME: &str = "dction";
/// 主窗口的类名。
pub const MAIN_CLASS: &str = "DctionMain";
/// `COPYDATASTRUCT::dwData`，认出是自己人发的。
const MAGIC: usize = 0x4443_544E;
const MAX_LEN: usize = 64 * 1024;
const TIMEOUT_MS: u32 = 5_000;
/// 答复加上这个数，好与“没人处理”（返回 0）分开。
const REPLY: isize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Call {
    /// 动作的名称，或 `#编号`。
    Run(String),
    Set(String, String),
    Pause(bool),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub call: Call,
    /// 来自网址，要从严。
    pub web: bool,
}

/// 结果，也是命令行的退出码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Done = 0,
    Failed = 1,
    NotRunning = 3,
    NotFound = 4,
    Paused = 5,
    NotAllowed = 6,
}

impl Reply {
    const ALL: [Reply; 6] = [
        Reply::Done,
        Reply::Failed,
        Reply::NotRunning,
        Reply::NotFound,
        Reply::Paused,
        Reply::NotAllowed,
    ];

    pub fn to_result(self) -> isize {
        REPLY + self as isize
    }
    fn from_result(v: usize) -> Self {
        let hit = Self::ALL.iter().find(|r| r.to_result() == v as isize);
        hit.copied().unwrap_or(Reply::Failed)
    }

    pub fn message(self) -> &'static str {
        match self {
            Reply::Done => "ok",
            Reply::Failed => "Dction did not handle the request (it may be busy or older)",
            Reply::NotRunning => "Dction is not running",
            Reply::NotFound => "no enabled action with that name",
            Reply::Paused => "Dction is paused",
            Reply::NotAllowed => {
                "not allowed (links are off, or the action is not set to \"External call\")"
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

// ---------------------------------------------------------------- 网址

pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut it = s.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            let hex = std::str::from_utf8(&hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

pub fn run_url(name: &str) -> String {
    format!("{SCHEME}://run/{}", encode(name))
}

/// 网址只能用来执行动作。
pub fn parse_url(url: &str) -> Option<Request> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let name = rest
        .strip_prefix("run/")
        .filter(|_| scheme.eq_ignore_ascii_case(SCHEME))?;
    let name = decode(name.trim_end_matches('/'))?;
    (!name.trim().is_empty()).then_some(Request {
        call: Call::Run(name),
        web: true,
    })
}

// ---------------------------------------------------------------- 收发

pub fn send(r: &Request) -> Reply {
    let class = wide(MAIN_CLASS);
    // 测试时改找预览窗口，不碰正在用的 Dction
    #[cfg(debug_assertions)]
    let class = std::env::var("DCTION_CLASS").map_or(class, |c| wide(&c));
    // 不在任务栏显示时还有一个同类的隐藏窗口，要连标题一起认
    let title = wide("Dction");
    let hwnd = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
    if hwnd.is_null() {
        return Reply::NotRunning;
    }
    send_to(hwnd, r)
}

fn send_to(hwnd: HWND, r: &Request) -> Reply {
    let Ok(text) = serde_json::to_vec(r) else {
        return Reply::Failed;
    };
    if text.len() > MAX_LEN {
        return Reply::Failed;
    }
    let data = COPYDATASTRUCT {
        dwData: MAGIC,
        cbData: text.len() as u32,
        lpData: text.as_ptr() as *mut _,
    };
    let mut out = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_COPYDATA,
            0,
            &data as *const COPYDATASTRUCT as LPARAM,
            SMTO_ABORTIFHUNG,
            TIMEOUT_MS,
            &mut out,
        )
    };
    if ok == 0 {
        Reply::Failed
    } else {
        Reply::from_result(out)
    }
}

/// 取出 `WM_COPYDATA` 里的要求；不是自己人发的返回空。
///
/// # Safety
/// `lp` 必须是系统随 `WM_COPYDATA` 送来的。
pub unsafe fn receive(lp: LPARAM) -> Option<Request> {
    let data = (lp as *const COPYDATASTRUCT).as_ref()?;
    let len = data.cbData as usize;
    if data.dwData != MAGIC || data.lpData.is_null() || len > MAX_LEN {
        return None;
    }
    serde_json::from_slice(std::slice::from_raw_parts(data.lpData as *const u8, len)).ok()
}

// ---------------------------------------------------------------- 登记网址

fn set_text(path: &str, name: &str, value: &str) -> Result<(), String> {
    unsafe {
        let mut key: HKEY = null_mut();
        let r = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(path).as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut key,
            null_mut(),
        );
        if r != 0 {
            return Err(format!("error {r}"));
        }
        let v = wide(value);
        let r = RegSetValueExW(
            key,
            wide(name).as_ptr(),
            0,
            REG_SZ,
            v.as_ptr().cast(),
            v.len() as u32 * 2,
        );
        RegCloseKey(key);
        if r == 0 {
            Ok(())
        } else {
            Err(format!("error {r}"))
        }
    }
}

fn get_text(path: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(path).as_ptr(),
            null(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let n = (size as usize / 2).saturating_sub(1);
    (r == 0).then(|| String::from_utf16_lossy(&buf[..n.min(buf.len())]))
}

fn register_at(root: &str, on: bool, exe: &str) -> Result<(), String> {
    let command = format!("{root}\\shell\\open\\command");
    let value = format!("\"{exe}\" \"%1\"");
    if on {
        set_text(root, "", "URL:Dction")?;
        set_text(root, "URL Protocol", "")?;
        set_text(&command, "", &value)
    } else {
        // 只删指向自己的，别的 Dction 登记的不动
        if get_text(&command).is_some_and(|v| v.eq_ignore_ascii_case(&value)) {
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(root).as_ptr()) };
        }
        Ok(())
    }
}

/// 让系统把 `dction://` 网址交给这个程序，或者撤掉。只写当前用户的注册表。
pub fn register(on: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    register_at(
        &format!("Software\\Classes\\{SCHEME}"),
        on,
        &exe.to_string_lossy(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_only_run_actions() {
        let name = "打开 Chrome/&?";
        let url = run_url(name);
        assert!(url.is_ascii());
        let r = parse_url(&url).unwrap();
        assert_eq!((r.call, r.web), (Call::Run(name.into()), true));
        assert!(parse_url("DCTION://run/a/").is_some());
        for bad in [
            "dction://set/a/b",
            "dction://run/",
            "http://run/a",
            "dction://run/%zz",
            "x",
        ] {
            assert_eq!(parse_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn replies_survive_the_trip() {
        for r in Reply::ALL {
            assert_eq!(Reply::from_result(r.to_result() as usize), r);
        }
        assert_eq!(Reply::from_result(0), Reply::Failed);
    }

    #[test]
    fn requests_are_checked_on_arrival() {
        let r = Request {
            call: Call::Set("模式".into(), "1".into()),
            web: false,
        };
        let text = serde_json::to_vec(&r).unwrap();
        let mut data = COPYDATASTRUCT {
            dwData: MAGIC,
            cbData: text.len() as u32,
            lpData: text.as_ptr() as *mut _,
        };
        let lp = |d: &COPYDATASTRUCT| d as *const _ as LPARAM;
        assert_eq!(unsafe { receive(lp(&data)) }, Some(r));
        data.dwData = 1;
        assert_eq!(unsafe { receive(lp(&data)) }, None);
    }

    #[test]
    fn link_registration_only_removes_its_own() {
        let root = format!("Software\\Dction-Test-{}", std::process::id());
        let command = format!("{root}\\shell\\open\\command");
        register_at(&root, true, r"C:\a b\dction.exe").unwrap();
        assert_eq!(get_text(&command).unwrap(), r#""C:\a b\dction.exe" "%1""#);
        register_at(&root, false, r"D:\other.exe").unwrap();
        assert!(get_text(&command).is_some());
        register_at(&root, false, r"C:\a b\dction.exe").unwrap();
        assert!(get_text(&command).is_none());
    }
}
