//! 在屏幕上选取控件：高亮光标下的控件，按 Ctrl 或回车选中，Esc 取消。
//!
//! 鼠标照常能用，所以菜单可以先点开再选里面的项。

use std::ptr::{null, null_mut};
use std::sync::Once;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, GetDC,
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ReleaseDC, SelectObject, SetBkMode,
    SetTextColor, DT_CALCRECT, DT_END_ELLIPSIS, DT_NOPREFIX, HFONT, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, VK_CONTROL, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::element::{refine, under};
use crate::model::UiTarget;

const LIMIT: Duration = Duration::from_secs(120);
/// 光标不动时隔这么久再看一次：网页要被问过才开始提供控件信息。
const AGAIN: Duration = Duration::from_millis(400);

thread_local! {
    static TIP: std::cell::RefCell<(Vec<u16>, i32)> = const { std::cell::RefCell::new((Vec::new(), 96)) };
}

unsafe fn font(dpi: i32) -> HFONT {
    let face: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    CreateFontW(
        -13 * dpi / 96,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        face.as_ptr(),
    )
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_PAINT {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(h, &mut ps);
        TIP.with(|t| {
            let (text, dpi) = &*t.borrow();
            // 还没有文字时系统也可能要求重画；空文字的指针不能交给 DrawTextW
            if text.is_empty() {
                return;
            }
            let f = font(*dpi);
            let old = SelectObject(dc, f);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00F2_F2F2);
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(h, &mut r);
            let pad = 8 * dpi / 96;
            r = RECT {
                left: r.left + pad,
                top: r.top + pad / 2,
                right: r.right - pad,
                bottom: r.bottom,
            };
            DrawTextW(
                dc,
                text.as_ptr(),
                text.len() as i32,
                &mut r,
                DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(dc, old);
            DeleteObject(f);
        });
        EndPaint(h, &ps);
        return 0;
    }
    DefWindowProcW(h, m, w, l)
}

/// 不抢焦点、鼠标穿透的小窗口，先藏着。
unsafe fn overlay(class: &str) -> HWND {
    let class: Vec<u16> = class.encode_utf16().chain([0]).collect();
    let ex =
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    let module = GetModuleHandleW(null());
    let h = CreateWindowExW(
        ex,
        class.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        module,
        null(),
    );
    SetLayeredWindowAttributes(h, 0, 240, LWA_ALPHA);
    h
}

struct Overlay {
    /// 上下左右四条边。
    edges: [HWND; 4],
    tip: HWND,
}

impl Overlay {
    fn new() -> Self {
        static CLASS: Once = Once::new();
        unsafe {
            CLASS.call_once(|| {
                // 0x00BBGGRR：边框用界面强调色，提示用深灰
                for (name, color) in [
                    ("DctionPickEdge\0", 0x00E0_6E1C),
                    ("DctionPickTip\0", 0x002B_2B2B),
                ] {
                    let name: Vec<u16> = name.encode_utf16().collect();
                    let mut c: WNDCLASSW = std::mem::zeroed();
                    c.lpfnWndProc = if color == 0x002B_2B2B {
                        Some(proc)
                    } else {
                        Some(DefWindowProcW)
                    };
                    c.hInstance = GetModuleHandleW(null());
                    c.lpszClassName = name.as_ptr();
                    c.hbrBackground = CreateSolidBrush(color);
                    RegisterClassW(&c);
                }
            });
            Self {
                edges: std::array::from_fn(|_| overlay("DctionPickEdge")),
                tip: overlay("DctionPickTip"),
            }
        }
    }

    /// 四条边围住这一块，边宽 `b`。
    fn frame(&self, r: &RECT, b: i32) {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        for (e, (x, y, w, h)) in self.edges.iter().zip([
            (r.left - b, r.top - b, w + 2 * b, b),
            (r.left - b, r.bottom, w + 2 * b, b),
            (r.left - b, r.top, b, h),
            (r.right, r.top, b, h),
        ]) {
            let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            unsafe { SetWindowPos(*e, HWND_TOPMOST, x, y, w, h, flags) };
        }
    }

    fn show(&self, r: Option<RECT>, at: (i32, i32), text: &str) {
        unsafe {
            let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            let mon = MonitorFromPoint(POINT { x: at.0, y: at.1 }, MONITOR_DEFAULTTONEAREST);
            let (mut dx, mut dy) = (96u32, 96u32);
            GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let dpi = dx as i32;
            let place = |h, (x, y, w, hh): (i32, i32, i32, i32)| {
                SetWindowPos(h, HWND_TOPMOST, x, y, w, hh, flags);
            };
            match r {
                Some(r) => self.frame(&r, (2 * dpi / 96).max(2)),
                None => {
                    for e in self.edges {
                        ShowWindow(e, SW_HIDE);
                    }
                }
            }
            let text: Vec<u16> = text.encode_utf16().collect();
            let dc = GetDC(self.tip);
            let f = font(dpi);
            let old = SelectObject(dc, f);
            let mut s: RECT = std::mem::zeroed();
            DrawTextW(
                dc,
                text.as_ptr(),
                text.len() as i32,
                &mut s,
                DT_CALCRECT | DT_NOPREFIX,
            );
            SelectObject(dc, old);
            DeleteObject(f);
            ReleaseDC(self.tip, dc);
            let pad = 8 * dpi / 96;
            let (w, h) = ((s.right + pad * 2).min(420 * dpi / 96), s.bottom + pad);
            let mut m: MONITORINFO = std::mem::zeroed();
            m.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(mon, &mut m);
            // 放在光标右下方，靠边时换到另一侧
            let gap = 22 * dpi / 96;
            let x = if at.0 + gap + w > m.rcWork.right {
                at.0 - gap - w
            } else {
                at.0 + gap
            };
            let y = if at.1 + gap + h > m.rcWork.bottom {
                at.1 - gap - h
            } else {
                at.1 + gap
            };
            let changed = TIP.with(|t| {
                let new = (text, dpi);
                let changed = *t.borrow() != new;
                *t.borrow_mut() = new;
                changed
            });
            place(self.tip, (x, y, w, h));
            if changed {
                InvalidateRect(self.tip, null(), 1);
            }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        for h in self.edges.into_iter().chain([self.tip]) {
            unsafe { DestroyWindow(h) };
        }
    }
}

/// 选取是怎么结束的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked {
    Got(Box<UiTarget>),
    Cancelled,
    /// 太久没有选
    Late,
}

/// 提示条上的几行字：是什么、在哪个窗口、怎么操作。
fn describe(hit: Option<&UiTarget>, refused: bool, zh: bool) -> String {
    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let keys = crate::ui::tr(
        zh,
        "按 Ctrl 或回车选中，Esc 取消",
        "Ctrl or Enter to pick, Esc to cancel",
    );
    let Some(t) = hit else {
        let why = match refused {
            true => crate::ui::tr(
                zh,
                "没选上：这里没有能选的东西，移开一点再按",
                "Not picked: nothing here. Move a little and try again",
            ),
            false => crate::ui::tr(zh, "这里不能选", "Nothing to pick here"),
        };
        return format!("{why}\n{keys}");
    };
    let mut s = clean(&t.label(zh));
    if t.nth > 0 {
        s += &match zh {
            true => format!("（同名的第 {} 个）", t.nth + 1),
            false => format!(" (match {})", t.nth + 1),
        };
    }
    let place = [clean(&t.app), clean(&t.title)];
    let place: Vec<&str> = place
        .iter()
        .map(String::as_str)
        .filter(|p| !p.is_empty())
        .collect();
    if !place.is_empty() {
        s += &format!(
            "\n{}{}",
            crate::ui::tr(zh, "所在窗口：", "In: "),
            place.join(" · ")
        );
    }
    format!("{s}\n{keys}")
}

/// 一直等到用户选好或取消。`clicking` 为真时认能按的那一层。
pub fn run(clicking: bool, zh: bool) -> Picked {
    // 低位表示上次查过之后按下过：别的程序模拟的按键常常一闪而过
    let look = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) };
    let shown = Overlay::new();
    let hot = |id: i32, vk: u16| unsafe { RegisterHotKey(null_mut(), id, 0, vk as u32) != 0 };
    let (esc, enter) = (hot(1, VK_ESCAPE), hot(2, VK_RETURN));
    let end = Instant::now() + LIMIT;
    // 一开始就按着的 Ctrl 不算
    let mut ready = look(VK_CONTROL) >= 0;
    look(VK_ESCAPE);
    let mut last: Option<((i32, i32), Instant)> = None;
    let mut found: Option<UiTarget> = None;
    let mut refused = false;
    let out = loop {
        if Instant::now() > end {
            break Picked::Late;
        }
        let mut keys = [false; 2];
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if m.message == WM_HOTKEY {
                    keys[usize::from(m.wParam == 2)] = true;
                }
                DispatchMessageW(&m);
            }
        }
        if keys[0] || !esc && look(VK_ESCAPE) != 0 {
            break Picked::Cancelled;
        }
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        let at = (p.x, p.y);
        let ctrl = look(VK_CONTROL);
        let moved = last.is_none_or(|(old, _)| old != at);
        if moved || last.is_some_and(|(_, t)| t.elapsed() > AGAIN) {
            refused &= !moved;
            let hit = under(at, clicking);
            let text = describe(hit.as_ref().map(|h| &h.0), refused, zh);
            shown.show(hit.as_ref().map(|h| h.1), at, &text);
            found = hit.map(|h| h.0);
            last = Some((at, Instant::now()));
        }
        if keys[1] || ready && ctrl != 0 {
            match found.take() {
                Some(t) => {
                    // 先收起提示，免得挡着要看的画面
                    drop(shown);
                    break Picked::Got(Box::new(refine(t, at, clicking)));
                }
                // 说清楚为什么没选上，接着选
                None => {
                    refused = true;
                    ready = false;
                    shown.show(None, at, &describe(None, true, zh));
                }
            }
        }
        ready |= ctrl >= 0;
        std::thread::sleep(Duration::from_millis(20));
    };
    for (id, on) in [(1, esc), (2, enter)] {
        if on {
            unsafe { UnregisterHotKey(null_mut(), id) };
        }
    }
    out
}

/// 把这些位置框出来给人看一会儿，提示条放在第 `main` 个旁边。
pub fn flash(all: &[RECT], main: usize, text: &str) {
    let Some(r) = all.get(main) else { return };
    let shown = Overlay::new();
    shown.show(Some(*r), (r.left, r.bottom), text);
    let others: Vec<Overlay> = all
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != main)
        .take(12)
        .map(|(_, r)| {
            let o = Overlay::new();
            o.frame(r, 1);
            o
        })
        .collect();
    let end = Instant::now() + Duration::from_millis(2_500);
    while Instant::now() < end {
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(others);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 窗口一建好就可能要重画，那时还没有文字。以前会让整个程序崩溃。
    #[test]
    fn painting_before_there_is_text_is_harmless() {
        let o = Overlay::new();
        TIP.with(|t| t.borrow_mut().0 = Vec::new());
        unsafe { SendMessageW(o.tip, WM_PAINT, 0, 0) };
    }

    #[test]
    fn the_tip_says_what_and_where() {
        let t = UiTarget {
            app: "a.exe".into(),
            title: "窗口\n甲".into(),
            name: "下载".into(),
            nth: 1,
            by: crate::model::FindBy::Control,
            ..Default::default()
        };
        let s = describe(Some(&t), false, true);
        assert!(
            s.contains("下载") && s.contains("第 2 个") && s.contains("a.exe · 窗口 甲"),
            "{s}"
        );
        assert_eq!(s.lines().count(), 3);
        assert!(describe(None, true, true).starts_with("没选上"));
    }

    /// 把提示条画出来存成图片，供人看。
    #[test]
    #[ignore = "会在屏幕上闪一下"]
    fn live_tip_picture() {
        use windows_sys::Win32::Graphics::Gdi::*;
        use windows_sys::Win32::Storage::Xps::PrintWindow;
        let o = Overlay::new();
        let r = RECT {
            left: 100,
            top: 100,
            right: 220,
            bottom: 132,
        };
        o.show(Some(r), (160, 120), "“下载”按钮\n按 Ctrl 选中，Esc 取消");
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
            let mut t: RECT = std::mem::zeroed();
            GetWindowRect(o.tip, &mut t);
            let (w, h) = (t.right - t.left, t.bottom - t.top);
            let screen = GetDC(null_mut());
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            SelectObject(dc, bmp);
            assert_ne!(PrintWindow(o.tip, dc, 0), 0);
            let mut img = image::RgbImage::new(w as u32, h as u32);
            for (x, y, p) in img.enumerate_pixels_mut() {
                let c = GetPixel(dc, x as i32, y as i32);
                *p = image::Rgb([c as u8, (c >> 8) as u8, (c >> 16) as u8]);
            }
            img.save(std::env::var("DCTION_SHOT").unwrap()).unwrap();
            DeleteDC(dc);
            DeleteObject(bmp);
            ReleaseDC(null_mut(), screen);
        }
    }
}
