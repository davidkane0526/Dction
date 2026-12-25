//! 拖动时跟着鼠标走的条目：样子就是列表里的那一条，只是半透明。
//!
//! 按下时把那一块画面抄下来，拖起来以后放进一个不接收鼠标的分层小窗，能越出主窗口。

use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use ecolor::Color32;
use emath::{Pos2, Rect};
use windows_sys::Win32::Foundation::{HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::gfx::Gfx;

/// 整体的不透明度，落点线要能透出来。
const ALPHA: u8 = 190;

/// 抄下来的一块画面，预乘 BGRA。
pub struct Lift {
    px: Vec<[u8; 4]>,
    w: i32,
    h: i32,
    /// 按下的地方离左上角多远，物理像素。
    hot: (i32, i32),
}

impl Lift {
    /// 从刚画好的一帧里抄 `r`；材质透着的地方垫上 `under`，四角切圆。
    pub fn copy(g: &mut Gfx, r: Rect, from: Pos2, under: Color32, radius: f32) -> Option<Self> {
        let (_, gw, gh) = g.surface()?;
        let s = g.scale;
        let px = |v: f32| (v * s).round() as i32;
        let (x0, y0) = (px(r.min.x).max(0), px(r.min.y).max(0));
        let (w, h) = (px(r.max.x).min(gw) - x0, px(r.max.y).min(gh) - y0);
        if w <= 0 || h <= 0 {
            return None;
        }
        let all = g.pixels();
        let u = [under.b(), under.g(), under.r(), under.a()];
        let radius = radius * s;
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let p = all[((y0 + y) * gw + x0 + x) as usize];
                let through = 255 - p[3] as u32;
                // 离最近的圆角中心有多远
                let gap = |v: i32, n: i32| {
                    (radius - v as f32 - 0.5)
                        .max(v as f32 + 0.5 - (n as f32 - radius))
                        .max(0.0)
                };
                let k = (radius - gap(x, w).hypot(gap(y, h)) + 0.5).clamp(0.0, 1.0);
                out.push(std::array::from_fn(|i| {
                    ((p[i] as u32 + (u[i] as u32 * through + 127) / 255).min(255) as f32 * k)
                        .round() as u8
                }));
            }
        }
        let hot = (px(from.x) - x0, px(from.y) - y0);
        Some(Self { px: out, w, h, hot })
    }
}

#[cfg(test)]
impl Lift {
    /// 合成到 `w` 宽的画面上，鼠标在 `at`；只用来看样子。
    pub fn show_on(&self, all: &mut [[u8; 4]], w: i32, at: (i32, i32)) {
        for y in 0..self.h {
            for x in 0..self.w {
                let (tx, ty) = (at.0 - self.hot.0 + x, at.1 - self.hot.1 + y);
                let Some(to) = (0..w)
                    .contains(&tx)
                    .then(|| all.get_mut((ty * w + tx) as usize))
                    .flatten()
                else {
                    continue;
                };
                let p = self.px[(y * self.w + x) as usize].map(|v| v as u32 * ALPHA as u32 / 255);
                *to = std::array::from_fn(|i| {
                    (p[i] + to[i] as u32 * (255 - p[3]) / 255).min(255) as u8
                });
            }
        }
    }
}

#[derive(Default)]
pub struct Ghost {
    hwnd: Option<HWND>,
    hot: (i32, i32),
}

fn class_name() -> *const u16 {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| {
        let name: Vec<u16> = "DctionDragCard\0".encode_utf16().collect();
        unsafe {
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(DefWindowProcW);
            wc.hInstance = GetModuleHandleW(null());
            wc.lpszClassName = name.as_ptr();
            RegisterClassW(&wc);
        }
        name
    })
    .as_ptr()
}

impl Ghost {
    /// 拖着东西时显示它，`None` 收起。
    pub fn set(&mut self, lift: Option<&Lift>) {
        match lift {
            None => self.close(),
            Some(l) if self.hwnd.is_none() => self.open(l),
            // 拖动途中只移动窗口
            Some(_) => {}
        }
    }

    fn open(&mut self, l: &Lift) {
        self.hot = l.hot;
        let at = self.place();
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                class_name(),
                null(),
                WS_POPUP,
                at.x,
                at.y,
                l.w,
                l.h,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            self.hwnd = Some(hwnd);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = l.w;
            info.bmiHeader.biHeight = -l.h;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !bmp.is_null() {
                std::ptr::copy_nonoverlapping(l.px.as_ptr(), bits.cast(), l.px.len());
                let old = SelectObject(dc, bmp);
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: ALPHA,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let (size, origin) = (SIZE { cx: l.w, cy: l.h }, POINT { x: 0, y: 0 });
                UpdateLayeredWindow(
                    hwnd,
                    null_mut(),
                    &at,
                    &size,
                    dc,
                    &origin,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
                SelectObject(dc, old);
                DeleteObject(bmp);
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            DeleteDC(dc);
        }
    }

    fn place(&self) -> POINT {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        POINT {
            x: p.x - self.hot.0,
            y: p.y - self.hot.1,
        }
    }

    /// 鼠标动了，不等下一帧。
    pub fn follow(&self) {
        let Some(h) = self.hwnd else { return };
        let p = self.place();
        let how = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        unsafe { SetWindowPos(h, null_mut(), p.x, p.y, 0, 0, how) };
    }

    pub fn close(&mut self) {
        if let Some(h) = self.hwnd.take() {
            unsafe { DestroyWindow(h) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emath::{pos2, vec2};

    #[test]
    fn the_copy_looks_like_the_original() {
        let mut g = Gfx::new().unwrap();
        g.begin(60, 40, 1.0).unwrap();
        g.fill(
            Rect::from_min_size(pos2(10.0, 10.0), vec2(20.0, 20.0)),
            0.0,
            Color32::RED,
        );
        g.end().unwrap();
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(40.0, 20.0));
        let l = Lift::copy(&mut g, r, pos2(15.0, 12.0), Color32::WHITE, 4.0).unwrap();
        assert_eq!((l.w, l.h, l.hot), (40, 20, (5, 2)));
        let at = |x: usize, y: usize| l.px[y * 40 + x];
        assert_eq!(at(10, 10), [0, 0, 255, 255]);
        assert_eq!(at(30, 10), [255; 4], "透着的地方垫了底");
        assert_eq!(at(0, 0)[3], 0, "圆角");
        assert_eq!((at(0, 10)[3], at(20, 0)[3]), (255, 255));
        let gone = Rect::from_min_size(pos2(100.0, 0.0), vec2(5.0, 5.0));
        assert!(Lift::copy(&mut g, gone, pos2(0.0, 0.0), Color32::WHITE, 4.0).is_none());
    }

    #[test]
    fn it_opens_once_and_goes_away() {
        let l = Lift {
            px: vec![[0; 4]; 40],
            w: 10,
            h: 4,
            hot: (3, 2),
        };
        let mut g = Ghost::default();
        g.set(Some(&l));
        let first = g.hwnd.unwrap();
        g.follow();
        g.set(Some(&l));
        assert_eq!(g.hwnd, Some(first), "拖动途中不重建");
        unsafe {
            let style = GetWindowLongPtrW(first, GWL_EXSTYLE) as u32;
            assert!(style & WS_EX_TRANSPARENT != 0, "不能挡住落点");
            g.set(None);
            assert_eq!(IsWindow(first), 0);
        }
    }
}
