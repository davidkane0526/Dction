//! Windows 平台集成：DWM backdrop（亚克力/Mica）、深色标题栏、单实例互斥量与唤醒。
//!
//! 全部通过直接声明 Win32 导出实现，不新增 windows-sys feature 依赖；
//! 非 Windows 平台为空实现（纯色背景、无单实例限制）。

/// 主窗口标题（单实例唤醒与 HWND 查找共用，须与 ViewportBuilder 标题一致）。
pub const MAIN_WINDOW_TITLE: &str = "Dction";

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    pub type Hwnd = *mut c_void;

    extern "system" {
        pub fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> Hwnd;
        pub fn GetWindowThreadProcessId(hwnd: Hwnd, lpdw_process_id: *mut u32) -> u32;
        pub fn GetCurrentProcessId() -> u32;
        pub fn ShowWindow(hwnd: Hwnd, n_cmd_show: i32) -> i32;
        pub fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        pub fn IsIconic(hwnd: Hwnd) -> i32;
        pub fn CreateMutexW(
            lp_mutex_attributes: *mut c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        pub fn GetLastError() -> u32;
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

    /// 按标题查找本进程主窗口 HWND（校验 PID，避免误认同名窗口）。
    pub fn find_main_hwnd() -> Option<Hwnd> {
        unsafe {
            let title = wide(super::MAIN_WINDOW_TITLE);
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if hwnd.is_null() {
                return None;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == GetCurrentProcessId() {
                Some(hwnd)
            } else {
                None
            }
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

/// 命名互斥量单实例；第二实例唤醒已有窗口（显示 + 前置）后返回 AlreadyRunning。
pub fn acquire_single_instance() -> SingleInstance {
    #[cfg(windows)]
    {
        use win::*;
        unsafe {
            let name = wide("Local\\Dction_SingleInstance_v1");
            let handle = CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr());
            // 句柄故意不关闭：随进程退出由系统回收，保证整个生命周期持有。
            if !handle.is_null() && GetLastError() == 183 {
                // ERROR_ALREADY_EXISTS：唤醒已有窗口（可能尚在启动，短暂重试）。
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

/// 主窗口 HWND 是否已可找到（用于延迟重试材质挂载）。
#[allow(dead_code)]
pub fn main_window_ready() -> bool {
    find_main_hwnd_raw() != 0
}
