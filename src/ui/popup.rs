//! “弹出菜单”动作打开的菜单：独立的分层窗口，背后接 DKMaterial。
//!
//! 主窗口收进后台时也能打开，所以自带绘制层，关闭时整个释放。
//! 窗口与主窗口同在主线程；状态正被借用时收到的消息交给系统默认处理。

use std::cell::RefCell;
use std::collections::HashSet;
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ecolor::Color32;
use emath::{pos2, vec2, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::Ime::ImmAssociateContextEx;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, TrackMouseEvent, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEINPUT, TME_LEAVE, TRACKMOUSEEVENT,
    VK_LBUTTON, VK_MENU, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::access::{Host, Role};
use super::gfx::{font, strong, Gfx};
use super::icons::Icon;
use super::material::{MaterialPrefs, MaterialSession, SurfaceRole};
use super::platform::target_monitor;
use super::theme::Palette;
use super::tree::{clamp_menu_pos, clean_menu_name, extract_mnemonic, first_enabled, flatten_menu};
use super::ui::{id, vk, KeyPress, Next, Ui, SMALL_RADIUS};
use super::{first_frame, tr};
use crate::model::ActionNode;
use crate::win_engine::{PendingPopupMenu, INJECTED_EXTRA_INFO};

const WM_MOUSELEAVE: u32 = 0x02A3;
/// 没有分配给任何按键的键码。
const VK_NONE: u16 = 0xE8;
const TIMER: usize = 1;
/// 辅助工具排了新操作。
const WM_REMOTE: u32 = WM_APP + 1;
const WIDTH: f32 = 304.0;
const ROW: f32 = 32.0;
const SEPARATOR: f32 = 9.0;
const HEADER: f32 = 32.0;
const PAD: f32 = 6.0;
const MAX_H: f32 = 560.0;
const RADIUS: f32 = 8.0;
/// 没拿到焦点时，隔这么久看一次用户是不是点到了别处。
const WATCH: Duration = Duration::from_millis(60);

/// 菜单内容与选择状态，与窗口无关。
struct Menu {
    menu: PendingPopupMenu,
    expanded: HashSet<u64>,
    selected: Option<u64>,
    /// 选中项刚由键盘移动，要把它露出来。
    reveal: bool,
    last_mouse: Option<emath::Pos2>,
    zh: bool,
}

#[derive(Debug, PartialEq)]
enum Done {
    Close,
    Run(ActionNode),
}

impl Menu {
    fn new(menu: PendingPopupMenu, zh: bool) -> Self {
        Self {
            selected: menu
                .focus_menu
                .then(|| first_enabled(&menu.items))
                .flatten(),
            menu,
            expanded: HashSet::new(),
            reveal: true,
            last_mouse: None,
            zh,
        }
    }

    fn header(&self) -> f32 {
        if self.menu.title.trim().is_empty() {
            0.0
        } else {
            HEADER
        }
    }

    fn height(&self) -> f32 {
        let rows = flatten_menu(&self.menu.items, &self.expanded);
        let body: f32 = rows.iter().map(|(n, ..)| row_height(n)).sum();
        (self.header() + body.max(ROW) + PAD * 2.0).min(MAX_H)
    }

    fn key(&mut self, k: &KeyPress) -> Option<Done> {
        let rows = flatten_menu(&self.menu.items, &self.expanded);
        let live: Vec<u64> = rows
            .iter()
            .filter(|(n, ..)| n.enabled && !n.kind.is_separator())
            .map(|(n, ..)| n.id)
            .collect();
        let cur = self
            .selected
            .and_then(|s| live.iter().position(|i| *i == s));
        let node = rows.iter().find(|(n, ..)| Some(n.id) == self.selected);
        let (mut selected, mut done) = (self.selected, None);
        // (菜单, 是否展开)
        let mut fold = None;
        match (k.vk, k.ch) {
            (vk::ESCAPE, _) => return Some(Done::Close),
            (vk::DOWN | vk::UP, _) if !live.is_empty() => {
                let n = live.len();
                let next = match (cur, k.vk == vk::DOWN) {
                    (None, true) => 0,
                    (None, false) => n - 1,
                    (Some(i), true) => (i + 1) % n,
                    (Some(i), false) => (i + n - 1) % n,
                };
                selected = Some(live[next]);
            }
            (vk::RIGHT, _) => {
                if let Some((n, ..)) = node.filter(|(n, ..)| n.kind.is_folder()) {
                    fold = Some((n.id, true));
                }
            }
            (vk::LEFT, _) => match node {
                Some((n, ..)) if self.expanded.contains(&n.id) => fold = Some((n.id, false)),
                Some((_, _, Some(p))) => {
                    fold = Some((*p, false));
                    selected = Some(*p);
                }
                _ => {}
            },
            (vk::RETURN, _) => match node {
                Some((n, ..)) if n.kind.is_folder() => {
                    fold = Some((n.id, !self.expanded.contains(&n.id)));
                }
                Some((n, ..)) if n.enabled => done = Some(Done::Run((*n).clone())),
                _ => {}
            },
            (_, Some(c)) => {
                let c = c.to_ascii_lowercase();
                let hit = rows.iter().find(|(n, ..)| {
                    n.enabled && !n.kind.is_separator() && extract_mnemonic(&n.name) == Some(c)
                });
                match hit {
                    Some((n, ..)) if n.kind.is_folder() => {
                        fold = Some((n.id, true));
                        selected = Some(n.id);
                    }
                    Some((n, ..)) => done = Some(Done::Run((*n).clone())),
                    None => {}
                }
            }
            _ => {}
        }
        self.reveal |= selected != self.selected;
        self.selected = selected;
        self.fold(fold);
        done
    }

    fn fold(&mut self, f: Option<(u64, bool)>) {
        match f {
            Some((i, true)) => {
                self.expanded.insert(i);
            }
            Some((i, false)) => {
                self.expanded.remove(&i);
            }
            None => {}
        }
    }

    fn show(&mut self, ui: &mut Ui, glass: Option<bool>, rim: f32) -> Option<Done> {
        let mut done = None;
        for k in std::mem::take(&mut ui.input.keys) {
            done = done.or(self.key(&k));
        }
        let pal = ui.pal;
        let full = Rect::from_min_size(emath::Pos2::ZERO, ui.size);
        let fill = if let Some(styled) = glass {
            pal.glass_face(styled)
        } else {
            pal.elevated
        };
        ui.fill(full.shrink(rim), RADIUS - rim, fill);
        if rim == 0.0 {
            ui.stroke(full, RADIUS, 1.0, pal.edge());
        }
        let top = PAD + self.header();
        if self.header() > 0.0 {
            let t = clean_menu_name(&self.menu.title);
            let at = pos2(PAD + 12.0, PAD + HEADER / 2.0);
            ui.text(
                at,
                &t,
                strong(12.0),
                pal.text_muted,
                WIDTH - PAD * 2.0 - 24.0,
            );
        }
        // 只有指针真的移动时才改选中项，免得与键盘互相抢
        let moved = self.last_mouse.is_some_and(|m| Some(m) != ui.input.mouse);
        if ui.input.mouse.is_some() {
            self.last_mouse = ui.input.mouse;
        }
        let reveal = std::mem::take(&mut self.reveal);
        let view = Rect::from_min_max(pos2(PAD, top), pos2(WIDTH - PAD, ui.size.y - PAD));
        let rows = flatten_menu(&self.menu.items, &self.expanded);
        let mut selected = self.selected;
        let mut fold = None;
        ui.scroll_box("menu", view, |ui, at| {
            let mut y = at.y;
            for (n, depth, _) in &rows {
                let r = Rect::from_min_size(pos2(at.x, y), vec2(view.width(), row_height(n)));
                y = r.max.y;
                let on = n.enabled && selected == Some(n.id);
                if on && reveal {
                    ui.reveal_in(r, 0.0);
                }
                let open = self.expanded.contains(&n.id);
                row(ui, r, n, *depth, on, open);
                if !n.enabled || n.kind.is_separator() {
                    continue;
                }
                let resp = ui.interact(id(("popup", n.id)), r, false);
                ui.acc.set(resp.id, |a| {
                    a.role = Role::MenuItem;
                    a.name = clean_menu_name(&n.name).to_string();
                    a.expanded = n.kind.is_folder().then_some(open);
                    a.expander = Some(a.id);
                });
                if resp.hovered && moved {
                    selected = Some(n.id);
                    if n.kind.is_folder() {
                        fold = Some((n.id, true));
                    }
                }
                if resp.clicked || resp.right {
                    if n.kind.is_folder() {
                        fold = Some((n.id, !open));
                    } else {
                        done = Some(Done::Run((*n).clone()));
                    }
                }
            }
            if rows.is_empty() {
                let t = tr(
                    self.zh,
                    "这个菜单还没有动作",
                    "This menu has no actions yet",
                );
                let c = pos2(at.x + 12.0, y + ROW / 2.0);
                ui.text(c, t, font(14.0), pal.text_hint, view.width() - 24.0);
                y += ROW;
            }
            y - at.y
        });
        if selected != self.selected || fold.is_some() {
            self.selected = selected;
            self.fold(fold);
            ui.redo();
        }
        done
    }
}

fn row_height(n: &ActionNode) -> f32 {
    if n.kind.is_separator() {
        SEPARATOR
    } else {
        ROW
    }
}

fn row(ui: &mut Ui, r: Rect, n: &ActionNode, depth: usize, on: bool, open: bool) {
    let pal = ui.pal;
    let cy = r.center().y;
    let indent = depth as f32 * 16.0;
    if n.kind.is_separator() {
        let line = Rect::from_min_max(
            pos2(r.min.x + 12.0 + indent, cy),
            pos2(r.max.x - 12.0, cy + 1.0),
        );
        return ui.fill(line, 0.0, pal.border);
    }
    if on {
        ui.fill(r, SMALL_RADIUS, pal.accent_fill);
    }
    let (fg, icon, hint) = match (on, n.enabled) {
        (true, _) => (Color32::WHITE, Color32::WHITE, Color32::WHITE),
        (_, true) => (pal.text, pal.text_muted, pal.text_hint),
        _ => (pal.disabled, pal.disabled, pal.disabled),
    };
    let x = r.min.x + 10.0 + indent;
    ui.icon(Icon::for_action(&n.kind), pos2(x + 8.0, cy), 16.0, icon);
    let name = clean_menu_name(&n.name);
    ui.text(
        pos2(x + 28.0, cy),
        &name,
        font(14.0),
        fg,
        r.max.x - 36.0 - x - 28.0,
    );
    if n.kind.is_folder() {
        let i = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        ui.icon(i, pos2(r.max.x - 18.0, cy), 14.0, hint);
    } else if let Some(m) = extract_mnemonic(&n.name) {
        let m = m.to_uppercase().to_string();
        ui.text_right(pos2(r.max.x - 12.0, cy), &m, font(12.0), hint);
    }
}

// ---------------------------------------------------------------- 窗口

/// 主界面的主题与材质，菜单沿用。
#[derive(Clone, Copy)]
pub struct Style {
    pub dark: bool,
    pub material: MaterialPrefs,
    pub zh: bool,
}

struct Win {
    hwnd: HWND,
    menu: Menu,
    ui: Ui,
    session: MaterialSession,
    glass: bool,
    style: Style,
    scale: f32,
    /// 所在显示器的工作区，物理像素。
    work: (i32, i32, i32, i32),
    size: (i32, i32),
    tracking: bool,
    /// 打开时鼠标键就按着的，松开之前不算“点到别处”。
    armed: bool,
    on_pick: fn(ActionNode),
    host: Option<Arc<Host>>,
}

thread_local! {
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WIN.with(|w| w.try_borrow_mut().ok()?.as_mut().map(f))
}

fn class_name() -> *const u16 {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| {
        let name: Vec<u16> = "DctionPopupMenu\0".encode_utf16().collect();
        unsafe {
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(wnd_proc);
            wc.hInstance = GetModuleHandleW(null());
            wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
            wc.lpszClassName = name.as_ptr();
            RegisterClassW(&wc);
        }
        name
    })
    .as_ptr()
}

/// 打开菜单并接过键盘；已经开着的先关掉。
pub fn open(menu: PendingPopupMenu, style: Style, on_pick: fn(ActionNode)) {
    if let Some(hwnd) = create(menu, style, on_pick) {
        take_focus(hwnd);
    }
}

/// 建好并显示窗口，不抢焦点。
fn create(menu: PendingPopupMenu, style: Style, on_pick: fn(ActionNode)) -> Option<HWND> {
    close();
    let at = menu.screen_pos;
    let (scale, work) = target_monitor(at).unwrap_or((1.0, (0, 0, i32::MAX, i32::MAX)));
    let menu = Menu::new(menu, style.zh);
    let l = |v: i32| v as f32 / scale;
    let (x, y) = clamp_menu_pos(
        (l(at.0), l(at.1)),
        (WIDTH, menu.height()),
        (l(work.0), l(work.1), l(work.2), l(work.3)),
        8.0,
    );
    let pal = Palette::resolve_with_opacity(style.dark, true, 100);
    let gfx = match Gfx::new() {
        Ok(g) => g,
        Err(e) => {
            crate::logs::error("界面", format!("弹出菜单打不开：{e}"));
            return None;
        }
    };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name(),
            null(),
            WS_POPUP,
            (x * scale).round() as i32,
            (y * scale).round() as i32,
            1,
            1,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    };
    if hwnd.is_null() {
        return None;
    }
    // 菜单里没有文字可输入；开着输入法会截走助记键
    unsafe { ImmAssociateContextEx(hwnd, null_mut(), 0) };
    let mut session = MaterialSession::with_role(SurfaceRole::Menu);
    let key = hwnd as usize;
    let glass = session.apply(key, &style.material, style.dark, RADIUS);
    first_frame::watch(key, glass);
    if glass {
        first_frame::attached(key);
    }
    WIN.with(|w| {
        *w.borrow_mut() = Some(Win {
            hwnd,
            menu,
            ui: Ui::new(gfx, pal),
            session,
            glass,
            style,
            scale,
            work,
            size: (0, 0),
            tracking: false,
            armed: false,
            on_pick,
            host: None,
        })
    });
    paint();
    unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    // 分层窗口的内容在显示前就已提交，不必再等下一帧
    first_frame::frame(key);
    first_frame::frame(key);
    Some(hwnd)
}

/// 由热键触发时本进程不在前台，系统会拒绝激活请求；
/// 最后一次输入来自本进程时才放行，所以先送一个没有任何效果的鼠标事件。
pub(super) fn take_focus(hwnd: HWND) {
    let front = || unsafe { SetForegroundWindow(hwnd) != 0 && GetForegroundWindow() == hwnd };
    let send = |keys: &[INPUT]| unsafe {
        SendInput(
            keys.len() as u32,
            keys.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    };
    if front() {
        return;
    }
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: 0,
                time: 0,
                dwExtraInfo: INJECTED_EXTRA_INFO,
            },
        },
    }]);
    if front() {
        return;
    }
    // 退路：按一次 Alt。中间夹一个空键，否则原窗口会以为要打开菜单栏，
    // 进入菜单模式后既卡住自己，也不让别人到前台
    let key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECTED_EXTRA_INFO,
            },
        },
    };
    send(&[
        key(VK_MENU, KEYEVENTF_EXTENDEDKEY),
        key(VK_NONE, 0),
        key(VK_NONE, KEYEVENTF_KEYUP),
        key(VK_MENU, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
    ]);
    front();
}

pub fn close() {
    // 先取出状态再销毁，销毁过程中的失活消息不会重入
    let Some(mut w) = WIN.with(|w| w.try_borrow_mut().ok()?.take()) else {
        return;
    };
    if let Some(h) = w.host.take() {
        h.close();
    }
    unsafe {
        ShowWindow(w.hwnd, SW_HIDE);
        w.session.detach();
        DestroyWindow(w.hwnd);
    }
}

/// 画一帧；选中了动作就关掉菜单再执行。
fn paint() {
    match with(Win::draw).flatten() {
        Some(Done::Close) => close(),
        Some(Done::Run(node)) => {
            let run = with(|w| w.on_pick);
            // 先关闭，焦点回到原来的窗口，动作才会作用在那里
            close();
            if let Some(run) = run {
                run(node);
            }
        }
        None => {}
    }
}

impl Win {
    fn draw(&mut self) -> Option<Done> {
        let key = self.hwnd as usize;
        let waiting = first_frame::is_waiting(key);
        let ready = self.session.is_ready();
        let glass = self.glass && (waiting || ready);
        let rim = if glass { self.session.rim(self.scale) } else { 0.0 };
        let face = glass.then(|| self.session.styled());
        let mut done = None;
        let mut next = Next::Idle;
        // 展开子菜单会改变高度，按新高度再画一遍
        for _ in 0..3 {
            let h = self.menu.height();
            let px = |v: f32| (v * self.scale).round() as i32;
            let size = (px(WIDTH), px(h));
            let menu = &mut self.menu;
            let r = self.ui.frame(size, self.scale, |ui| {
                if let Some(d) = menu.show(ui, face, rim) {
                    done = Some(d);
                }
            });
            match r {
                Ok(n) => next = n,
                Err(e) => {
                    crate::logs::error("界面", format!("弹出菜单绘制失败：{e}"));
                    return Some(Done::Close);
                }
            }
            if done.is_some() {
                return done;
            }
            if self.menu.height() == h {
                self.present(size);
                if let Some(h) = &self.host {
                    h.publish(self.ui.tree());
                }
                break;
            }
        }
        let settle = if waiting || (self.glass && !ready) {
            16
        } else {
            u64::MAX
        };
        let next = match next {
            Next::Animate => 10,
            Next::After(d) => d.as_millis() as u64,
            Next::Idle => u64::MAX,
        };
        let ms = settle.min(next).min(WATCH.as_millis() as u64) as u32;
        unsafe { SetTimer(self.hwnd, TIMER, ms, None) };
        None
    }

    fn present(&mut self, size: (i32, i32)) {
        let Some((dc, w, h)) = self.ui.g.surface() else {
            return;
        };
        unsafe {
            let mut r = std::mem::zeroed();
            GetWindowRect(self.hwnd, &mut r);
            // 变高后仍要整个留在工作区里
            let gap = (8.0 * self.scale) as i32;
            let y = r
                .top
                .min(self.work.3.saturating_sub(size.1 + gap))
                .max(self.work.1.saturating_add(gap));
            let pos = POINT { x: r.left, y };
            let size = SIZE { cx: w, cy: h };
            let origin = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &pos,
                &size,
                dc.0,
                &origin,
                0,
                &blend,
                ULW_ALPHA,
            );
        }
        if self.size != size {
            self.size = size;
            self.session.sync();
        }
    }

    /// 没拿到焦点就收不到失活消息，改看鼠标有没有在别处按下。
    fn clicked_away(&mut self) -> bool {
        unsafe {
            let down = [VK_LBUTTON, VK_RBUTTON]
                .iter()
                .any(|k| GetAsyncKeyState(*k as i32) < 0);
            if !down {
                self.armed = true;
                return false;
            }
            if !self.armed || GetForegroundWindow() == self.hwnd {
                return false;
            }
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            let mut r = std::mem::zeroed();
            GetWindowRect(self.hwnd, &mut r);
            !(r.left..r.right).contains(&p.x) || !(r.top..r.bottom).contains(&p.y)
        }
    }

    fn mouse(&mut self, lp: LPARAM) {
        let (x, y) = (lp as i16 as f32, (lp >> 16) as i16 as f32);
        self.ui.input.mouse = Some(pos2(x / self.scale, y / self.scale));
    }
}

/// 把菜单项交给来问的程序。
fn answer(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let (host, fresh) = with(|w| {
        let fresh = w.host.is_none();
        let notify = |h: isize| unsafe {
            PostMessageW(h as HWND, WM_REMOTE, 0, 0);
        };
        w.ui.acc.on = true;
        let host = w.host.get_or_insert_with(|| Host::new(hwnd as isize, notify)).clone();
        (host, fresh)
    })?;
    if fresh {
        paint();
    }
    Some(host.answer(wp, lp))
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_GETOBJECT if Host::wanted(lp) => {
            if let Some(r) = answer(hwnd, wp, lp) {
                return r;
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_REMOTE => {
            with(|w| {
                let ops = w.host.as_ref().map(|h| h.take()).unwrap_or_default();
                w.ui.input.remote.extend(ops);
            });
        }
        WM_MOUSEMOVE => {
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
                w.mouse(lp);
            });
        }
        WM_MOUSELEAVE => {
            with(|w| {
                w.tracking = false;
                w.ui.input.mouse = None;
            });
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            with(|w| {
                w.mouse(lp);
                let i = &mut w.ui.input;
                i.down = msg == WM_LBUTTONDOWN;
                i.pressed |= i.down;
                i.released |= !i.down;
                i.clicks = 1;
            });
        }
        WM_RBUTTONUP => {
            with(|w| {
                w.mouse(lp);
                w.ui.input.right = true;
            });
        }
        WM_MOUSEWHEEL => {
            let notches = (wp >> 16) as i16 as f32 / 120.0;
            with(|w| w.ui.input.wheel += notches * 72.0);
        }
        WM_KEYDOWN | WM_CHAR => {
            with(|w| {
                let ch = (msg == WM_CHAR)
                    .then(|| char::from_u32(wp as u32))
                    .flatten()
                    .filter(|c| !c.is_control());
                if msg == WM_KEYDOWN || ch.is_some() {
                    w.ui.input.keys.push(KeyPress {
                        vk: if ch.is_some() { 0 } else { wp as u16 },
                        ch,
                        ..Default::default()
                    });
                }
            });
        }
        WM_TIMER if wp == TIMER => {
            if with(Win::clicked_away) == Some(true) {
                close();
                return 0;
            }
        }
        // 不能让默认处理去响应 Alt：菜单没有系统菜单
        WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCHAR => return 0,
        WM_ACTIVATE if (wp & 0xFFFF) as u32 == WA_INACTIVE => {
            close();
            return 0;
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    paint();
    0
}

#[cfg(test)]
mod tests {
    use super::super::ui::testing;
    use super::*;
    use crate::model::ActionKind;
    use std::time::Instant;

    fn node(i: u64, name: &str, kind: ActionKind, children: Vec<ActionNode>) -> ActionNode {
        ActionNode {
            id: i,
            enabled: true,
            name: name.into(),
            auto_name: false,
            trigger: Default::default(),
            condition: Default::default(),
            kind,
            children,
            expanded: false,
            extra: Vec::new(),
            rest_s: 0,
            pause: false,
            folded: false,
            draft: false,
        }
    }

    fn sample(focus_menu: bool) -> Menu {
        let text = || ActionKind::default_for_index(4);
        let mut off = node(2, "Off", text(), vec![]);
        off.enabled = false;
        let items = vec![
            node(1, "First (&F)", text(), vec![]),
            off,
            node(3, "", ActionKind::MenuSeparator, vec![]),
            node(
                4,
                "More",
                ActionKind::default_for_index(0),
                vec![node(5, "Inner (&I)", text(), vec![])],
            ),
            node(6, "Last", text(), vec![]),
        ];
        let menu = PendingPopupMenu {
            title: "Menu".into(),
            items,
            screen_pos: (0, 0),
            focus_menu,
        };
        Menu::new(menu, true)
    }

    fn key(m: &mut Menu, vk: u16) -> Option<Done> {
        m.key(&KeyPress {
            vk,
            ..Default::default()
        })
    }

    fn ran(d: Option<Done>) -> Option<u64> {
        match d {
            Some(Done::Run(n)) => Some(n.id),
            _ => None,
        }
    }

    #[test]
    fn keyboard_skips_disabled_and_opens_submenus() {
        let mut m = sample(true);
        assert_eq!(m.selected, Some(1));
        key(&mut m, vk::DOWN);
        assert_eq!(m.selected, Some(4));
        let h = m.height();
        key(&mut m, vk::RIGHT);
        assert_eq!(m.height(), h + ROW);
        key(&mut m, vk::DOWN);
        assert_eq!(m.selected, Some(5));
        assert_eq!(ran(key(&mut m, vk::RETURN)), Some(5));
        key(&mut m, vk::LEFT);
        assert_eq!((m.selected, m.height()), (Some(4), h));
        key(&mut m, vk::UP);
        key(&mut m, vk::UP);
        assert_eq!(m.selected, Some(6));
        assert_eq!(key(&mut m, vk::ESCAPE), Some(Done::Close));
    }

    #[test]
    fn mnemonics_only_reach_visible_rows() {
        let mut m = sample(false);
        assert_eq!(m.selected, None);
        let ch = |m: &mut Menu, c| {
            m.key(&KeyPress {
                ch: Some(c),
                ..Default::default()
            })
        };
        assert_eq!(ran(ch(&mut m, 'i')), None);
        m.expanded.insert(4);
        assert_eq!(ran(ch(&mut m, 'I')), Some(5));
        assert_eq!(ran(ch(&mut m, 'f')), Some(1));
    }

    #[test]
    fn mouse_runs_an_item_and_ignores_disabled_ones() {
        let mut m = sample(false);
        let mut u = testing::ui();
        let mut done = None;
        let mut f = |u: &mut Ui| {
            if let Some(d) = m.show(u, None, 0.0) {
                done = Some(d);
            }
        };
        let y = |row: f32| PAD + HEADER + ROW * row;
        testing::click(&mut u, pos2(80.0, y(1.5)), &mut f);
        testing::click(&mut u, pos2(80.0, y(0.5)), &mut f);
        assert_eq!(ran(done), Some(1));
    }

    #[test]
    fn tree_lists_items_and_runs_them() {
        let mut m = sample(false);
        let mut u = testing::ui();
        u.acc.on = true;
        let mut done = None;
        let mut f = |u: &mut Ui| {
            if let Some(d) = m.show(u, None, 0.0) {
                done = Some(d);
            }
        };
        u.frame((800, 600), 1.0, &mut f).unwrap();
        let t = u.tree();
        let items: Vec<_> = t.nodes.iter().filter(|n| n.role == Role::MenuItem).collect();
        assert!(items.iter().all(|n| !n.name.is_empty()));
        assert!(items.iter().any(|n| n.expanded == Some(false)), "子菜单能展开");
        let first = items[0].id;
        u.input.remote.push((first, super::super::access::Remote::Press));
        u.frame((800, 600), 1.0, &mut f).unwrap();
        assert_eq!(ran(done), Some(1));
    }

    /// 需要真实桌面会话；窗口会在左上角短暂出现，不抢焦点。
    /// 环境变量 `DCTION_LIVE` 含 `light` 用浅色，含 `flat` 关掉浮起效果。
    #[test]
    #[ignore]
    fn popup_menu_live() {
        let look = std::env::var("DCTION_LIVE").unwrap_or_default();
        let elevated = !look.contains("flat");
        let style = Style {
            dark: !look.contains("light"),
            material: MaterialPrefs {
                elevated,
                ..Default::default()
            },
            zh: true,
        };
        let hwnd = create(sample(true).menu, style, |_| {}).expect("window");
        let start = Instant::now();
        while start.elapsed().as_millis() < 1500 {
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!first_frame::is_waiting(hwnd as usize));
        assert_eq!(with(|w| w.size.0 > 0), Some(true));
        let rim = if cfg!(has_dkmaterial_static) && elevated { 1.0 } else { 0.0 };
        assert_eq!(with(|w| w.session.rim(1.0)), Some(rim), "浮起效果");
        close();
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        // 合成器绑定在测试线程上，线程退出时会卡在清理里；直接结束进程
        std::process::exit(0);
    }
}
