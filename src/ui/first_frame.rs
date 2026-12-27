//! 窗口出现时等玻璃特效就绪再上屏（与 Din 的 `first_frame` 同一做法）。
//!
//! DWM 在材质挂载之后才异步编译玻璃特效，编译完之前玻璃是空的；电脑忙时要等更久。马上显示
//! 窗口，就会先看到没有材质的样子。这里在窗口即将显示时用 `DWMWA_CLOAK` 隐去它和背后的玻璃：
//! 窗口照常绘制、获得焦点，只是不上屏；材质就绪并画过一帧后再让两者同时出现。
//!
//! 主窗口从启动、托盘或第二实例被唤出都会经过 `WM_SHOWWINDOW`，所以用子类化统一拦截。

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmFlush, DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAK, DWMWA_CLOAKED,
        DWM_CLOAKED_SHELL,
    };
    use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindow, IsIconic, IsWindow, IsWindowVisible, KillTimer, SetTimer, SetWindowLongPtrW,
        SetWindowPos, GWLP_HWNDPARENT, GW_HWNDNEXT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
        SWP_NOSIZE, WM_NCDESTROY, WM_SHOWWINDOW,
    };

    use crate::ui::material::{native_host, native_ready};

    const TIMER_ID: usize = 0x4443_5446; // "DCTF"
    const SUBCLASS_ID: usize = 0x4443_5446;
    const POLL_MS: u32 = 10;
    /// 材质一直不就绪时也要显示窗口。从窗口可见后的第一次轮询算起。
    const LIMIT: Duration = Duration::from_millis(800);
    /// 取消隐去后最多等几帧。
    const MAX_FLUSHES: u32 = 6;
    const SETTLE_TIMER_ID: usize = 0x4443_5447; // "DCTG"
    const SETTLE_MS: u32 = 50;
    /// 出现之后再核对玻璃这么多次（约 1 秒）。
    const SETTLE_CHECKS: u32 = 20;

    /// 玻璃不见了，但窗口还在。
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Lost {
        /// 系统把它隐去了，例如切换虚拟桌面之后没有跟过来。
        Shell,
        /// 自己隐去后没能取消。
        Own,
    }

    /// 临时诊断：记到 DCTION_TRACE 指的文件里，时刻是 FILETIME。
    pub fn trace(text: std::fmt::Arguments) {
        use std::io::Write;
        use std::sync::OnceLock;
        use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
        static FILE: OnceLock<Option<std::fs::File>> = OnceLock::new();
        let f = FILE.get_or_init(|| {
            let p = std::env::var_os("DCTION_TRACE")?;
            std::fs::OpenOptions::new().create(true).append(true).open(p).ok()
        });
        if let Some(mut f) = f.as_ref() {
            let mut t = unsafe { std::mem::zeroed() };
            unsafe { GetSystemTimePreciseAsFileTime(&mut t) };
            let t = (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
            let _ = f.write_all(format!("{t} T {text}\n").as_bytes());
        }
    }

    struct Entry {
        window: usize,
        /// 显示前需要先隐去等待材质。
        armed: bool,
        waiting: bool,
        glass: usize,
        attached: bool,
        /// 材质挂载之后宿主画过的帧数。
        frames: u32,
        until: Option<Instant>,
        /// 出现之后还要核对玻璃几次。
        settle: u32,
    }

    thread_local! {
        static ENTRIES: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    }

    /// 临时诊断：环境变量里的数字。
    pub fn test_env(name: &str) -> Option<u64> {
        std::env::var(name).ok()?.parse().ok()
    }

    /// 临时诊断：假装特效要编译这么多毫秒。
    fn fake_wait() -> Duration {
        let v = std::env::var("DCTION_TEST_COMPILE").ok();
        Duration::from_millis(v.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    pub fn fake_ready() -> bool {
        use std::sync::OnceLock;
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed() >= fake_wait()
    }

    fn with<R>(window: usize, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
        ENTRIES.with(|e| {
            e.borrow_mut()
                .iter_mut()
                .find(|e| e.window == window)
                .map(f)
        })
    }

    /// 开始跟踪窗口。`armed` 为真时，它每次显示前都会先隐去等材质。
    pub fn watch(window: usize, armed: bool) {
        if window == 0 || with(window, |e| e.armed = armed).is_some() {
            return;
        }
        if unsafe { SetWindowSubclass(window as HWND, Some(subclass), SUBCLASS_ID, 0) } == 0 {
            return;
        }
        ENTRIES.with(|e| {
            e.borrow_mut().push(Entry {
                window,
                armed,
                waiting: false,
                glass: 0,
                attached: false,
                frames: 0,
                until: None,
                settle: 0,
            })
        });
    }

    /// 立即隐去窗口，等材质就绪再出现。
    pub fn hide_until_ready(window: usize) {
        if !matches!(with(window, |e| e.waiting), Some(false)) || !cloak(window, true) {
            return;
        }
        trace(format_args!("hide"));
        let glass = with(window, |e| {
            e.waiting = true;
            e.frames = 0;
            e.until = None;
            e.glass
        });
        if let Some(g) = glass.filter(|&g| g != 0) {
            cloak(g, true);
        }
        if unsafe { SetTimer(window as HWND, TIMER_ID, POLL_MS, Some(poll)) } == 0 {
            reveal(window);
        }
    }

    /// 材质已挂到窗口上。
    pub fn attached(window: usize) {
        let glass = native_host(window);
        let waiting = with(window, |e| {
            if !e.attached || e.glass != glass {
                e.frames = 0;
            }
            e.attached = true;
            e.glass = glass;
            e.waiting
        });
        if waiting == Some(true) && glass != 0 {
            cloak(glass, true);
        }
    }

    /// 材质已解除，或确定挂不上：正在等待的窗口直接显示。
    pub fn detached(window: usize) {
        let waiting = with(window, |e| {
            e.attached = false;
            e.glass = 0;
            e.waiting
        });
        if waiting == Some(true) && unsafe { IsWindowVisible(window as HWND) } != 0 {
            unsafe { KillTimer(window as HWND, TIMER_ID) };
            reveal(window);
        }
    }

    /// 宿主开始画新的一帧。
    ///
    /// 等待期间窗口在连续重绘，优先级最低的 `WM_TIMER` 可能一直轮不到，所以每帧也检查一次。
    pub fn frame(window: usize) {
        with(window, |e| e.frames = e.frames.saturating_add(1));
        check(window);
    }

    /// 等待上限重新算起：刚才主线程被别的事占住，没机会查看材质好了没有。
    pub fn restart_limit(window: usize) {
        with(window, |e| e.until = None);
    }

    pub fn is_waiting(window: usize) -> bool {
        with(window, |e| e.waiting).unwrap_or(false)
    }

    unsafe extern "system" fn subclass(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        id: usize,
        _data: usize,
    ) -> LRESULT {
        let window = hwnd as usize;
        if msg == WM_SHOWWINDOW && wp != 0 {
            if with(window, |e| e.armed) == Some(true) {
                hide_until_ready(window);
            }
        } else if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(subclass), id);
            ENTRIES.with(|e| e.borrow_mut().retain(|e| e.window != window));
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }

    unsafe extern "system" fn poll(hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
        let window = hwnd as usize;
        check(window);
        // 空闲时被外部唤出不会自己重绘，催它画出需要的两帧
        if with(window, |e| e.waiting && e.frames < 2) == Some(true) {
            InvalidateRect(hwnd, null(), 0);
        }
    }

    /// 材质就绪或等待超时就让窗口出现。
    fn check(window: usize) {
        let visible = unsafe { IsWindowVisible(window as HWND) } != 0;
        let state = with(window, |e| {
            if !e.waiting {
                return None;
            }
            if !visible {
                e.until = None;
                return Some(false);
            }
            let now = Instant::now();
            let late = now >= *e.until.get_or_insert(now + LIMIT);
            // 第 2 帧开始时，挂上材质后的第 1 帧已经提交
            let go = late || (e.attached && e.frames >= 2 && native_ready(window));
            if go {
                trace(format_args!("go late={late} frames={} ready={}", e.frames, native_ready(window)));
            }
            Some(go)
        });
        match state.flatten() {
            Some(false) => {}
            Some(true) => {
                unsafe { KillTimer(window as HWND, TIMER_ID) };
                reveal(window);
            }
            None => {}
        }
    }

    fn reveal(window: usize) {
        let glass = with(window, |e| {
            e.waiting = false;
            e.until = None;
            e.glass
        })
        .unwrap_or(0);
        unsafe {
            let glass = if glass != 0 && IsWindow(glass as HWND) != 0 {
                glass
            } else {
                0
            };
            // 分别取消隐去可能落在两帧里。让玻璃临时从属于窗口，只改窗口一次，两者同帧出现；
            // 窗口自己的所有者不能动，否则任务栏按钮会消失。
            if glass != 0 {
                SetWindowLongPtrW(glass as HWND, GWLP_HWNDPARENT, window as isize);
                cloak(glass, false);
            }
            DwmFlush();
            cloak(window, false);
            if glass != 0 {
                // 等 DWM 真正取消隐去再解除从属，否则玻璃会一直隐着
                for i in 0..test_env("DCTION_TEST_FLUSHES").map_or(MAX_FLUSHES, |n| n as u32) {
                    DwmFlush();
                    trace(format_args!("flush {i} glass={} main={}", cloak_state(glass), cloak_state(window)));
                    if !is_cloaked(glass) {
                        break;
                    }
                }
                trace(format_args!("sever cloak={}", cloak_state(glass)));
                SetWindowLongPtrW(glass as HWND, GWLP_HWNDPARENT, null_mut::<u8>() as isize);
                settle_later(window, glass);
            }
        }
    }

    /// 解除从属时如果窗口的隐去还没真正取消，玻璃会留在隐去状态，直到窗口下一次被激活才出现；
    /// 从属期间次序也可能排乱。DWM 忙时要过一会儿才看得出来，所以出现后约 1 秒内反复核对。
    fn settle_later(window: usize, glass: usize) {
        if test_env("DCTION_TEST_FIX") != Some(1) {
            return;
        }
        settle(window, glass);
        with(window, |e| e.settle = SETTLE_CHECKS);
        unsafe { SetTimer(window as HWND, SETTLE_TIMER_ID, SETTLE_MS, Some(settle_tick)) };
    }

    unsafe extern "system" fn settle_tick(hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
        let window = hwnd as usize;
        // 又隐去等待时不能动玻璃，再次出现后会重新开始核对
        let glass = with(window, |e| {
            e.settle = e.settle.saturating_sub(1);
            (e.settle > 0 && !e.waiting && e.attached).then_some(e.glass)
        })
        .flatten()
        .filter(|&g| g != 0 && IsWindow(g as HWND) != 0);
        match glass {
            Some(glass) => settle(window, glass),
            None => {
                KillTimer(hwnd, SETTLE_TIMER_ID);
            }
        }
    }

    /// 玻璃还隐着就再取消一次，不在窗口正后面就排回去。系统自己的隐去（例如在别的虚拟桌面）不管。
    fn settle(window: usize, glass: usize) {
        let state = cloak_state(glass);
        if state != 0 && state & DWM_CLOAKED_SHELL == 0 {
            cloak(glass, false);
            trace(format_args!("settle uncloak {state}->{}", cloak_state(glass)));
        }
        let (w, g) = (window as HWND, glass as HWND);
        unsafe {
            if IsWindowVisible(w) != 0
                && IsIconic(w) == 0
                && IsWindowVisible(g) != 0
                && GetWindow(w, GW_HWNDNEXT) != g
            {
                const HOW: u32 = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
                SetWindowPos(g, w, 0, 0, 0, 0, HOW);
                trace(format_args!("settle restack"));
            }
            trace(format_args!("revealed cloak={}", cloak_state(glass)));
        }
    }

    /// 玻璃被隐去的原因；等待期间是有意隐去的，不算。
    pub fn lost(window: usize, glass: usize) -> Option<Lost> {
        if is_waiting(window) {
            return None;
        }
        match cloak_state(glass) {
            0 => None,
            s if s & DWM_CLOAKED_SHELL != 0 => {
                (cloak_state(window) & DWM_CLOAKED_SHELL == 0).then_some(Lost::Shell)
            }
            _ => Some(Lost::Own),
        }
    }

    /// 让意外隐去的玻璃重新出现。
    pub fn show_glass(glass: usize) {
        let was = cloak_state(glass);
        cloak(glass, false);
        trace(format_args!("show_glass {was}->{}", cloak_state(glass)));
    }

    fn is_cloaked(window: usize) -> bool {
        cloak_state(window) != 0
    }

    fn cloak_state(window: usize) -> u32 {
        let mut state = 0u32;
        let hr = unsafe {
            DwmGetWindowAttribute(
                window as HWND,
                DWMWA_CLOAKED as u32,
                (&mut state as *mut u32).cast(),
                4,
            )
        };
        if hr >= 0 {
            state
        } else {
            0
        }
    }

    fn cloak(window: usize, on: bool) -> bool {
        let value = i32::from(on);
        unsafe {
            DwmSetWindowAttribute(
                window as HWND,
                DWMWA_CLOAK as u32,
                (&value as *const i32).cast(),
                4,
            ) >= 0
        }
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
mod stub {
    pub fn watch(_window: usize, _armed: bool) {}
    pub fn hide_until_ready(_window: usize) {}
    pub fn attached(_window: usize) {}
    pub fn detached(_window: usize) {}
    pub fn frame(_window: usize) {}
    pub fn is_waiting(_window: usize) -> bool {
        false
    }
}
#[cfg(not(windows))]
pub use stub::*;
