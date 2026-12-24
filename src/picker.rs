//! 在屏幕上选取控件：高亮光标下的控件，按 Ctrl 选中，Esc 取消。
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
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, VK_CONTROL, VK_ESCAPE,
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
                Some(r) => {
                    let b = (2 * dpi / 96).max(2);
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    place(self.edges[0], (r.left - b, r.top - b, w + 2 * b, b));
                    place(self.edges[1], (r.left - b, r.bottom, w + 2 * b, b));
                    place(self.edges[2], (r.left - b, r.top, b, h));
                    place(self.edges[3], (r.right, r.top, b, h));
                }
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

/// 一直等到用户选好或取消。`clicking` 为真时认能按的那一层。
pub fn run(clicking: bool, zh: bool) -> Option<UiTarget> {
    let held = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) < 0 };
    let shown = Overlay::new();
    let esc = unsafe { RegisterHotKey(null_mut(), 1, 0, VK_ESCAPE as u32) != 0 };
    let end = Instant::now() + LIMIT;
    // 一开始就按着的 Ctrl 不算
    let mut ready = !held(VK_CONTROL);
    let mut last: Option<((i32, i32), Instant)> = None;
    let mut found: Option<UiTarget> = None;
    let out = 'pick: loop {
        if Instant::now() > end {
            break None;
        }
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if m.message == WM_HOTKEY {
                    break 'pick None;
                }
                DispatchMessageW(&m);
            }
        }
        if !esc && held(VK_ESCAPE) {
            break None;
        }
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        let at = (p.x, p.y);
        let down = held(VK_CONTROL);
        if last.is_none_or(|(old, t)| old != at || t.elapsed() > AGAIN) {
            let hit = under(at, clicking);
            let keys = crate::ui::tr(zh, "按 Ctrl 选中，Esc 取消", "Ctrl to pick, Esc to cancel");
            let what = match &hit {
                Some((t, _)) => t.label(zh),
                None => crate::ui::tr(zh, "这里不能选", "Nothing to pick here").to_owned(),
            };
            shown.show(hit.as_ref().map(|h| h.1), at, &format!("{what}\n{keys}"));
            found = hit.map(|h| h.0);
            last = Some((at, Instant::now()));
        }
        if down && ready && found.is_some() {
            // 先收起提示，免得挡着要看的画面
            drop(shown);
            break found.map(|t| refine(t, at, clicking));
        }
        ready |= !down;
        std::thread::sleep(Duration::from_millis(20));
    };
    if esc {
        unsafe { UnregisterHotKey(null_mut(), 1) };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
