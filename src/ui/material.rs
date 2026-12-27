//! DKMaterial v1.4.1 原生材质绑定：
//! - Windows MSVC 静态链接 `third_party/DKMaterial`（`cfg(has_dkmaterial_static)`）
//! - 其它 Windows 目标（如 GNU）优先动态加载同目录 `DKMaterial.dll`，缺失或失败时回退 `DwmSetWindowAttribute`
//! - 非 Windows 平台为空实现（纯色背景）

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

pub const DKM_ABI_VERSION_1: u32 = 1;
/// 子模块固定的 DKMaterial 版本。
pub const DKMATERIAL_VERSION: &str = "1.4.1";

/// 玻璃着色：与界面同一套中性灰，不偏蓝。
const fn glass_rgb(dark: bool) -> u32 {
    if dark {
        0x16_16_17
    } else {
        0xF2_F2_F4
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MaterialKind {
    Solid = 0,
    Mica = 1,
    MicaAlt = 2,
    #[default]
    DesktopAcrylic = 3,
    Aero = 4,
    LiquidGlass = 6,
    AlphaTransparency = 7,
    PersistentAcrylic = 8,
}

impl MaterialKind {
    pub const ALL: &'static [MaterialKind] = &[
        MaterialKind::Solid,
        MaterialKind::Mica,
        MaterialKind::MicaAlt,
        MaterialKind::DesktopAcrylic,
        MaterialKind::Aero,
        MaterialKind::LiquidGlass,
        MaterialKind::AlphaTransparency,
        MaterialKind::PersistentAcrylic,
    ];

    pub fn from_key(key: &str) -> Self {
        match key {
            "solid" => Self::Solid,
            "mica" => Self::Mica,
            "mica_alt" => Self::MicaAlt,
            "acrylic" | "desktop_acrylic" => Self::DesktopAcrylic,
            "aero" => Self::Aero,
            "liquid_glass" => Self::LiquidGlass,
            "alpha" | "alpha_transparency" => Self::AlphaTransparency,
            "persistent_acrylic" => Self::PersistentAcrylic,
            _ => Self::DesktopAcrylic,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Mica => "mica",
            Self::MicaAlt => "mica_alt",
            Self::DesktopAcrylic => "desktop_acrylic",
            Self::Aero => "aero",
            Self::LiquidGlass => "liquid_glass",
            Self::AlphaTransparency => "alpha_transparency",
            Self::PersistentAcrylic => "persistent_acrylic",
        }
    }

    pub fn display_name(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Solid, true) => "纯色",
            (Self::Solid, false) => "Solid",
            (Self::Mica, true) => "云母 Mica",
            (Self::Mica, false) => "Mica",
            (Self::MicaAlt, true) => "深云母 Mica Alt",
            (Self::MicaAlt, false) => "Mica Alt",
            (Self::DesktopAcrylic, true) => "桌面亚克力",
            (Self::DesktopAcrylic, false) => "Desktop Acrylic",
            (Self::Aero, true) => "毛玻璃 Aero",
            (Self::Aero, false) => "Aero",
            (Self::LiquidGlass, true) => "液态玻璃",
            (Self::LiquidGlass, false) => "Liquid Glass",
            (Self::AlphaTransparency, true) => "透明混合",
            (Self::AlphaTransparency, false) => "Alpha Transparency",
            (Self::PersistentAcrylic, true) => "常驻亚克力",
            (Self::PersistentAcrylic, false) => "Persistent Acrylic",
        }
    }

    pub fn is_translucent(self) -> bool {
        self != Self::Solid
    }

    /// DKMaterial 伴生玻璃模式（3/6/8）支持 CLIENT_AREA_ONLY / SOLID_FALLBACK / 立体边缘。
    pub fn is_companion(self) -> bool {
        matches!(
            self,
            Self::DesktopAcrylic | Self::LiquidGlass | Self::PersistentAcrylic
        )
    }

    /// 模式 3 和 8 支持 DKMaterial 1.3 玻璃样式与防发灰 tone。
    pub fn supports_glass_style_and_tone(self) -> bool {
        matches!(self, Self::DesktopAcrylic | Self::PersistentAcrylic)
    }

    /// 模式 3/6/8 支持立体边缘（setGlassEdge）。
    pub fn supports_glass_edge(self) -> bool {
        self.is_companion()
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialBackend {
    Solid = 0,
    DwmSystem = 1,
    CompositionGlass = 2,
    OpticalGlass = 3,
    AlphaSurface = 4,
    LegacyAccent = 5,
    LegacyAppSdk = 6,
    HostBackdrop = 7,
    SolidColor = 8,
}

impl MaterialBackend {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::DwmSystem,
            2 => Self::CompositionGlass,
            3 => Self::OpticalGlass,
            4 => Self::AlphaSurface,
            5 => Self::LegacyAccent,
            6 => Self::LegacyAppSdk,
            7 => Self::HostBackdrop,
            8 => Self::SolidColor,
            _ => Self::Solid,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Solid => "Solid",
            Self::DwmSystem => "DWM System",
            Self::CompositionGlass => "CompositionGlass",
            Self::OpticalGlass => "OpticalGlass",
            Self::AlphaSurface => "AlphaSurface",
            Self::LegacyAccent => "LegacyAccent",
            Self::LegacyAppSdk => "LegacyAppSdk",
            Self::HostBackdrop => "HostBackdrop",
            Self::SolidColor => "SolidColor",
        }
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceRole {
    MainPanel = 0,
    Menu = 1,
    Dialog = 2,
    Tooltip = 3,
    Preview = 4,
    Other = 5,
}

impl SurfaceRole {
    /// 浮在桌面上的小窗口：DKMaterial 给它们默认的“浮起”外观。
    pub fn is_popup(self) -> bool {
        matches!(self, Self::Menu | Self::Dialog | Self::Tooltip)
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendPolicy {
    MultiLayerHost = 0,
    SingleLayerHost = 1,
    CalibratedSystemAcrylic = 2,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialFallbackReason {
    None = 0,
    InvalidWindow = 1,
    MaterialDisabled = 2,
    UnsupportedMode = 3,
    PolicyDisallowed = 4,
    OsUnsupported = 5,
    DwmFailed = 6,
    AccentFailed = 7,
    CompositionFailed = 8,
}

impl MaterialFallbackReason {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::InvalidWindow,
            2 => Self::MaterialDisabled,
            3 => Self::UnsupportedMode,
            4 => Self::PolicyDisallowed,
            5 => Self::OsUnsupported,
            6 => Self::DwmFailed,
            7 => Self::AccentFailed,
            8 => Self::CompositionFailed,
            _ => Self::None,
        }
    }
}

pub struct GlassFlags;
impl GlassFlags {
    pub const NONE: u32 = 0;
    pub const DARK: u32 = 1 << 0;
    pub const PERSISTENT: u32 = 1 << 1;
    pub const DISABLE_DWM_CHROME: u32 = 1 << 2;
    pub const NO_PANEL_RIM_OVERRIDE: u32 = 1 << 3;
    pub const DISABLE_OWNER_CHROME: u32 = 1 << 4;
    pub const INITIALLY_VISIBLE: u32 = 1 << 5;
    pub const CLIENT_AREA_ONLY: u32 = 1 << 6;
    pub const PREFER_HOST_BACKDROP: u32 = 1 << 7;
    pub const SOLID_FALLBACK: u32 = 1 << 8;
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DkmGlassParamsV1 {
    pub struct_size: u32,
    pub abi_version: u32,
    pub rgb: u32,
    pub blur: f32,
    pub tint: f32,
    pub overlay: f32,
    pub saturation: f32,
    pub brightness: f32,
    pub system_luminosity: f32,
    pub corner_radius_dip: f32,
    pub shadow_strength: f32,
    pub flags: u32,
    pub blend_policy: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DkmControlShapeV1 {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub radius: f32,
    pub color_ref: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DkmMaterialResult {
    pub requested: u32,
    pub actual: u32,
    pub fallback_reason: u32,
    pub hresult: i32,
    pub state: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DkmCapabilitiesV1 {
    pub struct_size: u32,
    pub abi_version: u32,
    pub os_major: u32,
    pub os_minor: u32,
    pub os_build: u32,
    pub dwm_composition_enabled: u8,
    pub transparency_enabled: u8,
    pub high_contrast_enabled: u8,
    pub screen_reader_active: u8,
    pub remote_session: u8,
    pub system_backdrop_supported: u8,
    pub backdrop_allowed: u8,
    pub reserved: u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DkmGlassEdgeV1 {
    pub struct_size: u32,
    pub abi_version: u32,
    pub thickness_dip: f32,
    pub layers: u32,
    pub light_angle_deg: f32,
    pub intensity: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DkmGlassToneV1 {
    pub struct_size: u32,
    pub abi_version: u32,
    pub floor: f32,
    pub ceiling: f32,
    pub exponent: f32,
}

/// 浮起（外描边和阴影）。这里只用来关掉它：打开时传 NULL，由 DKMaterial 选菜单预设。
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DkmElevationV1 {
    pub struct_size: u32,
    pub abi_version: u32,
    pub outline_dip: f32,
    pub outline_opacity: f32,
    pub shadow_opacity: f32,
    pub shadow_blur_dip: f32,
    pub shadow_offset_dip: f32,
    pub flags: u32,
}

impl DkmElevationV1 {
    /// 等同 C++ 的 `ElevationV1{}`：没有描边，也没有阴影。
    pub const NONE: Self = Self {
        struct_size: std::mem::size_of::<Self>() as u32,
        abi_version: DKM_ABI_VERSION_1,
        outline_dip: 0.0,
        outline_opacity: 0.0,
        shadow_opacity: 0.0,
        shadow_blur_dip: 0.0,
        shadow_offset_dip: 0.0,
        flags: 0,
    };
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlassStyle {
    pub thickness: f32,
    pub accent_rgb: u32,
    pub accent: f32,
    pub fill: f32,
}

/// 模糊、边缘高光和防发灰是固定值，不给用户调。
const BLUR: f32 = 26.0;
const EDGE: f32 = 100.0;
const TONE: f32 = 0.35;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialPrefs {
    pub kind: MaterialKind,
    /// 菜单和弹窗像 Windows 菜单那样浮起。
    pub elevated: bool,
    pub light: Look,
    pub dark: Look,
}

/// 用户能调的材质参数，深浅色各一份。名称、范围和默认值与 Daste 相同。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// 材质厚度 %：0 超薄，33 薄，67 标准，100 厚。
    pub thickness: u8,
    /// 强调色浓度 %。
    pub accent: u8,
    /// 底色浓度 %。
    pub fill: u8,
    /// 背景不透明度 %。以上三项只管两种亚克力，这一项和背景颜色管其余材质。
    pub opacity: u8,
    /// 背景颜色 0xRRGGBB，`None` 跟随主题。
    pub color: Option<u32>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            thickness: 67,
            accent: 0,
            fill: 0,
            opacity: 12,
            color: None,
        }
    }
}

impl Look {
    fn clamped(self) -> Self {
        Self {
            thickness: self.thickness.min(100),
            accent: self.accent.min(100),
            fill: self.fill.min(100),
            opacity: self.opacity.min(100),
            color: self.color.map(|c| c & 0xFF_FF_FF),
        }
    }
}

impl Default for MaterialPrefs {
    fn default() -> Self {
        Self {
            kind: MaterialKind::DesktopAcrylic,
            elevated: true,
            light: Look::default(),
            dark: Look::default(),
        }
    }
}

impl MaterialPrefs {
    pub fn clamped(self) -> Self {
        Self {
            light: self.light.clamped(),
            dark: self.dark.clamped(),
            ..self
        }
    }

    pub fn look(&self, dark: bool) -> &Look {
        if dark {
            &self.dark
        } else {
            &self.light
        }
    }

    pub fn look_mut(&mut self, dark: bool) -> &mut Look {
        if dark {
            &mut self.dark
        } else {
            &mut self.light
        }
    }

    /// 菜单、对话框和提示不论主窗口选了哪种材质都用常驻亚克力，纯色除外。
    fn for_role(self, role: SurfaceRole) -> Self {
        let mut p = self.clamped();
        if role.is_popup() && p.kind.is_translucent() {
            p.kind = MaterialKind::PersistentAcrylic;
        }
        p
    }

    /// 浮起的面板四周要给描边让出多宽（dip），没有浮起时为 0。
    pub fn rim(&self, scale: f32) -> f32 {
        if self.lifts(SurfaceRole::Menu) {
            outline_px(scale) / scale
        } else {
            0.0
        }
    }

    /// 这个窗口是否该用浮起外观。
    fn lifts(&self, role: SurfaceRole) -> bool {
        self.elevated && role.is_popup() && self.kind.is_translucent()
    }

    /// 传给 `dkm_set_elevation_v1` 的值：`None` 即 NULL，用菜单预设并跟随深浅色。
    fn elevation(&self) -> Option<DkmElevationV1> {
        (!self.elevated).then_some(DkmElevationV1::NONE)
    }

    /// `radius` 是面板自己画的圆角，玻璃照它裁。
    pub fn build_params(&self, dark: bool, radius: f32) -> DkmGlassParamsV1 {
        let p = self.clamped();
        let mut flags = GlassFlags::NONE;
        if dark {
            flags |= GlassFlags::DARK;
        }
        if p.kind.is_companion() {
            flags |= GlassFlags::CLIENT_AREA_ONLY | GlassFlags::SOLID_FALLBACK;
            // 重新显示窗口时，材质是在处理 WM_SHOWWINDOW 的途中才挂上的，DKMaterial 收不到这条
            // 消息；不预先标为可见，玻璃就一直不出来。窗口真正显示之前它仍会保持隐藏。
            flags |= GlassFlags::INITIALLY_VISIBLE;
        }
        DkmGlassParamsV1 {
            struct_size: std::mem::size_of::<DkmGlassParamsV1>() as u32,
            abi_version: DKM_ABI_VERSION_1,
            rgb: p.look(dark).color.unwrap_or(glass_rgb(dark)),
            blur: BLUR,
            tint: if dark { 14.0 } else { 12.0 },
            overlay: if dark { 16.0 } else { 12.0 },
            saturation: 120.0,
            brightness: 100.0,
            system_luminosity: 65.0,
            corner_radius_dip: radius,
            shadow_strength: 0.0,
            flags,
            blend_policy: BlendPolicy::MultiLayerHost as u32,
        }
    }

    pub fn build_glass_style(&self, dark: bool) -> GlassStyle {
        let l = self.look(dark);
        GlassStyle {
            thickness: l.thickness as f32 / 100.0,
            accent_rgb: super::theme::accent_rgb(dark),
            accent: l.accent as f32 / 100.0,
            fill: l.fill as f32 / 100.0,
        }
    }

    /// `lifted`：窗口已浮起。内缘高光与外描边的立体感方向相反，不能叠在一起。
    pub fn build_glass_edge(&self, lifted: bool) -> DkmGlassEdgeV1 {
        DkmGlassEdgeV1 {
            struct_size: std::mem::size_of::<DkmGlassEdgeV1>() as u32,
            abi_version: DKM_ABI_VERSION_1,
            thickness_dip: if lifted { 0.0 } else { 2.65 },
            layers: 2,
            light_angle_deg: 315.0,
            intensity: EDGE,
        }
    }

    pub fn build_glass_tone(&self, dark: bool) -> DkmGlassToneV1 {
        let (floor, ceiling) = if dark {
            (0.0, 1.0 - TONE * 0.60)
        } else {
            (TONE * 0.60, 0.0)
        };
        DkmGlassToneV1 {
            struct_size: std::mem::size_of::<DkmGlassToneV1>() as u32,
            abi_version: DKM_ABI_VERSION_1,
            floor,
            ceiling,
            exponent: 0.75,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveProvider {
    None,
    DkStatic,
    DkDll,
    DwmFallback,
}

#[cfg(all(windows, has_dkmaterial_static))]
mod native_static {
    use super::*;

    extern "system" {
        pub fn dkm_abi_version() -> u32;
        pub fn dkm_query_capabilities_v1(out_caps: *mut DkmCapabilitiesV1) -> i32;
        pub fn dkm_attach_v1(
            hwnd: usize,
            role: u32,
            kind: u32,
            params: *const DkmGlassParamsV1,
        ) -> i32;
        pub fn dkm_update_v1(hwnd: usize, params: *const DkmGlassParamsV1) -> i32;
        pub fn dkm_sync(hwnd: usize) -> i32;
        pub fn dkm_detach(hwnd: usize);
        pub fn dkm_query_result_v1(hwnd: usize, out_result: *mut DkmMaterialResult) -> i32;
        pub fn dkm_set_glass_edge_v1(hwnd: usize, edge: *const DkmGlassEdgeV1) -> i32;
        pub fn dkm_set_glass_tone_v1(hwnd: usize, tone: *const DkmGlassToneV1) -> i32;
        pub fn dkm_set_elevation_v1(hwnd: usize, elevation: *const DkmElevationV1) -> i32;
        pub fn dction_set_glass_style(
            hwnd: usize,
            thickness: f32,
            accent_rgb: u32,
            accent: f32,
            fill: f32,
        ) -> i32;
        pub fn dction_clear_glass_style(hwnd: usize) -> i32;
        pub fn dction_material_ready(hwnd: usize) -> i32;
        pub fn dction_material_host(hwnd: usize) -> usize;
        pub fn dction_material_trim();
    }
}

#[cfg(all(windows, not(has_dkmaterial_static)))]
mod native_dll {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    type FnAbiVersion = unsafe extern "system" fn() -> u32;
    type FnAttachV1 = unsafe extern "system" fn(usize, u32, u32, *const DkmGlassParamsV1) -> i32;
    type FnUpdateV1 = unsafe extern "system" fn(usize, *const DkmGlassParamsV1) -> i32;
    type FnSync = unsafe extern "system" fn(usize) -> i32;
    type FnDetach = unsafe extern "system" fn(usize);
    type FnQueryResultV1 = unsafe extern "system" fn(usize, *mut DkmMaterialResult) -> i32;
    type FnSetEdgeV1 = unsafe extern "system" fn(usize, *const DkmGlassEdgeV1) -> i32;
    type FnSetToneV1 = unsafe extern "system" fn(usize, *const DkmGlassToneV1) -> i32;
    type FnSetElevationV1 = unsafe extern "system" fn(usize, *const DkmElevationV1) -> i32;

    pub struct DkDll {
        module: *mut c_void,
        pub attach: FnAttachV1,
        pub update: FnUpdateV1,
        pub sync: FnSync,
        pub detach: FnDetach,
        pub query_result: FnQueryResultV1,
        pub set_edge: Option<FnSetEdgeV1>,
        pub set_tone: Option<FnSetToneV1>,
        /// 1.4.0 起才有。
        pub set_elevation: Option<FnSetElevationV1>,
    }

    // DkDll 仅在 UI 主线程调用（与窗口线程一致）。
    unsafe impl Send for DkDll {}

    impl DkDll {
        pub fn try_load() -> Option<Self> {
            unsafe {
                let mut candidates: Vec<Vec<u16>> = Vec::new();
                if let Ok(exe) = std::env::current_exe() {
                    if let Some(dir) = exe.parent() {
                        let p = dir.join("DKMaterial.dll");
                        let wide: Vec<u16> = p
                            .to_string_lossy()
                            .encode_utf16()
                            .chain(std::iter::once(0))
                            .collect();
                        candidates.push(wide);
                    }
                }
                candidates.push("DKMaterial.dll\0".encode_utf16().collect());

                let mut module: *mut c_void = std::ptr::null_mut();
                for name in candidates {
                    let h = LoadLibraryW(name.as_ptr());
                    if !h.is_null() {
                        module = h;
                        break;
                    }
                }
                if module.is_null() {
                    return None;
                }

                let abi_fn: Option<FnAbiVersion> =
                    GetProcAddress(module, b"dkm_abi_version\0".as_ptr())
                        .map(|p| std::mem::transmute(p));
                if let Some(f) = abi_fn {
                    if f() != DKM_ABI_VERSION_1 {
                        FreeLibrary(module);
                        return None;
                    }
                }

                let attach = GetProcAddress(module, b"dkm_attach_v1\0".as_ptr());
                let update = GetProcAddress(module, b"dkm_update_v1\0".as_ptr());
                let sync = GetProcAddress(module, b"dkm_sync\0".as_ptr());
                let detach = GetProcAddress(module, b"dkm_detach\0".as_ptr());
                let query_result = GetProcAddress(module, b"dkm_query_result_v1\0".as_ptr());
                let (Some(attach), Some(update), Some(sync), Some(detach), Some(query_result)) =
                    (attach, update, sync, detach, query_result)
                else {
                    FreeLibrary(module);
                    return None;
                };
                let set_edge = GetProcAddress(module, b"dkm_set_glass_edge_v1\0".as_ptr());
                let set_tone = GetProcAddress(module, b"dkm_set_glass_tone_v1\0".as_ptr());
                let set_elevation = GetProcAddress(module, b"dkm_set_elevation_v1\0".as_ptr());

                Some(Self {
                    module,
                    attach: std::mem::transmute(attach),
                    update: std::mem::transmute(update),
                    sync: std::mem::transmute(sync),
                    detach: std::mem::transmute(detach),
                    query_result: std::mem::transmute(query_result),
                    set_edge: set_edge.map(|p| std::mem::transmute(p)),
                    set_tone: set_tone.map(|p| std::mem::transmute(p)),
                    set_elevation: set_elevation.map(|p| std::mem::transmute(p)),
                })
            }
        }
    }

    impl Drop for DkDll {
        fn drop(&mut self) {
            if !self.module.is_null() {
                unsafe {
                    FreeLibrary(self.module);
                }
            }
        }
    }
}

pub struct MaterialSession {
    role: SurfaceRole,
    provider: ActiveProvider,
    attached_hwnd: usize,
    last_kind: Option<MaterialKind>,
    last_result: Option<DkmMaterialResult>,
    /// (偏好, 深色, 圆角)
    last_applied: Option<(MaterialPrefs, bool, f32)>,
    retries: u8,
    /// 浮起外观已生效。
    lifted: bool,
    /// 玻璃样式已生效：底色在玻璃里，前景不必再铺。
    styled: bool,
    #[cfg(all(windows, not(has_dkmaterial_static)))]
    dll: Option<native_dll::DkDll>,
    #[cfg(all(windows, not(has_dkmaterial_static)))]
    dll_probed: bool,
}

impl Default for MaterialSession {
    fn default() -> Self {
        Self::new()
    }
}

/// 窗口上的玻璃特效是否已编译好；没有会话或非静态链接构建视为就绪。
pub fn native_ready(_hwnd: usize) -> bool {
    #[cfg(all(windows, has_dkmaterial_static))]
    return super::first_frame::fake_ready() && unsafe { native_static::dction_material_ready(_hwnd) != 0 };
    #[cfg(not(all(windows, has_dkmaterial_static)))]
    true
}

/// 窗口背后的伴生玻璃窗口，没有时为 0。
pub fn native_host(_hwnd: usize) -> usize {
    #[cfg(all(windows, has_dkmaterial_static))]
    return unsafe { native_static::dction_material_host(_hwnd) };
    #[cfg(not(all(windows, has_dkmaterial_static)))]
    0
}

/// 归还玻璃贴图占用的内存。旧贴图不会自己释放，改大小和收起之后要催一次。
pub fn native_trim() {
    #[cfg(all(windows, has_dkmaterial_static))]
    unsafe {
        native_static::dction_material_trim()
    };
}

/// 1 dip 的描边占几个物理像素，取整方式与 DKMaterial 相同。
fn outline_px(scale: f32) -> f32 {
    (scale + 0.5).floor().max(1.0)
}

/// 挂载失败后先重试几次再回退：开机或系统繁忙时 DWM 可能暂时拒绝。
const MAX_ATTACH_RETRIES: u8 = 8;

impl MaterialSession {
    pub fn new() -> Self {
        Self::with_role(SurfaceRole::MainPanel)
    }

    pub fn with_role(role: SurfaceRole) -> Self {
        Self {
            role,
            provider: ActiveProvider::None,
            attached_hwnd: 0,
            last_kind: None,
            last_result: None,
            last_applied: None,
            retries: 0,
            lifted: false,
            styled: false,
            #[cfg(all(windows, not(has_dkmaterial_static)))]
            dll: None,
            #[cfg(all(windows, not(has_dkmaterial_static)))]
            dll_probed: false,
        }
    }

    pub fn is_translucent_active(&self) -> bool {
        self.provider != ActiveProvider::None
    }

    /// 是否支持 1.3 玻璃样式（静态链接 native bridge 可用）。
    pub fn supports_glass_style(&self) -> bool {
        cfg!(all(windows, has_dkmaterial_static))
    }

    /// 玻璃着色器是否已就绪；编译完成前不应把 UI 切到透明底以免闪烁。
    pub fn is_ready(&self) -> bool {
        #[cfg(all(windows, has_dkmaterial_static))]
        if self.provider == ActiveProvider::DkStatic && self.attached_hwnd != 0 {
            return super::first_frame::fake_ready() && unsafe { native_static::dction_material_ready(self.attached_hwnd) != 0 };
        }
        true
    }

    pub fn styled(&self) -> bool {
        self.styled
    }

    /// 前景四周要让出多宽（dip）。浮起时描边由 DKMaterial 画在窗口最外圈，盖住就看不见了；
    /// 没有浮起时为 0，前景自己描边。
    pub fn rim(&self, scale: f32) -> f32 {
        if self.lifted {
            outline_px(scale) / scale
        } else {
            0.0
        }
    }

    /// 上次 `apply` 挂载失败，稍后应再试。
    pub fn wants_retry(&self) -> bool {
        self.retries > 0 && self.provider == ActiveProvider::None
    }

    /// 对窗口应用材质偏好。返回当前窗口是否处于半透明材质状态。
    /// `radius`：面板此刻的圆角（dip），0 为直角；由画面板的一方给出，玻璃随之变化。
    pub fn apply(
        &mut self,
        hwnd_raw: usize,
        prefs: &MaterialPrefs,
        dark: bool,
        radius: f32,
    ) -> bool {
        let p = prefs.for_role(self.role);
        if !cfg!(windows) || hwnd_raw == 0 {
            self.provider = ActiveProvider::None;
            self.attached_hwnd = 0;
            self.last_applied = Some((p, dark, radius));
            return false;
        }
        if self.attached_hwnd == hwnd_raw && self.last_applied == Some((p, dark, radius)) {
            return self.is_translucent_active();
        }

        if p.kind == MaterialKind::Solid {
            self.detach();
            super::platform::set_window_dark_mode(hwnd_raw, dark);
            super::platform::reset_dwm_backdrop(hwnd_raw);
            self.last_applied = Some((p, dark, radius));
            return false;
        }

        super::platform::set_window_dark_mode(hwnd_raw, dark);

        #[cfg(all(windows, has_dkmaterial_static))]
        {
            let params = p.build_params(dark, radius);
            super::first_frame::trace(format_args!("apply"));
            let hr = unsafe {
                if self.provider == ActiveProvider::DkStatic
                    && self.attached_hwnd == hwnd_raw
                    && self.last_kind == Some(p.kind)
                {
                    native_static::dkm_update_v1(hwnd_raw, &params)
                } else {
                    native_static::dkm_attach_v1(hwnd_raw, self.role as u32, p.kind as u32, &params)
                }
            };
            super::first_frame::trace(format_args!("applied hr={hr:x}"));
            if hr == 0 {
                self.provider = ActiveProvider::DkStatic;
                self.attached_hwnd = hwnd_raw;
                self.last_kind = Some(p.kind);
                unsafe {
                    self.lifted = false;
                    self.styled = false;
                    if self.role.is_popup() && p.kind.supports_glass_style_and_tone() {
                        let e = p.elevation();
                        let e = e.as_ref().map_or(std::ptr::null(), |e| e as *const _);
                        let hr = native_static::dkm_set_elevation_v1(hwnd_raw, e);
                        self.lifted = hr == 0 && p.lifts(self.role);
                    }
                    if p.kind.supports_glass_edge() {
                        let edge = p.build_glass_edge(self.lifted);
                        let _ = native_static::dkm_set_glass_edge_v1(hwnd_raw, &edge);
                    }
                    if p.kind.supports_glass_style_and_tone() {
                        let st = p.build_glass_style(dark);
                        let hr = native_static::dction_set_glass_style(
                            hwnd_raw,
                            st.thickness,
                            st.accent_rgb,
                            st.accent,
                            st.fill,
                        );
                        self.styled = hr == 0;
                    } else {
                        let _ = native_static::dction_clear_glass_style(hwnd_raw);
                    }
                    let mut res = DkmMaterialResult::default();
                    if native_static::dkm_query_result_v1(hwnd_raw, &mut res) == 0 {
                        self.last_result = Some(res);
                    }
                    let _ = native_static::dkm_sync(hwnd_raw);
                }
                let actual = self
                    .last_result
                    .map(|r| MaterialBackend::from_u32(r.actual))
                    .unwrap_or(MaterialBackend::Solid);
                let ok = !matches!(actual, MaterialBackend::Solid | MaterialBackend::SolidColor);
                if ok {
                    self.retries = 0;
                    self.last_applied = Some((p, dark, radius));
                    return true;
                }
                self.detach();
            }
            if self.retries < MAX_ATTACH_RETRIES {
                self.retries += 1;
                return false;
            }
            self.retries = 0;
        }

        #[cfg(all(windows, not(has_dkmaterial_static)))]
        {
            if !self.dll_probed {
                self.dll_probed = true;
                self.dll = native_dll::DkDll::try_load();
            }
            if let Some(dll) = &self.dll {
                let params = p.build_params(dark, radius);
                let hr = unsafe {
                    if self.provider == ActiveProvider::DkDll
                        && self.attached_hwnd == hwnd_raw
                        && self.last_kind == Some(p.kind)
                    {
                        (dll.update)(hwnd_raw, &params)
                    } else {
                        (dll.attach)(hwnd_raw, self.role as u32, p.kind as u32, &params)
                    }
                };
                if hr == 0 {
                    self.provider = ActiveProvider::DkDll;
                    self.attached_hwnd = hwnd_raw;
                    self.last_kind = Some(p.kind);
                    unsafe {
                        self.lifted = false;
                        if let Some(set_elevation) = dll.set_elevation {
                            if self.role.is_popup() && p.kind.supports_glass_style_and_tone() {
                                let e = p.elevation();
                                let e = e.as_ref().map_or(std::ptr::null(), |e| e as *const _);
                                let hr = set_elevation(hwnd_raw, e);
                                self.lifted = hr == 0 && p.lifts(self.role);
                            }
                        }
                        if let Some(set_edge) = dll.set_edge {
                            if p.kind.supports_glass_edge() {
                                let edge = p.build_glass_edge(self.lifted);
                                let _ = set_edge(hwnd_raw, &edge);
                            }
                        }
                        if let Some(set_tone) = dll.set_tone {
                            if p.kind.supports_glass_style_and_tone() {
                                let tone = p.build_glass_tone(dark);
                                let _ = set_tone(hwnd_raw, &tone);
                            }
                        }
                        let mut res = DkmMaterialResult::default();
                        if (dll.query_result)(hwnd_raw, &mut res) == 0 {
                            self.last_result = Some(res);
                        }
                        let _ = (dll.sync)(hwnd_raw);
                    }
                    let actual = self
                        .last_result
                        .map(|r| MaterialBackend::from_u32(r.actual))
                        .unwrap_or(MaterialBackend::Solid);
                    let ok =
                        !matches!(actual, MaterialBackend::Solid | MaterialBackend::SolidColor);
                    if ok {
                        self.last_applied = Some((p, dark, radius));
                        return true;
                    }
                    self.detach();
                }
            }
        }

        // 回退到原生 DWM backdrop
        #[cfg(windows)]
        {
            use super::platform::{apply_backdrop, Backdrop};
            let primary = match p.kind {
                MaterialKind::Mica => Backdrop::Mica,
                MaterialKind::MicaAlt => Backdrop::MicaAlt,
                _ => Backdrop::Acrylic,
            };
            let ok = apply_backdrop(primary, dark)
                || (primary != Backdrop::Mica && apply_backdrop(Backdrop::Mica, dark));
            self.attached_hwnd = hwnd_raw;
            self.last_kind = Some(p.kind);
            self.last_result = None;
            self.last_applied = Some((p, dark, radius));
            if ok {
                self.provider = ActiveProvider::DwmFallback;
                return true;
            }
            self.provider = ActiveProvider::None;
            false
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn sync(&self) {
        #[cfg(all(windows, has_dkmaterial_static))]
        if self.provider == ActiveProvider::DkStatic && self.attached_hwnd != 0 {
            unsafe {
                let _ = native_static::dkm_sync(self.attached_hwnd);
            }
        }
        #[cfg(all(windows, not(has_dkmaterial_static)))]
        if self.provider == ActiveProvider::DkDll && self.attached_hwnd != 0 {
            if let Some(dll) = &self.dll {
                unsafe {
                    let _ = (dll.sync)(self.attached_hwnd);
                }
            }
        }
    }

    pub fn detach(&mut self) {
        self.styled = false;
        #[cfg(all(windows, has_dkmaterial_static))]
        if self.provider == ActiveProvider::DkStatic && self.attached_hwnd != 0 {
            unsafe {
                native_static::dkm_detach(self.attached_hwnd);
            }
        }
        #[cfg(all(windows, not(has_dkmaterial_static)))]
        if self.provider == ActiveProvider::DkDll && self.attached_hwnd != 0 {
            if let Some(dll) = &self.dll {
                unsafe {
                    (dll.detach)(self.attached_hwnd);
                }
            }
        }
        self.provider = ActiveProvider::None;
        self.lifted = false;
        self.attached_hwnd = 0;
        self.last_kind = None;
        self.last_result = None;
        self.last_applied = None;
    }

    /// 当前实际生效的材质说明（选项页显示）。
    pub fn status_text(&self, zh: bool) -> String {
        if !cfg!(windows) {
            return if zh {
                "材质仅在 Windows 上可用，当前为纯色".into()
            } else {
                "Materials need Windows; using a solid background".into()
            };
        }
        let backend = self
            .last_result
            .map(|r| MaterialBackend::from_u32(r.actual).name());
        match self.provider {
            ActiveProvider::DkStatic | ActiveProvider::DkDll => {
                let mut s = format!("DKMaterial {DKMATERIAL_VERSION}");
                if let Some(b) = backend {
                    s.push_str(if zh { "，" } else { ", " });
                    s.push_str(b);
                }
                if let Some(r) = self.last_result.filter(|r| r.fallback_reason != 0) {
                    s.push_str(&if zh {
                        format!("（已降级，原因 {}）", r.fallback_reason)
                    } else {
                        format!(" (fallback, reason {})", r.fallback_reason)
                    });
                }
                s
            }
            ActiveProvider::DwmFallback => {
                if zh {
                    "由系统 DWM 绘制".into()
                } else {
                    "Drawn by the system (DWM)".into()
                }
            }
            ActiveProvider::None => {
                if zh {
                    "纯色背景".into()
                } else {
                    "Solid background".into()
                }
            }
        }
    }
}

impl Drop for MaterialSession {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn dkmaterial_abi_layout() {
        assert_eq!(size_of::<DkmGlassParamsV1>(), 52);
        assert_eq!(offset_of!(DkmGlassParamsV1, blend_policy), 48);
        assert_eq!(size_of::<DkmControlShapeV1>(), 24);
        assert_eq!(size_of::<DkmMaterialResult>(), 20);
        assert_eq!(size_of::<DkmCapabilitiesV1>(), 28);
        assert_eq!(size_of::<DkmGlassEdgeV1>(), 24);
        assert_eq!(offset_of!(DkmGlassEdgeV1, intensity), 20);
        assert_eq!(size_of::<DkmGlassToneV1>(), 20);
        assert_eq!(size_of::<DkmElevationV1>(), 32);
        assert_eq!(offset_of!(DkmElevationV1, flags), 28);
    }

    #[test]
    fn material_kind_roundtrip_and_flags() {
        for &kind in MaterialKind::ALL {
            assert_eq!(MaterialKind::from_key(kind.as_key()), kind);
        }
        assert_eq!(
            MaterialKind::from_key("acrylic"),
            MaterialKind::DesktopAcrylic
        );
        assert!(!MaterialKind::Solid.is_translucent());
        assert!(MaterialKind::DesktopAcrylic.is_companion());
        assert!(MaterialKind::LiquidGlass.is_companion());
        assert!(MaterialKind::PersistentAcrylic.is_companion());
        assert!(!MaterialKind::Mica.is_companion());
    }

    #[test]
    fn popups_lift_unless_switched_off() {
        let on = MaterialPrefs::default();
        assert!(on.elevated);
        assert!(on.elevation().is_none(), "打开时应传 NULL，用 DKMaterial 的预设");
        assert_eq!(on.build_glass_edge(true).thickness_dip, 0.0);
        assert!(on.build_glass_edge(false).thickness_dip > 0.0);
        for role in [SurfaceRole::Menu, SurfaceRole::Dialog, SurfaceRole::Tooltip] {
            for &kind in MaterialKind::ALL {
                let p = MaterialPrefs { kind, ..on };
                assert_eq!(p.lifts(role), kind != MaterialKind::Solid, "{kind:?}");
            }
        }
        assert!(!on.lifts(SurfaceRole::MainPanel));

        let off = MaterialPrefs {
            elevated: false,
            ..on
        };
        assert!(!off.lifts(SurfaceRole::Menu));
        let e = off.elevation().unwrap();
        assert_eq!((e.struct_size, e.abi_version), (32, 1));
        assert_eq!((e.outline_opacity, e.shadow_opacity), (0.0, 0.0));

        assert_eq!(outline_px(1.0), 1.0);
        assert_eq!(outline_px(1.25), 1.0);
        assert_eq!(outline_px(1.5), 2.0);
    }

    /// 参数与默认值照 Daste，深浅色互不影响。
    #[test]
    fn looks_are_kept_per_theme() {
        let mut p = MaterialPrefs::default();
        let s = p.build_glass_style(true);
        assert_eq!((s.thickness, s.accent, s.fill), (0.67, 0.0, 0.0));
        *p.look_mut(true) = Look {
            thickness: 33,
            accent: 50,
            fill: 20,
            color: Some(0x102030),
            ..p.dark
        };
        let s = p.build_glass_style(true);
        assert_eq!((s.thickness, s.accent, s.fill), (0.33, 0.5, 0.2));
        assert_eq!(p.build_glass_style(false).thickness, 0.67);
        assert_eq!(p.build_params(true, 0.0).rgb, 0x102030);
        assert_eq!(p.build_params(false, 0.0).rgb, glass_rgb(false));
    }

    #[test]
    fn popups_always_use_live_glass() {
        for &kind in MaterialKind::ALL {
            let p = MaterialPrefs { kind, ..Default::default() };
            assert_eq!(p.for_role(SurfaceRole::MainPanel).kind, kind);
            let menu = p.for_role(SurfaceRole::Menu).kind;
            let solid = kind == MaterialKind::Solid;
            assert_eq!(menu, if solid { kind } else { MaterialKind::PersistentAcrylic });
        }
        assert_eq!(MaterialKind::from_key("gaussian_blur"), MaterialKind::DesktopAcrylic);
    }

    #[test]
    fn material_prefs_clamping_and_params() {
        let mut p = MaterialPrefs::default();
        p.look_mut(true).thickness = 200;
        assert_eq!((p.clamped().dark.thickness, p.light.thickness), (100, 67));
        for radius in [0.0, 6.0, 8.0, 12.0] {
            let params = p.build_params(true, radius);
            assert_eq!(params.corner_radius_dip, radius, "圆角由面板决定");
            assert_eq!((params.struct_size, params.abi_version), (52, 1));
            assert_ne!(params.flags & GlassFlags::DARK, 0);
            assert_ne!(params.flags & GlassFlags::CLIENT_AREA_ONLY, 0);
            assert_ne!(params.flags & GlassFlags::SOLID_FALLBACK, 0);
            assert_ne!(params.flags & GlassFlags::INITIALLY_VISIBLE, 0);
        }
        let (dark, light) = (p.build_glass_tone(true), p.build_glass_tone(false));
        assert!(dark.floor == 0.0 && dark.ceiling > 0.0);
        assert!(light.floor > 0.0 && light.ceiling == 0.0);
    }
}
