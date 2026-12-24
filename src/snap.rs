//! 窗口布局：把窗口摆到屏幕的某一块，以及拖动窗口时显示的吸附区域。
//!
//! 吸附跑在自己的线程里：平时只等系统的“开始拖动”事件，拖动期间才定时看光标。

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, Once};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_MENU, VK_RBUTTON, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::model::{Area, Placement, SnapKey, SnapOptions};

type Px = (i32, i32, i32, i32);

const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
/// 吸附区域之间露出的缝（每边）。
const GAP: i32 = 4;
const IDLE_ALPHA: u8 = 64;
const HOVER_ALPHA: u8 = 150;
/// 离窗口边这么近是在改大小，不是移动。
const RESIZE_EDGE: i32 = 6;

fn work_area(m: HMONITOR) -> Option<Px> {
    unsafe {
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let r = &mi.rcWork as *const RECT;
        (GetMonitorInfoW(m, &mut mi) != 0).then(|| {
            let r = *r;
            (r.left, r.top, r.right, r.bottom)
        })
    }
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    (unsafe { GetWindowRect(hwnd, &mut r) } != 0).then_some(r)
}

/// 窗口四周看不见的调整边框 (左, 上, 右, 下)。
fn invisible_border(hwnd: HWND, r: &RECT) -> Px {
    let mut f = *r;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut f as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        ) == 0
    };
    if !ok || f.right <= f.left {
        return (0, 0, 0, 0);
    }
    let side = |v: i32| v.clamp(0, 40);
    (
        side(f.left - r.left),
        side(f.top - r.top),
        side(r.right - f.right),
        side(r.bottom - f.bottom),
    )
}

/// 桌面、任务栏这类不该被移动的窗口。
fn is_shell(hwnd: HWND) -> bool {
    let mut name = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    let name = String::from_utf16_lossy(&name[..n.max(0) as usize]);
    matches!(
        name.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// 让窗口看得见的部分正好占满 `to`。
fn move_visible(hwnd: HWND, to: Px) {
    unsafe {
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        // 换到缩放比例不同的屏幕时，窗口会先自己改一次大小，再摆一遍才准
        for _ in 0..2 {
            let Some(r) = window_rect(hwnd) else { return };
            let b = invisible_border(hwnd, &r);
            let (x, y) = (to.0 - b.0, to.1 - b.1);
            let (w, h) = (to.2 + b.2 - x, to.3 + b.3 - y);
            SetWindowPos(
                hwnd,
                null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
}

pub fn place(hwnd: HWND, p: Placement) {
    if is_shell(hwnd) {
        return;
    }
    let m = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let Some(work) = work_area(m) else { return };
    match p.area() {
        Some(a) => move_visible(hwnd, a.to_px(work)),
        None => center(hwnd, work),
    }
}

fn center(hwnd: HWND, work: Px) {
    unsafe {
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        let Some(r) = window_rect(hwnd) else { return };
        let x = (work.0 + work.2 - (r.right - r.left)) / 2;
        let y = (work.1 + work.3 - (r.bottom - r.top)) / 2;
        SetWindowPos(
            hwnd,
            null_mut(),
            x.max(work.0),
            y.max(work.1),
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// 移到下一块屏幕，在工作区里的相对位置和大小不变。
pub fn next_monitor(hwnd: HWND) {
    if is_shell(hwnd) {
        return;
    }
    let list = monitors();
    let now = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) } as isize;
    let Some(i) = list.iter().position(|m| *m == now) else {
        return;
    };
    let next = list[(i + 1) % list.len()];
    if next == now {
        return;
    }
    let (Some(a), Some(b)) = (work_area(now as HMONITOR), work_area(next as HMONITOR)) else {
        return;
    };
    let zoomed = unsafe { IsZoomed(hwnd) } != 0;
    if zoomed {
        unsafe { ShowWindow(hwnd, SW_RESTORE) };
    }
    let Some(r) = window_rect(hwnd) else { return };
    let e = invisible_border(hwnd, &r);
    let seen = (r.left + e.0, r.top + e.1, r.right - e.2, r.bottom - e.3);
    move_visible(hwnd, carry(seen, a, b));
    if zoomed {
        unsafe { ShowWindow(hwnd, SW_MAXIMIZE) };
    }
}

/// 把 `r` 从工作区 `a` 按比例搬到 `b`。
fn carry(r: Px, a: Px, b: Px) -> Px {
    let map = |v: i32, a0: i32, a1: i32, b0: i32, b1: i32| {
        let t = (v - a0) as f64 / (a1 - a0).max(1) as f64;
        b0 + (t * (b1 - b0) as f64).round() as i32
    };
    (
        map(r.0, a.0, a.2, b.0, b.2),
        map(r.1, a.1, a.3, b.1, b.3),
        map(r.2, a.0, a.2, b.0, b.2),
        map(r.3, a.1, a.3, b.1, b.3),
    )
}

fn monitors() -> Vec<isize> {
    unsafe extern "system" fn add(
        m: HMONITOR,
        _: windows_sys::Win32::Graphics::Gdi::HDC,
        _: *mut RECT,
        out: LPARAM,
    ) -> i32 {
        (*(out as *mut Vec<isize>)).push(m as isize);
        1
    }
    let mut out: Vec<isize> = Vec::new();
    unsafe {
        windows_sys::Win32::Graphics::Gdi::EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(add),
            &mut out as *mut _ as LPARAM,
        );
    }
    out
}

pub fn toggle_topmost(hwnd: HWND) {
    if is_shell(hwnd) {
        return;
    }
    unsafe {
        let on = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
        SetWindowPos(
            hwnd,
            if on { HWND_NOTOPMOST } else { HWND_TOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// 光标下的区域；重叠时取最小的一块。
fn pick(areas: &[Px], at: (i32, i32)) -> Option<usize> {
    let hit = |r: &Px| at.0 >= r.0 && at.0 < r.2 && at.1 >= r.1 && at.1 < r.3;
    areas
        .iter()
        .enumerate()
        .filter(|(_, r)| hit(r))
        .min_by_key(|(_, r)| (r.2 - r.0) as i64 * (r.3 - r.1) as i64)
        .map(|(i, _)| i)
}

// ---------------------------------------------------------------- 拖动吸附

static OPTIONS: Mutex<Option<SnapOptions>> = Mutex::new(None);
/// 吸附线程的编号，0 表示没在运行。
static THREAD: AtomicU32 = AtomicU32::new(0);
/// 第几次启动。刚启动就被关掉又打开时，旧线程据此退出。
static ROUND: AtomicU32 = AtomicU32::new(0);

/// 按最新选项启动、更新或停掉吸附线程。
pub fn apply(o: &SnapOptions) {
    let on = o.enabled && !o.areas.is_empty();
    let mut live = OPTIONS.lock().unwrap_or_else(|p| p.into_inner());
    let was = live.is_some();
    *live = on.then(|| o.clone());
    if on && !was {
        let round = ROUND.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = std::thread::Builder::new()
            .name("dction-snap".into())
            .stack_size(256 * 1024)
            .spawn(move || run(round));
    } else if was && !on {
        let t = THREAD.swap(0, Ordering::SeqCst);
        if t != 0 {
            unsafe { PostThreadMessageW(t, WM_QUIT, 0, 0) };
        }
    }
}

struct Drag {
    hwnd: HWND,
    timer: usize,
    options: SnapOptions,
    monitor: isize,
    areas: Vec<Px>,
    overlays: Vec<HWND>,
    hover: Option<usize>,
}

thread_local! {
    static DRAG: RefCell<Option<Drag>> = const { RefCell::new(None) };
}

fn run(round: u32) {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        // 先建好消息队列，再公开线程编号，免得退出消息丢掉
        PeekMessageW(&mut msg, null_mut(), WM_USER, WM_USER, PM_NOREMOVE);
        {
            let live = OPTIONS.lock().unwrap_or_else(|p| p.into_inner());
            if live.is_none() || ROUND.load(Ordering::SeqCst) != round {
                return;
            }
            THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        }
        let hook = SetWinEventHook(
            EVENT_SYSTEM_MOVESIZESTART,
            EVENT_SYSTEM_MOVESIZEEND,
            null_mut(),
            Some(on_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER && msg.hwnd.is_null() {
                DRAG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.tick();
                    }
                });
            } else {
                DispatchMessageW(&msg);
            }
        }
        DRAG.with(|d| d.borrow_mut().take());
        if !hook.is_null() {
            UnhookWinEvent(hook);
        }
    }
}

unsafe extern "system" fn on_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if object != OBJID_WINDOW {
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZESTART {
        let options = OPTIONS.lock().ok().and_then(|o| o.clone());
        let new = options.filter(|_| moving(hwnd)).map(|options| Drag {
            hwnd,
            // 事件在取消息的调用里面到达，循环不会因此往下走，要在这里就开定时器
            timer: SetTimer(null_mut(), 0, 16, None),
            options,
            monitor: 0,
            areas: Vec::new(),
            overlays: Vec::new(),
            hover: None,
        });
        DRAG.with(|d| *d.borrow_mut() = new);
    } else {
        // 先放掉借用再摆窗口：摆放时可能又收到事件
        let done = DRAG.with(|d| d.borrow_mut().take());
        if let Some(mut d) = done {
            d.tick();
            let to = d.hover.map(|i| d.areas[i]);
            let target = d.hwnd;
            drop(d);
            if let Some(to) = to {
                move_visible(target, to);
            }
        }
    }
}

fn cursor() -> POINT {
    let mut p = POINT { x: 0, y: 0 };
    // 测试时电脑可能正有人在用，光标位置写死
    if cfg!(test) {
        return POINT { x: 60, y: 60 };
    }
    unsafe { GetCursorPos(&mut p) };
    p
}

/// 是在移动窗口，而不是拖边框改大小或用键盘移动。
fn moving(hwnd: HWND) -> bool {
    if cfg!(test) {
        // 测试只发事件，不碰鼠标
        return true;
    }
    let down = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) < 0 };
    if is_shell(hwnd) || !(down(VK_LBUTTON) || down(VK_RBUTTON)) {
        return false;
    }
    let mut p = POINT { x: 0, y: 0 };
    let Some(r) = window_rect(hwnd) else {
        return false;
    };
    unsafe { GetCursorPos(&mut p) };
    let b = invisible_border(hwnd, &r);
    p.x > r.left + b.0 + RESIZE_EDGE
        && p.x < r.right - b.2 - RESIZE_EDGE
        && p.y > r.top + b.1 + RESIZE_EDGE / 2
        && p.y < r.bottom - b.3 - RESIZE_EDGE
}

impl Drag {
    fn tick(&mut self) {
        let down = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) < 0 };
        let on = match self.options.key {
            SnapKey::Shift => down(VK_SHIFT),
            SnapKey::Ctrl => down(VK_CONTROL),
            SnapKey::Alt => down(VK_MENU),
            SnapKey::Always => true,
        };
        if !on {
            return self.clear();
        }
        let p = cursor();
        let m = unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) };
        if self.monitor != m as isize {
            self.clear();
            let Some(work) = work_area(m) else { return };
            self.monitor = m as isize;
            self.areas = self.options.areas.iter().map(|a| a.to_px(work)).collect();
            self.overlays = self.areas.iter().map(|a| overlay(*a)).collect();
        }
        let hover = pick(&self.areas, (p.x, p.y));
        if hover != self.hover {
            for (i, a) in [(self.hover, IDLE_ALPHA), (hover, HOVER_ALPHA)] {
                if let Some(i) = i {
                    unsafe { SetLayeredWindowAttributes(self.overlays[i], 0, a, LWA_ALPHA) };
                }
            }
            self.hover = hover;
        }
    }

    fn clear(&mut self) {
        for w in self.overlays.drain(..) {
            unsafe { DestroyWindow(w) };
        }
        self.areas.clear();
        self.monitor = 0;
        self.hover = None;
    }
}

impl Drop for Drag {
    fn drop(&mut self) {
        unsafe { KillTimer(null_mut(), self.timer) };
        self.clear();
    }
}

/// 一块半透明的提示窗口：不抢焦点，鼠标穿透。
fn overlay((l, t, r, b): Px) -> HWND {
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    static CLASS: Once = Once::new();
    let class: Vec<u16> = "DctionSnapArea\0".encode_utf16().collect();
    unsafe {
        let module = GetModuleHandleW(null());
        CLASS.call_once(|| {
            let mut c: WNDCLASSW = std::mem::zeroed();
            c.lpfnWndProc = Some(proc);
            c.hInstance = module;
            c.lpszClassName = class.as_ptr();
            // 0x00BBGGRR，与界面强调色一致
            c.hbrBackground = CreateSolidBrush(0x00E0_6E1C);
            RegisterClassW(&c);
        });
        let h = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class.as_ptr(),
            null(),
            WS_POPUP,
            l + GAP,
            t + GAP,
            (r - l - GAP * 2).max(1),
            (b - t - GAP * 2).max(1),
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        let round: u32 = 2;
        DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&round as *const u32).cast(),
            4,
        );
        SetLayeredWindowAttributes(h, 0, IDLE_ALPHA, LWA_ALPHA);
        ShowWindow(h, SW_SHOWNOACTIVATE);
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Px = (100, 0, 2020, 1040);

    #[test]
    fn neighbours_share_an_edge() {
        let px = |p: Placement| p.area().unwrap().to_px(WORK);
        let (l, c, r) = (
            px(Placement::LeftThird),
            px(Placement::CenterThird),
            px(Placement::RightThird),
        );
        assert_eq!((l.0, l.2, c.2, r.2), (100, c.0, r.0, 2020));
        assert_eq!(px(Placement::LeftHalf).2, px(Placement::RightHalf).0);
        assert_eq!(px(Placement::BottomRight), (1060, 520, 2020, 1040));
    }

    #[test]
    fn smallest_area_wins() {
        let areas = [(0, 0, 100, 100), (40, 40, 60, 60)];
        assert_eq!(pick(&areas, (50, 50)), Some(1));
        assert_eq!(pick(&areas, (10, 10)), Some(0));
        assert_eq!(pick(&areas, (100, 10)), None);
    }

    #[test]
    fn carrying_keeps_proportions() {
        let to = (1920, 0, 5760, 2080);
        assert_eq!(carry((100, 0, 1060, 520), WORK, to), (1920, 0, 3840, 1040));
    }

    /// 用一个从不显示的窗口走一遍真实的摆放。
    #[test]
    fn places_a_real_window() {
        use windows_sys::Win32::UI::HiDpi::*;
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        unsafe {
            // 程序本身就是这个模式；不设的话两个取矩形的接口单位不同
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                null(),
                WS_POPUP,
                10,
                10,
                300,
                200,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            let work = work_area(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST)).unwrap();
            place(h, Placement::RightHalf);
            let r = window_rect(h).unwrap();
            let want = Placement::RightHalf.area().unwrap().to_px(work);
            assert_eq!((r.left, r.top, r.right, r.bottom), want);
            place(h, Placement::Center);
            let c = window_rect(h).unwrap();
            assert_eq!(c.right - c.left, r.right - r.left);
            assert!((c.left + c.right - work.0 - work.2).abs() <= 1);
            DestroyWindow(h);
        }
    }

    /// 发一次真实的“开始拖动/结束拖动”事件，走完整条线程。
    /// 屏幕左上角会闪一下一小块提示，不抢焦点，所以不放进默认测试。
    #[test]
    #[ignore]
    fn a_drag_shows_areas_and_drops_into_one() {
        use std::time::Duration;
        use windows_sys::Win32::UI::Accessibility::NotifyWinEvent;
        use windows_sys::Win32::UI::HiDpi::*;
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let p = cursor();
            let work = work_area(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST)).unwrap();
            let part =
                |v: i32, a: i32, b: i32| ((v - a) * 1000 / (b - a) - 25).clamp(0, 950) as u16;
            let area = Area {
                x: part(p.x, work.0, work.2),
                y: part(p.y, work.1, work.3),
                w: 50,
                h: 50,
            };
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                wide("STATIC").as_ptr(),
                null(),
                WS_POPUP,
                10,
                10,
                300,
                200,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            let front = GetForegroundWindow();
            apply(&SnapOptions {
                enabled: true,
                key: SnapKey::Always,
                areas: vec![area],
            });
            std::thread::sleep(Duration::from_millis(200));
            let find = || FindWindowW(wide("DctionSnapArea").as_ptr(), null());
            NotifyWinEvent(EVENT_SYSTEM_MOVESIZESTART, h, OBJID_WINDOW, 0);
            std::thread::sleep(Duration::from_millis(150));
            let shown = !find().is_null();
            NotifyWinEvent(EVENT_SYSTEM_MOVESIZEEND, h, OBJID_WINDOW, 0);
            // 摆放窗口要等它所在的线程处理消息
            let mut msg: MSG = std::mem::zeroed();
            for _ in 0..30 {
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let r = window_rect(h).unwrap();
            apply(&SnapOptions::default());
            DestroyWindow(h);
            assert!(shown, "拖动时没有显示分区");
            assert!(find().is_null(), "松手后分区还在");
            assert_eq!((r.left, r.top, r.right, r.bottom), area.to_px(work));
            assert_eq!(GetForegroundWindow(), front);
        }
    }
}
