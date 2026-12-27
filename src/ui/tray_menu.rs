//! 托盘右键菜单：自绘的分层窗口，背后接 DKMaterial。
//!
//! 主窗口收进托盘后绘制层已释放，所以这里自己画：形状与图标在内存位图里画，
//! 文字用 GDI 取覆盖率，再用 `UpdateLayeredWindow` 逐像素上屏。
//! 全部在主线程运行，消息由主窗口的消息循环派发。

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};

use ecolor::Color32;
use emath::{pos2, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GetDC,
    ReleaseDC, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
    ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, DEFAULT_CHARSET,
    DIB_RGB_COLORS, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, KillTimer, LoadCursorW,
    PostMessageW, RegisterClassW, SetForegroundWindow, SetTimer, ShowWindow, UpdateLayeredWindow, IDC_ARROW,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WA_INACTIVE, WM_ACTIVATE, WM_GETOBJECT, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::access::{Builder, Host, Remote, Role, Tree};
use super::first_frame;
use super::icons::{coverage, Icon};
use super::material::{MaterialPrefs, MaterialSession, SurfaceRole};
use super::theme::{Palette, ThemeMode};

const WM_MOUSELEAVE: u32 = 0x02A3;
/// 辅助工具要求执行某一项。
const WM_REMOTE: u32 = 0x8000 + 1;
const REFRESH_TIMER: usize = 1;

const PAD: f32 = 6.0;
const ROW: f32 = 36.0;
const SEPARATOR: f32 = 9.0;
const RADIUS: f32 = 8.0;
const FONT: f32 = 14.0;
const ICON: f32 = 16.0;
const MIN_W: f32 = 176.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Show,
    TogglePause,
    Quit,
}

/// 菜单行，`None` 为分隔线。
const ROWS: [Option<Item>; 4] = [
    Some(Item::Show),
    Some(Item::TogglePause),
    None,
    Some(Item::Quit),
];

fn describe(item: Item, zh: bool, paused: bool) -> (Icon, &'static str) {
    match item {
        Item::Show => (
            Icon::Maximize,
            if zh {
                "显示主窗口"
            } else {
                "Show main window"
            },
        ),
        Item::TogglePause => (
            if paused { Icon::Play } else { Icon::Block },
            match (zh, paused) {
                (true, true) => "恢复监听",
                (true, false) => "暂停监听",
                (false, true) => "Resume",
                (false, false) => "Pause",
            },
        ),
        Item::Quit => (Icon::Quit, if zh { "退出" } else { "Quit" }),
    }
}

struct Menu {
    hwnd: HWND,
    pos: (i32, i32),
    scale: f32,
    zh: bool,
    paused: bool,
    dark: bool,
    prefs: MaterialPrefs,
    session: MaterialSession,
    hover: Option<usize>,
    glass: bool,
    on_pick: fn(Item),
    host: Option<Arc<Host>>,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    static LOOK: RefCell<(ThemeMode, MaterialPrefs)> =
        RefCell::new((ThemeMode::System, MaterialPrefs::default()));
}

/// 主界面的主题与材质，菜单打开时沿用。
pub fn set_look(theme: ThemeMode, prefs: MaterialPrefs) {
    LOOK.with(|l| *l.borrow_mut() = (theme, prefs));
}

// ---------------------------------------------------------------- 绘制

struct Canvas {
    w: i32,
    h: i32,
    /// 预乘 BGRA。
    px: Vec<[u8; 4]>,
}

impl Canvas {
    fn blend(&mut self, x: i32, y: i32, c: Color32, cover: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || cover <= 0.0 {
            return;
        }
        // Color32 本身就是预乘的
        let k = cover.min(1.0);
        let src = [c.b(), c.g(), c.r(), c.a()].map(|v| v as f32 * k);
        let d = &mut self.px[(y * self.w + x) as usize];
        let keep = 1.0 - src[3] / 255.0;
        for i in 0..4 {
            d[i] = (src[i] + d[i] as f32 * keep).round().min(255.0) as u8;
        }
    }

    /// 圆角矩形；`stroke` 为真时只画 1px 内描边。
    fn round_rect(&mut self, r: [f32; 4], radius: f32, c: Color32, stroke: bool) {
        let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        let (hx, hy) = ((r[2] - r[0]) / 2.0 - radius, (r[3] - r[1]) / 2.0 - radius);
        for y in r[1].floor() as i32..r[3].ceil() as i32 {
            for x in r[0].floor() as i32..r[2].ceil() as i32 {
                let qx = (x as f32 + 0.5 - cx).abs() - hx;
                let qy = (y as f32 + 0.5 - cy).abs() - hy;
                let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
                let mut cover = (0.5 - d).clamp(0.0, 1.0);
                if stroke {
                    cover = cover.min((d + 1.5).clamp(0.0, 1.0));
                }
                self.blend(x, y, c, cover);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// 用 GDI 画白字，取得灰度覆盖率。返回 (宽, 高, 覆盖率)。
fn text_coverage(text: &str, px: f32) -> (i32, i32, Vec<u8>) {
    let s = wide(text);
    let face = wide("Microsoft YaHei UI");
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let font = CreateFontW(
            -(px.round() as i32),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            ANTIALIASED_QUALITY as u32,
            0,
            face.as_ptr(),
        );
        let old_font = SelectObject(dc, font);
        let mut r: RECT = std::mem::zeroed();
        DrawTextW(
            dc,
            s.as_ptr(),
            -1,
            &mut r,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        let (w, h) = (r.right.max(1) + 2, r.bottom.max(1));
        let mut bits = null_mut();
        let bmp = CreateDIBSection(
            dc,
            &bitmap_info(w, h),
            DIB_RGB_COLORS,
            &mut bits,
            null_mut(),
            0,
        );
        let mut out = vec![0u8; (w * h) as usize];
        if !bmp.is_null() && !bits.is_null() {
            let old = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00FF_FFFF);
            r.right = w;
            DrawTextW(
                dc,
                s.as_ptr(),
                -1,
                &mut r,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            let src = std::slice::from_raw_parts(bits as *const [u8; 4], out.len());
            for (o, p) in out.iter_mut().zip(src) {
                *o = p[1];
            }
            SelectObject(dc, old);
        }
        if !bmp.is_null() {
            DeleteObject(bmp);
        }
        SelectObject(dc, old_font);
        DeleteObject(font);
        DeleteDC(dc);
        (w, h, out)
    }
}

fn bitmap_info(w: i32, h: i32) -> BITMAPINFO {
    let mut bi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        ..unsafe { std::mem::zeroed() }
    };
    bi
}

/// 第 `i` 行的上下边界（未缩放）。
fn row_span(i: usize) -> (f32, f32) {
    let h = |r: &Option<Item>| if r.is_some() { ROW } else { SEPARATOR };
    let top = PAD + ROWS[..i].iter().map(h).sum::<f32>();
    (top, top + h(&ROWS[i]))
}

fn draw(
    scale: f32,
    zh: bool,
    paused: bool,
    pal: &Palette,
    glass: Option<bool>,
    rim: f32,
    hover: Option<usize>,
) -> Canvas {
    let items: Vec<_> = ROWS
        .iter()
        .map(|r| {
            r.map(|it| {
                let (icon, text) = describe(it, zh, paused);
                (icon, text_coverage(text, FONT * scale))
            })
        })
        .collect();
    let text_w = items.iter().flatten().map(|t| t.1 .0).max().unwrap_or(0) as f32;
    let w = (MIN_W * scale)
        .max(text_w + (PAD * 2.0 + 40.0 + 20.0) * scale)
        .ceil();
    let h = ((row_span(ROWS.len() - 1).1 + PAD) * scale).ceil();
    let mut c = Canvas {
        w: w as i32,
        h: h as i32,
        px: vec![[0; 4]; (w * h) as usize],
    };
    let fill = if let Some(styled) = glass {
        pal.glass_face(styled)
    } else {
        pal.elevated
    };
    let o = rim * scale;
    c.round_rect([o, o, w - o, h - o], RADIUS * scale - o, fill, false);
    if rim == 0.0 {
        c.round_rect([0.0, 0.0, w, h], RADIUS * scale, pal.edge(), true);
    }
    for (i, item) in items.iter().enumerate() {
        let (top, bottom) = row_span(i);
        let (top, bottom) = (top * scale, bottom * scale);
        let mid = (top + bottom) / 2.0;
        let Some((icon, (tw, th, cover))) = item else {
            for x in ((PAD + 10.0) * scale) as i32..(w - (PAD + 10.0) * scale) as i32 {
                c.blend(x, mid as i32, pal.divider, 1.0);
            }
            continue;
        };
        if hover == Some(i) {
            let r = [PAD * scale, top.round(), w - PAD * scale, bottom.round()];
            c.round_rect(r, 6.0 * scale, pal.press, false);
        }
        let size = (ICON * scale).round() as i32;
        let (ix, iy) = (((PAD + 12.0) * scale) as i32, mid as i32 - size / 2);
        for (k, v) in coverage(*icon, size as usize).iter().enumerate() {
            let k = k as i32;
            c.blend(ix + k % size, iy + k / size, pal.text_muted, *v);
        }
        let (tx, ty) = (((PAD + 40.0) * scale) as i32, mid as i32 - th / 2);
        for (k, v) in cover.iter().enumerate() {
            let k = k as i32;
            c.blend(tx + k % tw, ty + k / tw, pal.text, *v as f32 / 255.0);
        }
    }
    c
}

// ---------------------------------------------------------------- 窗口

fn class_name() -> *const u16 {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| {
        let name = wide("DctionTrayMenu");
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

/// 在光标旁打开菜单；已经打开时先关掉旧的。
pub fn open(zh: bool, paused: bool, on_pick: fn(Item)) {
    close();
    let mut cursor = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut cursor) };
    let (scale, work) = super::platform::target_monitor((cursor.x, cursor.y))
        .unwrap_or((1.0, (0, 0, i32::MAX, i32::MAX)));
    let (theme, _) = LOOK.with(|l| *l.borrow());
    let dark = theme.resolve_dark();

    let pal = Palette::resolve_with_opacity(dark, true, 100);
    let size = draw(scale, zh, paused, &pal, None, 0.0, None);
    let gap = (4.0 * scale) as i32;
    // 托盘多在屏幕底部：优先放在光标上方，放不下再往下
    let x = cursor.x.min(work.2 - size.w - gap).max(work.0 + gap);
    let y = if cursor.y - size.h >= work.1 + gap {
        (cursor.y - size.h).min(work.3 - size.h - gap)
    } else {
        cursor.y.max(work.1 + gap)
    };
    open_at((x, y), scale, zh, paused, on_pick);
    if let Some(hwnd) = MENU.with(|m| m.borrow().as_ref().map(|m| m.hwnd)) {
        unsafe { SetForegroundWindow(hwnd) };
    }
}

/// 在指定位置创建并显示菜单窗口，不抢焦点。
fn open_at((x, y): (i32, i32), scale: f32, zh: bool, paused: bool, on_pick: fn(Item)) {
    let (theme, prefs) = LOOK.with(|l| *l.borrow());
    let dark = theme.resolve_dark();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name(),
            null(),
            WS_POPUP,
            x,
            y,
            1,
            1,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    };
    if hwnd.is_null() {
        return;
    }
    let mut session = MaterialSession::with_role(SurfaceRole::Menu);
    let key = hwnd as usize;
    let glass = session.apply(key, &prefs, dark, RADIUS);
    first_frame::watch(key, glass);
    if glass {
        first_frame::attached(key);
    }
    MENU.with(|m| {
        *m.borrow_mut() = Some(Menu {
            hwnd,
            pos: (x, y),
            scale,
            zh,
            paused,
            dark,
            prefs,
            session,
            hover: None,
            glass,
            on_pick,
            host: None,
        })
    });
    paint();
    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if glass {
            SetTimer(hwnd, REFRESH_TIMER, 30, None);
        }
    }
    // 分层窗口的内容在显示前就已提交，不必再等下一帧
    first_frame::frame(key);
    first_frame::frame(key);
}

pub fn close() {
    // 先取出状态再销毁，销毁过程中的失活消息不会重入
    let Some(mut menu) = MENU.with(|m| m.borrow_mut().take()) else {
        return;
    };
    if let Some(h) = menu.host.take() {
        h.close();
    }
    unsafe {
        ShowWindow(menu.hwnd, 0);
        menu.session.detach();
        DestroyWindow(menu.hwnd);
    }
}

fn paint() {
    MENU.with(|m| {
        let m = m.borrow();
        let Some(m) = m.as_ref() else { return };
        let key = m.hwnd as usize;
        let glass = m.glass && (first_frame::is_waiting(key) || m.session.is_ready());
        let pal = Palette::resolve_with_opacity(m.dark, true, 100);
        let rim = if glass { m.session.rim(m.scale) } else { 0.0 };
        let glass = glass.then(|| m.session.styled());
        let c = draw(m.scale, m.zh, m.paused, &pal, glass, rim, m.hover);
        unsafe {
            let screen = GetDC(null_mut());
            let dc = CreateCompatibleDC(screen);
            let mut bits = null_mut();
            let info = bitmap_info(c.w, c.h);
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !bmp.is_null() && !bits.is_null() {
                std::ptr::copy_nonoverlapping(c.px.as_ptr(), bits as *mut [u8; 4], c.px.len());
                let old = SelectObject(dc, bmp);
                let pos = POINT {
                    x: m.pos.0,
                    y: m.pos.1,
                };
                let size = SIZE { cx: c.w, cy: c.h };
                let origin = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    m.hwnd, screen, &pos, &size, dc, &origin, 0, &blend, ULW_ALPHA,
                );
                SelectObject(dc, old);
                DeleteObject(bmp);
            }
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
        }
    });
}

fn set_hover(hover: Option<usize>) {
    let changed = MENU.with(|m| {
        m.borrow_mut()
            .as_mut()
            .is_some_and(|m| std::mem::replace(&mut m.hover, hover) != hover)
    });
    if changed {
        paint();
    }
}

fn row_at(y: i32) -> Option<usize> {
    let scale = MENU.with(|m| m.borrow().as_ref().map(|m| m.scale))?;
    let y = y as f32 / scale;
    (0..ROWS.len()).find(|&i| {
        let (top, bottom) = row_span(i);
        ROWS[i].is_some() && y >= top && y < bottom
    })
}

fn pick(row: Option<usize>) {
    let Some(item) = row.and_then(|i| ROWS[i]) else {
        return;
    };
    let action = MENU.with(|m| m.borrow().as_ref().map(|m| m.on_pick));
    close();
    if let Some(action) = action {
        action(item);
    }
}

/// 控件树：每行一个菜单项，编号是行号加一。
fn tree(scale: f32, zh: bool, paused: bool) -> Tree {
    let pal = Palette::resolve_with_opacity(false, true, 100);
    let w = draw(scale, zh, paused, &pal, None, 0.0, None).w as f32 / scale;
    let mut b = Builder::default();
    b.reset();
    for (i, item) in ROWS.iter().enumerate() {
        let Some(item) = item else { continue };
        let (top, bottom) = row_span(i);
        let r = Rect::from_min_max(pos2(PAD, top), pos2(w - PAD, bottom));
        let n = b.add(i as u64 + 1, Role::MenuItem, r, r, 0);
        n.name = describe(*item, zh, paused).1.to_owned();
    }
    b.finish(None, 0, scale)
}

/// 菜单内容不会变，第一次有人来问时整理一次就够。
fn host(hwnd: HWND) -> Option<Arc<Host>> {
    MENU.with(|m| {
        let mut m = m.try_borrow_mut().ok()?;
        let m = m.as_mut()?;
        if m.host.is_none() {
            let h = Host::new(hwnd as isize, |h| unsafe {
                PostMessageW(h as HWND, WM_REMOTE, 0, 0);
            });
            h.publish(tree(m.scale, m.zh, m.paused));
            m.host = Some(h);
        }
        m.host.clone()
    })
}

fn step(down: bool) {
    let n = ROWS.len();
    let cur = MENU.with(|m| m.borrow().as_ref().and_then(|m| m.hover));
    let mut i = cur.unwrap_or(if down { n - 1 } else { 0 });
    loop {
        i = if down { (i + 1) % n } else { (i + n - 1) % n };
        if ROWS[i].is_some() {
            break;
        }
    }
    set_hover(Some(i));
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let y = (lp >> 16) as i16 as i32;
    match msg {
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
            set_hover(row_at(y));
            0
        }
        WM_GETOBJECT if Host::wanted(lp) => match host(hwnd) {
            Some(h) => h.answer(wp, lp),
            None => DefWindowProcW(hwnd, msg, wp, lp),
        },
        WM_REMOTE => {
            if let Some((i, Remote::Press)) = host(hwnd).and_then(|h| h.take().pop()) {
                pick(Some(i as usize - 1));
            }
            0
        }
        WM_MOUSELEAVE => {
            set_hover(None);
            0
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            pick(row_at(y));
            0
        }
        WM_KEYDOWN => {
            match wp as u16 {
                VK_ESCAPE => close(),
                VK_DOWN => step(true),
                VK_UP => step(false),
                VK_RETURN | VK_SPACE => {
                    pick(MENU.with(|m| m.borrow().as_ref().and_then(|m| m.hover)))
                }
                _ => {}
            }
            0
        }
        WM_TIMER if wp == REFRESH_TIMER => {
            // 材质就绪（或等待超时）后按最终状态重画一次底色
            if !first_frame::is_waiting(hwnd as usize) {
                paint();
                if super::material::native_ready(hwnd as usize) {
                    KillTimer(hwnd, REFRESH_TIMER);
                }
            }
            0
        }
        WM_ACTIVATE if (wp & 0xFFFF) as u32 == WA_INACTIVE => {
            close();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_draws_text_icons_and_rounded_corners() {
        for (dark, zh) in [(true, true), (false, false)] {
            let pal = Palette::resolve_with_opacity(dark, true, 65);
            let c = draw(1.5, zh, false, &pal, None, 0.0, Some(1));
            assert_eq!(c.px.len(), (c.w * c.h) as usize);
            assert_eq!(c.px[0][3], 0, "圆角外应透明");
            assert_eq!(c.px[(c.h / 2 * c.w + c.w / 2) as usize][3], 255);
            let text = [pal.text.b(), pal.text.g(), pal.text.r()];
            let near = |p: &&[u8; 4]| (0..3).all(|i| p[i].abs_diff(text[i]) < 24);
            assert!(c.px.iter().filter(near).count() > 100, "没有画出文字");
            if let Ok(dir) = std::env::var("DCTION_DUMP") {
                let raw: Vec<u8> = c.px.iter().flatten().copied().collect();
                std::fs::write(format!("{dir}/tray-{dark}-{}x{}.bgra", c.w, c.h), raw).unwrap();
            }
        }
    }

    #[test]
    fn tree_lists_every_item() {
        let t = tree(1.5, true, true);
        let names: Vec<_> = t.nodes.iter().map(|n| (n.id, n.name.as_str())).collect();
        assert_eq!(names, [(1, "显示主窗口"), (2, "恢复监听"), (4, "退出")]);
        assert_eq!(t.at(pos2(40.0, row_span(3).0 + 4.0)).unwrap().id, 4);
    }

    #[test]
    fn rows_do_not_overlap() {
        for i in 1..ROWS.len() {
            assert_eq!(row_span(i - 1).1, row_span(i).0);
        }
    }

    /// 需要真实桌面会话：`cargo test tray_menu_live -- --ignored --nocapture`。
    #[test]
    #[ignore]
    fn tray_menu_live() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, IsWindow, PeekMessageW, MSG, PM_REMOVE,
        };
        set_look(ThemeMode::Dark, MaterialPrefs::default());
        for round in 0..3 {
            let start = std::time::Instant::now();
            open_at((-20000, -20000), 1.0, true, false, |_| {});
            let hwnd = MENU.with(|m| m.borrow().as_ref().unwrap().hwnd);
            let key = hwnd as usize;
            assert!(
                MENU.with(|m| m.borrow().as_ref().unwrap().glass),
                "材质没有挂上"
            );
            assert!(first_frame::is_waiting(key), "显示前应先隐去");
            let mut shown = None;
            while start.elapsed().as_millis() < 1500 {
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&msg);
                    }
                }
                if shown.is_none() && !first_frame::is_waiting(key) {
                    let ready = super::super::material::native_ready(key);
                    shown = Some((start.elapsed().as_millis(), ready));
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            println!("round {round}: shown/ready = {shown:?}");
            assert!(shown.is_some());
            close();
            assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        }
        // 合成器绑定在创建它的线程上，测试线程退出时会卡在清理里；直接结束进程
        std::process::exit(0);
    }
}
