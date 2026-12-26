//! 应用图标：标题栏、关于、任务栏和托盘共用。
//!
//! 与 `installer/dction.ico` 是同一套图。小尺寸是逐个对齐像素画的，有原尺寸就直接用，
//! 没有时从大一号的缩小。

use std::sync::OnceLock;

use image::{imageops, RgbaImage};

/// `mark.png` 里从左到右各图的边长，都靠上放。
const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 128];

/// `n` 见方的图标，预乘 Alpha。
fn draw(n: u32) -> RgbaImage {
    static SHEET: OnceLock<RgbaImage> = OnceLock::new();
    let sheet = SHEET.get_or_init(|| {
        let mut sheet = image::load_from_memory(include_bytes!("mark.png"))
            .map(|i| i.to_rgba8())
            .unwrap_or_default();
        // 先预乘再缩小，边缘才不会发黑
        for p in sheet.pixels_mut() {
            let a = p[3] as u32;
            for c in &mut p.0[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
        sheet
    });
    let i = SIZES.iter().position(|&s| s >= n).unwrap_or(SIZES.len() - 1);
    let (x, s) = (SIZES[..i].iter().sum(), SIZES[i]);
    let one = imageops::crop_imm(sheet, x, 0, s, s).to_image();
    if s == n {
        one
    } else {
        imageops::resize(&one, n, n, imageops::FilterType::Triangle)
    }
}

/// 预乘 BGRA，给 Direct2D 位图。
pub fn bgra(n: u32) -> Vec<u8> {
    let mut px = draw(n).into_raw();
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    px
}

/// 不预乘的 RGBA，给窗口和托盘图标。
pub fn rgba(n: u32) -> Vec<u8> {
    let mut px = draw(n).into_raw();
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a > 0 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    px
}

/// 系统在主屏幕缩放下要的图标边长：托盘和标题栏用小的，任务栏和切换窗口用大的。
pub fn system_size(small: bool) -> u32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXICON, SM_CXSMICON};
    let n = unsafe { GetSystemMetrics(if small { SM_CXSMICON } else { SM_CXICON }) };
    n.clamp(16, 128) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_size_has_both_keys() {
        for n in 16..=128 {
            let px = rgba(n);
            assert_eq!(px.len(), (n * n * 4) as usize, "{n}");
            let at = |x: f32, y: f32| {
                let i = (((y * n as f32) as u32 * n + (x * n as f32) as u32) * 4) as usize;
                [px[i], px[i + 1], px[i + 2], px[i + 3]]
            };
            // 右上是灰蓝大键，左下是橙色小键，四角透明
            let (big, small) = (at(0.75, 0.25), at(0.22, 0.72));
            assert!(big[3] == 255 && big[2] > big[0], "{n} {big:?}");
            assert!(small[3] == 255 && small[0] > 200 && small[2] < 100, "{n} {small:?}");
            assert!(at(0.0, 0.0)[3] < 128, "{n}");
        }
    }
}
