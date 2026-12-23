//! Din 风格设计令牌与 egui 全局样式。
//!
//! 色值提取自 Din `theme.rs` 的 `UiPalette::resolve`（浅/深 × 纯色/半透明材质）。
//! 半透明版各层背景带 alpha，配合 Windows DWM 亚克力/Mica backdrop；
//! backdrop 不可用时 `translucent=false` 回退纯色，文字始终不透明保证可读。

use egui::{Color32, Rounding, Stroke};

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

pub const ACCENT: Color32 = Color32::from_rgb(0x25, 0x89, 0xFF);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x19, 0x76, 0xEB);
#[allow(dead_code)]
pub const DOCK_ACCENT_DARK: Color32 = Color32::from_rgb(0x22, 0xD3, 0xEE);
pub const DANGER: Color32 = Color32::from_rgb(0xE0, 0x3A, 0x3A);
pub const SUCCESS: Color32 = Color32::from_rgb(0x1E, 0x8E, 0x3E);
pub const WARNING: Color32 = Color32::from_rgb(0xB4, 0x53, 0x09);

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}
fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// 与 Din UiPalette 对齐的运行时调色板（egui Color32 版）。
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct Palette {
    pub dark: bool,
    pub translucent: bool,
    pub canvas: Color32,
    pub sidebar: Color32,
    pub header: Color32,
    pub card: Color32,
    pub card_elevated: Color32,
    pub dropdown: Color32,
    pub input: Color32,
    pub border: Color32,
    pub control_border: Color32,
    pub divider: Color32,
    pub hover: Color32,
    pub active_bg: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_hint: Color32,
    pub icon_disabled: Color32,
    pub key_bg: Color32,
    pub danger_soft: Color32,
    pub success_soft: Color32,
    pub success_text: Color32,
    pub warning_soft: Color32,
    pub accent: Color32,
}

impl Palette {
    pub fn resolve(dark: bool, translucent: bool) -> Self {
        Self::resolve_with_opacity(dark, translucent, 65)
    }

    pub fn resolve_with_opacity(dark: bool, translucent: bool, opacity_pct: u8) -> Self {
        let scale = (opacity_pct.clamp(30, 100) as f32) / 65.0;
        let scaled_a = |base: u8| -> u8 { ((base as f32) * scale).round().clamp(40.0, 250.0) as u8 };
        match (dark, translucent) {
            (false, false) => Self {
                dark,
                translucent,
                canvas: rgb(0xF5, 0xF7, 0xFA),
                sidebar: rgb(0xFF, 0xFF, 0xFF),
                header: rgb(0xF5, 0xF7, 0xFA),
                card: rgb(0xFF, 0xFF, 0xFF),
                card_elevated: rgb(0xFF, 0xFF, 0xFF),
                dropdown: rgb(0xFF, 0xFF, 0xFF),
                input: rgb(0xFF, 0xFF, 0xFF),
                border: rgb(0xD0, 0xD7, 0xE2),
                control_border: rgb(0xC6, 0xCF, 0xDC),
                divider: rgba(0x1F, 0x23, 0x29, 0x17),
                hover: rgba(0x1F, 0x23, 0x29, 0x14),
                active_bg: rgba(0x25, 0x89, 0xFF, 0x24),
                text: rgb(0x1F, 0x23, 0x29),
                text_muted: rgb(0x52, 0x5B, 0x6A),
                text_hint: rgb(0x78, 0x82, 0x94),
                icon_disabled: rgb(0xA6, 0xAE, 0xBC),
                key_bg: rgba(0x1F, 0x23, 0x29, 0x12),
                danger_soft: rgb(0xFD, 0xEC, 0xEC),
                success_soft: rgb(0xE8, 0xF8, 0xEC),
                success_text: SUCCESS,
                warning_soft: rgb(0xFE, 0xF3, 0xC7),
                accent: ACCENT,
            },
            (true, false) => Self {
                dark,
                translucent,
                canvas: rgb(0x18, 0x1B, 0x22),
                sidebar: rgb(0x1E, 0x22, 0x2B),
                header: rgb(0x18, 0x1B, 0x22),
                card: rgb(0x24, 0x29, 0x34),
                card_elevated: rgb(0x2A, 0x30, 0x3D),
                dropdown: rgb(0x27, 0x2C, 0x38),
                input: rgb(0x1D, 0x21, 0x2A),
                border: rgb(0x35, 0x3C, 0x4B),
                control_border: rgb(0x42, 0x4B, 0x5C),
                divider: rgb(0x2D, 0x34, 0x42),
                hover: rgb(0x2F, 0x36, 0x46),
                active_bg: rgb(0x1C, 0x3B, 0x63),
                text: rgb(0xF1, 0xF5, 0xF9),
                text_muted: rgb(0x94, 0xA3, 0xB8),
                text_hint: rgb(0x88, 0x95, 0xAA),
                icon_disabled: rgb(0x52, 0x5D, 0x70),
                key_bg: rgb(0x32, 0x3A, 0x49),
                danger_soft: rgb(0x4A, 0x1E, 0x22),
                success_soft: rgb(0x18, 0x3F, 0x29),
                success_text: rgb(0x4A, 0xDE, 0x80),
                warning_soft: rgb(0x45, 0x2E, 0x12),
                accent: ACCENT,
            },
            // 半透明材质版：canvas/sidebar/card 不同 alpha 叠加在 DKMaterial/DWM backdrop 上。
            (false, true) => Self {
                dark,
                translucent,
                canvas: rgba(0xF5, 0xF7, 0xFA, scaled_a(0x9E)),
                sidebar: rgba(0xFF, 0xFF, 0xFF, scaled_a(0xB4)),
                header: rgba(0xF5, 0xF7, 0xFA, scaled_a(0xC8)),
                card: rgba(0xFF, 0xFF, 0xFF, scaled_a(0xA8)),
                card_elevated: rgba(0xFF, 0xFF, 0xFF, 0xEE),
                dropdown: rgba(0xFF, 0xFF, 0xFF, 0xF2),
                input: rgba(0xFF, 0xFF, 0xFF, 0xEB),
                border: rgba(0xD0, 0xD7, 0xE2, 0xC0),
                control_border: rgba(0xC6, 0xCF, 0xDC, 0xD4),
                divider: rgba(0x1F, 0x23, 0x29, 0x18),
                hover: rgba(0x1F, 0x23, 0x29, 0x14),
                active_bg: rgba(0x25, 0x89, 0xFF, 0x24),
                text: rgb(0x1F, 0x23, 0x29),
                text_muted: rgb(0x52, 0x5B, 0x6A),
                text_hint: rgb(0x64, 0x6E, 0x80),
                icon_disabled: rgb(0xA6, 0xAE, 0xBC),
                key_bg: rgba(0x1F, 0x23, 0x29, 0x18),
                danger_soft: rgba(0xFD, 0xE2, 0xE2, 0xDC),
                success_soft: rgba(0xDF, 0xF7, 0xE6, 0xDC),
                success_text: SUCCESS,
                warning_soft: rgba(0xFE, 0xF3, 0xC7, 0xDC),
                accent: ACCENT,
            },
            (true, true) => Self {
                dark,
                translucent,
                canvas: rgba(0x14, 0x18, 0x21, scaled_a(0xA6)),
                sidebar: rgba(0x1A, 0x1E, 0x28, scaled_a(0xB4)),
                header: rgba(0x16, 0x1A, 0x23, scaled_a(0xC8)),
                card: rgba(0x22, 0x27, 0x34, scaled_a(0xA6)),
                card_elevated: rgba(0x28, 0x2E, 0x3D, 0xEC),
                dropdown: rgba(0x24, 0x29, 0x36, 0xF2),
                input: rgba(0x1A, 0x1E, 0x27, 0xE6),
                border: rgba(0xFF, 0xFF, 0xFF, 0x2A),
                control_border: rgba(0xFF, 0xFF, 0xFF, 0x36),
                divider: rgba(0xFF, 0xFF, 0xFF, 0x1A),
                hover: rgba(0xFF, 0xFF, 0xFF, 0x1C),
                active_bg: rgba(0x25, 0x89, 0xFF, 0x3A),
                text: rgb(0xF5, 0xF7, 0xFA),
                text_muted: rgb(0xAE, 0xBA, 0xCC),
                text_hint: rgb(0x94, 0xA3, 0xB8),
                icon_disabled: rgb(0x64, 0x74, 0x8B),
                key_bg: rgba(0xFF, 0xFF, 0xFF, 0x24),
                danger_soft: rgba(0x5B, 0x22, 0x27, 0xD4),
                success_soft: rgba(0x1B, 0x48, 0x2E, 0xD4),
                success_text: rgb(0x4A, 0xDE, 0x80),
                warning_soft: rgba(0x45, 0x2E, 0x12, 0xD4),
                accent: ACCENT,
            },
        }
    }

    /// 不透明版（弹出菜单 viewport / 截图模式等不叠 backdrop 的表面）。
    pub fn opaque(self) -> Self {
        Palette::resolve(self.dark, false)
    }
}

/// 把调色板写入 egui 全局 Style，使原生控件（ComboBox 菜单、滚动条、Tooltip 等）同色系。
pub fn apply_style(ctx: &egui::Context, pal: &Palette) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.interact_size = egui::vec2(40.0, 32.0);
    style.spacing.menu_margin = egui::Margin::same(6.0);
    style.spacing.indent = 18.0;
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.bar_inner_margin = 4.0;

    use egui::{FontFamily, FontId, TextStyle};
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(19.0, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(13.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.0, FontFamily::Monospace),
    );

    let mut v = if pal.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.dark_mode = pal.dark;
    v.window_fill = pal.card_elevated;
    v.panel_fill = pal.canvas;
    v.extreme_bg_color = pal.input;
    v.faint_bg_color = pal.hover;
    v.code_bg_color = pal.key_bg;
    v.window_stroke = Stroke::new(1.0_f32, pal.border);
    v.window_rounding = Rounding::same(12.0);
    v.menu_rounding = Rounding::same(10.0);
    let mut shadow = egui::epaint::Shadow::default();
    shadow.offset = egui::vec2(0.0, 6.0);
    shadow.blur = 24.0;
    shadow.color = Color32::from_black_alpha(if pal.dark { 110 } else { 46 });
    v.window_shadow = shadow;
    v.popup_shadow = v.window_shadow;
    v.hyperlink_color = pal.accent;
    v.warn_fg_color = WARNING;
    v.error_fg_color = DANGER;
    v.selection.bg_fill = pal.accent;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = pal.card;
    w.noninteractive.weak_bg_fill = pal.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.divider);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text);
    w.noninteractive.rounding = Rounding::same(7.0);

    w.inactive.bg_fill = pal.input;
    w.inactive.weak_bg_fill = pal.hover;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, pal.control_border);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text);
    w.inactive.rounding = Rounding::same(7.0);
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = pal.hover;
    w.hovered.weak_bg_fill = pal.hover;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, pal.control_border);
    w.hovered.fg_stroke = Stroke::new(1.0_f32, pal.text);
    w.hovered.rounding = Rounding::same(7.0);
    w.hovered.expansion = 0.0;

    w.active.bg_fill = pal.active_bg;
    w.active.weak_bg_fill = pal.active_bg;
    w.active.bg_stroke = Stroke::new(1.0_f32, pal.accent);
    w.active.fg_stroke = Stroke::new(1.0_f32, pal.text);
    w.active.rounding = Rounding::same(7.0);
    w.active.expansion = 0.0;

    w.open.bg_fill = pal.dropdown;
    w.open.weak_bg_fill = pal.hover;
    w.open.bg_stroke = Stroke::new(1.0_f32, pal.control_border);
    w.open.fg_stroke = Stroke::new(1.0_f32, pal.text);
    w.open.rounding = Rounding::same(7.0);
    w.open.expansion = 0.0;

    style.visuals = v;
    ctx.set_style(style);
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
        let hmap = CreateFileMappingW(hfile, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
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

/// 加载系统 CJK 字体（微软雅黑优先），保证中文显示并最小化私有内存占用。
pub fn install_system_fonts(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\msyhl.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    ];
    for path in candidates {
        #[cfg(windows)]
        let font_data = map_font_readonly_static(path)
            .map(egui::FontData::from_static)
            .or_else(|| std::fs::read(path).ok().map(egui::FontData::from_owned));
        #[cfg(not(windows))]
        let font_data = std::fs::read(path).ok().map(egui::FontData::from_owned);

        if let Some(data) = font_data {
            let mut fonts = egui::FontDefinitions::default();
            // 移除与系统 CJK 字体重复/未使用的内嵌回退字体，节省解析开销与常驻内存
            for unused in ["Ubuntu-Light", "NotoEmoji-Regular"] {
                fonts.font_data.remove(unused);
                for list in fonts.families.values_mut() {
                    list.retain(|name| name != unused);
                }
            }
            fonts.font_data.insert("cjk_sys".to_owned(), data);
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk_sys".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk_sys".to_owned());
            ctx.set_fonts(fonts);
            break;
        }
    }
}
