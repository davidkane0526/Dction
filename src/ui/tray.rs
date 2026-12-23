//! 系统托盘驻留（tray-icon crate，仅 Windows 目标启用）。
//!
//! 全部事件通过 `TrayIconEvent::set_event_handler` / `MenuEvent::set_event_handler`
//! 回调驱动，**不再起 40ms 轮询线程**。
//!
//! 关键可靠性修复：
//! - 隐藏到托盘（SW_HIDE）时 Win32 不向不可见窗口派发 WM_PAINT，导致 `ctx.request_repaint()`
//!   永远无法唤醒 `eframe::App::update()`；因此托盘的「显示」「暂停/恢复」「退出」动作
//!   改为记录位标志后通过主线程 1ms 一次性 Win32 Timer 执行：
//!   - 退出：直接 `DestroyWindow(main_hwnd)` 触发 winit `Destroyed` → eframe `EventResult::Exit`
//!     → `save_and_destroy()` → `on_exit()`，无论主窗口是否可见均可可靠退出。
//!   - 暂停/恢复：立即回调引擎 `toggle_pause` 并刷新托盘菜单文案与 tooltip。
//!   - 显示：直接 `ShowWindow(SW_RESTORE/SW_SHOW)` + `SetForegroundWindow`。
//! - 不在 `MenuEvent` 回调内直接操作 `MenuItem` / `TrayIcon` / `DestroyWindow`，
//!   避免 `muda` 持有 `item.borrow_mut()` 时重入 panic。

use std::sync::mpsc::Receiver;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    TogglePause,
    Quit,
}

#[cfg(windows)]
mod win_tray {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use tray_icon::menu::MenuItem;
    use tray_icon::TrayIcon;

    const ACT_SHOW: u8 = 1 << 0;
    const ACT_TOGGLE_PAUSE: u8 = 1 << 1;
    const ACT_QUIT: u8 = 1 << 2;

    static PENDING_ACTIONS: AtomicU8 = AtomicU8::new(0);
    static TIMER_ARMED: AtomicBool = AtomicBool::new(false);

    extern "system" {
        fn SetTimer(
            hwnd: *mut c_void,
            n_id_event: usize,
            u_elapse: u32,
            lp_timer_func: Option<unsafe extern "system" fn(*mut c_void, u32, usize, u32)>,
        ) -> usize;
        fn KillTimer(hwnd: *mut c_void, u_id_event: usize) -> i32;
    }

    pub struct TrayUiHooks {
        pub ctx: egui::Context,
        pub tray: Rc<TrayIcon>,
        pub show_item: MenuItem,
        pub pause_item: MenuItem,
        pub quit_item: MenuItem,
        pub zh: Arc<AtomicBool>,
        pub on_toggle_pause: Arc<dyn Fn() -> bool + Send + Sync>,
    }

    thread_local! {
        pub static TRAY_UI_HOOKS: RefCell<Option<TrayUiHooks>> = const { RefCell::new(None) };
    }

    pub fn schedule_action(bit: u8) {
        PENDING_ACTIONS.fetch_or(bit, Ordering::SeqCst);
        if !TIMER_ARMED.swap(true, Ordering::SeqCst) {
            let id = unsafe {
                SetTimer(
                    std::ptr::null_mut(),
                    0,
                    1,
                    Some(tray_action_timer_proc),
                )
            };
            if id == 0 {
                TIMER_ARMED.store(false, Ordering::SeqCst);
            }
        }
    }

    unsafe extern "system" fn tray_action_timer_proc(
        _hwnd: *mut c_void,
        _msg: u32,
        id_event: usize,
        _time: u32,
    ) {
        KillTimer(std::ptr::null_mut(), id_event);
        TIMER_ARMED.store(false, Ordering::SeqCst);

        let actions = PENDING_ACTIONS.swap(0, Ordering::SeqCst);
        if actions == 0 {
            return;
        }

        if actions & ACT_QUIT != 0 {
            if !crate::ui::platform::destroy_main_window() {
                TRAY_UI_HOOKS.with(|cell| {
                    if let Some(hooks) = cell.borrow().as_ref() {
                        hooks.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        hooks.ctx.request_repaint();
                    }
                });
            }
            return;
        }

        if actions & ACT_TOGGLE_PAUSE != 0 {
            TRAY_UI_HOOKS.with(|cell| {
                if let Some(hooks) = cell.borrow().as_ref() {
                    let paused = (hooks.on_toggle_pause)();
                    let zh = hooks.zh.load(Ordering::Relaxed);
                    hooks.pause_item.set_text(super::pause_label(zh, paused));
                    let _ = hooks
                        .tray
                        .set_tooltip(Some(super::tooltip_text(zh, paused)));
                    hooks.ctx.request_repaint();
                }
            });
        }

        if actions & ACT_SHOW != 0 {
            let _ = crate::ui::platform::restore_main_window();
            TRAY_UI_HOOKS.with(|cell| {
                if let Some(hooks) = cell.borrow().as_ref() {
                    hooks.ctx.request_repaint();
                }
            });
        }
    }

    pub fn act_show() -> u8 {
        ACT_SHOW
    }
    pub fn act_toggle_pause() -> u8 {
        ACT_TOGGLE_PAUSE
    }
    pub fn act_quit() -> u8 {
        ACT_QUIT
    }
    pub fn clear_pending() {
        PENDING_ACTIONS.store(0, Ordering::SeqCst);
    }
}

pub struct TrayHandle {
    pub commands: Receiver<TrayCommand>,
    #[cfg(windows)]
    inner: Option<std::rc::Rc<tray_icon::TrayIcon>>,
    #[cfg(windows)]
    show_item: Option<tray_icon::menu::MenuItem>,
    #[cfg(windows)]
    pause_item: Option<tray_icon::menu::MenuItem>,
    #[cfg(windows)]
    quit_item: Option<tray_icon::menu::MenuItem>,
    #[cfg(windows)]
    zh: Arc<std::sync::atomic::AtomicBool>,
}

impl TrayHandle {
    /// 创建托盘图标与菜单。失败（如非 Windows / 图标创建失败）返回 None，
    /// 调用方据此把「关闭隐藏到托盘」降级为直接退出，避免窗口消失找不回。
    pub fn new(
        ctx: egui::Context,
        zh: bool,
        paused: bool,
        on_toggle_pause: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Option<Self> {
        #[cfg(windows)]
        {
            match Self::new_windows(ctx, zh, paused, on_toggle_pause) {
                Ok(h) => Some(h),
                Err(e) => {
                    eprintln!("Dction: tray icon unavailable: {e}");
                    None
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (ctx, zh, paused, on_toggle_pause);
            None
        }
    }

    #[cfg(windows)]
    fn new_windows(
        ctx: egui::Context,
        zh: bool,
        paused: bool,
        on_toggle_pause: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        use std::rc::Rc;
        use std::sync::atomic::AtomicBool;
        use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
        use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

        let menu = Menu::new();
        let show_item = MenuItem::new(show_label(zh), true, None);
        let pause_item = MenuItem::new(pause_label(zh, paused), true, None);
        let quit_item = MenuItem::new(quit_label(zh), true, None);
        menu.append_items(&[
            &show_item,
            &pause_item,
            &PredefinedMenuItem::separator(),
            &quit_item,
        ])?;

        let icon = tray_icon::Icon::from_rgba(make_icon_rgba(32), 32, 32)?;
        let tray = Rc::new(
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip(tooltip_text(zh, paused))
                .with_icon(icon)
                .build()?,
        );

        let zh_flag = Arc::new(AtomicBool::new(zh));
        win_tray::TRAY_UI_HOOKS.with(|cell| {
            *cell.borrow_mut() = Some(win_tray::TrayUiHooks {
                ctx: ctx.clone(),
                tray: Rc::clone(&tray),
                show_item: show_item.clone(),
                pause_item: pause_item.clone(),
                quit_item: quit_item.clone(),
                zh: Arc::clone(&zh_flag),
                on_toggle_pause,
            });
        });

        let (tx, rx) = std::sync::mpsc::channel();
        let show_id = show_item.id().clone();
        let pause_id = pause_item.id().clone();
        let quit_id = quit_item.id().clone();

        let tx_icon = tx.clone();
        TrayIconEvent::set_event_handler(Some(move |event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => {
                let _ = tx_icon.send(TrayCommand::ShowWindow);
                win_tray::schedule_action(win_tray::act_show());
            }
            _ => {}
        }));

        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == show_id {
                let _ = tx.send(TrayCommand::ShowWindow);
                win_tray::schedule_action(win_tray::act_show());
            } else if event.id == pause_id {
                // 直接通过 Timer 回调引擎切换暂停，避免隐藏状态下重复切换
                win_tray::schedule_action(win_tray::act_toggle_pause());
            } else if event.id == quit_id {
                let _ = tx.send(TrayCommand::Quit);
                win_tray::schedule_action(win_tray::act_quit());
            }
        }));

        Ok(Self {
            commands: rx,
            inner: Some(tray),
            show_item: Some(show_item),
            pause_item: Some(pause_item),
            quit_item: Some(quit_item),
            zh: zh_flag,
        })
    }

    /// 同步语言与暂停菜单项文案（显示/暂停/恢复/退出）。
    pub fn set_paused_label(&self, zh: bool, paused: bool) {
        #[cfg(windows)]
        {
            self.zh.store(zh, std::sync::atomic::Ordering::Relaxed);
            if let Some(item) = &self.show_item {
                item.set_text(show_label(zh));
            }
            if let Some(item) = &self.pause_item {
                item.set_text(pause_label(zh, paused));
            }
            if let Some(item) = &self.quit_item {
                item.set_text(quit_label(zh));
            }
        }
        #[cfg(not(windows))]
        let _ = (zh, paused);
    }

    /// 更新托盘提示（运行/暂停状态）。
    pub fn set_tooltip(&self, text: &str) {
        #[cfg(windows)]
        if let Some(tray) = &self.inner {
            let _ = tray.set_tooltip(Some(text));
        }
        #[cfg(not(windows))]
        let _ = text;
    }
}

#[cfg(windows)]
impl Drop for TrayHandle {
    fn drop(&mut self) {
        tray_icon::TrayIconEvent::set_event_handler::<fn(tray_icon::TrayIconEvent)>(None);
        tray_icon::menu::MenuEvent::set_event_handler::<fn(tray_icon::menu::MenuEvent)>(None);
        win_tray::clear_pending();
        win_tray::TRAY_UI_HOOKS.with(|cell| {
            *cell.borrow_mut() = None;
        });
        self.inner = None;
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn show_label(zh: bool) -> &'static str {
    if zh {
        "显示主窗口"
    } else {
        "Show main window"
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn pause_label(zh: bool, paused: bool) -> &'static str {
    match (zh, paused) {
        (true, true) => "恢复监听",
        (true, false) => "暂停监听",
        (false, true) => "Resume",
        (false, false) => "Pause",
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn quit_label(zh: bool) -> &'static str {
    if zh { "退出" } else { "Quit" }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn tooltip_text(zh: bool, paused: bool) -> &'static str {
    match (zh, paused) {
        (true, true) => "Dction（已暂停）",
        (false, true) => "Dction (paused)",
        _ => "Dction",
    }
}

/// 程序化生成托盘图标 RGBA（强调色圆角方块 + 白色 K），免外部资源文件。
#[cfg(windows)]
fn make_icon_rgba(size: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 / s, y as f32 / s);
            // 圆角矩形 SDF（边距 6%，圆角 22%）
            let (cx, cy) = ((fx - 0.5).abs(), (fy - 0.5).abs());
            let (bx, by, r) = (0.44f32, 0.44f32, 0.20f32);
            let qx = (cx - (bx - r)).max(0.0);
            let qy = (cy - (by - r)).max(0.0);
            let dist = (qx * qx + qy * qy).sqrt() - r;
            if dist > 0.0 {
                continue;
            }
            // 白色 K：竖笔 + 两条斜笔（线段距离）
            let seg = |ax: f32, ay: f32, bx2: f32, by2: f32| -> f32 {
                let (dx, dy) = (bx2 - ax, by2 - ay);
                let t = (((fx - ax) * dx + (fy - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                let (px, py) = (ax + t * dx - fx, ay + t * dy - fy);
                (px * px + py * py).sqrt()
            };
            let k = seg(0.36, 0.28, 0.36, 0.72)
                .min(seg(0.64, 0.28, 0.40, 0.50))
                .min(seg(0.44, 0.52, 0.66, 0.72));
            let idx = ((y * size + x) * 4) as usize;
            if k < 0.055 {
                rgba[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
            } else {
                rgba[idx..idx + 4].copy_from_slice(&[0x25, 0x89, 0xFF, 255]);
            }
        }
    }
    rgba
}
