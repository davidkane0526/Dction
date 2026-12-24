use serde::{Deserialize, Deserializer, Serialize};

/// 键盘、鼠标按键或滚轮输入标识
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum InputKey {
    /// Windows Virtual-Key code (0x08..=0xFE)
    VirtualKey(u16),
    MouseLeft,
    MouseRight,
    MouseMiddle,
    MouseX1,
    MouseX2,
    MouseWheelUp,
    MouseWheelDown,
    MouseWheelLeft,
    MouseWheelRight,
}

/// VirtualKey 合法范围：0x08..=0xFE。
/// 0x00..=0x07 是鼠标按钮 VK（VK_LBUTTON 等）与未定义值，本项目用 Mouse* 变体
/// 表达鼠标，不能让它们以 VirtualKey 形式混入（否则触发匹配/发送语义全乱）；
/// 0xFF 为保留值。反序列化时校验，坏配置在这一层就被拒绝，而不是带进引擎。
pub fn is_valid_vk(vk: u16) -> bool {
    (0x08..=0xFE).contains(&vk)
}

impl<'de> Deserialize<'de> for InputKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // 保持与派生实现完全相同的外部标记格式：
        // {"VirtualKey":123} 或 "MouseLeft"，旧配置文件可直接读取。
        #[derive(Deserialize)]
        enum Repr {
            VirtualKey(u16),
            MouseLeft,
            MouseRight,
            MouseMiddle,
            MouseX1,
            MouseX2,
            MouseWheelUp,
            MouseWheelDown,
            MouseWheelLeft,
            MouseWheelRight,
        }
        let key = match Repr::deserialize(deserializer)? {
            Repr::VirtualKey(vk) => {
                if !is_valid_vk(vk) {
                    return Err(serde::de::Error::custom(format!(
                        "VirtualKey code out of range (0x08..=0xFE): {vk:#06x}"
                    )));
                }
                InputKey::VirtualKey(vk)
            }
            Repr::MouseLeft => InputKey::MouseLeft,
            Repr::MouseRight => InputKey::MouseRight,
            Repr::MouseMiddle => InputKey::MouseMiddle,
            Repr::MouseX1 => InputKey::MouseX1,
            Repr::MouseX2 => InputKey::MouseX2,
            Repr::MouseWheelUp => InputKey::MouseWheelUp,
            Repr::MouseWheelDown => InputKey::MouseWheelDown,
            Repr::MouseWheelLeft => InputKey::MouseWheelLeft,
            Repr::MouseWheelRight => InputKey::MouseWheelRight,
        };
        Ok(key)
    }
}

impl InputKey {
    /// 是否为鼠标滚轮方向（滚轮没有 keyup，永远不能进长按/抑制集合）
    pub fn is_mouse_wheel(self) -> bool {
        matches!(
            self,
            InputKey::MouseWheelUp
                | InputKey::MouseWheelDown
                | InputKey::MouseWheelLeft
                | InputKey::MouseWheelRight
        )
    }

    /// 是否为鼠标输入（含按键与滚轮）
    pub fn is_mouse(self) -> bool {
        !matches!(self, InputKey::VirtualKey(_))
    }

    /// 是否为鼠标按键（不含滚轮，有明确的按下/松开）
    pub fn is_mouse_button(self) -> bool {
        self.is_mouse() && !self.is_mouse_wheel()
    }

    /// 是否为标准修饰键（Alt / Ctrl / Shift / Win，含左右与通用码）
    pub fn is_standard_modifier(self) -> bool {
        match self {
            InputKey::VirtualKey(vk) => matches!(
                vk,
                0x10 | 0x11 | 0x12 | 0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5 | 0x5B | 0x5C
            ),
            _ => false,
        }
    }

    /// 获取按键人类可读名称
    pub fn display_name(self) -> String {
        match self {
            InputKey::MouseLeft => "Mouse Left Button".to_string(),
            InputKey::MouseRight => "Mouse Right Button".to_string(),
            InputKey::MouseMiddle => "Mouse Middle Button".to_string(),
            InputKey::MouseX1 => "Mouse X1 Button".to_string(),
            InputKey::MouseX2 => "Mouse X2 Button".to_string(),
            InputKey::MouseWheelUp => "Mouse Wheel Up".to_string(),
            InputKey::MouseWheelDown => "Mouse Wheel Down".to_string(),
            InputKey::MouseWheelLeft => "Mouse Wheel Left".to_string(),
            InputKey::MouseWheelRight => "Mouse Wheel Right".to_string(),
            InputKey::VirtualKey(vk) => vk_name(vk),
        }
    }
}

/// 由低级键盘钩子的通用 VK + 扫描码 + extended 位区分左右修饰键。
///
/// 扫描码事实（Set 1）：
/// - 左 Shift = 0x2A，右 Shift = 0x36，**两者都不带 extended 位**。
///   旧代码等 `scan_ext == 0x136` 才认右 Shift，永远等不到，右 Shift
///   一直被误判为左 Shift。
/// - 左 Ctrl = 0x1D，右 Ctrl = 0xE0 0x1D（extended）；
/// - 左 Alt = 0x38，右 Alt = 0xE0 0x38（extended）。
///
/// `generic_vk` 不是 0x10/0x11/0x12 时原样返回（钩子已给出左右码的
/// 情况、以及所有普通键）。
pub fn vk_from_scan(generic_vk: u16, scan_code: u32, extended: bool) -> u16 {
    match generic_vk {
        0x10 => {
            // VK_SHIFT：只看扫描码，extended 位对 Shift 无意义
            if (scan_code & 0xFF) == 0x36 {
                0xA1 // VK_RSHIFT
            } else {
                0xA0 // VK_LSHIFT
            }
        }
        0x11 => {
            if extended {
                0xA3 // VK_RCONTROL
            } else {
                0xA2 // VK_LCONTROL
            }
        }
        0x12 => {
            if extended {
                0xA5 // VK_RMENU
            } else {
                0xA4 // VK_LMENU
            }
        }
        other => other,
    }
}

/// 归一化 extended 位：某些键的 extended 属性由 VK 本身决定，
/// 事件/配置里存的值可能不一致（旧版本捕获、手工编辑配置）。
/// - 右 Shift 永远不是 extended（扫描码 0x36 无 E0 前缀）；
/// - 右 Ctrl / 右 Alt 永远是 extended；
/// - 其余键（小键盘 Enter vs 主键盘 Enter、方向键簇 vs 小键盘等）
///   保留事件/配置给出的值，这正是 extended 需要区分的场景。
pub fn effective_extended(key: InputKey, extended: bool) -> bool {
    match key {
        InputKey::VirtualKey(0xA1) => false,
        InputKey::VirtualKey(0xA3) | InputKey::VirtualKey(0xA5) => true,
        _ => extended,
    }
}

/// 触发器 extended 与事件 extended 是否匹配（双方先归一化）。
pub fn extended_matches(key: InputKey, trigger_extended: bool, event_extended: bool) -> bool {
    effective_extended(key, trigger_extended) == effective_extended(key, event_extended)
}

/// 发送合成按键时该 VK 是否应带 KEYEVENTF_EXTENDEDKEY。
/// 注意右 Shift **不**带（旧代码把 0xA1 列入强制 extended 是错的）。
pub fn vk_send_extended(vk: u16, requested_extended: bool) -> bool {
    effective_extended(InputKey::VirtualKey(vk), requested_extended)
}

/// 标准修饰键与 16 个用户自定义修饰键位掩码
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ModifierFlags {
    pub l_alt: bool,
    pub r_alt: bool,
    pub l_ctrl: bool,
    pub r_ctrl: bool,
    pub l_shift: bool,
    pub r_shift: bool,
    pub l_win: bool,
    pub r_win: bool,
    /// 16 个自定义修饰键槽位位掩码 (bit 0..15)
    pub user_mods: u16,
}

impl ModifierFlags {
    pub fn is_empty(&self) -> bool {
        !(self.l_alt
            || self.r_alt
            || self.l_ctrl
            || self.r_ctrl
            || self.l_shift
            || self.r_shift
            || self.l_win
            || self.r_win
            || self.user_mods != 0)
    }

    /// 展开为左右修饰键 VK 列表（发送组合键用，顺序 Ctrl/Alt/Shift/Win）
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn to_vks(&self) -> Vec<u16> {
        let mut v = Vec::new();
        if self.l_ctrl {
            v.push(0xA2);
        }
        if self.r_ctrl {
            v.push(0xA3);
        }
        if self.l_alt {
            v.push(0xA4);
        }
        if self.r_alt {
            v.push(0xA5);
        }
        if self.l_shift {
            v.push(0xA0);
        }
        if self.r_shift {
            v.push(0xA1);
        }
        if self.l_win {
            v.push(0x5B);
        }
        if self.r_win {
            v.push(0x5C);
        }
        v
    }

    /// 清除某个修饰键自身的位（触发键本身是修饰键时不把自己算进组合）
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn clear_key(&mut self, key: InputKey) {
        if let InputKey::VirtualKey(vk) = key {
            match vk {
                0xA4 => self.l_alt = false,
                0xA5 => self.r_alt = false,
                0xA2 => self.l_ctrl = false,
                0xA3 => self.r_ctrl = false,
                0xA0 => self.l_shift = false,
                0xA1 => self.r_shift = false,
                0x5B => self.l_win = false,
                0x5C => self.r_win = false,
                _ => {}
            }
        }
    }

    /// 按原版顺序格式化修饰键前缀，如 "LCtrl + LShift"
    pub fn format_with_user_names(&self, user_mod_names: &[String]) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.l_ctrl {
            parts.push("LCtrl".into());
        }
        if self.r_ctrl {
            parts.push("RCtrl".into());
        }
        if self.l_alt {
            parts.push("LAlt".into());
        }
        if self.r_alt {
            parts.push("RAlt".into());
        }
        if self.l_shift {
            parts.push("LShift".into());
        }
        if self.r_shift {
            parts.push("RShift".into());
        }
        if self.l_win {
            parts.push("LWin".into());
        }
        if self.r_win {
            parts.push("RWin".into());
        }
        for i in 0..16 {
            if (self.user_mods & (1 << i)) != 0 {
                let name = user_mod_names
                    .get(i)
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("Mod{}", i + 1));
                parts.push(name);
            }
        }
        parts.join(" + ")
    }
}

/// 将 Windows Virtual-Key 码转换为标准可读名称
pub fn vk_name(vk: u16) -> String {
    match vk {
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0C => "Clear".into(),
        0x0D => "Enter".into(),
        0x10 => "Shift".into(),
        0x11 => "Ctrl".into(),
        0x12 => "Alt".into(),
        0x13 => "Pause".into(),
        0x14 => "Caps Lock".into(),
        0x15 => "IME Kana".into(),
        0x17 => "IME Junja".into(),
        0x18 => "IME Final".into(),
        0x19 => "IME Kanji".into(),
        0x1B => "Escape".into(),
        0x1C => "IME Convert".into(),
        0x1D => "IME NonConvert".into(),
        0x1E => "IME Accept".into(),
        0x1F => "IME Mode Change".into(),
        0x20 => "Space".into(),
        0x21 => "Page Up".into(),
        0x22 => "Page Down".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x29 => "Select".into(),
        0x2A => "Print".into(),
        0x2B => "Execute".into(),
        0x2C => "Prt Sc".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x2F => "Help".into(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x5B => "LWin".into(),
        0x5C => "RWin".into(),
        0x5D => "Context Menu".into(),
        0x5F => "Sleep".into(),
        0x60..=0x69 => format!("Numpad {}", vk - 0x60),
        0x6A => "Numpad Multiply".into(),
        0x6B => "Numpad Add".into(),
        0x6C => "Numpad Separator".into(),
        0x6D => "Numpad Subtract".into(),
        0x6E => "Numpad Decimal".into(),
        0x6F => "Numpad Divide".into(),
        // 0x70..=0x87 = F1..F24（含 F21-F24）
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x90 => "Num Lock".into(),
        0x91 => "Scroll Lock".into(),
        0x92 => "OEM FJ Jisho".into(),
        0xA0 => "LShift".into(),
        0xA1 => "RShift".into(),
        0xA2 => "LCtrl".into(),
        0xA3 => "RCtrl".into(),
        0xA4 => "LAlt".into(),
        0xA5 => "RAlt".into(),
        0xA6 => "Browser Back".into(),
        0xA7 => "Browser Forward".into(),
        0xA8 => "Browser Refresh".into(),
        0xA9 => "Browser Stop".into(),
        0xAA => "Browser Search".into(),
        0xAB => "Browser Favorites".into(),
        0xAC => "Browser Home".into(),
        0xAD => "Volume Mute".into(),
        0xAE => "Volume Down".into(),
        0xAF => "Volume Up".into(),
        0xB0 => "Media Next Track".into(),
        0xB1 => "Media Previous Track".into(),
        0xB2 => "Media Stop".into(),
        0xB3 => "Media Play/Pause".into(),
        0xB4 => "Launch Mail".into(),
        0xB5 => "Launch Media Select".into(),
        0xB6 => "Application 1".into(),
        0xB7 => "Application 2".into(),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        0xDF => "OEM 8".into(),
        // ISO 键盘左 Shift 旁的额外键（VK_OEM_102，< > | \）
        0xE2 => "OEM 102 (< >)".into(),
        0xE5 => "IME Process".into(),
        0xF6 => "Attn".into(),
        0xF7 => "CrSel".into(),
        0xF8 => "ExSel".into(),
        0xF9 => "Erase EOF".into(),
        0xFA => "Play".into(),
        0xFB => "Zoom".into(),
        0xFC => "NoName".into(),
        0xFD => "PA1".into(),
        0xFE => "OEM Clear".into(),
        other => format!("VK_{:02X}", other),
    }
}

/// 下拉选择框中所有常用物理缺失/特殊按键与鼠标按钮列表
pub fn all_selectable_keys() -> Vec<InputKey> {
    let mut list = vec![
        InputKey::MouseLeft,
        InputKey::MouseRight,
        InputKey::MouseMiddle,
        InputKey::MouseX1,
        InputKey::MouseX2,
        InputKey::MouseWheelUp,
        InputKey::MouseWheelDown,
        InputKey::MouseWheelLeft,
        InputKey::MouseWheelRight,
    ];
    // 常用控制与导航键
    let specials: &[u16] = &[
        0x08, 0x09, 0x0C, 0x0D, 0x13, 0x14, 0x1B, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27,
        0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x5B, 0x5C, 0x5D, 0x5F, 0x90, 0x91, 0xA0,
        0xA1, 0xA2, 0xA3, 0xA4, 0xA5,
    ];
    for &vk in specials {
        list.push(InputKey::VirtualKey(vk));
    }
    // 0-9, A-Z
    for vk in 0x30..=0x39 {
        list.push(InputKey::VirtualKey(vk));
    }
    for vk in 0x41..=0x5A {
        list.push(InputKey::VirtualKey(vk));
    }
    // F1-F24
    for vk in 0x70..=0x87 {
        list.push(InputKey::VirtualKey(vk));
    }
    // 小键盘全量（含 0x6C Separator；小键盘 Enter 与主键盘同 VK 靠 extended 区分）
    for vk in 0x60..=0x6F {
        list.push(InputKey::VirtualKey(vk));
    }
    // OEM 符号键（含 ISO 0xE2）
    for &vk in &[
        0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xC0, 0xDB, 0xDC, 0xDD, 0xDE, 0xDF, 0xE2,
    ] {
        list.push(InputKey::VirtualKey(vk));
    }
    // 多媒体与浏览器键
    for vk in 0xA6..=0xB7 {
        list.push(InputKey::VirtualKey(vk));
    }
    list
}

/// 将 egui 键盘按键转换为 Windows VK 码（用于界面内点击捕获，无需全局钩子也能定义热键）
///
/// 注意语义边界：
/// - egui 的 `Key::Copy/Cut/Paste` 是“复制/剪切/粘贴命令”事件，不是物理
///   C/X/V 键。旧代码把它们映射成 C/X/V，会把一次 Ctrl+C 误绑成裸 C 触发。
///   这里返回 None，界面内捕获应忽略它们（物理键由全局钩子捕获路径处理）。
/// - egui 不区分小键盘与主键盘数字/Enter（Num0..Num9 是主键盘数字行），
///   也不区分左右修饰键；小键盘键与左右修饰键只能经全局钩子捕获或下拉选择。
#[cfg(feature = "egui-ui")]
pub fn egui_key_to_vk(key: egui::Key) -> Option<u16> {
    use egui::Key;
    Some(match key {
        Key::ArrowDown => 0x28,
        Key::ArrowLeft => 0x25,
        Key::ArrowRight => 0x27,
        Key::ArrowUp => 0x26,
        Key::Escape => 0x1B,
        Key::Tab => 0x09,
        Key::Backspace => 0x08,
        Key::Enter => 0x0D,
        Key::Space => 0x20,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        // 命令语义而非物理键：不映射（见上方文档）
        Key::Copy | Key::Cut | Key::Paste => return None,
        Key::Colon | Key::Semicolon => 0xBA,
        Key::Comma => 0xBC,
        Key::Backslash => 0xDC,
        Key::Slash => 0xBF,
        Key::Pipe => 0xDC,
        Key::Questionmark => 0xBF,
        Key::OpenBracket => 0xDB,
        Key::CloseBracket => 0xDD,
        Key::Backtick => 0xC0,
        Key::Minus => 0xBD,
        Key::Period => 0xBE,
        Key::Plus | Key::Equals => 0xBB,
        Key::Quote => 0xDE,
        Key::Num0 => 0x30,
        Key::Num1 => 0x31,
        Key::Num2 => 0x32,
        Key::Num3 => 0x33,
        Key::Num4 => 0x34,
        Key::Num5 => 0x35,
        Key::Num6 => 0x36,
        Key::Num7 => 0x37,
        Key::Num8 => 0x38,
        Key::Num9 => 0x39,
        Key::A => 0x41,
        Key::B => 0x42,
        Key::C => 0x43,
        Key::D => 0x44,
        Key::E => 0x45,
        Key::F => 0x46,
        Key::G => 0x47,
        Key::H => 0x48,
        Key::I => 0x49,
        Key::J => 0x4A,
        Key::K => 0x4B,
        Key::L => 0x4C,
        Key::M => 0x4D,
        Key::N => 0x4E,
        Key::O => 0x4F,
        Key::P => 0x50,
        Key::Q => 0x51,
        Key::R => 0x52,
        Key::S => 0x53,
        Key::T => 0x54,
        Key::U => 0x55,
        Key::V => 0x56,
        Key::W => 0x57,
        Key::X => 0x58,
        Key::Y => 0x59,
        Key::Z => 0x5A,
        Key::F1 => 0x70,
        Key::F2 => 0x71,
        Key::F3 => 0x72,
        Key::F4 => 0x73,
        Key::F5 => 0x74,
        Key::F6 => 0x75,
        Key::F7 => 0x76,
        Key::F8 => 0x77,
        Key::F9 => 0x78,
        Key::F10 => 0x79,
        Key::F11 => 0x7A,
        Key::F12 => 0x7B,
        Key::F13 => 0x7C,
        Key::F14 => 0x7D,
        Key::F15 => 0x7E,
        Key::F16 => 0x7F,
        Key::F17 => 0x80,
        Key::F18 => 0x81,
        Key::F19 => 0x82,
        Key::F20 => 0x83,
        Key::F21 => 0x84,
        Key::F22 => 0x85,
        Key::F23 => 0x86,
        Key::F24 => 0x87,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_shift_scan_code_has_no_extended_bit() {
        // 右 Shift: 扫描码 0x36、无 extended —— 旧代码等 0x136 永远命中不了
        assert_eq!(vk_from_scan(0x10, 0x36, false), 0xA1);
        assert_eq!(vk_from_scan(0x10, 0x2A, false), 0xA0);
        // 即使事件误带 extended，Shift 仍只看扫描码
        assert_eq!(vk_from_scan(0x10, 0x36, true), 0xA1);
    }

    #[test]
    fn left_right_ctrl_alt_by_extended() {
        assert_eq!(vk_from_scan(0x11, 0x1D, false), 0xA2);
        assert_eq!(vk_from_scan(0x11, 0x1D, true), 0xA3);
        assert_eq!(vk_from_scan(0x12, 0x38, false), 0xA4);
        assert_eq!(vk_from_scan(0x12, 0x38, true), 0xA5);
        // 普通键与已区分左右的码原样返回
        assert_eq!(vk_from_scan(0x41, 0x1E, false), 0x41);
        assert_eq!(vk_from_scan(0xA1, 0x36, false), 0xA1);
    }

    #[test]
    fn extended_matching_distinguishes_numpad_enter() {
        let enter = InputKey::VirtualKey(0x0D);
        assert!(extended_matches(enter, false, false));
        assert!(extended_matches(enter, true, true));
        assert!(!extended_matches(enter, false, true));
        assert!(!extended_matches(enter, true, false));
        // 右 Shift 归一化：配置/事件任一侧误存 extended 都不影响匹配
        let rshift = InputKey::VirtualKey(0xA1);
        assert!(extended_matches(rshift, true, false));
        assert!(!vk_send_extended(0xA1, true));
        // 右 Ctrl/Alt 发送时必须带 extended
        assert!(vk_send_extended(0xA3, false));
        assert!(vk_send_extended(0xA5, false));
    }

    #[test]
    fn vk_names_cover_f21_f24_numpad_separator_iso() {
        assert_eq!(vk_name(0x84), "F21");
        assert_eq!(vk_name(0x87), "F24");
        assert_eq!(vk_name(0x6C), "Numpad Separator");
        assert!(vk_name(0xE2).contains("OEM 102"));
        let keys = all_selectable_keys();
        for vk in [0x84u16, 0x85, 0x86, 0x87, 0x6C, 0xE2] {
            assert!(keys.contains(&InputKey::VirtualKey(vk)), "missing {vk:#x}");
        }
    }

    #[cfg(feature = "egui-ui")]
    #[test]
    fn egui_copy_cut_paste_are_not_physical_keys() {
        assert_eq!(egui_key_to_vk(egui::Key::Copy), None);
        assert_eq!(egui_key_to_vk(egui::Key::Cut), None);
        assert_eq!(egui_key_to_vk(egui::Key::Paste), None);
        assert_eq!(egui_key_to_vk(egui::Key::F21), Some(0x84));
        assert_eq!(egui_key_to_vk(egui::Key::F24), Some(0x87));
    }

    #[test]
    fn virtual_key_deserialize_validates_range() {
        let ok: InputKey = serde_json::from_str(r#"{"VirtualKey":120}"#).unwrap();
        assert_eq!(ok, InputKey::VirtualKey(120));
        let mouse: InputKey = serde_json::from_str(r#""MouseX1""#).unwrap();
        assert_eq!(mouse, InputKey::MouseX1);
        // 鼠标 VK、保留值、越界值全部拒绝
        for bad in [
            r#"{"VirtualKey":0}"#,
            r#"{"VirtualKey":1}"#,
            r#"{"VirtualKey":7}"#,
            r#"{"VirtualKey":255}"#,
            r#"{"VirtualKey":4096}"#,
        ] {
            assert!(serde_json::from_str::<InputKey>(bad).is_err(), "{bad}");
        }
        // 序列化格式与旧版一致
        assert_eq!(
            serde_json::to_string(&InputKey::VirtualKey(0x78)).unwrap(),
            r#"{"VirtualKey":120}"#
        );
    }
}
