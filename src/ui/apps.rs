//! 其他程序的图标与名单：规则里的程序显示自己的图标，“添加程序”直接列出在运行和已安装的软件。
//!
//! 读图标、翻开始菜单都可能要几十毫秒，全部放在后台线程；读好后叫醒窗口重画。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HBITMAP,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_CommonPrograms, FOLDERID_Programs,
    IEnumShellItems, IShellItem, IShellItemImageFactory, IShellLinkW, SHCreateItemFromParsingName,
    SHGetKnownFolderItem, SHGetKnownFolderPath, ShellLink, KF_FLAG_DEFAULT, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY,
};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, SearchPathW, VerQueryValueW,
};
use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, GWL_EXSTYLE, GW_OWNER, WS_EX_TOOLWINDOW,
};

use super::app::Wake;
use super::gfx::Gfx;
use super::icons::Icon;
use crate::model::{ExceptionEntry, ExceptionRule, APPS_FOLDER};

/// 列表项前的图：线性图标，或某个程序的图标（读不到时用后面的线性图标）。
#[derive(Clone, Copy)]
pub enum Pic<'a> {
    Glyph(Icon),
    App(&'a str, Icon),
}

impl From<Icon> for Pic<'_> {
    fn from(i: Icon) -> Self {
        Pic::Glyph(i)
    }
}

impl<'a> Pic<'a> {
    /// 一条规则条目的图标。
    pub fn of_entry(e: &'a ExceptionEntry) -> Self {
        match e {
            ExceptionEntry::ExePath(p) => Pic::App(p, Icon::Window),
            ExceptionEntry::AppFolder(p) => Pic::App(p, Icon::Folder),
            ExceptionEntry::WindowTitle(_) => Pic::Glyph(Icon::Window),
        }
    }
    /// 整条规则用第一个程序的图标。
    pub fn of_rule(r: &'a ExceptionRule) -> Self {
        let exe = |e: &&ExceptionEntry| matches!(e, ExceptionEntry::ExePath(_));
        let first = r.entries.iter().find(exe).or(r.entries.first());
        first.map_or(Pic::Glyph(Icon::Window), Pic::of_entry)
    }
}

// ---------------------------------------------------------------- 图标缓存

type Key = (String, u32);
type Loaded = (Key, Option<Vec<u8>>);

/// 按路径与像素尺寸缓存。随界面一起释放，后台线程也就结束。
#[derive(Default)]
pub struct Icons {
    /// 没有时当场读取，用于截图。
    pub wake: Option<Wake>,
    slots: HashMap<Key, Option<Option<ID2D1Bitmap>>>,
    worker: Option<(Sender<Key>, Receiver<Loaded>)>,
}

impl Icons {
    /// `None` 表示还没读到，`Some(None)` 表示没有图标。
    pub fn get(&mut self, g: &Gfx, path: &str, size: f32) -> Option<Option<ID2D1Bitmap>> {
        let px = (size * g.scale).round().max(1.0) as u32;
        let key = (path.to_owned(), px);
        if let Some(slot) = self.slots.get(&key) {
            return slot.clone();
        }
        let slot = match &self.wake {
            None => {
                let _com = Com::new();
                Some(load(path, px).and_then(|b| g.bitmap(px, &b)))
            }
            Some(wake) => {
                let (tx, _) = self.worker.get_or_insert_with(|| spawn(wake.clone()));
                let _ = tx.send(key.clone());
                None
            }
        };
        self.slots.insert(key, slot.clone());
        slot
    }

    /// 收下后台读好的图标。
    pub fn collect(&mut self, g: &Gfx) {
        let Some((_, rx)) = &self.worker else { return };
        for (key, px) in rx.try_iter() {
            let b = px.and_then(|b| g.bitmap(key.1, &b));
            self.slots.insert(key, Some(b));
        }
    }
}

fn spawn(wake: Wake) -> (Sender<Key>, Receiver<Loaded>) {
    let (tx, jobs) = channel::<Key>();
    let (done, rx) = channel();
    std::thread::spawn(move || {
        let _com = Com::new();
        while let Ok(key) = jobs.recv() {
            let px = load(&key.0, key.1);
            if done.send((key, px)).is_err() {
                return;
            }
            wake();
        }
    });
    (tx, rx)
}

struct Com(bool);
impl Com {
    fn new() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// 预乘 BGRA，`px` 见方。
fn load(path: &str, px: u32) -> Option<Vec<u8>> {
    let file = locate(path)?;
    unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(file.as_os_str()), None).ok()?;
        let size = SIZE {
            cx: px as i32,
            cy: px as i32,
        };
        let bmp = item.GetImage(size, SIIGBF_ICONONLY).ok()?;
        let out = pixels(bmp, px);
        let _ = DeleteObject(bmp);
        out
    }
}

unsafe fn pixels(bmp: HBITMAP, px: u32) -> Option<Vec<u8>> {
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: px as i32,
            biHeight: -(px as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = vec![0u8; (px * px * 4) as usize];
    let dc = GetDC(None);
    let n = GetDIBits(
        dc,
        bmp,
        0,
        px,
        Some(out.as_mut_ptr().cast()),
        &mut info,
        DIB_RGB_COLORS,
    );
    ReleaseDC(None, dc);
    if n as u32 != px {
        return None;
    }
    premultiply(&mut out);
    tone_white(&mut out);
    Some(out)
}

/// 老式图标没有透明通道；有的给直通色，有的已经预乘。
fn premultiply(px: &mut [u8]) {
    if px.chunks_exact(4).all(|p| p[3] == 0) {
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        return;
    }
    let straight = px.chunks_exact(4).any(|p| p[..3].iter().any(|c| *c > p[3]));
    if straight {
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = (*c as u32 * a / 255) as u8;
            }
        }
    }
}

/// 有些商店应用的图标是纯白的，浅色背景上看不见；压成深浅色上都看得清的灰。
fn tone_white(px: &mut [u8]) {
    // 半透明的边缘预乘后有取整误差，放宽几级
    let white = |p: &[u8]| {
        p[..3]
            .iter()
            .all(|c| (*c as u32 + 4) * 100 >= p[3] as u32 * 92)
    };
    if px.chunks_exact(4).all(white) {
        for p in px.chunks_exact_mut(4) {
            for c in &mut p[..3] {
                *c = (*c as u32 * 55 / 100) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------- 找到程序

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// 规则里可能只有文件名，或者程序升级后换了目录。
fn locate(path: &str) -> Option<PathBuf> {
    let path = path.trim().trim_matches('"');
    // 商店应用没有能直接用的文件，系统认这种写法
    if path.starts_with(APPS_FOLDER) {
        return Some(path.into());
    }
    if path.contains('\\') && Path::new(path).exists() {
        return Some(path.into());
    }
    let name = path.rsplit('\\').next().filter(|n| !n.is_empty())?;
    let running = || {
        windows()
            .into_iter()
            .map(|w| w.exe)
            .find(|e| {
                e.rsplit('\\')
                    .next()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
            .map(PathBuf::from)
    };
    running()
        .or_else(|| registered(name))
        .or_else(|| search(name))
}

fn registered(name: &str) -> Option<PathBuf> {
    let key = wide(&format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{name}"
    ));
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .find_map(|root| {
            let mut buf = [0u16; 1024];
            let mut len = std::mem::size_of_val(&buf) as u32;
            let ok = unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    std::ptr::null(),
                    RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut len,
                )
            } == 0;
            let p = PathBuf::from(until_nul(&buf).trim_matches('"'));
            (ok && p.exists()).then_some(p)
        })
}

fn search(name: &str) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let n = unsafe {
        SearchPathW(
            std::ptr::null(),
            wide(name).as_ptr(),
            std::ptr::null(),
            buf.len() as u32,
            buf.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    (n > 0 && (n as usize) < buf.len()).then(|| PathBuf::from(until_nul(&buf)))
}

fn until_nul(b: &[u16]) -> String {
    let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

// ---------------------------------------------------------------- 名单

#[derive(Clone, Debug, PartialEq)]
pub struct AppInfo {
    pub name: String,
    /// 图标与说明用的程序路径。
    pub path: String,
    /// 加进规则的条目；没在运行的商店应用不知道是哪个程序，加不了。
    pub entry: Option<ExceptionEntry>,
    /// “启动程序”用的写法。
    pub launch: String,
    pub running: bool,
}

impl AppInfo {
    pub fn matches(&self, q: &str) -> bool {
        let file = self.file().unwrap_or("");
        let hay = format!("{} {file}", self.name).to_lowercase();
        q.to_lowercase().split_whitespace().all(|w| hay.contains(w))
    }
    /// 程序的文件名，用来认窗口；不知道时为空。
    pub fn file(&self) -> Option<&str> {
        self.entry.as_ref()?;
        self.path.rsplit('\\').next().filter(|n| !n.is_empty())
    }
}

/// 在后台列出软件：先是在运行的，再是已安装的。每一批送来完整的名单。
/// `installed` 为假时只要在运行的。
pub fn list(wake: Option<Wake>, installed: bool) -> Receiver<Vec<AppInfo>> {
    let (tx, rx) = channel();
    let work = move |wake: Option<Wake>| {
        let _com = Com::new();
        let mut all = running();
        let _ = tx.send(all.clone());
        if let Some(w) = &wake {
            w();
        }
        if !installed {
            return;
        }
        add_installed(&mut all);
        let _ = tx.send(all);
        if let Some(w) = &wake {
            w();
        }
    };
    if wake.is_some() {
        std::thread::spawn(move || work(wake));
    } else {
        work(None);
    }
    rx
}

struct Window {
    title: String,
    exe: String,
    /// 商店应用的窗口都属于同一个系统进程，内容在它的子窗口里。
    hosted: Option<String>,
    /// 商店应用的编号，启动时用。
    store: Option<String>,
}

/// 任务栏上会出现的那些窗口。
fn windows() -> Vec<Window> {
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> i32 {
        let out = &mut *(lp as *mut Vec<Window>);
        if let Some(w) = describe(hwnd) {
            out.push(w);
        }
        1
    }
    let mut out = Vec::new();
    unsafe { EnumWindows(Some(each), (&mut out as *mut Vec<Window>) as LPARAM) };
    out
}

unsafe fn describe(hwnd: HWND) -> Option<Window> {
    if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
        return None;
    }
    if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
        return None;
    }
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        (&mut cloaked as *mut u32).cast(),
        4,
    );
    let mut buf = [0u16; 512];
    GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    let title = until_nul(&buf).trim().to_owned();
    if cloaked != 0 || title.is_empty() {
        return None;
    }
    let mut class = [0u16; 64];
    GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
    if until_nul(&class) == "Progman" {
        return None;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == GetCurrentProcessId() {
        return None;
    }
    let exe = exe_of(pid)?;
    let hosted = exe
        .to_lowercase()
        .ends_with("\\applicationframehost.exe")
        .then(|| guest(hwnd, pid))
        .flatten();
    let store = store_id(hosted.unwrap_or(pid));
    Some(Window {
        title,
        exe,
        hosted: hosted.and_then(exe_of),
        store,
    })
}

/// 窗口属于哪个程序；商店应用取框里面真正的那个。
pub fn program_of(hwnd: HWND) -> Option<String> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let exe = exe_of(pid)?;
    if exe.to_lowercase().ends_with("\\applicationframehost.exe") {
        return unsafe { guest(hwnd, pid) }.and_then(exe_of).or(Some(exe));
    }
    Some(exe)
}

fn exe_of(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// 商店应用的编号；普通程序没有。
fn store_id(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        let ok = GetApplicationUserModelId(h, &mut n, buf.as_mut_ptr()) == 0;
        CloseHandle(h);
        ok.then(|| until_nul(&buf)).filter(|s| s.contains('!'))
    }
}

/// 系统窗口框里真正的商店应用，返回进程号。
unsafe fn guest(hwnd: HWND, frame: u32) -> Option<u32> {
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> i32 {
        let out = &mut *(lp as *mut (u32, u32));
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != 0 && pid != out.0 {
            out.1 = pid;
            return 0;
        }
        1
    }
    let mut found = (frame, 0u32);
    EnumChildWindows(hwnd, Some(each), (&mut found as *mut (u32, u32)) as LPARAM);
    (found.1 != 0).then_some(found.1)
}

fn running() -> Vec<AppInfo> {
    let mut seen = HashSet::new();
    let mut out: Vec<AppInfo> = windows()
        .into_iter()
        .filter_map(|w| {
            let framed = w.exe.to_lowercase().ends_with("\\applicationframehost.exe");
            let (name, path, entry) = if framed {
                // 按程序匹配会命中所有商店应用，只能认标题
                let e = ExceptionEntry::WindowTitle(w.title.clone());
                (w.title, w.hosted.unwrap_or(w.exe), e)
            } else {
                let name = display_name(&w.exe);
                (name, w.exe.clone(), ExceptionEntry::ExePath(w.exe))
            };
            let launch = w
                .store
                .map_or(path.clone(), |s| format!("{APPS_FOLDER}{s}"));
            seen.insert(path.to_lowercase()).then_some(AppInfo {
                name,
                path,
                entry: Some(entry),
                launch,
                running: true,
            })
        })
        .collect();
    sort(&mut out);
    out
}

fn sort(v: &mut [AppInfo]) {
    v.sort_by_cached_key(|a| (!a.running, a.name.to_lowercase()));
}

/// 文件自带的说明，没有就用文件名。
fn display_name(exe: &str) -> String {
    let stem = Path::new(exe)
        .file_stem()
        .map_or(String::new(), |s| s.to_string_lossy().into_owned());
    description(exe).filter(|d| !d.is_empty()).unwrap_or(stem)
}

fn description(exe: &str) -> Option<String> {
    let path = wide(exe);
    unsafe {
        let n = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if n == 0 {
            return None;
        }
        let mut data = vec![0u8; n as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, n, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let query = |key: &str| {
            let (mut at, mut len) = (std::ptr::null_mut(), 0u32);
            let ok = VerQueryValueW(data.as_ptr().cast(), wide(key).as_ptr(), &mut at, &mut len);
            (ok != 0 && !at.is_null() && len > 0).then_some((at as *const u16, len as usize))
        };
        let (lang, len) = query("\\VarFileInfo\\Translation")?;
        if len < 4 {
            return None;
        }
        let key = format!(
            "\\StringFileInfo\\{:04x}{:04x}\\FileDescription",
            lang.read_unaligned(),
            lang.add(1).read_unaligned()
        );
        let (text, len) = query(&key)?;
        let text: Vec<u16> = (0..len).map(|i| text.add(i).read_unaligned()).collect();
        Some(until_nul(&text).trim().to_owned())
    }
}

/// 开始菜单里的快捷方式。
fn add_installed(all: &mut Vec<AppInfo>) {
    let mut seen: HashSet<String> = all.iter().map(|a| a.path.to_lowercase()).collect();
    let mut links = Vec::new();
    for id in [&FOLDERID_Programs, &FOLDERID_CommonPrograms] {
        unsafe {
            if let Ok(p) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
                let dir = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0.cast()));
                collect_links(Path::new(&dir), 0, &mut links);
            }
        }
    }
    let link: Option<IShellLinkW> =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok();
    let Some(link) = link else { return };
    for file in links {
        let Some(path) = target(&link, &file) else {
            continue;
        };
        let low = path.to_lowercase();
        let name = file
            .file_stem()
            .map_or(String::new(), |s| s.to_string_lossy().into_owned());
        let skip = !low.ends_with(".exe")
            || low.contains("\\windows\\installer\\")
            || ["uninst", "卸载"]
                .iter()
                .any(|w| low.contains(w) || name.to_lowercase().contains(w));
        if !skip && Path::new(&path).exists() && seen.insert(low) {
            all.push(AppInfo {
                name,
                entry: Some(ExceptionEntry::ExePath(path.clone())),
                launch: path.clone(),
                path,
                running: false,
            });
        }
    }
    add_store(all);
    sort(all);
}

/// 商店应用不在开始菜单的文件夹里，要问系统。
fn add_store(all: &mut Vec<AppInfo>) {
    let mut seen: HashSet<String> = all.iter().map(|a| a.launch.to_lowercase()).collect();
    let text = |i: &IShellItem, how: SIGDN| unsafe {
        let p = i.GetDisplayName(how).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s
    };
    unsafe {
        let folder: windows::core::Result<IShellItem> =
            SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None);
        let Ok(folder) = folder else { return };
        let items: windows::core::Result<IEnumShellItems> =
            folder.BindToHandler(None, &BHID_EnumItems);
        let Ok(items) = items else { return };
        loop {
            let mut one = [None];
            if items.Next(&mut one, None).is_err() {
                return;
            }
            let [Some(item)] = one else { return };
            let Some(store) = text(&item, SIGDN_PARENTRELATIVEPARSING).filter(|s| s.contains('!'))
            else {
                continue;
            };
            let Some(name) = text(&item, SIGDN_NORMALDISPLAY)
                .filter(|s| !s.trim().is_empty() && !s.starts_with("ms-resource:"))
            else {
                continue;
            };
            let launch = format!("{APPS_FOLDER}{store}");
            if seen.insert(launch.to_lowercase()) {
                all.push(AppInfo {
                    name,
                    path: launch.clone(),
                    entry: None,
                    launch,
                    running: false,
                });
            }
        }
    }
}

fn collect_links(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() && depth < 4 {
            collect_links(&p, depth + 1, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
            out.push(p);
        }
    }
}

fn target(link: &IShellLinkW, file: &Path) -> Option<String> {
    unsafe {
        let f: IPersistFile = link.cast().ok()?;
        let path = HSTRING::from(file.as_os_str());
        f.Load(PCWSTR(path.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        Some(until_nul(&buf)).filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_load_for_paths_and_bare_names() {
        let _com = Com::new();
        for p in ["C:\\Windows\\explorer.exe", "notepad.exe", "C:\\Windows"] {
            let px = load(p, 40).unwrap_or_else(|| panic!("{p}"));
            assert_eq!(px.len(), 40 * 40 * 4);
            let solid = px.chunks_exact(4).filter(|c| c[3] > 200).count();
            assert!(solid > 100, "{p}: {solid}");
            assert!(
                px.chunks_exact(4)
                    .all(|c| c[..3].iter().all(|v| *v <= c[3])),
                "{p}"
            );
        }
        assert!(load("no-such-program-here.exe", 40).is_none());
    }

    #[test]
    fn straight_alpha_is_premultiplied_once() {
        let mut px = vec![200, 100, 50, 128, 0, 0, 0, 0];
        premultiply(&mut px);
        assert_eq!(px, [100, 50, 25, 128, 0, 0, 0, 0]);
        let same = px.clone();
        premultiply(&mut px);
        assert_eq!(px, same);
        let mut old = vec![9, 8, 7, 0];
        premultiply(&mut old);
        assert_eq!(old, [9, 8, 7, 255]);
    }

    #[test]
    fn white_icons_get_a_visible_tone() {
        let mut px = vec![
            255, 255, 255, 255, 0, 0, 0, 0, 100, 100, 100, 100, 1, 1, 1, 3,
        ];
        tone_white(&mut px);
        assert_eq!(
            px,
            [140, 140, 140, 255, 0, 0, 0, 0, 55, 55, 55, 100, 0, 0, 0, 3]
        );
        let mut px = vec![255, 255, 255, 255, 200, 0, 0, 255];
        let same = px.clone();
        tone_white(&mut px);
        assert_eq!(px, same);
    }

    #[test]
    fn installed_apps_are_listed_once_with_real_paths() {
        let all = list(None, true).iter().last().unwrap();
        let mut seen = HashSet::new();
        for a in &all {
            assert!(!a.name.trim().is_empty(), "{a:?}");
            assert!(seen.insert(a.path.to_lowercase()), "重复：{a:?}");
        }
        let store = |a: &&AppInfo| a.launch.starts_with(APPS_FOLDER);
        let _com = Com::new();
        // 有的精简系统没有商店应用；有就得能读到图标，也就是这种写法系统认得
        if let Some(a) = all.iter().find(store) {
            assert!(load(&a.launch, 40).is_some(), "{a:?}");
        }
        assert!(list(None, false).iter().flatten().all(|a| a.running));
    }

    #[test]
    fn search_covers_name_and_file() {
        let a = AppInfo {
            name: "Google Chrome".into(),
            path: "C:\\x\\chrome.exe".into(),
            entry: Some(ExceptionEntry::ExePath("C:\\x\\chrome.exe".into())),
            launch: "C:\\x\\chrome.exe".into(),
            running: true,
        };
        assert!(a.matches("") && a.matches("goo chr") && a.matches("CHROME.EXE"));
        assert_eq!(a.file(), Some("chrome.exe"));
        assert!(!a.matches("edge") && !a.matches("x\\"));
    }
}
