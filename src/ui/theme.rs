//! 设计令牌与 egui 全局样式。
//!
//! 中性灰阶 + 单一强调色。窗口底层交给 DKMaterial，界面只在其上叠一层内容面板：
//! `canvas`（整窗同一层着色）→ `card`（分组）→ `elevated`（浮层）。
//! 材质不可用时 `translucent=false`，全部回退为不透明同色，文字对比度不变。

use egui::{Color32, FontFamily, FontId, Rounding, Stroke};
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

/// 半粗字体族名。`install_system_fonts` 保证它始终已注册。
pub const SEMIBOLD: &str = "semibold";
/// 小字号强调用的字体族名，同样始终已注册。
pub const STRONG: &str = "strong";

/// 正文字号阶梯：11 / 12 / 14 / 16 / 20。
pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
/// 小字号的中文粗体笔画会挤成一团，16 以下只加粗拉丁字母，中文用常规字重。
pub fn font_semibold(size: f32) -> FontId {
    let family = if size < 16.0 { STRONG } else { SEMIBOLD };
    FontId::new(size, FontFamily::Name(family.into()))
}
pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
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
/// 半透明色。直接在 sRGB 编码值上预乘，与 egui_glow 的混合方式一致；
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

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub translucent: bool,
    /// 窗口底层；材质生效时是一层很淡的着色。
    pub canvas: Color32,
    /// 面板上的分组底。
    pub card: Color32,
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
    /// `opacity_pct` 只影响材质之上的整窗着色（canvas），浮层与控件始终保持实底可读。
    pub fn resolve_with_opacity(dark: bool, translucent: bool, opacity_pct: u8) -> Self {
        let o = opacity_pct.clamp(30, 100) as f32 / 100.0;
        // 30% 到 100% 映射为 0.40 到 1.0，最低档仍保证正文可读
        let canvas_a = if translucent {
            0.40 + (o - 0.30) / 0.70 * 0.60
        } else {
            1.0
        };
        if dark {
            Self {
                dark,
                translucent,
                canvas: alpha(0x1A1A1C, canvas_a),
                card: if translucent {
                    alpha(0xFFFFFF, 0.05)
                } else {
                    rgb(0x272729)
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
                accent_fill: rgb(0x2670D8),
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
                canvas: alpha(0xF3F3F4, canvas_a),
                card: if translucent {
                    alpha(0xFFFFFF, 0.72)
                } else {
                    rgb(0xFFFFFF)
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
                accent_fill: rgb(0x1B6FE0),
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

/// 把调色板写入 egui 全局 Style，使原生部件（滚动条、Tooltip、右键菜单、文本光标）同色系。
pub fn apply_style(ctx: &egui::Context, pal: &Palette) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size = egui::vec2(32.0, 32.0);
    style.spacing.menu_margin = egui::Margin::same(4.0);
    style.spacing.window_margin = egui::Margin::same(8.0);
    style.spacing.indent = 16.0;
    style.spacing.scroll = egui::style::ScrollStyle {
        bar_width: 6.0,
        floating_width: 3.0,
        ..egui::style::ScrollStyle::floating()
    };
    style.interaction.tooltip_delay = 0.4;
    style.interaction.selectable_labels = false;
    style.animation_time = motion();

    use egui::TextStyle;
    style
        .text_styles
        .insert(TextStyle::Heading, font_semibold(22.0));
    style.text_styles.insert(TextStyle::Body, font(14.0));
    style.text_styles.insert(TextStyle::Button, font(14.0));
    style.text_styles.insert(TextStyle::Small, font(11.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, font_mono(12.0));

    let mut v = if pal.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.window_fill = pal.elevated;
    v.panel_fill = Color32::TRANSPARENT;
    v.extreme_bg_color = Color32::TRANSPARENT;
    v.faint_bg_color = pal.hover;
    v.code_bg_color = pal.field;
    v.window_stroke = Stroke::new(1.0_f32, pal.border);
    v.window_rounding = Rounding::same(8.0);
    v.menu_rounding = Rounding::same(10.0);
    v.window_shadow = popup_shadow(pal);
    v.popup_shadow = v.window_shadow;
    v.hyperlink_color = pal.accent;
    v.warn_fg_color = pal.warning;
    v.error_fg_color = pal.danger;
    v.selection.bg_fill = if pal.dark {
        alpha(0x4C9BFF, 0.38)
    } else {
        alpha(0x1B6FE0, 0.24)
    };
    v.selection.stroke = Stroke::new(1.0_f32, pal.text);
    v.text_cursor.stroke = Stroke::new(1.5_f32, pal.accent);

    let w = &mut v.widgets;
    for (wv, fill) in [
        (&mut w.noninteractive, Color32::TRANSPARENT),
        (&mut w.inactive, pal.field),
        (&mut w.hovered, pal.press),
        (&mut w.active, pal.selected),
        (&mut w.open, pal.hover),
    ] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.bg_stroke = Stroke::NONE;
        wv.fg_stroke = Stroke::new(1.0_f32, pal.text);
        wv.rounding = Rounding::same(6.0);
        wv.expansion = 0.0;
    }
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.divider);
    // 滚动条滑块取 fg_stroke：保持中性且低调
    w.inactive.fg_stroke.color = pal.text_hint;

    style.visuals = v;
    // egui 为深浅两套主题各存一份样式；两份写成同一份，避免系统主题与所选主题不一致时用错
    ctx.set_theme(if pal.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let style = std::sync::Arc::new(style);
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

/// 菜单 / 下拉 / Toast 的投影。
pub fn popup_shadow(pal: &Palette) -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: egui::vec2(0.0, 8.0),
        blur: 24.0,
        spread: 0.0,
        color: Color32::from_black_alpha(if pal.dark { 120 } else { 36 }),
    }
}

/// 对话框投影。
pub fn dialog_shadow(pal: &Palette) -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: egui::vec2(0.0, 16.0),
        blur: 48.0,
        spread: 0.0,
        color: Color32::from_black_alpha(if pal.dark { 150 } else { 56 }),
    }
}

/// 通过只读文件映射把系统 CJK 字体直接暴露为 `&'static [u8]`（`Cow::Borrowed`），
/// 避免 `std::fs::read` + `epaint` 内部 `bytes.clone()` 产生的双份 ~24 MB 私有堆拷贝。
#[cfg(windows)]
fn map_font_readonly_static(path: &str) -> Option<&'static [u8]> {
    use std::ffi::c_void;
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const OPEN_EXISTING: u32 = 3;
    const PAGE_READONLY: u32 = 0x02;
    const FILE_MAP_READ: u32 = 0x04;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const MAX_FONT_BYTES: i64 = 128 * 1024 * 1024;

    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn GetFileSizeEx(h_file: *mut c_void, lp_file_size: *mut i64) -> i32;
        fn CreateFileMappingW(
            h_file: *mut c_void,
            lp_file_mapping_attributes: *const c_void,
            fl_protect: u32,
            dw_maximum_size_high: u32,
            dw_maximum_size_low: u32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            h_file_mapping_object: *mut c_void,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *const c_void;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let hfile = CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if hfile.is_null() || hfile == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut size: i64 = 0;
        if GetFileSizeEx(hfile, &mut size) == 0 || size <= 0 || size > MAX_FONT_BYTES {
            CloseHandle(hfile);
            return None;
        }
        let hmap = CreateFileMappingW(
            hfile,
            std::ptr::null(),
            PAGE_READONLY,
            0,
            0,
            std::ptr::null(),
        );
        if hmap.is_null() {
            CloseHandle(hfile);
            return None;
        }
        let ptr = MapViewOfFile(hmap, FILE_MAP_READ, 0, 0, size as usize);
        CloseHandle(hmap);
        CloseHandle(hfile);
        if ptr.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr as *const u8, size as usize))
    }
}

fn load_font(path: &str) -> Option<egui::FontData> {
    #[cfg(windows)]
    if let Some(bytes) = map_font_readonly_static(path) {
        return Some(egui::FontData::from_static(bytes));
    }
    std::fs::read(path).ok().map(egui::FontData::from_owned)
}

/// 装载系统字体：Segoe UI + 微软雅黑，各取常规与真实的半粗/粗体字重。
/// `SEMIBOLD` 与默认两族始终被注册，缺字体时逐级回退到 egui 内嵌字体。
pub fn install_system_fonts(ctx: &egui::Context) {
    const LATIN: &[&str] = &[r"C:\Windows\Fonts\segoeui.ttf"];
    const LATIN_SEMI: &[&str] = &[r"C:\Windows\Fonts\seguisb.ttf"];
    const MONO: &[&str] = &[
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ];
    const CJK: &[&str] = &[
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    ];
    const CJK_SEMI: &[&str] = &[
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\msyhbd.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Bold.ttc",
    ];

    let mut fonts = egui::FontDefinitions::default();
    let mut load = |key: &str, paths: &[&str]| -> Option<String> {
        let data = paths.iter().find_map(|p| load_font(p))?;
        fonts.font_data.insert(key.to_owned(), data);
        Some(key.to_owned())
    };
    let latin = load("latin", LATIN);
    let latin_semi = load("latin_semi", LATIN_SEMI);
    let mono = load("mono", MONO);
    let cjk = load("cjk", CJK);
    let cjk_semi = load("cjk_semi", CJK_SEMI);

    if cjk.is_some() {
        // 内嵌回退字体与系统字体重复，移除以减少解析与常驻内存
        for unused in ["Ubuntu-Light", "NotoEmoji-Regular", "emoji-icon-font"] {
            fonts.font_data.remove(unused);
            for list in fonts.families.values_mut() {
                list.retain(|name| name != unused);
            }
        }
    }
    let builtin_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let builtin_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let chain = |parts: &[&Option<String>], tail: &[String]| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in parts.iter().filter_map(|p| p.as_ref()).chain(tail.iter()) {
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
        if out.is_empty() {
            out.push("Hack".to_owned());
        }
        out
    };
    let prop = chain(&[&latin, &cjk], &builtin_prop);
    let semi = chain(&[&latin_semi, &cjk_semi, &latin, &cjk], &builtin_prop);
    let strong = chain(&[&latin_semi, &latin, &cjk], &builtin_prop);
    let mono = chain(&[&mono, &cjk], &builtin_mono);
    fonts.families.insert(FontFamily::Proportional, prop);
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), semi);
    fonts
        .families
        .insert(FontFamily::Name(STRONG.into()), strong);
    fonts.families.insert(FontFamily::Monospace, mono);
    ctx.set_fonts(fonts);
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
    fn text_contrast_meets_aa() {
        for dark in [false, true] {
            let p = Palette::resolve_with_opacity(dark, false, 65);
            for bg in [p.canvas, p.card, p.elevated] {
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
