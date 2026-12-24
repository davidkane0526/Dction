//! Windows 平台集成：DWM backdrop（亚克力/Mica）、深色标题栏、单实例互斥量与唤醒、
//! 健壮的主窗口 HWND 查找、销毁/恢复与工作集回收。
//!
//! 全部通过直接声明 Win32 导出实现，不新增 windows-sys feature 依赖；
//! 非 Windows 平台为空实现（纯色背景、无单实例限制）。

/// 主窗口标题（单实例唤醒与 HWND 查找共用，须与 ViewportBuilder 标题一致）。
pub const MAIN_WINDOW_TITLE: &str = "Dction";

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub type Hwnd = *mut c_void;

    static MAIN_HWND: AtomicUsize = AtomicUsize::new(0);

    extern "system" {
        pub fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> Hwnd;
        pub fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(Hwnd, isize) -> i32,
            l_param: isize,
        ) -> i32;
        pub fn GetWindowTextW(hwnd: Hwnd, lp_string: *mut u16, n_max_count: i32) -> i32;
        pub fn GetWindowThreadProcessId(hwnd: Hwnd, lpdw_process_id: *mut u32) -> u32;
        pub fn GetCurrentProcessId() -> u32;
        pub fn GetCurrentProcess() -> *mut c_void;
        pub fn SetProcessWorkingSetSize(
            h_process: *mut c_void,
            dw_minimum_working_set_size: usize,
            dw_maximum_working_set_size: usize,
        ) -> i32;
        pub fn IsWindow(hwnd: Hwnd) -> i32;
        pub fn IsWindowVisible(hwnd: Hwnd) -> i32;
        pub fn ShowWindow(hwnd: Hwnd, n_cmd_show: i32) -> i32;
        pub fn DestroyWindow(hwnd: Hwnd) -> i32;
        pub fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        pub fn IsIconic(hwnd: Hwnd) -> i32;
        pub fn CreateMutexW(
            lp_mutex_attributes: *mut c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        pub fn GetLastError() -> u32;
        #[cfg(feature = "native-ui")]
        pub fn CloseHandle(handle: *mut c_void) -> i32;
        #[cfg(feature = "native-ui")]
        pub fn GetClassNameW(hwnd: Hwnd, name: *mut u16, max: i32) -> i32;
        #[cfg(feature = "native-ui")]
        pub fn MessageBoxW(owner: Hwnd, text: *const u16, title: *const u16, kind: u32) -> i32;
        // dwmapi.dll
        pub fn DwmSetWindowAttribute(
            hwnd: Hwnd,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
        pub fn DwmExtendFrameIntoClientArea(hwnd: Hwnd, p_mar_inset: *const Margins) -> i32;
    }

    #[repr(C)]
    pub struct Margins {
        pub cx_left_width: i32,
        pub cx_right_width: i32,
        pub cy_top_height: i32,
        pub cy_bottom_height: i32,
    }

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct EnumCtx {
        pid: u32,
        title: Vec<u16>,
        found: Hwnd,
    }

    unsafe extern "system" fn enum_main_hwnd(hwnd: Hwnd, lparam: isize) -> i32 {
        let ctx = &mut *(lparam as *mut EnumCtx);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != ctx.pid {
            return 1;
        }
        let mut buf = [0u16; 64];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 && buf[..len as usize] == ctx.title[..ctx.title.len() - 1] {
            ctx.found = hwnd;
            return 0;
        }
        1
    }

    /// 本进程内按标题精确查找窗口（不缓存）。
    pub fn find_own_window(title: &str) -> Option<Hwnd> {
        unsafe {
            let mut ctx = EnumCtx {
                pid: GetCurrentProcessId(),
                title: wide(title),
                found: std::ptr::null_mut(),
            };
            EnumWindows(enum_main_hwnd, &mut ctx as *mut EnumCtx as isize);
            (!ctx.found.is_null()).then_some(ctx.found)
        }
    }

    /// 查找本进程主窗口 HWND：优先使用校验过存活与 PID 的缓存句柄，
    /// 未命中则通过 EnumWindows 遍历本进程窗口并精确比对标题，避免被同名窗口遮蔽。
    pub fn find_main_hwnd() -> Option<Hwnd> {
        unsafe {
            let cur_pid = GetCurrentProcessId();
            let cached = MAIN_HWND.load(Ordering::Acquire) as Hwnd;
            if !cached.is_null() && IsWindow(cached) != 0 {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(cached, &mut pid);
                if pid == cur_pid {
                    return Some(cached);
                }
                MAIN_HWND.store(0, Ordering::Release);
            }

            let found = find_own_window(super::MAIN_WINDOW_TITLE)?;
            MAIN_HWND.store(found as usize, Ordering::Release);
            Some(found)
        }
    }
}

/// 单实例检查结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleInstance {
    /// 本进程是首个实例（互斥量已持有，进程存活期间不释放）。
    First,
    /// 已有实例在运行，本进程应退出（已尝试唤醒已有窗口）。
    AlreadyRunning,
}

/// 正在运行的是不是同一套（新）界面。窗口可能尚在创建，短暂重试。
#[cfg(all(windows, feature = "native-ui"))]
fn same_ui_running() -> bool {
    use win::*;
    let title = wide(MAIN_WINDOW_TITLE);
    for _ in 0..10 {
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if !hwnd.is_null() {
                let mut name = [0u16; 32];
                let n = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32);
                return String::from_utf16_lossy(&name[..n.max(0) as usize]) == "DctionMain";
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

/// 命名互斥量单实例；第二实例唤醒已有窗口（显示 + 前置）后返回 AlreadyRunning。
pub fn acquire_single_instance() -> SingleInstance {
    #[cfg(windows)]
    {
        use win::*;
        unsafe {
            let name = wide("Local\\Dction_SingleInstance_v1");
            #[allow(unused_mut)]
            let mut handle = CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr());
            // ERROR_ALREADY_EXISTS；后面的调用会改写 GetLastError，先记下
            #[allow(unused_mut)]
            let mut exists = !handle.is_null() && GetLastError() == 183;
            // 迁移期间：占着锁的若是旧界面，唤醒它只会让人误以为打开的是新版，改为说明情况
            #[cfg(feature = "native-ui")]
            while exists && !same_ui_running() {
                CloseHandle(handle);
                let text = wide(
                    "正式版 Dction 还在运行，新界面测试版无法同时打开。\n\n\
                     请在托盘图标上右键选择“退出”，再点“重试”。",
                );
                const RETRYCANCEL_WARNING: u32 = 0x5 | 0x30;
                const RETRY: i32 = 4;
                let title = wide("Dction 新界面测试版");
                if MessageBoxW(
                    std::ptr::null_mut(),
                    text.as_ptr(),
                    title.as_ptr(),
                    RETRYCANCEL_WARNING,
                ) != RETRY
                {
                    return SingleInstance::AlreadyRunning;
                }
                handle = CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr());
                exists = !handle.is_null() && GetLastError() == 183;
            }
            // 句柄故意不关闭：随进程退出由系统回收，保证整个生命周期持有。
            if exists {
                // 唤醒已有窗口（可能尚在启动，短暂重试）。
                for _ in 0..20 {
                    let title = wide(MAIN_WINDOW_TITLE);
                    let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
                    if !hwnd.is_null() {
                        const SW_SHOW: i32 = 5;
                        const SW_RESTORE: i32 = 9;
                        ShowWindow(
                            hwnd,
                            if IsIconic(hwnd) != 0 {
                                SW_RESTORE
                            } else {
                                SW_SHOW
                            },
                        );
                        SetForegroundWindow(hwnd);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                return SingleInstance::AlreadyRunning;
            }
        }
        SingleInstance::First
    }
    #[cfg(not(windows))]
    {
        SingleInstance::First
    }
}

/// DWM backdrop 种类（DKMaterial DLL 不可用时的纯 Win32 回退）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backdrop {
    /// 亚克力（DWMSBT_TRANSIENTWINDOW），Win11 22H2+。
    Acrylic,
    /// Mica（DWMSBT_MAINWINDOW），Win11 22H2+。
    Mica,
    /// Mica Alt（DWMSBT_TABBEDWINDOW），Win11 22H2+。
    MicaAlt,
    /// 无 backdrop（纯色回退）。
    None,
}

/// 对主窗口应用 DWM backdrop + 深色标题栏。返回是否成功应用 backdrop。
/// 失败（旧系统/找不到窗口）时调用方应回退纯色调色板。
pub fn apply_backdrop(backdrop: Backdrop, dark: bool) -> bool {
    #[cfg(windows)]
    {
        use win::*;
        let Some(hwnd) = find_main_hwnd() else {
            return false;
        };
        unsafe {
            const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
            const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
            let dark_val: i32 = if dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const i32 as *const std::ffi::c_void,
                4,
            );
            let backdrop_val: i32 = match backdrop {
                Backdrop::None => 1,    // DWMSBT_NONE
                Backdrop::Mica => 2,    // DWMSBT_MAINWINDOW
                Backdrop::Acrylic => 3, // DWMSBT_TRANSIENTWINDOW
                Backdrop::MicaAlt => 4, // DWMSBT_TABBEDWINDOW
            };
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop_val as *const i32 as *const std::ffi::c_void,
                4,
            );
            if hr != 0 {
                return false;
            }
            if backdrop != Backdrop::None {
                let margins = Margins {
                    cx_left_width: -1,
                    cx_right_width: -1,
                    cy_top_height: -1,
                    cy_bottom_height: -1,
                };
                let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            }
            true
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (backdrop, dark);
        false
    }
}

/// 设置窗口沉浸式深色标题栏。
pub fn set_window_dark_mode(hwnd_raw: usize, dark: bool) {
    #[cfg(windows)]
    {
        if hwnd_raw == 0 {
            return;
        }
        unsafe {
            const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
            let dark_val: i32 = if dark { 1 } else { 0 };
            let _ = win::DwmSetWindowAttribute(
                hwnd_raw as win::Hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const i32 as *const std::ffi::c_void,
                4,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd_raw, dark);
    }
}

/// 本进程内指定标题窗口的 HWND（没有则为 0）。
pub fn find_own_window(title: &str) -> usize {
    #[cfg(windows)]
    {
        win::find_own_window(title).map(|h| h as usize).unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        let _ = title;
        0
    }
}

/// 无边框窗口的系统圆角与投影（Windows 11；旧系统上调用失败即保持直角）。
pub fn round_window_corners(hwnd_raw: usize, round: bool) {
    #[cfg(windows)]
    {
        if hwnd_raw == 0 {
            return;
        }
        unsafe {
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            let pref: i32 = if round { 2 } else { 1 }; // DWMWCP_ROUND / DONOTROUND
            let _ = win::DwmSetWindowAttribute(
                hwnd_raw as win::Hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const i32 as *const std::ffi::c_void,
                4,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd_raw, round);
    }
}

/// 重置窗口 DWM system backdrop 为 DWMSBT_NONE 并收回扩展框架。
pub fn reset_dwm_backdrop(hwnd_raw: usize) {
    #[cfg(windows)]
    {
        if hwnd_raw == 0 {
            return;
        }
        unsafe {
            const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
            let none_val: i32 = 1; // DWMSBT_NONE
            let _ = win::DwmSetWindowAttribute(
                hwnd_raw as win::Hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &none_val as *const i32 as *const std::ffi::c_void,
                4,
            );
            let margins = win::Margins {
                cx_left_width: 0,
                cx_right_width: 0,
                cy_top_height: 0,
                cy_bottom_height: 0,
            };
            let _ = win::DwmExtendFrameIntoClientArea(hwnd_raw as win::Hwnd, &margins);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd_raw;
    }
}

/// 获取本进程主窗口原始 HWND（未找到或非 Windows 返回 0）。
pub fn find_main_hwnd_raw() -> usize {
    #[cfg(windows)]
    {
        win::find_main_hwnd().map(|h| h as usize).unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// 主窗口是否已创建并可查询。
pub fn main_window_ready() -> bool {
    find_main_hwnd_raw() != 0
}

/// 恢复并前置主窗口（托盘隐藏状态下直接通过 Win32 API 生效，不依赖 WM_PAINT）。
pub fn restore_main_window() -> bool {
    #[cfg(windows)]
    {
        use win::*;
        let Some(hwnd) = find_main_hwnd() else {
            return false;
        };
        unsafe {
            const SW_SHOW: i32 = 5;
            const SW_RESTORE: i32 = 9;
            ShowWindow(
                hwnd,
                if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(hwnd);
        }
        true
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 销毁主窗口以触发 winit `Destroyed` → eframe `EventResult::Exit` → `on_exit()`。
/// 无论主窗口当前可见、最小化还是隐藏在托盘均可立即生效。
pub fn destroy_main_window() -> bool {
    #[cfg(windows)]
    {
        use win::*;
        let Some(hwnd) = find_main_hwnd() else {
            return false;
        };
        unsafe { DestroyWindow(hwnd) != 0 }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 退出前先隐藏主窗口：材质解除后窗口还在屏幕上会变成透明的。
pub fn hide_main_window() {
    #[cfg(windows)]
    if let Some(hwnd) = win::find_main_hwnd() {
        unsafe {
            win::ShowWindow(hwnd, 0);
        }
    }
}

/// 主窗口当前是否可见。
pub fn is_main_window_visible() -> bool {
    #[cfg(windows)]
    {
        use win::*;
        let Some(hwnd) = find_main_hwnd() else {
            return false;
        };
        unsafe { IsWindowVisible(hwnd) != 0 }
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// 隐藏到托盘后主动提示 Windows 收缩进程工作集（释放非活跃页）。
pub fn trim_working_set() {
    #[cfg(windows)]
    unsafe {
        let _ = win::SetProcessWorkingSetSize(win::GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// 目标点所在显示器的 (缩放 ppp, 工作区物理像素 (l, t, r, b))。
/// Windows: MonitorFromPoint + GetDpiForMonitor + GetMonitorInfoW；
/// 非 Windows 或任一步失败返回 None，调用方回退主窗口缩放逻辑。
pub fn target_monitor(screen_pos: (i32, i32)) -> Option<(f32, (i32, i32, i32, i32))> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;

        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Point {
            x: i32,
            y: i32,
        }
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Rect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        #[repr(C)]
        struct MonitorInfo {
            cb_size: u32,
            rc_monitor: Rect,
            rc_work: Rect,
            dw_flags: u32,
        }

        extern "system" {
            fn MonitorFromPoint(pt: Point, dw_flags: u32) -> *mut c_void;
            fn GetMonitorInfoW(h_monitor: *mut c_void, lpmi: *mut MonitorInfo) -> i32;
        }
        #[link(name = "shcore")]
        extern "system" {
            fn GetDpiForMonitor(
                h_monitor: *mut c_void,
                dpi_type: u32,
                dpi_x: *mut u32,
                dpi_y: *mut u32,
            ) -> i32;
        }

        const MONITOR_DEFAULTTONEAREST: u32 = 2;
        const MDT_EFFECTIVE_DPI: u32 = 0;
        unsafe {
            let hmon = MonitorFromPoint(
                Point {
                    x: screen_pos.0,
                    y: screen_pos.1,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            if hmon.is_null() {
                return None;
            }
            let mut info = MonitorInfo {
                cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                rc_monitor: Rect::default(),
                rc_work: Rect::default(),
                dw_flags: 0,
            };
            if GetMonitorInfoW(hmon, &mut info) == 0 {
                return None;
            }
            let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
            // GetDpiForMonitor 失败（如旧系统）时退回 96 DPI；
            // 工作区钳制仍按目标显示器生效。
            let ppp = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0
                && dpi_x > 0
            {
                dpi_x as f32 / 96.0
            } else {
                1.0
            };
            let w = info.rc_work;
            Some((ppp.max(0.5), (w.left, w.top, w.right, w.bottom)))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = screen_pos;
        None
    }
}
