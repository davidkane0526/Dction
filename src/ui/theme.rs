//! 设计令牌：深浅两套调色板、主题模式与动效开关。
//!
//! 中性灰阶 + 单一强调色。窗口底层交给 DKMaterial，界面只在其上叠一层内容面板：
//! `canvas`（整窗同一层着色）→ `card`（分组）→ `elevated`（浮层）。
//! 材质不可用时 `translucent=false`，全部回退为不透明同色，文字对比度不变。

use ecolor::Color32;
use std::sync::atomic::{AtomicBool, Ordering};

/// 外观模式：浅色 / 深色 / 跟随系统（持久化在 ui_state.json，不改 model）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
    System,
}

impl ThemeMode {
    pub fn from_key(key: &str) -> Self {
        match key {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        }
    }
    pub fn as_key(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
            ThemeMode::System => "system",
        }
    }
    pub fn resolve_dark(self) -> bool {
        match self {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::System => system_prefers_dark(),
        }
    }
}

/// 读取系统深浅偏好。Windows 读注册表 AppsUseLightTheme；其它平台默认浅色。
pub fn system_prefers_dark() -> bool {
    #[cfg(windows)]
    {
        // 直接声明 advapi32 导出，避免为一个 DWORD 读数新增 windows-sys feature 依赖。
        #[allow(non_snake_case)]
        extern "system" {
            fn RegGetValueW(
                hkey: isize,
                lp_sub_key: *const u16,
                lp_value: *const u16,
                dw_flags: u32,
                pdw_type: *mut u32,
                pv_data: *mut core::ffi::c_void,
                pcb_data: *mut u32,
            ) -> i32;
        }
        const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
        const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
        let sub: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
            .encode_utf16()
            .collect();
        let val: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
        let mut data: u32 = 1;
        let mut size: u32 = 4;
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                val.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                &mut data as *mut u32 as *mut core::ffi::c_void,
                &mut size,
            )
        };
        rc == 0 && data == 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

static MOTION: AtomicBool = AtomicBool::new(true);

/// 控件过渡时长（秒）；系统关闭“动画效果”或截图模式时为 0。
pub fn motion() -> f32 {
    if MOTION.load(Ordering::Relaxed) {
        0.14
    } else {
        0.0
    }
}

pub fn set_motion_enabled(on: bool) {
    MOTION.store(on, Ordering::Relaxed);
}

/// 系统“动画效果”开关（设置 › 辅助功能 › 视觉效果）。
pub fn system_animations_enabled() -> bool {
    #[cfg(windows)]
    {
        extern "system" {
            fn SystemParametersInfoW(
                action: u32,
                param: u32,
                pv: *mut core::ffi::c_void,
                win_ini: u32,
            ) -> i32;
        }
        const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
        let mut on: i32 = 1;
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                &mut on as *mut i32 as *mut core::ffi::c_void,
                0,
            )
        };
        ok == 0 || on != 0
    }
    #[cfg(not(windows))]
    {
        true
    }
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}
/// 半透明色。直接在 sRGB 编码值上预乘，与系统合成的混合方式一致；
/// `from_rgba_unmultiplied` 在线性空间预乘，低透明度时会明显偏亮、偏色。
fn alpha(hex: u32, a: f32) -> Color32 {
    let c = rgb(hex);
    let a = a.clamp(0.0, 1.0);
    let f = |v: u8| (v as f32 * a).round() as u8;
    Color32::from_rgba_premultiplied(f(c.r()), f(c.g()), f(c.b()), (a * 255.0).round() as u8)
}

/// 两色线性混合（t=0 → a，t=1 → b）。
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        f(a.r(), b.r()),
        f(a.g(), b.g()),
        f(a.b(), b.b()),
        f(a.a(), b.a()),
    )
}

/// 主题自带的窗口底色。
pub const fn canvas_rgb(dark: bool) -> u32 {
    if dark {
        0x1A_1A_1C
    } else {
        0xF3_F3_F4
    }
}

/// 强调色，也用来给玻璃着色。
pub const fn accent_rgb(dark: bool) -> u32 {
    if dark {
        0x26_70_D8
    } else {
        0x1B_6F_E0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub translucent: bool,
    /// 窗口底层；材质生效时是一层很淡的着色。
    pub canvas: Color32,
    /// 面板上的分组底。
    pub card: Color32,
    /// 并排几列的底，从次要到主要。材质透得出来，层级靠叠色深浅区分。
    pub layers: [Color32; 3],
    /// 对话框、菜单、Toast（始终不透明）。
    pub elevated: Color32,
    /// 次要按钮 / 分段控件滑块 / 键帽的凸起面。
    pub raised: Color32,
    /// 输入框、轨道等内凹填充。
    pub field: Color32,
    pub field_hover: Color32,
    /// 发丝线（≤8%）。
    pub border: Color32,
    /// 需要可辨边界的控件描边（复选框、关闭态开关，≥3:1）。
    pub control_border: Color32,
    pub divider: Color32,
    pub hover: Color32,
    pub press: Color32,
    /// 当前项的中性底色。
    pub selected: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_hint: Color32,
    pub disabled: Color32,
    /// 键帽侧壁。
    pub key_side: Color32,
    /// 强调色：图标与文字。
    pub accent: Color32,
    /// 强调色：承载白字的实心填充。
    pub accent_fill: Color32,
    pub accent_fill_hover: Color32,
    pub accent_soft: Color32,
    pub danger: Color32,
    pub danger_fill: Color32,
    pub danger_fill_hover: Color32,
    pub danger_soft: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub warning_soft: Color32,
}

impl Palette {
    /// 背后有玻璃的浮层自己画的底色，留一点让玻璃透上来。
    /// `styled`：玻璃样式已生效，字后面的明暗由它管住，只再加一层薄的（Daste 菜单的做法）。
    pub fn glass_face(&self, styled: bool) -> Color32 {
        match (styled, self.dark) {
            (true, true) => alpha(canvas_rgb(true), 0.12),
            (true, false) => alpha(0xFFFFFF, 0.12),
            _ => self.elevated.gamma_multiply(0.72),
        }
    }

    /// 浮层的描边：深色下影子不明显，要靠它把面板和背景分开。
    pub fn edge(&self) -> Color32 {
        if self.dark {
            alpha(0xFFFFFF, 0.13)
        } else {
            self.border
        }
    }

    /// `opacity_pct` 只影响材质之上的整窗着色（canvas），浮层与控件始终保持实底可读。
    pub fn resolve_with_opacity(dark: bool, translucent: bool, opacity_pct: u8) -> Self {
        Self::resolve(dark, translucent, opacity_pct, None)
    }

    /// `color`：用户选的背景颜色，`None` 跟随主题。
    pub fn resolve(dark: bool, translucent: bool, opacity_pct: u8, color: Option<u32>) -> Self {
        // 分层窗口里全透明的像素不接鼠标，会点到后面的程序，至少留一级
        let canvas_a = if translucent {
            (opacity_pct.min(100) as f32 / 100.0).max(1.0 / 255.0)
        } else {
            1.0
        };
        if dark {
            Self {
                dark,
                translucent,
                canvas: alpha(color.unwrap_or(canvas_rgb(true)), canvas_a),
                card: if translucent {
                    alpha(0xFFFFFF, 0.05)
                } else {
                    rgb(0x252527)
                },
                layers: if translucent {
                    [0.025, 0.055, 0.09].map(|a| alpha(0xFFFFFF, a))
                } else {
                    [0x202022, 0x252527, 0x2A2A2C].map(rgb)
                },
                elevated: rgb(0x2A2A2C),
                raised: rgb(0x3B3B3E),
                field: alpha(0xFFFFFF, 0.07),
                field_hover: alpha(0xFFFFFF, 0.10),
                border: alpha(0xFFFFFF, 0.08),
                control_border: rgb(0x86868C),
                divider: alpha(0xFFFFFF, 0.06),
                hover: alpha(0xFFFFFF, 0.06),
                press: alpha(0xFFFFFF, 0.10),
                selected: alpha(0xFFFFFF, 0.10),
                text: rgb(0xF4F4F5),
                text_muted: rgb(0xC4C4CA),
                text_hint: rgb(0xAEAEB5),
                disabled: rgb(0x66666C),
                key_side: rgb(0x141415),
                accent: rgb(0x6CB0FF),
                accent_fill: rgb(accent_rgb(true)),
                accent_fill_hover: rgb(0x2164C4),
                accent_soft: alpha(0x4C9BFF, 0.16),
                danger: rgb(0xFF8A84),
                danger_fill: rgb(0xC93A34),
                danger_fill_hover: rgb(0xB5322D),
                danger_soft: alpha(0xFF5A52, 0.14),
                success: rgb(0x5CCB7F),
                warning: rgb(0xF0B357),
                warning_soft: alpha(0xF0A030, 0.13),
            }
        } else {
            Self {
                dark,
                translucent,
                canvas: alpha(color.unwrap_or(canvas_rgb(false)), canvas_a),
                card: if translucent {
                    alpha(0xFFFFFF, 0.44)
                } else {
                    rgb(0xFFFFFF)
                },
                layers: if translucent {
                    [0.20, 0.36, 0.54].map(|a| alpha(0xFFFFFF, a))
                } else {
                    [0xF8F8F9, 0xFCFCFD, 0xFFFFFF].map(rgb)
                },
                elevated: rgb(0xFFFFFF),
                raised: rgb(0xFFFFFF),
                field: alpha(0x1A1A1C, 0.05),
                field_hover: alpha(0x1A1A1C, 0.075),
                border: alpha(0x1A1A1C, 0.08),
                control_border: rgb(0x86868C),
                divider: alpha(0x1A1A1C, 0.065),
                hover: alpha(0x1A1A1C, 0.045),
                press: alpha(0x1A1A1C, 0.08),
                selected: alpha(0x1A1A1C, 0.07),
                text: rgb(0x1A1A1C),
                text_muted: rgb(0x47474D),
                text_hint: rgb(0x5C5C63),
                disabled: rgb(0xA3A3A9),
                key_side: rgb(0xC9C9CE),
                accent: rgb(0x1458B8),
                accent_fill: rgb(accent_rgb(false)),
                accent_fill_hover: rgb(0x155FC4),
                accent_soft: alpha(0x1B6FE0, 0.10),
                danger: rgb(0xAE2A25),
                danger_fill: rgb(0xCB352F),
                danger_fill_hover: rgb(0xB12C27),
                danger_soft: alpha(0xD8362F, 0.09),
                success: rgb(0x126327),
                warning: rgb(0x855000),
                warning_soft: alpha(0xE89A1C, 0.14),
            }
        }
    }

    /// 浮层上的调色板：分组底用内凹填充，避免白卡叠白底。
    pub fn on_elevated(self) -> Self {
        Self {
            card: if self.dark {
                alpha(0xFFFFFF, 0.04)
            } else {
                alpha(0x1A1A1C, 0.03)
            },
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lum(c: Color32) -> f32 {
        let f = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }
    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    /// `top` 叠到不透明 `under` 上。
    fn over(top: Color32, under: Color32) -> Color32 {
        let k = 1.0 - top.a() as f32 / 255.0;
        let f = |t: u8, u: u8| (t as f32 + u as f32 * k).round() as u8;
        Color32::from_rgb(
            f(top.r(), under.r()),
            f(top.g(), under.g()),
            f(top.b(), under.b()),
        )
    }

    #[test]
    fn a_clear_window_still_takes_the_mouse() {
        for dark in [false, true] {
            let p = Palette::resolve(dark, true, 0, None);
            assert_eq!(p.canvas.a(), 1);
            assert_eq!(Palette::resolve(dark, true, 100, Some(0x102030)).canvas, rgb(0x102030));
        }
    }

    #[test]
    fn text_contrast_meets_aa() {
        for dark in [false, true] {
            let p = Palette::resolve_with_opacity(dark, false, 65);
            let [a, b, c] = p.layers;
            for bg in [p.canvas, p.card, p.elevated, a, b, c] {
                for surface in [bg, over(p.selected, bg), over(p.field, bg)] {
                    for fg in [
                        p.text,
                        p.text_muted,
                        p.text_hint,
                        p.accent,
                        p.danger,
                        p.success,
                    ] {
                        assert!(
                            contrast(fg, surface) >= 4.5,
                            "dark={dark} fg={fg:?} bg={surface:?} {}",
                            contrast(fg, surface)
                        );
                    }
                }
                assert!(contrast(p.warning, over(p.warning_soft, bg)) >= 4.5);
                assert!(contrast(p.danger, over(p.danger_soft, bg)) >= 4.5);
                assert!(contrast(p.accent, over(p.accent_soft, bg)) >= 4.5);
                assert!(contrast(p.control_border, bg) >= 2.9);
            }
            for fill in [
                p.accent_fill,
                p.accent_fill_hover,
                p.danger_fill,
                p.danger_fill_hover,
            ] {
                assert!(contrast(Color32::WHITE, fill) >= 4.5, "{fill:?}");
            }
        }
    }
}
