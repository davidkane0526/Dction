//! 执行动作时弹出的小窗：中途问用户，或者告诉用户停在了哪一步。
//!
//! 和弹出菜单一样是独立的分层窗口，主窗口收进后台时也能打开。
//! 提问的小窗要接过键盘；提示只待在右下角，不抢焦点。

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use emath::{pos2, vec2, Pos2, Rect, Vec2};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{ScreenToClient, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::access::{Host, Role};
use super::first_frame;
use super::gfx::{font, strong, Gfx};
use super::icons::Icon;
use super::ime::{self, Ime};
use super::material::{MaterialSession, SurfaceRole};
use super::platform::target_monitor;
use super::popup::{take_focus, Style};
use super::text::TextOpt;
use super::theme::Palette;
use super::tr;
use super::ui::{id, vk, KeyPress, Look, Next, Ui, CTRL_H, CTRL_RADIUS};
use crate::ask::{Question, ONE_STEP, WINDOW};
use crate::model::AskHow;
use crate::vault::{wipe, Secret, MAX_CHARS};
use crate::win_engine::Failure;

const TIMER: usize = 1;
const WM_REMOTE: u32 = WM_APP + 1;
const RADIUS: f32 = 12.0;
const PAD: f32 = 20.0;
const ROW: f32 = 36.0;
const MAX_ROWS: usize = 8;
/// 提示停留多久。
const LINGER: Duration = Duration::from_secs(12);
/// 刚弹出来时按的回车多半是冲着别的窗口去的。
const GRACE: Duration = Duration::from_millis(500);

enum Done {
    Answer(Option<Secret>),
    /// 去看停下的那一步
    Look,
    Close,
}

// ---------------------------------------------------------------- 提问

struct Asking {
    q: Question,
    text: String,
    /// 保密内容暂时显示出来
    reveal: bool,
    picked: usize,
    opened: Instant,
    ready: bool,
}

impl Asking {
    fn new(q: Question) -> Self {
        // 一次留够地方，免得边打边搬家，在内存里留下好几份
        let mut text = String::with_capacity(MAX_CHARS * 3);
        text.push_str(&q.preset);
        Self {
            q,
            text,
            reveal: false,
            picked: 0,
            opened: Instant::now(),
            ready: false,
        }
    }

    fn can_go(&self) -> bool {
        self.q.how != AskHow::Secret || !self.text.is_empty()
    }

    fn result(&mut self) -> Done {
        let s = match self.q.how {
            AskHow::Confirm => String::new(),
            AskHow::Choice => self.q.options.get(self.picked).cloned().unwrap_or_default(),
            _ => std::mem::take(&mut self.text),
        };
        Done::Answer(Some(Secret::new(s)))
    }

    /// 画出内容，返回需要的高度。
    fn show(&mut self, ui: &mut Ui, zh: bool) -> (f32, Option<Done>) {
        let pal = ui.pal;
        let w = ui.size.x - PAD * 2.0;
        let mut done = head(ui, Icon::Ask, pal.accent, &self.q.title, zh);
        if done.is_some() {
            done = Some(Done::Answer(None));
        }
        let mut y = 50.0;
        y += ui.paragraph(pos2(PAD, y), &self.q.message, strong(15.0), pal.text, w) + 14.0;
        if let Some(d) = self.q.detail.as_ref().filter(|d| !d.is_empty()) {
            y += ui.paragraph(pos2(PAD, y - 6.0), d, font(12.0), pal.text_muted, w) + 8.0;
        }
        let old = ui.now.saturating_duration_since(self.opened) > GRACE;
        match self.q.how {
            AskHow::Confirm => {
                let enter = ui.input.take_if(|k| k.vk == vk::RETURN).is_some();
                if enter && old && !ui.ringed() {
                    done = Some(self.result());
                }
            }
            AskHow::Choice => y = self.choices(ui, y, w, old, &mut done),
            AskHow::Text | AskHow::Secret => {
                let secret = self.q.how == AskHow::Secret;
                if !std::mem::replace(&mut self.ready, true) {
                    ui.focus_text("answer");
                }
                let r = Rect::from_min_size(pos2(PAD, y), vec2(w, CTRL_H + 4.0));
                let opt = TextOpt {
                    hint: "",
                    secret,
                    reveal: self.reveal,
                    right: if secret { 36.0 } else { 0.0 },
                    max: MAX_CHARS,
                    ..Default::default()
                };
                ui.name_next(&self.q.message);
                let out = ui.text_box("answer", r, &mut self.text, opt);
                if secret {
                    let b = Rect::from_center_size(
                        pos2(r.max.x - 18.0, r.center().y),
                        Vec2::splat(28.0),
                    );
                    let (icon, tip) = match self.reveal {
                        true => (Icon::EyeOff, tr(zh, "遮住", "Hide")),
                        false => (Icon::Eye, tr(zh, "显示出来", "Show")),
                    };
                    if ui.icon_button("reveal", b, icon, false, tip).clicked {
                        self.reveal = !self.reveal;
                        ui.focus_text("answer");
                    }
                }
                if out.submitted {
                    if self.can_go() {
                        done = Some(self.result());
                    } else {
                        ui.focus_text("answer");
                    }
                }
                y = r.max.y + 16.0;
            }
        }
        if ui.input.take_if(|k| k.vk == vk::ESCAPE).is_some() {
            done = Some(Done::Answer(None));
        }
        if self.q.how == AskHow::Secret {
            let t = tr(
                zh,
                "只用于这一次执行，不会保存，也不会写进日志。",
                "Used for this run only. Not saved and not logged.",
            );
            y += ui.hint(pos2(PAD, y - 6.0), w, t) + 8.0;
        }
        let cy = y + CTRL_H / 2.0;
        let mut right = pos2(PAD + w, cy);
        let look = if self.can_go() {
            Look::Primary
        } else {
            Look::Disabled
        };
        if ui.button(&mut right, tr(zh, "继续", "Continue"), look, None) {
            done = Some(self.result());
        }
        if self.q.detail.is_some() {
            let t = tr(zh, "只走一步", "One step");
            if ui.button(&mut right, t, Look::Secondary, None) {
                done = Some(Done::Answer(Some(Secret::new(ONE_STEP.into()))));
            }
        }
        let stop = tr(zh, "停止执行", "Stop here");
        if ui.button(&mut right, stop, Look::Secondary, None) {
            done = Some(Done::Answer(None));
        }
        let left = self.q.until.saturating_duration_since(ui.now).as_secs();
        if left < 60 {
            let t = match zh {
                true => format!("{left} 秒后停止"),
                false => format!("Stops in {left} s"),
            };
            ui.text(pos2(PAD, cy), &t, font(12.0), pal.text_hint, 140.0);
        }
        (y + CTRL_H + PAD, done)
    }

    fn choices(&mut self, ui: &mut Ui, y: f32, w: f32, old: bool, done: &mut Option<Done>) -> f32 {
        let n = self.q.options.len();
        let mut moved = false;
        while let Some(k) = ui.input.take_if(|k| matches!(k.vk, vk::UP | vk::DOWN)) {
            let by = if k.vk == vk::DOWN { 1 } else { n - 1 };
            self.picked = (self.picked + by) % n;
            moved = true;
        }
        if ui.input.take_if(|k| k.vk == vk::RETURN).is_some() && old && !ui.ringed() {
            *done = Some(self.result());
        }
        let h = n.min(MAX_ROWS) as f32 * ROW;
        let view = Rect::from_min_size(pos2(PAD - 8.0, y), vec2(w + 16.0, h));
        let pal = ui.pal;
        ui.scroll_box("options", view, |ui, top| {
            for i in 0..n {
                let at = pos2(top.x, top.y + i as f32 * ROW);
                let r = Rect::from_min_size(at, vec2(view.width(), ROW - 2.0));
                let resp = ui.interact(id(("option", i)), r, false);
                let on = self.picked == i;
                if on {
                    ui.fill(r, CTRL_RADIUS, pal.selected);
                } else if resp.hovered {
                    ui.fill(r, CTRL_RADIUS, pal.hover);
                }
                if on && moved {
                    ui.reveal_in(r, 0.0);
                }
                let name = self.q.options[i].clone();
                let c = pos2(r.min.x + 12.0, r.center().y);
                ui.text(c, &name, font(14.0), pal.text, r.width() - 44.0);
                if on {
                    let c = pos2(r.max.x - 18.0, r.center().y);
                    ui.icon(Icon::Check, c, 15.0, pal.accent);
                }
                ui.acc.set(resp.id, |a| {
                    a.role = Role::ListItem;
                    a.name = name;
                    a.selected = Some(on);
                });
                if resp.clicked {
                    self.picked = i;
                    ui.redo();
                }
            }
            n as f32 * ROW
        });
        y + h + 14.0
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        // 不管怎么关掉的，都别让动作一直等着
        self.q.answer(None);
        wipe(&mut self.text);
    }
}

/// 标题一行：图标、触发器名称和关闭按钮。点了关闭时有返回值。
fn head(ui: &mut Ui, icon: Icon, tint: ecolor::Color32, title: &str, zh: bool) -> Option<Done> {
    let pal = ui.pal;
    let cy = 26.0;
    ui.icon(icon, pos2(PAD + 9.0, cy), 18.0, tint);
    let room = ui.size.x - PAD * 2.0 - 60.0;
    ui.text(
        pos2(PAD + 26.0, cy),
        title,
        font(13.0),
        pal.text_muted,
        room,
    );
    let b = Rect::from_center_size(pos2(ui.size.x - 24.0, cy), Vec2::splat(28.0));
    let tip = tr(zh, "关闭", "Close");
    let hit = ui.icon_button("close", b, Icon::Close, false, tip).clicked;
    hit.then_some(Done::Close)
}

// ---------------------------------------------------------------- 提示

struct Telling {
    f: Failure,
    until: Instant,
}

impl Telling {
    fn show(&mut self, ui: &mut Ui, zh: bool) -> (f32, Option<Done>) {
        let pal = ui.pal;
        let w = ui.size.x - PAD * 2.0;
        let mut done = head(ui, Icon::Warning, pal.warning, &self.f.title, zh);
        let n = self.f.number;
        let title = match (self.f.began, self.f.steps, zh) {
            (false, _, true) => "没有执行".to_owned(),
            (false, _, false) => "Did not run".to_owned(),
            (_, 1, true) => "没有做成".to_owned(),
            (_, 1, false) => "Did not work".to_owned(),
            (_, _, true) => format!("停在第 {n} 步，后面的没有执行"),
            (_, _, false) => format!("Stopped at step {n}; the rest did not run"),
        };
        let mut y = 48.0;
        y += ui.paragraph(pos2(PAD, y), &title, strong(14.0), pal.text, w) + 6.0;
        let sep = if zh { "：" } else { ": " };
        let body = [self.f.name.as_str(), sep, &self.f.why].concat();
        y += ui.paragraph(pos2(PAD, y), &body, font(13.0), pal.text_muted, w) + 12.0;
        let mut right = pos2(PAD + w, y + CTRL_H / 2.0);
        if ui.button(
            &mut right,
            tr(zh, "查看这一步", "Show step"),
            Look::Secondary,
            None,
        ) {
            done = Some(Done::Look);
        }
        // 光标停在上面就先不收
        if ui.input.mouse.is_some() {
            self.until = self.until.max(ui.now + Duration::from_secs(3));
        }
        if ui.now >= self.until {
            done = Some(Done::Close);
        }
        (y + CTRL_H + 16.0, done)
    }
}

enum What {
    Ask(Asking),
    Tell(Telling),
}

impl What {
    fn width(&self) -> f32 {
        match self {
            What::Ask(_) => 420.0,
            What::Tell(_) => 380.0,
        }
    }
    fn show(&mut self, ui: &mut Ui, glass: Option<bool>, rim: f32, zh: bool) -> (f32, Option<Done>) {
        let full = Rect::from_min_size(Pos2::ZERO, ui.size);
        let pal = ui.pal;
        let fill = if let Some(styled) = glass {
            pal.glass_face(styled)
        } else {
            pal.elevated
        };
        ui.fill(full.shrink(rim), RADIUS - rim, fill);
        if rim == 0.0 {
            ui.stroke(full, RADIUS, 1.0, pal.edge());
        }
        match self {
            What::Ask(a) => a.show(ui, zh),
            What::Tell(t) => t.show(ui, zh),
        }
    }
}

// ---------------------------------------------------------------- 窗口

struct Win {
    hwnd: HWND,
    what: What,
    ui: Ui,
    session: MaterialSession,
    glass: bool,
    zh: bool,
    scale: f32,
    /// 所在显示器的工作区，物理像素。
    work: (i32, i32, i32, i32),
    height: f32,
    size: (i32, i32),
    placed: bool,
    tracking: bool,
    /// `WM_CHAR` 送来的前半个代理对。
    high: Option<u16>,
    ime: Ime,
    on_look: fn(Failure),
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
        let name: Vec<u16> = "DctionAsk\0".encode_utf16().collect();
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

/// 弹出问题并接过键盘。
pub fn ask(q: Question, style: Style) {
    let front = q.front as HWND;
    if let Some(hwnd) = create(What::Ask(Asking::new(q)), style, front, |_| {}) {
        WINDOW.store(hwnd as isize, Ordering::SeqCst);
        take_focus(hwnd);
    }
}

/// 在右下角提示停在哪一步；正在提问时不打扰。
pub fn tell(f: Failure, style: Style, on_look: fn(Failure)) {
    if with(|w| matches!(w.what, What::Ask(_))) == Some(true) {
        return;
    }
    let until = Instant::now() + LINGER;
    create(What::Tell(Telling { f, until }), style, null_mut(), on_look);
}

fn create(what: What, style: Style, near: HWND, on_look: fn(Failure)) -> Option<HWND> {
    close();
    let mut at = POINT { x: 0, y: 0 };
    unsafe {
        let mut r = std::mem::zeroed();
        if near.is_null() || IsIconic(near) != 0 || GetWindowRect(near, &mut r) == 0 {
            GetCursorPos(&mut at);
        } else {
            at.x = (r.left + r.right) / 2;
            at.y = (r.top + r.bottom) / 2;
        }
    }
    let (scale, work) = target_monitor((at.x, at.y)).unwrap_or((1.0, (0, 0, 1920, 1040)));
    let pal = Palette::resolve_with_opacity(style.dark, true, 100);
    let gfx = match Gfx::new() {
        Ok(g) => g,
        Err(e) => {
            crate::logs::error("界面", format!("询问窗口打不开：{e}"));
            return None;
        }
    };
    let quiet = matches!(what, What::Tell(_));
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | if quiet { WS_EX_NOACTIVATE } else { 0 },
            class_name(),
            null(),
            WS_POPUP,
            work.0,
            work.1,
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
    let mut session = MaterialSession::with_role(SurfaceRole::Dialog);
    let key = hwnd as usize;
    let glass = session.apply(key, &style.material, style.dark, RADIUS);
    first_frame::watch(key, glass);
    if glass {
        first_frame::attached(key);
    }
    WIN.with(|w| {
        *w.borrow_mut() = Some(Win {
            hwnd,
            what,
            ui: Ui::new(gfx, pal),
            session,
            glass,
            zh: style.zh,
            scale,
            work,
            height: 200.0,
            size: (0, 0),
            placed: false,
            tracking: false,
            high: None,
            ime: Ime::default(),
            on_look,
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

pub fn close() {
    // 先取出状态再销毁，销毁过程中的消息不会重入
    let Some(mut w) = WIN.with(|w| w.try_borrow_mut().ok()?.take()) else {
        return;
    };
    let _ = WINDOW.compare_exchange(w.hwnd as isize, 0, Ordering::SeqCst, Ordering::SeqCst);
    if let Some(h) = w.host.take() {
        h.close();
    }
    unsafe {
        ShowWindow(w.hwnd, SW_HIDE);
        w.session.detach();
        DestroyWindow(w.hwnd);
    }
}

fn paint() {
    let Some(done) = with(Win::draw).flatten() else {
        return;
    };
    match done {
        Done::Close => close(),
        Done::Look => {
            let f = with(|w| match &w.what {
                What::Tell(t) => Some((w.on_look, t.f.clone())),
                What::Ask(_) => None,
            });
            close();
            if let Some((go, f)) = f.flatten() {
                go(f);
            }
        }
        Done::Answer(a) => {
            let q = with(|w| match &w.what {
                What::Ask(k) => Some((w.hwnd, k.q.clone())),
                What::Tell(_) => None,
            });
            if let Some((hwnd, q)) = q.flatten() {
                // 趁自己还在前台，把焦点交还给原来的窗口
                unsafe {
                    if GetForegroundWindow() == hwnd && IsWindow(q.front as HWND) != 0 {
                        SetForegroundWindow(q.front as HWND);
                    }
                }
                q.answer(a);
            }
            close();
        }
    }
}

impl Win {
    fn draw(&mut self) -> Option<Done> {
        if let What::Ask(a) = &self.what {
            if a.q.gone() {
                return Some(Done::Close);
            }
        }
        let key = self.hwnd as usize;
        let waiting = first_frame::is_waiting(key);
        let ready = self.session.is_ready();
        let glass = self.glass && (waiting || ready);
        let rim = if glass { self.session.rim(self.scale) } else { 0.0 };
        let face = glass.then(|| self.session.styled());
        let mut done = None;
        let mut next = Next::Idle;
        // 高度由内容决定，算出来不一样就按新高度再画一遍
        for _ in 0..3 {
            let px = |v: f32| (v * self.scale).round() as i32;
            let size = (px(self.what.width()), px(self.height));
            let (what, zh) = (&mut self.what, self.zh);
            let mut h = 0.0;
            let r = self.ui.frame(size, self.scale, |ui| {
                let (need, d) = what.show(ui, face, rim, zh);
                h = need.ceil();
                // 一帧可能要走好几遍，先出来的结果算数
                if done.is_none() {
                    done = d;
                }
            });
            match r {
                Ok(n) => next = n,
                Err(e) => {
                    crate::logs::error("界面", format!("询问窗口绘制失败：{e}"));
                    return Some(Done::Close);
                }
            }
            if done.is_some() {
                return done;
            }
            if h == self.height {
                self.present(size);
                if let Some(h) = &self.host {
                    h.publish(self.ui.tree());
                }
                break;
            }
            self.height = h;
        }
        self.ime.follow(self.hwnd, self.ui.ime_rect(), self.scale);
        let settle = if waiting || (self.glass && !ready) {
            16
        } else {
            200
        };
        let next = match next {
            Next::Animate => 10,
            Next::After(d) => d.as_millis() as u64,
            Next::Idle => u64::MAX,
        };
        unsafe { SetTimer(self.hwnd, TIMER, next.min(settle) as u32, None) };
        None
    }

    fn present(&mut self, size: (i32, i32)) {
        let Some((dc, w, h)) = self.ui.g.surface() else {
            return;
        };
        unsafe {
            let mut r = std::mem::zeroed();
            GetWindowRect(self.hwnd, &mut r);
            let mut pos = POINT {
                x: r.left,
                y: r.top,
            };
            if !std::mem::replace(&mut self.placed, true) {
                let gap = (16.0 * self.scale) as i32;
                let (l, t, r, b) = self.work;
                pos = match self.what {
                    What::Ask(_) => POINT {
                        x: l + (r - l - w) / 2,
                        y: t + ((b - t - h) / 3).max(gap),
                    },
                    What::Tell(_) => POINT {
                        x: r - w - gap,
                        y: b - h - gap,
                    },
                };
            }
            if cfg!(test) {
                // 测试时放到屏幕外，不打扰正在用电脑的人
                pos.x = -30_000;
            }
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

    fn mouse(&mut self, lp: LPARAM) {
        let (x, y) = (lp as i16 as f32, (lp >> 16) as i16 as f32);
        self.ui.input.mouse = Some(pos2(x / self.scale, y / self.scale));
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
        for c in char::decode_utf16(units)
            .filter_map(Result::ok)
            .filter(|c| !c.is_control())
        {
            self.ui.input.type_text(c.encode_utf8(&mut [0; 4]));
        }
    }
}

/// 把里面的控件交给来问的程序。
fn answer(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let (host, fresh) = with(|w| {
        let fresh = w.host.is_none();
        let notify = |h: isize| unsafe {
            PostMessageW(h as HWND, WM_REMOTE, 0, 0);
        };
        w.ui.acc.on = true;
        let host = w
            .host
            .get_or_insert_with(|| Host::new(hwnd as isize, notify))
            .clone();
        (host, fresh)
    })?;
    if fresh {
        paint();
    }
    Some(host.answer(wp, lp))
}

fn held(vk: u16) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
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
        WM_MOUSEACTIVATE if with(|w| matches!(w.what, What::Tell(_))) == Some(true) => {
            return MA_NOACTIVATE as LRESULT;
        }
        // 标题一行可以拖动，免得挡住要看的东西
        WM_NCHITTEST => {
            let mut p = POINT {
                x: lp as i16 as i32,
                y: (lp >> 16) as i16 as i32,
            };
            ScreenToClient(hwnd, &mut p);
            let drag = with(|w| {
                let (x, y) = (p.x as f32 / w.scale, p.y as f32 / w.scale);
                y < 44.0 && x < w.what.width() - 44.0
            });
            return if drag == Some(true) {
                HTCAPTION
            } else {
                HTCLIENT
            } as LRESULT;
        }
        WM_MOVE => {
            with(|w| w.session.sync());
            return 0;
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
                i.shift = held(VK_SHIFT);
                i.clicks = 1;
            });
        }
        WM_MOUSEWHEEL => {
            let notches = (wp >> 16) as i16 as f32 / 120.0;
            with(|w| w.ui.input.wheel += notches * 72.0);
        }
        WM_KEYDOWN => {
            let press = KeyPress {
                vk: wp as u16,
                shift: held(VK_SHIFT),
                ctrl: held(VK_CONTROL),
                alt: held(VK_MENU),
                ch: None,
            };
            with(|w| w.ui.input.keys.push(press));
        }
        WM_CHAR => {
            with(|w| w.type_char(wp as u16));
        }
        WM_IME_SETCONTEXT => {
            // 组字文字由文本框自己画
            return DefWindowProcW(hwnd, msg, wp, ime::without_composition(lp));
        }
        WM_IME_STARTCOMPOSITION => return 0,
        WM_IME_COMPOSITION => {
            let (done, compose) = ime::read(hwnd, lp);
            with(|w| {
                if let Some(t) = done {
                    w.ui.input.type_text(&t);
                }
                w.ui.input.compose = compose;
            });
        }
        WM_IME_ENDCOMPOSITION | WM_KILLFOCUS => {
            with(|w| w.ui.input.compose = None);
        }
        WM_TIMER if wp == TIMER => {}
        // Alt+F4 当作取消
        WM_CLOSE => {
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

    fn question(how: AskHow) -> Question {
        let limit = Duration::from_secs(300);
        let mut q = Question::new("填写表单".into(), how, "请输入安全码".into(), limit, 0);
        q.options = vec!["甲".into(), "乙".into(), "丙".into()];
        q
    }

    fn frame(a: &mut Asking, u: &mut Ui) -> Option<Done> {
        let mut done = None;
        u.frame((420, 300), 1.0, |ui| {
            let (_, d) = a.show(ui, true);
            done = done.take().or(d);
        })
        .unwrap();
        done
    }

    fn key(u: &mut Ui, vk: u16) {
        u.input.keys.push(KeyPress {
            vk,
            ..Default::default()
        });
    }

    fn text(d: Option<Done>) -> Option<String> {
        match d {
            Some(Done::Answer(Some(s))) => Some(s.to_string()),
            _ => None,
        }
    }

    #[test]
    fn secret_answers_need_something_and_stay_hidden() {
        let mut u = testing::ui();
        u.acc.on = true;
        let mut a = Asking::new(question(AskHow::Secret));
        frame(&mut a, &mut u);
        assert!(u.is_editing(), "打开就能直接输入");
        assert!(u.ime_rect().is_none(), "保密内容不经过输入法");
        key(&mut u, vk::RETURN);
        assert!(frame(&mut a, &mut u).is_none(), "空着不能继续");
        frame(&mut a, &mut u);
        u.input.type_text("789");
        assert!(frame(&mut a, &mut u).is_none());
        let t = u.tree();
        assert!(t
            .nodes
            .iter()
            .all(|n| n.value.as_deref() != Some("789") && n.name != "789"));
        assert!(t.nodes.iter().any(|n| n.secret));
        key(&mut u, vk::RETURN);
        assert_eq!(text(frame(&mut a, &mut u)).as_deref(), Some("789"));
        assert!(a.text.is_empty());
    }

    /// 停在断点时三个按钮都放得下，“只走一步”有自己的回答。
    #[test]
    fn a_breakpoint_offers_one_step() {
        let mut u = testing::ui();
        u.acc.on = true;
        let mut q = question(AskHow::Confirm);
        q.message = "接下来是第 2/5 步：打开网页".into();
        q.detail = Some("城市 = 东京\n单号 = 20261225".into());
        let mut a = Asking::new(q);
        frame(&mut a, &mut u);
        let t = u.tree();
        let find = |name: &str| t.nodes.iter().find(|n| n.name == name).unwrap().rect;
        assert!(find("停止执行").min.x > PAD);
        let c = find("只走一步").center();
        u.input.mouse = Some(c);
        (u.input.down, u.input.pressed, u.input.clicks) = (true, true, 1);
        frame(&mut a, &mut u);
        u.input = Default::default();
        u.input.mouse = Some(c);
        u.input.released = true;
        assert_eq!(text(frame(&mut a, &mut u)).as_deref(), Some(ONE_STEP));
    }

    #[test]
    fn early_enter_does_not_confirm() {
        let mut u = testing::ui();
        for how in [AskHow::Confirm, AskHow::Choice] {
            let mut a = Asking::new(question(how));
            key(&mut u, vk::RETURN);
            assert!(frame(&mut a, &mut u).is_none(), "刚弹出时的回车不算");
            a.opened -= GRACE * 2;
            key(&mut u, vk::DOWN);
            key(&mut u, vk::RETURN);
            let want = if how == AskHow::Choice { "乙" } else { "" };
            assert_eq!(text(frame(&mut a, &mut u)).as_deref(), Some(want));
        }
        let mut a = Asking::new(question(AskHow::Confirm));
        key(&mut u, vk::ESCAPE);
        assert!(matches!(frame(&mut a, &mut u), Some(Done::Answer(None))));
    }

    #[test]
    fn dropping_the_prompt_cancels() {
        let q = question(AskHow::Text);
        drop(Asking::new(q.clone()));
        let stop = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(q.wait(&stop).err(), Some(crate::ask::Miss::Cancelled));
    }

    /// 真的建一个窗口（屏幕外、不抢焦点），把消息走一遍。
    #[test]
    #[ignore]
    fn live_window() {
        let style = || Style {
            dark: false,
            material: Default::default(),
            zh: true,
        };
        let q = question(AskHow::Secret);
        let hwnd = create(
            What::Ask(Asking::new(q.clone())),
            style(),
            null_mut(),
            |_| {},
        )
        .unwrap();
        let send = |m, w: usize| unsafe { SendMessageW(hwnd, m, w, 0) };
        send(WM_TIMER, TIMER);
        for c in "12中".encode_utf16() {
            send(WM_CHAR, c as usize);
        }
        send(WM_KEYDOWN, vk::BACK as usize);
        send(WM_CHAR, 8);
        send(WM_KEYDOWN, vk::RETURN as usize);
        if unsafe { IsWindow(hwnd) } != 0 {
            let state = with(|w| match &w.what {
                What::Ask(a) => (a.text.clone(), w.ui.is_editing()),
                What::Tell(_) => Default::default(),
            });
            panic!("回答后没有关掉：{state:?}");
        }
        assert_eq!(unsafe { IsWindow(hwnd) }, 0, "回答后关掉");
        let stop = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(q.wait(&stop).unwrap().to_string(), "12");

        let q = question(AskHow::Text);
        let hwnd = create(
            What::Ask(Asking::new(q.clone())),
            style(),
            null_mut(),
            |_| {},
        )
        .unwrap();
        unsafe { SendMessageW(hwnd, WM_CLOSE, 0, 0) };
        assert_eq!(q.wait(&stop).err(), Some(crate::ask::Miss::Cancelled));

        static SEEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let f = Failure {
            node: 7,
            title: "表单".into(),
            step: 1,
            number: 2,
            steps: 2,
            began: true,
            name: "核对".into(),
            why: "没有通过".into(),
        };
        tell(f, style(), |f| {
            SEEN.store(f.node as usize, Ordering::SeqCst)
        });
        let (hwnd, at) = with(|w| {
            (
                w.hwnd,
                pos2(w.what.width() - 60.0, w.height - 32.0) * w.scale,
            )
        })
        .unwrap();
        let lp = (at.x as isize) | ((at.y as isize) << 16);
        for m in [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP] {
            unsafe { SendMessageW(hwnd, m, 0, lp) };
        }
        assert_eq!(SEEN.load(Ordering::SeqCst), 7, "点“查看这一步”");
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
        assert_ne!(pid, std::process::id(), "没有抢焦点");
        // 建过窗口的线程退出时，系统的清理会一直等下去；软件里小窗都在主线程上，没有这一步
        println!("live_window ok");
        std::process::exit(0);
    }

    /// 把几种小窗画成图片，目录由环境变量给出。
    #[test]
    #[ignore]
    fn render_prompts() {
        let dir = std::env::var("DCTION_SHOTS").expect("DCTION_SHOTS");
        let f = Failure {
            node: 1,
            title: "填写表单".into(),
            step: 3,
            number: 2,
            steps: 6,
            began: true,
            name: "核对 “合计”文字 等于 10000".into(),
            why: "没有通过，现在是“¥12,000”".into(),
        };
        for dark in [false, true] {
            let mut all: Vec<(&str, What)> = [
                ("text", AskHow::Text),
                ("secret", AskHow::Secret),
                ("choice", AskHow::Choice),
                ("confirm", AskHow::Confirm),
            ]
            .map(|(n, how)| (n, What::Ask(Asking::new(question(how)))))
            .into();
            let until = Instant::now() + LINGER;
            all.push((
                "tell",
                What::Tell(Telling {
                    f: f.clone(),
                    until,
                }),
            ));
            for (name, mut what) in all {
                let pal = Palette::resolve_with_opacity(dark, false, 100);
                let mut u = Ui::new(Gfx::new().unwrap(), pal);
                if name == "secret" {
                    u.input.type_text("123");
                }
                let mut h = 200.0;
                for _ in 0..4 {
                    let size = ((what.width() * 2.0) as i32, (h * 2.0) as i32);
                    u.frame(size, 2.0, |ui| h = what.show(ui, None, 0.0, true).0.ceil())
                        .unwrap();
                    if name == "secret" && u.is_editing() && h < 1000.0 {
                        if let What::Ask(a) = &mut what {
                            a.text = "123".into();
                        }
                    }
                }
                let (w, hh) = ((what.width() * 2.0) as u32, (h * 2.0) as u32);
                let raw =
                    u.g.pixels()
                        .iter()
                        .flat_map(|p| [p[2], p[1], p[0], p[3]])
                        .collect();
                let path = format!(
                    "{dir}/ask-{name}-{}.png",
                    if dark { "dark" } else { "light" }
                );
                image::RgbaImage::from_raw(w, hh, raw)
                    .unwrap()
                    .save(path)
                    .unwrap();
            }
        }
    }
}
