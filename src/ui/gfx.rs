//! 绘制层：Direct2D 画进一张内存位图，文字由 DirectWrite 排版。
//!
//! 与 Din 同一思路：全程软件渲染，不创建 D3D 设备，也不把字体文件读进进程；
//! 位图是预乘 BGRA，窗口再决定用 `UpdateLayeredWindow` 还是 `BitBlt` 上屏。
//! 坐标统一为逻辑像素（DIP），`px()` 负责对齐到物理像素。

use std::collections::HashMap;
use std::rc::Rc;

use ecolor::Color32;
use emath::{pos2, vec2, Pos2, Rect};
use windows::core::{w, Result, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{BOOL, HANDLE, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};

use super::icons::{outline, Icon};
use super::material::SurfaceRole;

const FAMILY: PCWSTR = w!("Microsoft YaHei UI");
/// 排版缓存的条数上限；超过就清空重来。
const MAX_LAYOUTS: usize = 400;
/// 超过这么长的文字只留最近几份排版，免得编辑大段文字时每敲一下都多存一份。
const LONG_TEXT: usize = 2000;

/// 32 位自顶向下位图及其内存 DC。
struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Dib {
    fn new(w: i32, h: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bmp =
                match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0) {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = DeleteDC(dc);
                        return Err(e);
                    }
                };
            let old = SelectObject(dc, bmp);
            Ok(Self {
                dc,
                bmp,
                old,
                bits: bits.cast(),
                w,
                h,
            })
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// 文字样式。`strong` 只在 16 以上才真正加粗：小字号的中文粗体笔画会挤成一团。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Font {
    pub size: f32,
    pub strong: bool,
}

pub const fn font(size: f32) -> Font {
    Font {
        size,
        strong: false,
    }
}
pub const fn strong(size: f32) -> Font {
    Font { size, strong: true }
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    text: String,
    size: u16,
    bold: bool,
    width: u32,
    wrap: bool,
}

/// 排好版的文字。
pub struct Text {
    pub text: String,
    layout: IDWriteTextLayout,
    pub w: f32,
    pub h: f32,
    /// 单行放不下，末尾已用省略号截断。
    pub elided: bool,
}

/// 一段文字在排版里占的矩形，相对排版左上角。
fn hit_rect(m: &DWRITE_HIT_TEST_METRICS) -> Rect {
    Rect::from_min_size(pos2(m.left, m.top), vec2(m.width, m.height))
}

/// 下标一律是 UTF-16 单位。
impl Text {
    /// 光标在 `at` 之前时的位置：顶端与行高。
    pub fn caret(&self, at: usize) -> (Pos2, f32) {
        let (mut x, mut y) = (0.0, 0.0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = self
                .layout
                .HitTestTextPosition(at as u32, false, &mut x, &mut y, &mut m);
        }
        (pos2(x, y), m.height)
    }

    /// 离 `p` 最近的光标位置。
    pub fn hit(&self, p: Pos2) -> usize {
        let mut trailing = BOOL(0);
        let mut inside = BOOL(0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = self
                .layout
                .HitTestPoint(p.x, p.y, &mut trailing, &mut inside, &mut m);
        }
        (m.textPosition + if trailing.as_bool() { m.length } else { 0 }) as usize
    }

    /// 选区 `a..b` 覆盖的矩形，每行一个。
    pub fn range(&self, a: usize, b: usize) -> Vec<Rect> {
        let mut n = 0;
        let (at, len) = (a as u32, (b - a) as u32);
        unsafe {
            let _ = self.layout.HitTestTextRange(at, len, 0.0, 0.0, None, &mut n);
            let mut v = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
            let _ = self
                .layout
                .HitTestTextRange(at, len, 0.0, 0.0, Some(&mut v), &mut n);
            v.iter().map(hit_rect).collect()
        }
    }
}

/// 单独画在一张位图里的浮层，由窗口放进自己的小窗。
struct Pane {
    dib: Dib,
    /// 左上角在整个画面里的位置，物理像素。
    at: (i32, i32),
    /// 自己的圆角（dip），玻璃照它裁。
    radius: f32,
    role: SurfaceRole,
    /// 底色占的矩形与圆角。
    face: (Rect, f32),
}

pub struct PaneView {
    pub dc: HDC,
    pub at: (i32, i32),
    pub size: (i32, i32),
    pub radius: f32,
    pub role: SurfaceRole,
}

pub struct Gfx {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    dib: Option<Dib>,
    /// 这一帧的浮层，从下到上。
    panes: Vec<Pane>,
    /// 正画着的浮层，最里面的在最后；空的时候画在主画面上。
    open: Vec<usize>,
    /// 换画布时遇到的错误，`end` 时报告。
    lost: Option<windows::core::Error>,
    pub scale: f32,
    /// 之后画的东西整体淡到几成。
    pub fade: f32,
    formats: HashMap<(u16, bool, bool), IDWriteTextFormat>,
    layouts: HashMap<Key, Rc<Text>>,
    icons: HashMap<Icon, ID2D1PathGeometry>,
    /// 应用标志，按物理像素边长。
    marks: HashMap<u32, ID2D1Bitmap>,
}

fn color(c: Color32) -> D2D1_COLOR_F {
    // Color32 是预乘的，Direct2D 画刷要直通色
    let a = c.a() as f32;
    let f = |v: u8| if a > 0.0 { (v as f32 / a).min(1.0) } else { 0.0 };
    D2D1_COLOR_F {
        r: f(c.r()),
        g: f(c.g()),
        b: f(c.b()),
        a: a / 255.0,
    }
}

fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.min.x,
        top: r.min.y,
        right: r.max.x,
        bottom: r.max.y,
    }
}

fn point(p: Pos2) -> D2D_POINT_2F {
    D2D_POINT_2F { x: p.x, y: p.y }
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let rt = d2d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            })?;
            let brush = rt.CreateSolidColorBrush(&color(Color32::WHITE), None)?;
            // 半透明底上不能用 ClearType：彩边会写坏 Alpha
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let params = dwrite.CreateCustomRenderingParams(
                1.8,
                0.35,
                0.0,
                DWRITE_PIXEL_GEOMETRY_FLAT,
                DWRITE_RENDERING_MODE_NATURAL,
            )?;
            rt.SetTextRenderingParams(&params);
            let round = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 1.0,
                    ..Default::default()
                },
                None,
            )?;
            Ok(Self {
                d2d,
                dwrite,
                rt,
                brush,
                round,
                dib: None,
                panes: Vec::new(),
                open: Vec::new(),
                lost: None,
                scale: 1.0,
                fade: 1.0,
                formats: HashMap::new(),
                layouts: HashMap::new(),
                icons: HashMap::new(),
                marks: HashMap::new(),
            })
        }
    }

    /// 开始画一帧：位图清为全透明。
    pub fn begin(&mut self, w: i32, h: i32, scale: f32) -> Result<()> {
        if self.scale != scale {
            self.scale = scale;
            self.formats.clear();
            self.layouts.clear();
        }
        if self.dib.as_ref().map(|d| (d.w, d.h)) != Some((w, h)) {
            self.dib = None;
            self.dib = Some(Dib::new(w, h)?);
        }
        self.panes.clear();
        self.open.clear();
        self.lost = None;
        self.bind()?;
        unsafe { self.rt.Clear(Some(&color(Color32::TRANSPARENT))) };
        Ok(())
    }

    pub fn end(&mut self) -> Result<()> {
        unsafe { self.rt.EndDraw(None, None) }?;
        self.lost.take().map_or(Ok(()), Err)
    }

    /// 接着往当前的画布上画，原有内容保留。
    fn bind(&self) -> Result<()> {
        let dib = match self.open.last() {
            Some(&i) => &self.panes[i].dib,
            None => match &self.dib {
                Some(d) => d,
                None => return Ok(()),
            },
        };
        let all = RECT {
            left: 0,
            top: 0,
            right: dib.w,
            bottom: dib.h,
        };
        unsafe {
            self.rt.BindDC(dib.dc, &all)?;
            self.rt.SetDpi(96.0 * self.scale, 96.0 * self.scale);
            self.rt.BeginDraw();
            self.rt.SetTransform(&self.shift(1.0, 0.0, 0.0));
        }
        Ok(())
    }

    /// 坐标一律相对整个画面；画浮层时整体挪到它的左上角。
    fn shift(&self, s: f32, x: f32, y: f32) -> Matrix3x2 {
        let at = self.open.last().map_or((0, 0), |&i| self.panes[i].at);
        Matrix3x2 {
            M11: s,
            M12: 0.0,
            M21: 0.0,
            M22: s,
            M31: x - at.0 as f32 / self.scale,
            M32: y - at.1 as f32 / self.scale,
        }
    }

    /// 换一张画布。
    fn turn(&mut self, f: impl FnOnce(&mut Vec<usize>)) {
        let done = unsafe { self.rt.EndDraw(None, None) };
        f(&mut self.open);
        if let Err(e) = done.and_then(|()| self.bind()) {
            self.lost.get_or_insert(e);
        }
    }

    /// 之后的内容画进 `r` 这块浮层，直到 `close_pane`。`rim` 是四周留给玻璃描边的宽度。
    /// 有裁剪区时不能换画布，由调用方保证没有。
    pub fn open_pane(&mut self, r: Rect, radius: f32, rim: f32, role: SurfaceRole) -> bool {
        let px = |v: f32| (v * self.scale).round() as i32;
        let at = (px(r.min.x), px(r.min.y));
        let (w, h) = (px(r.max.x) - at.0, px(r.max.y) - at.1);
        if w <= 0 || h <= 0 {
            return false;
        }
        let Ok(dib) = Dib::new(w, h) else {
            return false;
        };
        let face = (self.snap(r).shrink(rim), (radius - rim).max(0.0));
        let i = self.panes.len();
        self.panes.push(Pane {
            dib,
            at,
            radius,
            role,
            face,
        });
        self.turn(|open| open.push(i));
        true
    }

    pub fn close_pane(&mut self) {
        self.turn(|open| {
            open.pop();
        });
    }

    /// 已经画好的浮层一起压暗：新开的对话框要盖过它们。
    pub fn dim_panes(&mut self, c: Color32) {
        for i in 0..self.panes.len() {
            if self.open.contains(&i) {
                continue;
            }
            self.turn(|open| open.push(i));
            let (r, radius) = self.panes[i].face;
            self.fill_exact(r, radius, c);
            self.close_pane();
        }
    }

    /// 这一帧的浮层，从下到上。只能在 `end` 之后访问。
    pub fn panes(&self) -> impl Iterator<Item = PaneView> + '_ {
        self.panes.iter().map(|p| PaneView {
            dc: p.dib.dc,
            at: p.at,
            size: (p.dib.w, p.dib.h),
            radius: p.radius,
            role: p.role,
        })
    }

    #[cfg(test)]
    pub fn pane_pixels(&self, i: usize) -> &[[u8; 4]] {
        let d = &self.panes[i].dib;
        unsafe { std::slice::from_raw_parts(d.bits.cast(), (d.w * d.h) as usize) }
    }

    /// 位图所在的 DC 与尺寸。
    pub fn surface(&self) -> Option<(HDC, i32, i32)> {
        self.dib.as_ref().map(|d| (d.dc, d.w, d.h))
    }

    /// 预乘 BGRA 像素。只能在 `end` 之后访问。
    pub fn pixels(&mut self) -> &mut [[u8; 4]] {
        match &self.dib {
            Some(d) => unsafe {
                std::slice::from_raw_parts_mut(d.bits.cast(), (d.w * d.h) as usize)
            },
            None => &mut [],
        }
    }

    /// 把四角切成圆角（分层窗口没有系统圆角）。`radius` 为物理像素。
    pub fn round_corners(&mut self, radius: f32) {
        let Some((_, w, h)) = self.surface() else {
            return;
        };
        let n = (radius.ceil() as i32).min(w / 2).min(h / 2);
        let px = self.pixels();
        for y in 0..n {
            for x in 0..n {
                let d = (radius - x as f32 - 0.5).hypot(radius - y as f32 - 0.5) - radius;
                let k = (0.5 - d).clamp(0.0, 1.0);
                if k >= 1.0 {
                    continue;
                }
                for (cx, cy) in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                    for v in &mut px[(cy * w + cx) as usize] {
                        *v = (*v as f32 * k).round() as u8;
                    }
                }
            }
        }
    }

    /// 对齐到物理像素。
    pub fn px(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }

    fn snap(&self, r: Rect) -> Rect {
        Rect::from_min_max(
            pos2(self.px(r.min.x), self.px(r.min.y)),
            pos2(self.px(r.max.x), self.px(r.max.y)),
        )
    }

    fn set(&self, c: Color32) -> bool {
        if c.a() == 0 {
            return false;
        }
        let mut c = color(c);
        c.a *= self.fade;
        unsafe { self.brush.SetColor(&c) };
        true
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Color32) {
        self.fill_exact(self.snap(r), radius, c);
    }

    /// 不对齐像素，用于正在移动的形状。
    pub fn fill_exact(&self, r: Rect, radius: f32, c: Color32) {
        if !self.set(c) || r.width() <= 0.0 || r.height() <= 0.0 {
            return;
        }
        unsafe {
            if radius <= 0.0 {
                self.rt.FillRectangle(&rect(r), &self.brush);
            } else {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: rect(r),
                        radiusX: radius,
                        radiusY: radius,
                    },
                    &self.brush,
                );
            }
        }
    }

    /// 描边画在矩形内侧，`width` 为 1 时恰好一个物理像素起。
    pub fn stroke(&self, r: Rect, radius: f32, width: f32, c: Color32) {
        if !self.set(c) {
            return;
        }
        let w = ((width * self.scale).round().max(1.0)) / self.scale;
        let r = self.snap(r).shrink(w / 2.0);
        let radius = (radius - w / 2.0).max(0.0);
        unsafe {
            self.rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect(r),
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
                w,
                None,
            );
        }
    }

    pub fn circle(&self, c: Pos2, r: f32, col: Color32) {
        if !self.set(col) {
            return;
        }
        unsafe {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: point(c),
                    radiusX: r,
                    radiusY: r,
                },
                &self.brush,
            );
        }
    }

    pub fn ring(&self, c: Pos2, r: f32, width: f32, col: Color32) {
        if !self.set(col) {
            return;
        }
        unsafe {
            self.rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: point(c),
                    radiusX: r,
                    radiusY: r,
                },
                &self.brush,
                width,
                None,
            );
        }
    }

    /// 一个物理像素高的横线。
    pub fn hline(&self, x0: f32, x1: f32, y: f32, c: Color32) {
        let y = self.px(y);
        let h = self.scale.round().max(1.0) / self.scale;
        self.fill_exact(
            Rect::from_min_max(pos2(self.px(x0), y), pos2(self.px(x1), y + h)),
            0.0,
            c,
        );
    }

    pub fn push_clip(&self, r: Rect) {
        unsafe {
            self.rt
                .PushAxisAlignedClip(&rect(self.snap(r)), D2D1_ANTIALIAS_MODE_ALIASED)
        };
    }
    pub fn pop_clip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    /// 预乘 BGRA 像素做成可以画的位图，`n` 见方。
    pub fn bitmap(&self, n: u32, px: &[u8]) -> Option<ID2D1Bitmap> {
        if n == 0 || px.len() < (n * n * 4) as usize {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U {
            width: n,
            height: n,
        };
        unsafe { self.rt.CreateBitmap(size, Some(px.as_ptr().cast()), n * 4, &props) }.ok()
    }

    /// 左上角对齐到物理像素，原尺寸的位图不会糊。
    pub fn image(&self, b: &ID2D1Bitmap, center: Pos2, size: f32) {
        let r = Rect::from_min_size(
            pos2(self.px(center.x - size / 2.0), self.px(center.y - size / 2.0)),
            vec2(size, size),
        );
        unsafe {
            self.rt.DrawBitmap(
                b,
                Some(&rect(r)),
                self.fade,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            )
        };
    }

    /// 应用标志，按实际像素取图。
    pub fn mark(&mut self, center: Pos2, size: f32) {
        let n = (size * self.scale).round().max(1.0) as u32;
        if !self.marks.contains_key(&n) {
            let Some(b) = self.bitmap(n, &super::mark::bgra(n)) else {
                return;
            };
            self.marks.insert(n, b);
        }
        self.image(&self.marks[&n], center, size);
    }

    fn icon_geometry(&mut self, icon: Icon) -> Option<ID2D1PathGeometry> {
        if let Some(g) = self.icons.get(&icon) {
            return Some(g.clone());
        }
        let g = unsafe {
            let g = self.d2d.CreatePathGeometry().ok()?;
            let sink = g.Open().ok()?;
            for sub in outline(icon).iter() {
                sink.BeginFigure(point(sub.points[0]), D2D1_FIGURE_BEGIN_HOLLOW);
                for p in &sub.points[1..] {
                    sink.AddLine(point(*p));
                }
                sink.EndFigure(if sub.closed {
                    D2D1_FIGURE_END_CLOSED
                } else {
                    D2D1_FIGURE_END_OPEN
                });
            }
            sink.Close().ok()?;
            g
        };
        self.icons.insert(icon, g.clone());
        Some(g)
    }

    /// 以 `center` 为中心、`size` 见方的线性图标。
    pub fn icon(&mut self, icon: Icon, center: Pos2, size: f32, c: Color32) {
        if !self.set(c) {
            return;
        }
        let Some(g) = self.icon_geometry(icon) else {
            return;
        };
        let s = size / 24.0;
        let (x, y) = (self.px(center.x - size / 2.0), self.px(center.y - size / 2.0));
        let width = (size * 0.082).clamp(1.2, 2.4) / s;
        unsafe {
            self.rt.SetTransform(&self.shift(s, x, y));
            self.rt.DrawGeometry(&g, &self.brush, width, &self.round);
            self.rt.SetTransform(&self.shift(1.0, 0.0, 0.0));
        }
    }

    fn format(&mut self, size: u16, bold: bool, wrap: bool) -> Result<IDWriteTextFormat> {
        if let Some(f) = self.formats.get(&(size, bold, wrap)) {
            return Ok(f.clone());
        }
        let f = unsafe {
            let f = self.dwrite.CreateTextFormat(
                FAMILY,
                None,
                if bold {
                    DWRITE_FONT_WEIGHT_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                },
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size as f32 / self.scale,
                w!("zh-CN"),
            )?;
            if wrap {
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            } else {
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let sign = self.dwrite.CreateEllipsisTrimmingSign(&f)?;
                f.SetTrimming(
                    &DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    },
                    &sign,
                )?;
            }
            f
        };
        self.formats.insert((size, bold, wrap), f.clone());
        Ok(f)
    }

    /// 排版。`wrap` 时按 `width` 折行，否则单行并在超宽时截断。
    pub fn layout(&mut self, text: &str, f: Font, width: f32, wrap: bool) -> Option<Rc<Text>> {
        // 字号取整到物理像素，横竖笔画才能落在像素网格上
        let size = (f.size * self.scale).round().max(9.0) as u16;
        let key = Key {
            text: text.to_owned(),
            size,
            bold: f.strong && f.size >= 16.0,
            width: width.max(1.0).to_bits(),
            wrap,
        };
        if let Some(t) = self.layouts.get(&key) {
            return Some(t.clone());
        }
        let format = self.format(size, key.bold, wrap).ok()?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        let t = unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&wide, &format, width.max(1.0), 10_000.0)
                .ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).ok()?;
            Rc::new(Text {
                text: text.to_owned(),
                w: m.widthIncludingTrailingWhitespace.min(width.max(1.0)),
                h: m.height,
                elided: !wrap && m.width >= width - 0.5,
                layout,
            })
        };
        if self.layouts.len() >= MAX_LAYOUTS {
            self.layouts.clear();
        }
        if text.len() > LONG_TEXT && self.layouts.keys().filter(|k| k.text.len() > LONG_TEXT).count() >= 8 {
            self.layouts.retain(|k, _| k.text.len() <= LONG_TEXT);
        }
        self.layouts.insert(key, t.clone());
        Some(t)
    }

    pub fn text_width(&mut self, text: &str, f: Font) -> f32 {
        self.layout(text, f, 10_000.0, false).map_or(0.0, |t| t.w)
    }

    pub fn draw(&self, t: &Text, at: Pos2, c: Color32) {
        if !self.set(c) {
            return;
        }
        unsafe {
            self.rt.DrawTextLayout(
                point(pos2(self.px(at.x), self.px(at.y))),
                &t.layout,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }
}
