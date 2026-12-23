//! 系统托盘驻留（tray-icon crate）。
//!
//! 依赖（协调者加入 Cargo.toml）：
//!   tray-icon = "0.20"   （与 egui 0.29 / winit 0.30 同代；0.19 亦兼容本文件 API）
//! 仅 Windows 目标启用；非 Windows 为空实现，关闭窗口即退出。
//!
//! 事件泵送：tray-icon 的事件走 crossbeam channel，需要有人收。
//! 主窗口隐藏/空闲时 egui update 不运行，因此起一个后台线程轮询
//! TrayIconEvent / MenuEvent，转发到 mpsc 并 ctx.request_repaint() 唤醒 UI。

use std::sync::mpsc::Receiver;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    TogglePause,
    Quit,
}

pub struct TrayHandle {
    pub commands: Receiver<TrayCommand>,
    #[cfg(windows)]
    inner: Option<tray_icon::TrayIcon>,
    #[cfg(windows)]
    pause_item: Option<tray_icon::menu::MenuItem>,
}

impl TrayHandle {
    /// 创建托盘图标与菜单。失败（如非 Windows / 图标创建失败）返回 None，
    /// 调用方据此把「关闭隐藏到托盘」降级为直接退出，避免窗口消失找不回。
    pub fn new(ctx: egui::Context, zh: bool, paused: bool) -> Option<Self> {
        #[cfg(windows)]
        {
            match Self::new_windows(ctx, zh, paused) {
                Ok(h) => Some(h),
                Err(e) => {
                    eprintln!("Dction: tray icon unavailable: {e}");
                    None
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (ctx, zh, paused);
            None
        }
    }

    #[cfg(windows)]
    fn new_windows(
        ctx: egui::Context,
        zh: bool,
        paused: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
        use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

        let menu = Menu::new();
        let show_item = MenuItem::new(
            if zh {
                "显示主窗口"
            } else {
                "Show main window"
            },
            true,
            None,
        );
        let pause_item = MenuItem::new(pause_label(zh, paused), true, None);
        let quit_item = MenuItem::new(if zh { "退出" } else { "Quit" }, true, None);
        menu.append_items(&[
            &show_item,
            &pause_item,
            &PredefinedMenuItem::separator(),
            &quit_item,
        ])?;

        let icon = tray_icon::Icon::from_rgba(make_icon_rgba(32), 32, 32)?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Dction")
            .with_icon(icon)
            .build()?;

        let (tx, rx): (std::sync::mpsc::Sender<TrayCommand>, Receiver<TrayCommand>) =
            std::sync::mpsc::channel();
        let show_id = show_item.id().clone();
        let pause_id = pause_item.id().clone();
        let quit_id = quit_item.id().clone();
        std::thread::spawn(move || loop {
            let mut sent = false;
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    let _ = tx.send(TrayCommand::ShowWindow);
                    sent = true;
                }
            }
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                let cmd = if event.id == show_id {
                    Some(TrayCommand::ShowWindow)
                } else if event.id == pause_id {
                    Some(TrayCommand::TogglePause)
                } else if event.id == quit_id {
                    Some(TrayCommand::Quit)
                } else {
                    None
                };
                if let Some(cmd) = cmd {
                    let _ = tx.send(cmd);
                    sent = true;
                }
            }
            if sent {
                ctx.request_repaint();
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        });

        Ok(Self {
            commands: rx,
            inner: Some(tray),
            pause_item: Some(pause_item),
        })
    }

    /// 同步暂停菜单项文案（暂停/恢复）。
    pub fn set_paused_label(&self, zh: bool, paused: bool) {
        #[cfg(windows)]
        if let Some(item) = &self.pause_item {
            item.set_text(pause_label(zh, paused));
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

#[cfg_attr(not(windows), allow(dead_code))]
fn pause_label(zh: bool, paused: bool) -> &'static str {
    match (zh, paused) {
        (true, true) => "恢复监听",
        (true, false) => "暂停监听",
        (false, true) => "Resume",
        (false, false) => "Pause",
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
