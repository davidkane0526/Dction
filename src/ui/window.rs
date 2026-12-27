//! 主窗口：无边框、可缩放，按材质在两种上屏方式之间切换。
//!
//! - 伴生玻璃在窗口背后另有一层，本窗口用 `UpdateLayeredWindow` 逐像素透明；
//! - Mica、Aero 等由 DWM 画在窗口自身上，本窗口保持普通窗口，用 `BitBlt` 写带 Alpha 的位图。
//!
//! 处理消息时可能同步收到别的消息，状态正被借用时一律退回系统默认处理；
//! 会引起重入的窗口操作都放到借用结束之后再做。

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use emath::pos2;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, Win32WindowHandle, WindowHandle,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC,
    DeleteObject, EndPaint, GetDC, GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, ReleaseDC,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::access::{self, Host};
use super::app::{App, Cmd, Pick, Wake, CAPTION_H, CAPTION_W, TITLEBAR_H};
use super::gfx::Gfx;
use super::ghost::Ghost;
use super::panes::{Outcome, Panes};
use super::material::{native_host, native_trim, MaterialKind, MaterialSession};
use super::platform::{round_window_corners, trim_working_set, MAIN_WINDOW_TITLE};
use super::state::UiStateFile;
use super::theme::{set_motion_enabled, system_animations_enabled, Palette};
use super::{ask, ime, mark, popup};
use super::ui::{Cursor, KeyPress, Next, Ui};
use super::{first_frame, tr, LaunchOptions};
use crate::ask::Question;
use crate::keys::vk_from_scan;
use crate::model::AppConfig;
use crate::remote::{self, MAIN_CLASS};
use crate::win_engine::{Failure, PendingPopupMenu};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_WAKE: u32 = WM_APP + 1;
const WM_HIDDEN: u32 = WM_APP + 2;
const WM_FRAME: u32 = WM_APP + 3;
/// 控件树那边排了新操作。
const WM_REMOTE: u32 = WM_APP + 4;
const TIMER: usize = 1;
/// 桌面上的窗口次序变过，稍后检查玻璃还在不在背后。
const HEAL_TIMER: usize = 2;
const TRIM_TIMER: usize = 102;
const HEAL_DELAY: u32 = 10;
/// 收起的浮层小窗留多久再用。
const PANES_TIMER: usize = 3;
const PANES_KEEP: u32 = 10_000;
/// 重新挂载材质的最短间隔，一直失败时不至于反复闪。
const REATTACH_GAP: Duration = Duration::from_secs(3);
const DEFAULT_SIZE: [f32; 2] = [1200.0, 760.0];
const MIN_SIZE: [f32; 2] = [980.0, 600.0];
const EDGE: f32 = 5.0;
const RADIUS: f32 = 8.0;

struct Win {
    hwnd: HWND,
    app: App,
    /// 收进后台时整个释放。
    ui: Option<Ui>,
    session: MaterialSession,
    failed: Option<MaterialKind>,
    layered: bool,
    corners: Option<bool>,
    synced: (i32, i32),
    pal: Palette,
    tracking: bool,
    /// 上一次左键按下的时刻、位置与连击数。
    last_click: Option<(Instant, (i32, i32), u8)>,
    /// `WM_CHAR` 送来的前半个代理对。
    high: Option<u16>,
    ime: ime::Ime,
    /// 盯着窗口次序的系统事件，只在窗口开着且用玻璃时挂着。
    watch: Vec<HWINEVENTHOOK>,
    reattached: Option<Instant>,
    /// 有辅助工具来问过之后才有。
    host: Option<Arc<Host>>,
    changes: Option<access::Changes>,
    /// 拖动列表里的东西时跟着鼠标的半透明条目。
    ghost: Ghost,
    /// 菜单、对话框和提示各自的小窗。
    panes: Panes,
    /// 小窗挂不上材质，本次运行改回画在主窗口里。
    flat: bool,
}

thread_local! {
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
}

/// 供其他线程唤醒主窗口。
static WAKE_HWND: AtomicUsize = AtomicUsize::new(0);
static PENDING: AtomicBool = AtomicBool::new(false);
static HEALING: AtomicBool = AtomicBool::new(false);

/// 借用窗口状态；正在被借用（消息重入）时返回 `None`。
fn with<R>(f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WIN.with(|w| w.try_borrow_mut().ok()?.as_mut().map(f))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn scale_of(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0
}

/// 请求重画。分层窗口不一定收得到 `WM_PAINT`（隐去或移出屏幕时系统不派发），所以自己投递；
/// 没处理完的请求只留一个。
fn invalidate(hwnd: HWND) {
    if !PENDING.swap(true, Ordering::AcqRel) {
        unsafe { PostMessageW(hwnd, WM_FRAME, 0, 0) };
    }
}

pub fn run(config: AppConfig, state: UiStateFile, launch: LaunchOptions) -> Result<(), String> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    set_motion_enabled(launch.screenshot_path.is_none() && system_animations_enabled());
    let wake: Wake = Arc::new(|| unsafe {
        let hwnd = WAKE_HWND.load(Ordering::Acquire);
        if hwnd != 0 {
            PostMessageW(hwnd as HWND, WM_WAKE, 0, 0);
        }
    });
    let taskbar = config.options.show_in_taskbar || launch.preview;
    let preview = launch.preview;
    let app = App::new(config, state, &launch, wake);
    if let Some(path) = &launch.screenshot_path {
        return screenshot(app, path);
    }
    let hwnd = create(&app, taskbar)?;
    WAKE_HWND.store(hwnd as usize, Ordering::Release);
    let pal = Palette::resolve_with_opacity(app.prefs.theme_mode.resolve_dark(), false, 100);
    WIN.with(|w| {
        *w.borrow_mut() = Some(Win {
            hwnd,
            app,
            ui: None,
            session: MaterialSession::new(),
            failed: None,
            layered: false,
            corners: None,
            synced: (0, 0),
            pal,
            tracking: false,
            last_click: None,
            high: None,
            ime: ime::Ime::default(),
            watch: Vec::new(),
            reattached: None,
            host: None,
            changes: None,
            ghost: Ghost::default(),
            panes: Panes::default(),
            flat: false,
        })
    });
    // 显示之前先挂好材质并画完一帧
    first_frame::trace(format_args!("created"));
    frame();
    first_frame::trace(format_args!("first frame drawn"));
    unsafe {
        ShowWindow(hwnd, if preview { SW_SHOWNOACTIVATE } else { SW_SHOW });
        first_frame::trace(format_args!("shown"));
        if !preview {
            SetForegroundWindow(hwnd);
        }
        first_frame::trace(format_args!("foreground"));
        // 线程第一次被激活时系统要加载输入法，可能占住几百毫秒，不能算在等材质的时间里
        if let Some(n) = first_frame::test_env("DCTION_TEST_IME") {
            std::thread::sleep(Duration::from_millis(n));
        }
        if first_frame::test_env("DCTION_TEST_FIX") == Some(1) {
            first_frame::restart_limit(hwnd as usize);
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    WAKE_HWND.store(0, Ordering::Release);
    drop(WIN.with(|w| w.borrow_mut().take()));
    Ok(())
}

fn create(app: &App, taskbar: bool) -> Result<HWND, String> {
    // 预览窗口另用一个类名，命令行和网址不会找错窗口
    let class = wide(if app.inert { "DctionPreview" } else { MAIN_CLASS });
    let title = wide(MAIN_WINDOW_TITLE);
    let s = unsafe { GetDpiForSystem() }.max(96) as f32 / 96.0;
    let size = app.state.window_size.unwrap_or(DEFAULT_SIZE);
    let w = (size[0].max(MIN_SIZE[0]) * s).round() as i32;
    let h = (size[1].max(MIN_SIZE[1]) * s).round() as i32;
    let pos = app
        .state
        .window_pos
        .map(|p| ((p[0] * s).round() as i32, (p[1] * s).round() as i32))
        // 上次所在的显示器已经拔掉时回到默认位置；预览允许放在屏幕外
        .filter(|&(x, y)| {
            let r = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + 40,
            };
            app.inert || !unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) }.is_null()
        });
    unsafe {
        let inst = GetModuleHandleW(null());
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = inst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpszClassName = class.as_ptr();
        wc.hIcon = app_icon(false);
        wc.hIconSm = app_icon(true);
        RegisterClassExW(&wc);
        // 不在任务栏显示：交给一个从不显示的窗口拥有
        let owner = if taskbar {
            null_mut()
        } else {
            let name = wide("DctionOwner");
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                name.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                inst,
                null(),
            )
        };
        let (x, y) = pos.unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            w,
            h,
            owner,
            null_mut(),
            inst,
            null(),
        );
        if hwnd.is_null() {
            return Err(format!(
                "无法创建窗口：{}",
                std::io::Error::last_os_error()
            ));
        }
        // 去掉系统标题栏后重新计算客户区
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        Ok(hwnd)
    }
}

fn app_icon(small: bool) -> HICON {
    let n = mark::system_size(small);
    let mut px = mark::rgba(n);
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    // 单色蒙版每行按 16 位对齐
    let mask = vec![0u8; (n.div_ceil(16) * 2 * n) as usize];
    unsafe {
        CreateIcon(
            GetModuleHandleW(null()),
            n as i32,
            n as i32,
            1,
            32,
            mask.as_ptr(),
            px.as_ptr(),
        )
    }
}

/// 不建窗口，直接把界面画进位图存成 PNG。
fn screenshot(mut app: App, path: &std::path::Path) -> Result<(), String> {
    let s = unsafe { GetDpiForSystem() }.max(96) as f32 / 96.0;
    let size = app.state.window_size.unwrap_or(DEFAULT_SIZE);
    let (w, h) = ((size[0] * s).round() as i32, (size[1] * s).round() as i32);
    let pal = Palette::resolve_with_opacity(app.prefs.theme_mode.resolve_dark(), false, 100);
    let mut ui = Ui::new(Gfx::new().map_err(|e| e.to_string())?, pal);
    app.material_status = MaterialSession::new().status_text(app.zh());
    ui.frame((w, h), s, |ui| app.render(ui))
        .map_err(|e| e.to_string())?;
    let raw = ui
        .g
        .pixels()
        .iter()
        .flat_map(|p| [p[2], p[1], p[0], p[3]])
        .collect();
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    image::RgbaImage::from_raw(w as u32, h as u32, raw)
        .ok_or("invalid screenshot buffer")?
        .save(path)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- 绘制与材质

impl Win {
    fn set_layered(&mut self, on: bool) {
        if self.layered == on {
            return;
        }
        self.layered = on;
        self.corners = None;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let bit = WS_EX_LAYERED as isize;
            let ex = if on { ex | bit } else { ex & !bit };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex);
            // 系统的缩放动画只作用于本窗口，背后的玻璃跟不上，看起来像两层
            let off = i32::from(on);
            DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                (&off as *const i32).cast(),
                4,
            );
        }
    }

    /// 挂载材质并解析调色板。返回需要多久后再来看一次。
    fn refresh_material(&mut self) -> Option<Duration> {
        let key = self.hwnd as usize;
        let prefs = self.app.prefs;
        let kind = prefs.material.kind;
        let dark = prefs.theme_mode.resolve_dark();
        let zoomed = self.app.maximized;
        if self.failed != Some(kind) {
            self.failed = None;
        }
        let want = kind.is_translucent() && self.failed.is_none();
        first_frame::watch(key, want);
        first_frame::frame(key);
        if want && kind.is_companion() {
            // 挂载前就要是分层窗口，玻璃才会放到背后
            self.set_layered(true);
        }
        let active = self
            .session
            .apply(key, &prefs.material, dark, if zoomed { 0.0 } else { RADIUS });
        let retry = want && !active && self.session.wants_retry();
        if active {
            first_frame::attached(key);
        } else if !retry {
            first_frame::detached(key);
        }
        if !retry && !(active && native_host(key) != 0) {
            self.set_layered(false);
        }
        if self.corners != Some(!zoomed) {
            self.corners = Some(!zoomed);
            round_window_corners(key, !zoomed && !self.layered);
        }
        if want && !active && !retry {
            self.failed = Some(kind);
            let zh = self.app.zh();
            self.app.toast(
                super::app::Tone::Info,
                tr(
                    zh,
                    "当前系统不支持所选材质，已回退纯色背景。",
                    "Selected material unavailable; using solid background.",
                )
                .into(),
            );
        }
        let ready = self.session.is_ready();
        let waiting = first_frame::is_waiting(key);
        let translucent = want && active && (ready || waiting);
        {
            use std::cell::Cell;
            thread_local!(static LAST: Cell<(bool, bool, bool)> = const { Cell::new((false, false, false)) });
            if LAST.replace((active, ready, waiting)) != (active, ready, waiting) {
                first_frame::trace(format_args!("state active={active} ready={ready} waiting={waiting}"));
            }
        }
        let look = prefs.material.look(dark);
        self.pal = if kind.supports_glass_style_and_tone() {
            // 底色已在玻璃里；玻璃样式没挂上时才由界面铺
            let own = if self.session.styled() { 0 } else { look.opacity };
            Palette::resolve(dark, translucent, own, None)
        } else {
            Palette::resolve(dark, translucent, look.opacity, look.color)
        };
        self.app.material_status = self.session.status_text(self.app.zh());
        if retry {
            Some(Duration::from_millis(80))
        } else if active && (!ready || waiting) {
            Some(Duration::from_millis(16))
        } else {
            None
        }
    }

    /// 玻璃是另一个窗口，要紧贴在本窗口背后。别的窗口插到两者之间时本窗口收不到任何消息，
    /// 玻璃就被挡住，直到再次激活才恢复。所以一有窗口次序变化就来核对一次。
    fn heal(&mut self) {
        if first_frame::test_env("DCTION_TEST_NOHEAL") == Some(1) {
            return;
        }
        let window = self.hwnd as usize;
        let glass = native_host(window);
        let shown = unsafe { IsWindowVisible(self.hwnd) != 0 && IsIconic(self.hwnd) == 0 };
        self.watch_order(glass != 0 && shown);
        if glass == 0 || !shown {
            return;
        }
        let g = glass as HWND;
        let behind = || unsafe {
            IsWindowVisible(g) != 0 && GetWindow(self.hwnd, GW_HWNDNEXT) == g
        };
        if unsafe { IsWindow(g) } == 0 {
            return self.reattach();
        }
        if !behind() {
            self.session.sync();
            first_frame::trace(format_args!("heal sync, behind={}", behind()));
        }
        self.panes.heal();
        match first_frame::lost(window, glass) {
            Some(first_frame::Lost::Own) => first_frame::show_glass(glass),
            Some(first_frame::Lost::Shell) => self.reattach(),
            None if unsafe { IsWindowVisible(g) } == 0 => self.reattach(),
            None => {}
        }
    }

    /// 玻璃已经没用了，拆掉重新挂。
    fn reattach(&mut self) {
        let now = Instant::now();
        if self.reattached.is_some_and(|t| now - t < REATTACH_GAP) {
            return;
        }
        self.reattached = Some(now);
        first_frame::trace(format_args!("reattach"));
        self.session.detach();
        self.panes.clear();
        invalidate(self.hwnd);
    }

    fn watch_order(&mut self, on: bool) {
        if on != self.watch.is_empty() {
            return;
        }
        unsafe {
            for h in self.watch.drain(..) {
                UnhookWinEvent(h);
            }
            if !on {
                return;
            }
            let own = GetCurrentProcessId();
            for (from, to, pid) in [
                (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0),
                (EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZEEND, 0),
                (EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH, 0),
                (EVENT_OBJECT_REORDER, EVENT_OBJECT_REORDER, 0),
                (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, 0),
                // 玻璃自己被隐藏或销毁
                (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, own),
            ] {
                let h = SetWinEventHook(from, to, null_mut(), Some(on_order), pid, 0, WINEVENT_OUTOFCONTEXT);
                if !h.is_null() {
                    self.watch.push(h);
                }
            }
        }
    }

    fn draw(&mut self) {
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            GetClientRect(self.hwnd, &mut rc);
            if IsIconic(self.hwnd) != 0 || rc.right <= 0 || rc.bottom <= 0 {
                return self.schedule(self.app.next_deadline());
            }
            self.app.maximized = IsZoomed(self.hwnd) != 0;
        }
        let size = (rc.right, rc.bottom);
        let mut again = self.refresh_material();
        if self.ui.is_none() {
            match Gfx::new() {
                Ok(g) => {
                    let mut ui = Ui::new(g, self.pal);
                    ui.icons.wake = Some(self.app.wake.clone());
                    self.ui = Some(ui);
                }
                Err(e) => {
                    crate::logs::error("界面", format!("Direct2D 不可用：{e}"));
                    return;
                }
            }
        }
        let scale = scale_of(self.hwnd);
        let rounded = self.layered && !self.app.maximized;
        let Some(ui) = &mut self.ui else { return };
        ui.pal = self.pal;
        // 与桌面上弹出的菜单同一套材质；主窗口自己没挂上材质时不另挂
        let key = self.hwnd as usize;
        let m = self.app.prefs.material;
        let float = !self.flat
            && cfg!(has_dkmaterial_static)
            && m.kind.is_translucent()
            && self.session.is_translucent_active()
            && self.session.is_ready()
            && !first_frame::is_waiting(key);
        ui.panes = float.then(|| m.rim(scale));
        ui.acc.on = self.host.is_some();
        let prefs = self.app.prefs;
        let app = &mut self.app;
        let next = ui.frame(size, scale, |ui| {
            app.render(ui);
            if rounded {
                let r = emath::Rect::from_min_size(emath::Pos2::ZERO, ui.size);
                ui.stroke(r, RADIUS, 1.0, ui.pal.border);
            }
        });
        match next {
            Ok(Next::Animate) => again = Some(Duration::from_millis(10)),
            Ok(Next::After(d)) => again = Some(again.map_or(d, |a| a.min(d))),
            Ok(Next::Idle) => {}
            Err(e) => {
                // 绘制目标失效：下一帧重建
                crate::logs::warn("界面", format!("绘制失败，重建后再试：{e}"));
                self.ui = None;
        self.ghost.close();
                return self.schedule(Some(Duration::from_millis(100)));
            }
        }
        if rounded {
            ui.g.round_corners(RADIUS * scale);
        }
        present(self.hwnd, &ui.g, self.layered);
        let origin = unsafe { client_on_screen(self.hwnd) };
        let origin = POINT { x: origin.left, y: origin.top };
        match self.panes.update(self.hwnd, origin, &ui.g, &m, self.pal.dark) {
            Outcome::Shown => {}
            Outcome::Waiting => {
                let d = Duration::from_millis(16);
                again = Some(again.map_or(d, |a| a.min(d)));
            }
            Outcome::Failed => {
                crate::logs::warn("界面", "浮层挂不上材质，改为画在主窗口里".to_string());
                self.flat = true;
                again = Some(Duration::ZERO);
            }
        }
        if self.panes.has_idle() {
            unsafe { SetTimer(self.hwnd, PANES_TIMER, PANES_KEEP, None) };
        }
        self.ghost.set(ui.lifted());
        if let Some(h) = &self.host {
            self.changes = Some(h.publish(ui.tree()));
        }
        self.ime.follow(self.hwnd, ui.ime_rect(), scale);
        if ui.input.mouse.is_some() {
            set_cursor(ui.cursor);
        }
        if self.synced != size {
            self.synced = size;
            self.session.sync();
            native_trim();
            // 合成器放掉旧贴图要晚一步，停手后再清一次
            unsafe { SetTimer(self.hwnd, TRIM_TIMER, 400, None) };
        }
        self.heal();
        if self.app.prefs != prefs {
            again = Some(Duration::ZERO);
        }
        let due = self.app.next_deadline();
        self.schedule(match (again, due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        });
    }

    fn schedule(&self, after: Option<Duration>) {
        unsafe {
            match after {
                Some(d) => {
                    let ms = (d.as_millis() as u32).max(USER_TIMER_MINIMUM);
                    SetTimer(self.hwnd, TIMER, ms, None);
                }
                None => {
                    KillTimer(self.hwnd, TIMER);
                }
            }
        }
    }

    /// 记下窗口位置；最大化、最小化时的几何不算。
    fn track_geometry(&mut self) {
        unsafe {
            if IsZoomed(self.hwnd) != 0 || IsIconic(self.hwnd) != 0 {
                return;
            }
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(self.hwnd, &mut r);
            let s = scale_of(self.hwnd);
            let l = |v: i32| v as f32 / s;
            let pos = Some([l(r.left), l(r.top)]);
            let size = Some([l(r.right - r.left), l(r.bottom - r.top)]);
            let st = &mut self.app.state;
            if (st.window_pos, st.window_size) != (pos, size) {
                (st.window_pos, st.window_size) = (pos, size);
                self.app.mark_state_dirty();
            }
        }
    }

    fn input(&mut self, f: impl FnOnce(&mut super::ui::Input)) {
        if let Some(ui) = &mut self.ui {
            f(&mut ui.input);
            invalidate(self.hwnd);
        }
    }
}

/// 桌面上的窗口次序或可见性变了。只记一笔，由定时器合并处理。
unsafe extern "system" fn on_order(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // 控件内部的次序变化也会报上来，只看桌面这一层
    if event == EVENT_OBJECT_REORDER && hwnd != GetDesktopWindow() || object > 0 {
        return;
    }
    let main = WAKE_HWND.load(Ordering::Acquire);
    if main != 0 && !HEALING.swap(true, Ordering::AcqRel) {
        SetTimer(main as HWND, HEAL_TIMER, HEAL_DELAY, None);
    }
}

/// 四周补了透明边的一帧画面。
struct Padded {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
}

impl Padded {
    unsafe fn new(from: HDC, inner: (i32, i32), size: (i32, i32), at: (i32, i32)) -> Option<Self> {
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = size.0;
        info.bmiHeader.biHeight = -size.1;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let dc = CreateCompatibleDC(null_mut());
        // 新建的位图全为 0，即完全透明
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp);
        BitBlt(dc, at.0, at.1, inner.0, inner.1, from, 0, 0, SRCCOPY);
        Some(Self { dc, bmp, old })
    }
}

impl Drop for Padded {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

fn present(hwnd: HWND, g: &Gfx, layered: bool) {
    let Some((dc, w, h)) = g.surface() else {
        return;
    };
    unsafe {
        if !layered {
            let to = GetDC(hwnd);
            BitBlt(to, 0, 0, w, h, dc.0, 0, 0, SRCCOPY);
            ReleaseDC(hwnd, to);
            return;
        }
        // 分层窗口的位图覆盖整个窗口；最大化时窗口比客户区大一圈，四周补成透明
        let client = client_on_screen(hwnd);
        let mut whole: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut whole);
        let (ww, wh) = (whole.right - whole.left, whole.bottom - whole.top);
        let inset = (client.left - whole.left, client.top - whole.top);
        let padded = (IsZoomed(hwnd) != 0 && (ww, wh) != (w, h))
            .then(|| Padded::new(dc.0, (w, h), (ww, wh), inset))
            .flatten();
        let (src, size) = match &padded {
            Some(p) => (p.dc, SIZE { cx: ww, cy: wh }),
            None => (dc.0, SIZE { cx: w, cy: h }),
        };
        let origin = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // 不传位置：拖动或缩放时由系统决定，避免把窗口拉回旧处
        UpdateLayeredWindow(
            hwnd,
            null_mut(),
            null(),
            &size,
            src,
            &origin,
            0,
            &blend,
            ULW_ALPHA,
        );
    }
}

fn set_cursor(c: Cursor) {
    let name = match c {
        Cursor::Arrow => IDC_ARROW,
        Cursor::Text => IDC_IBEAM,
        Cursor::Grab => IDC_SIZEALL,
        Cursor::Sides => IDC_SIZEWE,
    };
    unsafe { SetCursor(LoadCursorW(null_mut(), name)) };
}

impl Win {
    /// 这次按下是连击的第几下。
    fn count_click(&mut self, at: (i32, i32)) -> u8 {
        let now = Instant::now();
        let limit = Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);
        let (dx, dy) = unsafe { (GetSystemMetrics(SM_CXDOUBLECLK), GetSystemMetrics(SM_CYDOUBLECLK)) };
        let n = match self.last_click {
            Some((t, p, n))
                if now - t <= limit && (p.0 - at.0).abs() <= dx && (p.1 - at.1).abs() <= dy =>
            {
                n % 3 + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, at, n));
        n
    }

    fn type_char(&mut self, unit: u16) {
        let units = match (unit, self.high.take()) {
            (0xD800..=0xDBFF, _) => {
                self.high = Some(unit);
                return;
            }
            (0xDC00..=0xDFFF, Some(h)) => vec![h, unit],
            _ => vec![unit],
        };
        let text: String = char::decode_utf16(units)
            .filter_map(Result::ok)
            .filter(|c| !c.is_control())
            .collect();
        if !text.is_empty() {
            self.input(|i| i.type_text(&text));
        }
    }
}

fn held(vk: u16) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
}

/// 处理后台事件并重画，然后执行界面请求的窗口操作。
fn frame() {
    let cmds = with(|w| {
        w.app.pump();
        w.draw();
        w.take_work()
    });
    if let Some(work) = cmds {
        perform(work);
    }
    // 通知可能让别的程序马上回来问，要等状态不再被借用
    if let Some((h, c, hwnd)) = with(|w| Some((w.host.clone()?, w.changes.take()?, w.hwnd))).flatten() {
        h.raise(c, unsafe { GetForegroundWindow() } == hwnd);
    }
}

/// 把控件树交给来问的程序。
fn answer(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let (host, fresh) = with(|w| {
        let fresh = w.host.is_none();
        let notify = |h: isize| unsafe {
            PostMessageW(h as HWND, WM_REMOTE, 0, 0);
        };
        let host = w.host.get_or_insert_with(|| Host::new(hwnd as isize, notify)).clone();
        (host, fresh)
    })?;
    if fresh && unsafe { IsWindowVisible(hwnd) } != 0 {
        frame();
    }
    Some(host.answer(wp, lp))
}

/// 绘制时攒下、要等状态不再被借用才能做的事。
struct Work {
    cmds: Vec<Cmd>,
    menu: Option<PendingPopupMenu>,
    question: Option<Question>,
    failure: Option<Failure>,
    style: popup::Style,
}

impl Win {
    fn take_work(&mut self) -> Work {
        let p = &self.app.prefs;
        let style = popup::Style {
            dark: p.theme_mode.resolve_dark(),
            material: p.material,
            zh: self.app.zh(),
        };
        Work {
            cmds: std::mem::take(&mut self.app.cmds),
            menu: self.app.popup.take(),
            question: self.app.question.take(),
            failure: self.app.failure.take(),
            style,
        }
    }
}

fn perform(w: Work) {
    if let Some(f) = w.failure {
        ask::tell(f, w.style, |f| {
            let hwnd = with(|w| {
                w.app.show_failure(&f);
                w.hwnd
            });
            let Some(hwnd) = hwnd else { return };
            unsafe {
                ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
                SetForegroundWindow(hwnd);
            }
            frame();
        });
    }
    if let Some(q) = w.question {
        ask::ask(q, w.style);
    }
    if let Some(m) = w.menu {
        popup::open(m, w.style, |node| {
            with(|w| w.app.engine.execute_node_async(node));
        });
    }
    for c in w.cmds {
        execute(c);
    }
}

fn execute(cmd: Cmd) {
    let Some(hwnd) = with(|w| w.hwnd) else { return };
    unsafe {
        match cmd {
            Cmd::Minimize => {
                ShowWindow(hwnd, SW_MINIMIZE);
            }
            Cmd::ToggleMaximize => {
                let zoomed = IsZoomed(hwnd) != 0;
                ShowWindow(hwnd, if zoomed { SW_RESTORE } else { SW_MAXIMIZE });
            }
            Cmd::Close => close(hwnd),
            Cmd::Quit => quit(hwnd),
            Cmd::Pick(p) => pick(hwnd, p),
            Cmd::PickColor { dark, now } => pick_color(hwnd, dark, now),
            Cmd::Raise => {
                crate::element::raise(hwnd);
            }
        }
    }
}

/// 供文件对话框认主窗口。
struct Parent(HWND);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let h = std::num::NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
        Ok(unsafe { WindowHandle::borrow_raw(Win32WindowHandle::new(h).into()) })
    }
}

impl HasDisplayHandle for Parent {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

/// 打开系统的文件对话框。它自带消息循环，期间主窗口照常重画，但不接受输入。
fn pick(hwnd: HWND, p: Pick) {
    let d = rfd::FileDialog::new().set_parent(&Parent(hwnd));
    let path = match p {
        Pick::LaunchFile => d.pick_file(),
        Pick::RuleExe | Pick::AppFile(_) => d.add_filter("Executable", &["exe"]).pick_file(),
        Pick::TransferFile => d.add_filter("ATNSOFT Key Manager", &["kps", "dat"]).pick_file(),
        Pick::FlowFile => d.add_filter("Dction", &["dction", "json"]).pick_file(),
        Pick::LaunchFolder | Pick::ShotFolder | Pick::RuleFolder | Pick::TransferFolder => d.pick_folder(),
    };
    if let Some(path) = path {
        with(|w| w.app.picked(p, path.display().to_string()));
    }
    invalidate(hwnd);
}

/// 系统的颜色对话框，选好后作为窗口背景。很少用到，点开时才载入它的动态库。
fn pick_color(hwnd: HWND, dark: bool, now: u32) {
    use std::cell::Cell;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW};
    thread_local! {
        static CUSTOM: Cell<[u32; 16]> = const { Cell::new([0xFF_FF_FF; 16]) };
    }
    // COLORREF 的红蓝次序相反
    let swap = |c: u32| (c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF;
    let mut custom = CUSTOM.get();
    let chosen = unsafe {
        let name: Vec<u16> = "comdlg32.dll\0".encode_utf16().collect();
        let lib = LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if lib.is_null() {
            return;
        }
        let Some(f) = GetProcAddress(lib, c"ChooseColorW".as_ptr().cast()) else {
            return;
        };
        let choose: unsafe extern "system" fn(*mut CHOOSECOLORW) -> i32 = std::mem::transmute(f);
        let mut c: CHOOSECOLORW = std::mem::zeroed();
        c.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
        c.hwndOwner = hwnd;
        c.rgbResult = swap(now);
        c.lpCustColors = custom.as_mut_ptr();
        c.Flags = CC_FULLOPEN | CC_RGBINIT;
        (choose(&mut c) != 0).then(|| swap(c.rgbResult))
    };
    CUSTOM.set(custom);
    if let Some(c) = chosen {
        with(|w| {
            w.app.prefs.material.look_mut(dark).color = Some(c);
            w.app.mark_state_dirty();
        });
    }
    invalidate(hwnd);
}

fn close(hwnd: HWND) {
    let to_background = with(|w| {
        w.track_geometry();
        let p = &w.app.prefs;
        p.close_to_tray && (w.app.tray.is_some() || !p.show_tray_icon) && !w.app.inert
    });
    match to_background {
        Some(true) => {
            // 隐藏后由 WM_HIDDEN 释放界面
            unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
        Some(false) => quit(hwnd),
        None => {}
    }
}

impl Win {
    /// 窗口已隐藏：释放绘制层、材质与排版缓存，只留引擎和托盘。
    fn release(&mut self) {
        self.ui = None;
        self.ghost.close();
        self.panes.clear();
        if let Some(h) = &self.host {
            h.publish(access::Tree::default());
        }
        self.watch_order(false);
        self.session.detach();
        first_frame::detached(self.hwnd as usize);
        self.synced = (0, 0);
        self.app.enter_background();
        self.schedule(self.app.next_deadline());
    }
}

fn quit(hwnd: HWND) {
    popup::close();
    ask::close();
    with(|w| w.track_geometry());
    // 材质解除后窗口若还在屏幕上会变成透明的，先隐藏
    unsafe { ShowWindow(hwnd, SW_HIDE) };
    with(|w| {
        w.panes.clear();
        w.session.detach();
        w.app.shutdown();
    });
    unsafe { DestroyWindow(hwnd) };
}

// ---------------------------------------------------------------- 消息

/// 边缘缩放与标题栏命中（窗口内物理像素坐标）。
fn hit_test(x: i32, y: i32, w: i32, h: i32, s: f32, zoomed: bool) -> u32 {
    if !zoomed {
        let b = (EDGE * s).round().max(2.0) as i32;
        let (l, r, t, o) = (x < b, x >= w - b, y < b, y >= h - b);
        if l || r || t || o {
            // 四角的命中区放宽，便于抓取
            let c = b * 2;
            return match (x < c, x >= w - c, y < c, y >= h - c) {
                (true, _, true, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, true, _, true) => HTBOTTOMRIGHT,
                _ if l => HTLEFT,
                _ if r => HTRIGHT,
                _ if t => HTTOP,
                _ => HTBOTTOM,
            };
        }
    }
    let on_buttons = x as f32 >= w as f32 - CAPTION_W * 3.0 * s && (y as f32) < CAPTION_H * s;
    if (y as f32) < TITLEBAR_H * s && !on_buttons {
        HTCAPTION
    } else {
        HTCLIENT
    }
}

fn point(lp: LPARAM) -> (i32, i32) {
    (lp as i16 as i32, (lp >> 16) as i16 as i32)
}

unsafe fn min_max(hwnd: HWND, lp: LPARAM) {
    let m = &mut *(lp as *mut MINMAXINFO);
    let s = scale_of(hwnd);
    m.ptMinTrackSize = POINT {
        x: (MIN_SIZE[0] * s).round() as i32,
        y: (MIN_SIZE[1] * s).round() as i32,
    };
    if let Some((work, full)) = maximized_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) {
        m.ptMaxPosition = POINT {
            x: work.left - full.left,
            y: work.top - full.top,
        };
        m.ptMaxSize = POINT {
            x: work.right - work.left,
            y: work.bottom - work.top,
        };
    }
}

/// 最大化时窗口该占的范围，以及所在显示器的完整范围。
unsafe fn maximized_area(monitor: HMONITOR) -> Option<(RECT, RECT)> {
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(monitor, &mut mi) == 0 {
        return None;
    }
    let (mut work, full) = (mi.rcWork, mi.rcMonitor);
    // 任务栏自动隐藏时工作区等于全屏，留一像素才能把它唤出来
    work.bottom -= i32::from(work.bottom == full.bottom);
    Some((work, full))
}

/// 系统会把最大化窗口向四边各扩出一条边框的宽度，不理会 `WM_GETMINMAXINFO` 的答复，
/// 事后再摆位置也没用。所以窗口照它的来，只把客户区收回到工作区。
unsafe fn client_area(hwnd: HWND, lp: LPARAM) {
    if IsZoomed(hwnd) == 0 || IsIconic(hwnd) != 0 {
        return;
    }
    let r = &mut (*(lp as *mut NCCALCSIZE_PARAMS)).rgrc[0];
    if let Some((work, _)) = maximized_area(MonitorFromRect(r, MONITOR_DEFAULTTONEAREST)) {
        *r = work;
    }
}

/// 客户区在屏幕上的位置。
unsafe fn client_on_screen(hwnd: HWND) -> RECT {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut r);
    let mut o = POINT { x: 0, y: 0 };
    ClientToScreen(hwnd, &mut o);
    RECT {
        left: o.x,
        top: o.y,
        right: o.x + r.right,
        bottom: o.y + r.bottom,
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let main = WAKE_HWND.load(Ordering::Acquire) == hwnd as usize;
    match msg {
        // 整个窗口都是客户区，标题栏自绘
        WM_NCCALCSIZE if wp != 0 => {
            client_area(hwnd, lp);
            return 0;
        }
        WM_NCPAINT => return 0,
        WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, wp, -1),
        WM_ERASEBKGND => return 1,
        WM_GETMINMAXINFO => {
            min_max(hwnd, lp);
            return 0;
        }
        WM_GETOBJECT if main && Host::wanted(lp) => {
            if let Some(r) = answer(hwnd, wp, lp) {
                return r;
            }
        }
        WM_NCHITTEST => {
            let (x, y) = point(lp);
            let r = client_on_screen(hwnd);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let zoomed = IsZoomed(hwnd) != 0;
            return hit_test(x - r.left, y - r.top, w, h, scale_of(hwnd), zoomed) as LRESULT;
        }
        _ if !main => return DefWindowProcW(hwnd, msg, wp, lp),
        WM_PAINT => {
            let mut ps = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            invalidate(hwnd);
            return 0;
        }
        WM_FRAME => {
            PENDING.store(false, Ordering::Release);
            if IsWindowVisible(hwnd) != 0 {
                frame();
            }
            return 0;
        }
        WM_COPYDATA => {
            let Some(r) = remote::receive(lp) else { return 0 };
            if let (remote::Call::Ai(call, to), false) = (&r.call, r.web) {
                let Some(out) = with(|w| w.app.ai(call.clone())) else { return 0 };
                invalidate(hwnd);
                return remote::reply_ai(to, &out).to_result();
            }
            return match with(|w| w.app.engine.call(&r)) {
                Some(reply) => reply.to_result(),
                None => 0,
            };
        }
        WM_REMOTE => {
            with(|w| {
                let Some(ops) = w.host.as_ref().map(|h| h.take()) else { return };
                if !ops.is_empty() {
                    w.input(|i| i.remote.extend(ops));
                }
            });
            return 0;
        }
        WM_WAKE | WM_TIMER if msg == WM_WAKE || wp == TIMER => {
            if msg == WM_TIMER {
                KillTimer(hwnd, TIMER);
            }
            if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
                invalidate(hwnd);
            } else {
                let cmds = with(|w| {
                    w.app.pump();
                    w.schedule(w.app.next_deadline());
                    w.take_work()
                });
                if let Some(work) = cmds {
                    perform(work);
                }
            }
            return 0;
        }
        WM_TIMER if wp == TRIM_TIMER => {
            KillTimer(hwnd, TRIM_TIMER);
            native_trim();
            return 0;
        }
        WM_TIMER if wp == PANES_TIMER => {
            KillTimer(hwnd, PANES_TIMER);
            with(|w| w.panes.drop_idle());
            native_trim();
            return 0;
        }
        WM_MOVE => {
            let r = client_on_screen(hwnd);
            with(|w| w.panes.follow(POINT { x: r.left, y: r.top }));
        }
        WM_TIMER if wp == HEAL_TIMER => {
            KillTimer(hwnd, HEAL_TIMER);
            HEALING.store(false, Ordering::Release);
            with(Win::heal);
            return 0;
        }
        WM_SIZE => {
            // 拖动边缘时立即重画，内容才能跟手
            if wp as u32 != SIZE_MINIMIZED && IsWindowVisible(hwnd) != 0 {
                frame();
            }
            return 0;
        }
        WM_EXITSIZEMOVE => {
            with(|w| w.track_geometry());
            invalidate(hwnd);
        }
        WM_DPICHANGED => {
            let r = &*(lp as *const RECT);
            SetWindowPos(
                hwnd,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            invalidate(hwnd);
            return 0;
        }
        WM_SHOWWINDOW if wp != 0 => {
            // 趁窗口还没出现先挂好材质、画好内容，背后的玻璃才不会比窗口先露出来
            frame();
            invalidate(hwnd);
        }
        // `WM_SHOWWINDOW` 来得太早：由别的程序隐藏时，窗口那时还看得见，会漏掉释放
        WM_WINDOWPOSCHANGED if (*(lp as *const WINDOWPOS)).flags & SWP_HIDEWINDOW != 0 => {
            PostMessageW(hwnd, WM_HIDDEN, 0, 0);
        }
        WM_HIDDEN => {
            if IsWindowVisible(hwnd) == 0 {
                with(Win::release);
                native_trim();
                trim_working_set();
            }
            return 0;
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            set_motion_enabled(system_animations_enabled());
            invalidate(hwnd);
        }
        WM_DISPLAYCHANGE => {
            with(Win::heal);
            invalidate(hwnd);
        }
        // 睡眠醒来或系统合成器重启后，原来的玻璃不再更新
        WM_POWERBROADCAST if wp as u32 == PBT_APMRESUMEAUTOMATIC => {
            with(Win::reattach);
        }
        WM_DWMCOMPOSITIONCHANGED => {
            with(Win::reattach);
        }
        WM_ACTIVATE => {
            first_frame::trace(format_args!("activate {}", wp & 0xFFFF));
            if (wp & 0xFFFF) as u32 == WA_INACTIVE {
                with(|w| {
                    w.app.cancel_capture();
                    if let Some(ui) = &mut w.ui {
                        ui.close_popup();
                    }
                });
            }
            invalidate(hwnd);
        }
        WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN => {
            with(|w| {
                if let Some(ui) = &mut w.ui {
                    ui.close_popup();
                }
            });
            invalidate(hwnd);
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lp);
            let s = scale_of(hwnd);
            with(|w| {
                if !std::mem::replace(&mut w.tracking, true) {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut t);
                }
                w.ghost.follow();
                w.input(|i| i.mouse = Some(pos2(x as f32 / s, y as f32 / s)));
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            with(|w| {
                w.tracking = false;
                // 按住期间位置以按键消息为准
                w.input(|i| {
                    if !i.down {
                        i.mouse = None;
                    }
                });
            });
            return 0;
        }
        WM_SETCURSOR if (lp & 0xFFFF) as u32 == HTCLIENT => {
            set_cursor(with(|w| w.ui.as_ref().map_or(Cursor::Arrow, |u| u.cursor)).unwrap_or_default());
            return 1;
        }
        WM_RBUTTONUP => {
            let (x, y) = point(lp);
            let s = scale_of(hwnd);
            with(|w| {
                w.input(|i| {
                    i.mouse = Some(pos2(x as f32 / s, y as f32 / s));
                    i.right = true;
                })
            });
            frame();
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let (x, y) = point(lp);
            let s = scale_of(hwnd);
            let down = msg == WM_LBUTTONDOWN;
            if down {
                SetCapture(hwnd);
            }
            with(|w| {
                let clicks = down.then(|| w.count_click((x, y)));
                w.input(|i| {
                    i.mouse = Some(pos2(x as f32 / s, y as f32 / s));
                    i.clicks = clicks.unwrap_or(i.clicks);
                    i.shift = held(VK_SHIFT);
                    i.ctrl = held(VK_CONTROL);
                    i.pressed |= down;
                    i.released |= !down;
                    i.down = down;
                })
            });
            if !down {
                ReleaseCapture();
            }
            // 立刻处理，免得后面的移动把按下的位置改掉
            frame();
            return 0;
        }
        WM_CAPTURECHANGED => {
            with(|w| w.input(|i| i.down = false));
            return 0;
        }
        WM_MOUSEWHEEL => {
            let notches = (wp >> 16) as i16 as f32 / 120.0;
            with(|w| w.input(|i| i.wheel += notches * 72.0));
            return 0;
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let ext = lp >> 24 & 1 != 0;
            let key = vk_from_scan(wp as u16, (lp >> 16) as u32 & 0xFF, ext);
            let up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
            let repeat = lp >> 30 & 1 != 0;
            let captured = with(|w| {
                if !w.app.capturing() {
                    return false;
                }
                if up || !repeat {
                    w.app.capture_key(key, ext, up);
                    invalidate(hwnd);
                }
                true
            });
            if captured == Some(true) {
                return 0;
            }
            // Alt 组合里只认自己用到的，其余（Alt+F4、Alt+空格）交还系统
            let alt = held(VK_MENU);
            if !up && (msg == WM_KEYDOWN || wp as u16 == super::ui::vk::INSERT) {
                let press = KeyPress {
                    vk: wp as u16,
                    shift: held(VK_SHIFT),
                    ctrl: held(VK_CONTROL),
                    alt,
                    ch: None,
                };
                with(|w| w.input(|i| i.keys.push(press)));
                return 0;
            }
        }
        WM_CHAR => {
            with(|w| w.type_char(wp as u16));
            return 0;
        }
        WM_IME_SETCONTEXT => {
            // 组字文字由文本框自己画
            return DefWindowProcW(hwnd, msg, wp, ime::without_composition(lp));
        }
        WM_IME_STARTCOMPOSITION => return 0,
        WM_IME_COMPOSITION => {
            let (done, compose) = ime::read(hwnd, lp);
            with(|w| {
                w.input(|i| {
                    if let Some(t) = done {
                        i.type_text(&t);
                    }
                    i.compose = compose;
                })
            });
            return 0;
        }
        WM_IME_ENDCOMPOSITION | WM_KILLFOCUS => {
            with(|w| w.input(|i| i.compose = None));
        }
        WM_CLOSE => {
            close(hwnd);
            return 0;
        }
        WM_ENDSESSION if wp != 0 => {
            with(|w| w.app.shutdown());
            crate::logs::stop();
            return 0;
        }
        WM_DESTROY => {
            if let Some(h) = with(|w| w.host.take()).flatten() {
                h.close();
            }
            with(|w| {
                w.panes.clear();
                w.session.detach();
                w.app.shutdown();
            });
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_covers_edges_caption_and_buttons() {
        let t = |x, y| hit_test(x, y, 1000, 700, 1.0, false);
        assert_eq!(t(0, 0), HTTOPLEFT);
        assert_eq!(t(999, 699), HTBOTTOMRIGHT);
        assert_eq!(t(2, 300), HTLEFT);
        assert_eq!(t(500, 2), HTTOP);
        assert_eq!(t(300, 20), HTCAPTION);
        assert_eq!(t(980, 20), HTCLIENT);
        assert_eq!(t(870, 20), HTCLIENT);
        assert_eq!(t(400, 300), HTCLIENT);
        // 最大化后没有缩放边，按钮贴着屏幕边也能点
        assert_eq!(hit_test(999, 0, 1000, 700, 1.0, true), HTCLIENT);
        assert_eq!(hit_test(0, 0, 1000, 700, 1.0, true), HTCAPTION);
    }
}
