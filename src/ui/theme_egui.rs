//! egui 专用：字体注册、字号函数与全局 Style。

use super::{alpha, motion, Palette};
use egui::{Color32, FontFamily, FontId, Rounding, Stroke};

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
