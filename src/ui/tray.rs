//! 系统托盘驻留（tray-icon crate，仅 Windows 目标启用）。
//!
//! 右键菜单由 `tray_menu` 自绘并接入 DKMaterial。
//! 全部事件通过 `TrayIconEvent::set_event_handler` 回调驱动，**不再起 40ms 轮询线程**。
//!
//! 关键可靠性修复：
//! - 隐藏到托盘（SW_HIDE）时 Win32 不向不可见窗口派发 WM_PAINT，导致 `ctx.request_repaint()`
//!   永远无法唤醒 `eframe::App::update()`；因此托盘的「显示」「暂停/恢复」「退出」动作
//!   改为记录位标志后通过主线程 1ms 一次性 Win32 Timer 执行：
//!   - 退出：直接 `DestroyWindow(main_hwnd)` 触发 winit `Destroyed` → eframe `EventResult::Exit`
//!     → `save_and_destroy()` → `on_exit()`，无论主窗口是否可见均可可靠退出。
//!   - 暂停/恢复：立即回调引擎 `toggle_pause` 并刷新托盘菜单文案与 tooltip。
//!   - 显示：直接 `ShowWindow(SW_RESTORE/SW_SHOW)` + `SetForegroundWindow`。
//! - 不在托盘事件回调内直接操作 `TrayIcon` / `DestroyWindow` / 打开菜单，避免重入。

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
    use tray_icon::TrayIcon;

    const ACT_SHOW: u8 = 1 << 0;
    const ACT_TOGGLE_PAUSE: u8 = 1 << 1;
    const ACT_QUIT: u8 = 1 << 2;
    const ACT_MENU: u8 = 1 << 3;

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
        pub zh: Arc<AtomicBool>,
        pub paused: Arc<AtomicBool>,
        pub on_toggle_pause: Arc<dyn Fn() -> bool + Send + Sync>,
        pub commands: std::sync::mpsc::Sender<TrayCommand>,
    }

    thread_local! {
        pub static TRAY_UI_HOOKS: RefCell<Option<TrayUiHooks>> = const { RefCell::new(None) };
    }

    pub fn schedule_action(bit: u8) {
        PENDING_ACTIONS.fetch_or(bit, Ordering::SeqCst);
        if !TIMER_ARMED.swap(true, Ordering::SeqCst) {
            let id = unsafe { SetTimer(std::ptr::null_mut(), 0, 1, Some(tray_action_timer_proc)) };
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
                    hooks.paused.store(paused, Ordering::Relaxed);
                    let _ = hooks
                        .tray
                        .set_tooltip(Some(super::tooltip_text(zh, paused)));
                    hooks.ctx.request_repaint();
                }
            });
        }

        if actions & ACT_MENU != 0 {
            let state = TRAY_UI_HOOKS.with(|cell| {
                cell.borrow().as_ref().map(|h| {
                    (
                        h.zh.load(Ordering::Relaxed),
                        h.paused.load(Ordering::Relaxed),
                    )
                })
            });
            if let Some((zh, paused)) = state {
                crate::ui::tray_menu::open(zh, paused, on_pick);
            }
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

    fn on_pick(item: crate::ui::tray_menu::Item) {
        use crate::ui::tray_menu::Item;
        let command = match item {
            Item::Show => Some((TrayCommand::ShowWindow, ACT_SHOW)),
            Item::Quit => Some((TrayCommand::Quit, ACT_QUIT)),
            // 直接通过 Timer 回调引擎切换暂停，避免隐藏状态下重复切换
            Item::TogglePause => None,
        };
        let Some((command, bit)) = command else {
            schedule_action(ACT_TOGGLE_PAUSE);
            return;
        };
        TRAY_UI_HOOKS.with(|cell| {
            if let Some(hooks) = cell.borrow().as_ref() {
                let _ = hooks.commands.send(command);
            }
        });
        schedule_action(bit);
    }

    pub fn act_show() -> u8 {
        ACT_SHOW
    }
    pub fn act_menu() -> u8 {
        ACT_MENU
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
    zh: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(windows)]
    paused: Arc<std::sync::atomic::AtomicBool>,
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
        use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

        let icon = tray_icon::Icon::from_rgba(make_icon_rgba(32), 32, 32)?;
        let tray = Rc::new(
            TrayIconBuilder::new()
                .with_tooltip(tooltip_text(zh, paused))
                .with_icon(icon)
                .build()?,
        );

        let (tx, rx) = std::sync::mpsc::channel();
        let zh_flag = Arc::new(AtomicBool::new(zh));
        let paused_flag = Arc::new(AtomicBool::new(paused));
        win_tray::TRAY_UI_HOOKS.with(|cell| {
            *cell.borrow_mut() = Some(win_tray::TrayUiHooks {
                ctx: ctx.clone(),
                tray: Rc::clone(&tray),
                zh: Arc::clone(&zh_flag),
                paused: Arc::clone(&paused_flag),
                on_toggle_pause,
                commands: tx.clone(),
            });
        });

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
                let _ = tx.send(TrayCommand::ShowWindow);
                win_tray::schedule_action(win_tray::act_show());
            }
            TrayIconEvent::Click {
                button: MouseButton::Right,
                button_state: MouseButtonState::Up,
                ..
            } => win_tray::schedule_action(win_tray::act_menu()),
            _ => {}
        }));

        Ok(Self {
            commands: rx,
            inner: Some(tray),
            zh: zh_flag,
            paused: paused_flag,
        })
    }

    /// 同步托盘菜单使用的语言与暂停状态。
    pub fn set_paused_label(&self, zh: bool, paused: bool) {
        #[cfg(windows)]
        {
            self.zh.store(zh, std::sync::atomic::Ordering::Relaxed);
            self.paused
                .store(paused, std::sync::atomic::Ordering::Relaxed);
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
        super::tray_menu::close();
        win_tray::clear_pending();
        win_tray::TRAY_UI_HOOKS.with(|cell| {
            *cell.borrow_mut() = None;
        });
        self.inner = None;
    }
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
