//! 从外面使唤正在运行的 Dction：命令行 `--run`、`--set`，以及 `dction://run/名称` 网址。
//!
//! 新进程把要求用 `WM_COPYDATA` 交给主窗口，等它答复后退出。网址谁都能放进网页里，
//! 所以默认关着，打开后也只能执行触发方式选了“外部调用”的动作。

use std::ptr::{null, null_mut};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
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
const MAX_LEN: usize = 1024 * 1024;
const TIMEOUT_MS: u32 = 5_000;
/// 答复加上这个数，好与“没人处理”（返回 0）分开。
const REPLY: isize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Call {
    /// 动作的名称，或 `#编号`。
    Run(String),
    Set(String, String),
    Pause(bool),
    /// AI 助手的要求，回答写进这个名字的共享内存。
    Ai(AiCall, String),
}

/// AI 助手能让正在运行的 Dction 做的事。启用和删除要用户给了完全权限才行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiCall {
    /// 只问开关打开了没有
    Hello,
    List,
    Get(u64),
    Create(serde_json::Value),
    Update(u64, serde_json::Value),
    Run(u64),
    Enable(u64, bool),
    Delete(u64),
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

// ---------------------------------------------------------------- 带文字的回答

const BOX_PREFIX: &str = "Local\\Dction-ai-";
const BOX_LEN: usize = 4 * 1024 * 1024;

/// 一块共享内存：前 4 个字节是长度，后面是 JSON。
struct ReplyBox {
    handle: HANDLE,
    view: *mut u8,
}

impl Drop for ReplyBox {
    fn drop(&mut self) {
        unsafe {
            if !self.view.is_null() {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view.cast() });
            }
            CloseHandle(self.handle);
        }
    }
}

impl ReplyBox {
    fn view(handle: HANDLE) -> Option<Self> {
        if handle.is_null() {
            return None;
        }
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, BOX_LEN) };
        let me = Self { handle, view: view.Value.cast() };
        (!me.view.is_null()).then_some(me)
    }

    /// 提问的一方建好，等对方来写。
    fn new() -> Option<(Self, String)> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(0, |d| d.as_nanos());
        let name = format!("{BOX_PREFIX}{}-{now:x}-{n}", std::process::id());
        unsafe {
            let h = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                0,
                BOX_LEN as u32,
                wide(&name).as_ptr(),
            );
            if !h.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return None;
            }
            Self::view(h).map(|b| (b, name))
        }
    }

    /// 只认我们自己起的名字。
    fn open(name: &str) -> Option<Self> {
        name.starts_with(BOX_PREFIX).then_some(())?;
        Self::view(unsafe {
            OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, 0, wide(name).as_ptr())
        })
    }

    fn write(&self, v: &[u8]) -> bool {
        let fits = !v.is_empty() && v.len() <= BOX_LEN - 4;
        if fits {
            unsafe {
                std::ptr::copy_nonoverlapping(v.as_ptr(), self.view.add(4), v.len());
                self.view.cast::<u32>().write_unaligned(v.len() as u32);
            }
        }
        fits
    }

    fn read(&self) -> Option<Vec<u8>> {
        let n = unsafe { self.view.cast::<u32>().read_unaligned() } as usize;
        (1..=BOX_LEN - 4)
            .contains(&n)
            .then(|| unsafe { std::slice::from_raw_parts(self.view.add(4), n) }.to_vec())
    }
}

/// 把 AI 助手的要求交给正在运行的 Dction，等它的回答。
pub fn ask_ai(call: AiCall) -> Result<serde_json::Value, String> {
    let (answer, name) = ReplyBox::new().ok_or("could not prepare the request")?;
    let r = Request { call: Call::Ai(call, name), web: false };
    match send(&r) {
        Reply::Done => {}
        Reply::NotRunning => return Err("Dction is not running. Ask the user to start it.".into()),
        _ => return Err("Dction did not answer. It may be busy, older than this file, or running as administrator while the AI app is not.".into()),
    }
    let text = answer.read().ok_or("Dction gave no answer")?;
    serde_json::from_slice(&text).map_err(|e| e.to_string())?
}

/// 写下回答；写不进去时对方会当作没有答复。
pub fn reply_ai(name: &str, answer: &Result<serde_json::Value, String>) -> Reply {
    let long = || serde_json::to_vec(&Err::<(), _>("the answer is too long")).unwrap_or_default();
    let text = serde_json::to_vec(answer).unwrap_or_default();
    match ReplyBox::open(name) {
        Some(b) if b.write(&text) || b.write(&long()) => Reply::Done,
        _ => Reply::Failed,
    }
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
    fn answers_come_back_through_the_box() {
        let (b, name) = ReplyBox::new().unwrap();
        assert_eq!(b.read(), None);
        let text = Ok(serde_json::json!({ "名字": "x".repeat(200_000) }));
        assert_eq!(reply_ai(&name, &text), Reply::Done);
        let back: Result<serde_json::Value, String> = serde_json::from_slice(&b.read().unwrap()).unwrap();
        assert_eq!(back, text);
        // 太长时换成一句说明，不是什么也没有
        let huge = Ok(serde_json::Value::String("x".repeat(BOX_LEN)));
        assert_eq!(reply_ai(&name, &huge), Reply::Done);
        let back: Result<serde_json::Value, String> = serde_json::from_slice(&b.read().unwrap()).unwrap();
        assert!(back.is_err());
        drop(b);
        assert_eq!(reply_ai(&name, &text), Reply::Failed, "对方已经走了");
        assert_eq!(reply_ai("Local\\别人的", &text), Reply::Failed);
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
