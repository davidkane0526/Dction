//! `%km_*` 模板展开（时间、日期、剪贴板、选中文本、大小写与键盘布局互转、虚拟按键）。
//!
//! 安全模型（修复审计 P0-4「剪贴板文本可注入虚拟按键」）：
//! 所有展开都对**原模板**做单次扫描。剪贴板/选中文本是**不透明插入值**，
//! 只被拼进结果，绝不被二次扫描，因此其中出现的 `%km_vk_enter`、`%km_YYYY`
//! 等字样只会作为普通文本输出，不会变成按键或日期。
//! `%km_vk_*` 按键令牌只从原模板中解析。
//!
//! 令牌边界：令牌后紧跟字母/数字/下划线时不算命中（例如 `%km_cbtextfoo`、
//! `%km_vk_upstairs`、`%km_cbtext_ucx` 都是普通文本），避免误触发。
//! 多个令牌可匹配时取最长者（例如 `%km_MMMMM` 不会被 `%km_MMMM` 截断，
//! `%km_cbtext_skl_enru` 不会被 `%km_cbtext` 截断）。

use chrono::{Datelike, Local, Timelike};
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::vault::Secret;

/// Type Text 动作解析后的步骤（普通文本片段或虚拟键控制令牌）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeToken {
    Text(String),
    VirtualKeyPress(u16),
    ModifierDown(u16),
    ModifierUp(u16),
    /// 保密内容的名字，由要打字的一方去取
    Secret(String),
}

/// 剪贴板/选中文本的变换方式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextTransform {
    Plain,
    Upper,
    Lower,
    LayoutEnRu,
    LayoutDeRu,
}

/// 令牌种类（内部）
#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Clipboard(TextTransform),
    Selected(TextTransform),
    /// 日期/时间令牌，值为完整令牌文本（如 `%km_YYYY`），展开时按需格式化
    DateTime(&'static str),
    /// 虚拟按键令牌，附带可读名称（预览占位用）
    VirtualKey(TypeToken, &'static str),
}

/// 全部已知令牌。匹配时在所有候选中取最长命中者，因此表内顺序不重要。
const TOKENS: &[(&str, TokenKind)] = &[
    // 剪贴板文本
    (
        "%km_cbtext_skl_enru",
        TokenKind::Clipboard(TextTransform::LayoutEnRu),
    ),
    (
        "%km_cbtext_skl_deru",
        TokenKind::Clipboard(TextTransform::LayoutDeRu),
    ),
    ("%km_cbtext_uc", TokenKind::Clipboard(TextTransform::Upper)),
    ("%km_cbtext_lc", TokenKind::Clipboard(TextTransform::Lower)),
    ("%km_cbtext", TokenKind::Clipboard(TextTransform::Plain)),
    // 选中文本
    (
        "%km_seltext_skl_enru",
        TokenKind::Selected(TextTransform::LayoutEnRu),
    ),
    (
        "%km_seltext_skl_deru",
        TokenKind::Selected(TextTransform::LayoutDeRu),
    ),
    ("%km_seltext_uc", TokenKind::Selected(TextTransform::Upper)),
    ("%km_seltext_lc", TokenKind::Selected(TextTransform::Lower)),
    ("%km_seltext", TokenKind::Selected(TextTransform::Plain)),
    // 虚拟按键（只从原模板解析）
    (
        "%km_vk_shift_down",
        TokenKind::VirtualKey(TypeToken::ModifierDown(0xA0), "Shift down"),
    ),
    (
        "%km_vk_shift_up",
        TokenKind::VirtualKey(TypeToken::ModifierUp(0xA0), "Shift up"),
    ),
    (
        "%km_vk_ctrl_down",
        TokenKind::VirtualKey(TypeToken::ModifierDown(0xA2), "Ctrl down"),
    ),
    (
        "%km_vk_ctrl_up",
        TokenKind::VirtualKey(TypeToken::ModifierUp(0xA2), "Ctrl up"),
    ),
    (
        "%km_vk_pagedown",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x22), "PageDown"),
    ),
    (
        "%km_vk_pageup",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x21), "PageUp"),
    ),
    (
        "%km_vk_enter",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x0D), "Enter"),
    ),
    (
        "%km_vk_right",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x27), "Right"),
    ),
    (
        "%km_vk_left",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x25), "Left"),
    ),
    (
        "%km_vk_down",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x28), "Down"),
    ),
    (
        "%km_vk_home",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x24), "Home"),
    ),
    (
        "%km_vk_end",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x23), "End"),
    ),
    (
        "%km_vk_ins",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x2D), "Insert"),
    ),
    (
        "%km_vk_del",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x2E), "Delete"),
    ),
    (
        "%km_vk_esc",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x1B), "Esc"),
    ),
    (
        "%km_vk_tab",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x09), "Tab"),
    ),
    (
        "%km_vk_bs",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x08), "Backspace"),
    ),
    (
        "%km_vk_up",
        TokenKind::VirtualKey(TypeToken::VirtualKeyPress(0x26), "Up"),
    ),
    // 日期与时间（对应原版 0x005a8610..0x005a8834）
    ("%km_MMMMM", TokenKind::DateTime("%km_MMMMM")),
    ("%km_MMMM", TokenKind::DateTime("%km_MMMM")),
    ("%km_MMM", TokenKind::DateTime("%km_MMM")),
    ("%km_YYYY", TokenKind::DateTime("%km_YYYY")),
    ("%km_TOD", TokenKind::DateTime("%km_TOD")),
    ("%km_Tod", TokenKind::DateTime("%km_Tod")),
    ("%km_tod", TokenKind::DateTime("%km_tod")),
    ("%km_DOW", TokenKind::DateTime("%km_DOW")),
    ("%km_Dow", TokenKind::DateTime("%km_Dow")),
    ("%km_dow", TokenKind::DateTime("%km_dow")),
    ("%km_DW", TokenKind::DateTime("%km_DW")),
    ("%km_Dw", TokenKind::DateTime("%km_Dw")),
    ("%km_dw", TokenKind::DateTime("%km_dw")),
    ("%km_0D", TokenKind::DateTime("%km_0D")),
    ("%km_DD", TokenKind::DateTime("%km_DD")),
    ("%km_0M", TokenKind::DateTime("%km_0M")),
    ("%km_MM", TokenKind::DateTime("%km_MM")),
    ("%km_0Y", TokenKind::DateTime("%km_0Y")),
    ("%km_YY", TokenKind::DateTime("%km_YY")),
    ("%km_0H", TokenKind::DateTime("%km_0H")),
    ("%km_HH", TokenKind::DateTime("%km_HH")),
    ("%km_0h", TokenKind::DateTime("%km_0h")),
    ("%km_hh", TokenKind::DateTime("%km_hh")),
    ("%km_0m", TokenKind::DateTime("%km_0m")),
    ("%km_mm", TokenKind::DateTime("%km_mm")),
    ("%km_0s", TokenKind::DateTime("%km_0s")),
    ("%km_ss", TokenKind::DateTime("%km_ss")),
    ("%km_Y", TokenKind::DateTime("%km_Y")),
    ("%km_H", TokenKind::DateTime("%km_H")),
    ("%km_h", TokenKind::DateTime("%km_h")),
    ("%km_m", TokenKind::DateTime("%km_m")),
    ("%km_s", TokenKind::DateTime("%km_s")),
    ("%km_D", TokenKind::DateTime("%km_D")),
    ("%km_M", TokenKind::DateTime("%km_M")),
];

/// 令牌后一个字符是否构成「令牌延续」（字母/数字/下划线）。
/// 若是，则该处不算令牌命中（`%km_cbtextfoo`、`%km_vk_upstairs` 等为普通文本）。
fn is_token_continuation(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// 在 `rest` 开头尝试匹配一个令牌，返回 (令牌字节长度, 种类)。
/// 多个候选命中时取最长者；命中还须通过令牌边界检查。
#[cfg(test)]
pub fn known(token: &str) -> bool {
    match_token(token).is_some_and(|(n, _)| n == token.len())
}

fn match_token(rest: &str) -> Option<(usize, &'static TokenKind)> {
    if !rest.starts_with("%km_") {
        return None;
    }
    let mut best: Option<(usize, &'static TokenKind)> = None;
    for (pat, kind) in TOKENS {
        if !rest.starts_with(pat) {
            continue;
        }
        // 边界检查：令牌后紧跟字母/数字/下划线则不是这个令牌
        if let Some(next) = rest[pat.len()..].chars().next() {
            if is_token_continuation(next) {
                continue;
            }
        }
        if best.map_or(true, |(best_len, _)| pat.len() > best_len) {
            best = Some((pat.len(), kind));
        }
    }
    best
}

/// 变量写作 `%km_var{名字}`，返回 (字节长度, 名字)。
fn variable_token(rest: &str) -> Option<(usize, &str)> {
    named_token(rest, "%km_var{")
}

/// 保密内容写作 `%km_secret{名字}`。
fn secret_token(rest: &str) -> Option<(usize, &str)> {
    named_token(rest, "%km_secret{")
}

fn named_token<'a>(rest: &'a str, head: &str) -> Option<(usize, &'a str)> {
    let tail = rest.strip_prefix(head)?;
    let end = tail.find('}')?;
    let name = &tail[..end];
    crate::flow::valid_name(name).then_some((rest.len() - tail.len() + end + 1, name))
}

/// 展开过程中的按需缓存：只计算模板里实际用到的剪贴板/选中文本变换，
/// 同一变换多次出现也只算一次。
#[derive(Default)]
struct TransformCache {
    cb_upper: Option<String>,
    cb_lower: Option<String>,
    cb_enru: Option<String>,
    cb_deru: Option<String>,
    sel_upper: Option<String>,
    sel_lower: Option<String>,
    sel_enru: Option<String>,
    sel_deru: Option<String>,
}

fn cached<'a>(slot: &'a mut Option<String>, compute: impl FnOnce() -> String) -> &'a str {
    if slot.is_none() {
        *slot = Some(compute());
    }
    // 上面已保证为 Some；用 as_deref 避免 unwrap
    slot.as_deref().unwrap_or("")
}

impl TransformCache {
    fn clipboard<'a>(&'a mut self, t: TextTransform, clipboard_text: &'a str) -> &'a str {
        match t {
            TextTransform::Plain => clipboard_text,
            TextTransform::Upper => cached(&mut self.cb_upper, || clipboard_text.to_uppercase()),
            TextTransform::Lower => cached(&mut self.cb_lower, || clipboard_text.to_lowercase()),
            TextTransform::LayoutEnRu => {
                cached(&mut self.cb_enru, || switch_layout_en_ru(clipboard_text))
            }
            TextTransform::LayoutDeRu => {
                cached(&mut self.cb_deru, || switch_layout_de_ru(clipboard_text))
            }
        }
    }

    fn selected<'a>(&'a mut self, t: TextTransform, selected_text: &'a str) -> &'a str {
        match t {
            TextTransform::Plain => selected_text,
            TextTransform::Upper => cached(&mut self.sel_upper, || selected_text.to_uppercase()),
            TextTransform::Lower => cached(&mut self.sel_lower, || selected_text.to_lowercase()),
            TextTransform::LayoutEnRu => {
                cached(&mut self.sel_enru, || switch_layout_en_ru(selected_text))
            }
            TextTransform::LayoutDeRu => {
                cached(&mut self.sel_deru, || switch_layout_de_ru(selected_text))
            }
        }
    }
}

fn month_full_name(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

fn month_short_name(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

fn weekday_full_name(weekday: chrono::Weekday) -> &'static str {
    match weekday {
        chrono::Weekday::Sun => "Sunday",
        chrono::Weekday::Mon => "Monday",
        chrono::Weekday::Tue => "Tuesday",
        chrono::Weekday::Wed => "Wednesday",
        chrono::Weekday::Thu => "Thursday",
        chrono::Weekday::Fri => "Friday",
        chrono::Weekday::Sat => "Saturday",
    }
}

/// 按需格式化单个日期/时间令牌（只算用到的那个）。
///
/// `%km_MMMMM` 与 `%km_MMMM`：无原版证据表明二者不同（MECHANICS 未记录），
/// 保持与既有克隆版一致，二者都展开为月份全名；最长匹配保证 `%km_MMMMM`
/// 不会被截断成「全名 + M」。
fn format_datetime_token(token: &str, now: &chrono::DateTime<Local>) -> String {
    let year = now.year();
    let month = now.month();
    let day = now.day();
    match token {
        "%km_MMMMM" | "%km_MMMM" => month_full_name(month).to_string(),
        "%km_MMM" => month_short_name(month).to_string(),
        "%km_YYYY" => format!("{:04}", year),
        "%km_TOD" => if now.hour12().0 { "PM" } else { "AM" }.to_string(),
        "%km_Tod" => if now.hour12().0 { "Pm" } else { "Am" }.to_string(),
        "%km_tod" => if now.hour12().0 { "pm" } else { "am" }.to_string(),
        "%km_DOW" => weekday_full_name(now.weekday()).to_uppercase(),
        "%km_Dow" => weekday_full_name(now.weekday()).to_string(),
        "%km_dow" => weekday_full_name(now.weekday()).to_lowercase(),
        "%km_DW" => weekday_full_name(now.weekday())[..3].to_uppercase(),
        "%km_Dw" => weekday_full_name(now.weekday())[..3].to_string(),
        "%km_dw" => weekday_full_name(now.weekday())[..3].to_lowercase(),
        "%km_0D" | "%km_DD" => format!("{:02}", day),
        "%km_0M" | "%km_MM" => format!("{:02}", month),
        "%km_0Y" | "%km_YY" => format!("{:02}", year.rem_euclid(100)),
        "%km_0H" | "%km_HH" => format!("{:02}", now.hour()),
        "%km_0h" | "%km_hh" => format!("{:02}", now.hour12().1),
        "%km_0m" | "%km_mm" => format!("{:02}", now.minute()),
        "%km_0s" | "%km_ss" => format!("{:02}", now.second()),
        "%km_Y" => format!("{}", year.rem_euclid(100)),
        "%km_H" => format!("{}", now.hour()),
        "%km_h" => format!("{}", now.hour12().1),
        "%km_m" => format!("{}", now.minute()),
        "%km_s" => format!("{}", now.second()),
        "%km_D" => format!("{}", day),
        "%km_M" => format!("{}", month),
        _ => token.to_string(),
    }
}

/// 扫描产出的片段（内部）
enum ScanPiece {
    Text(String),
    Key(TypeToken, &'static str),
    Secret(String),
}

/// 单次扫描原模板，产出文本/按键片段。文本片段包含不透明插入的
/// 剪贴板/选中文本与展开后的日期；插入值永不回扫，因此不可能
/// 产生按键令牌或二次展开。`%km_vk_*` 只从原模板解析。
fn scan_template(input: &str, clipboard_text: &str, selected_text: &str) -> Vec<ScanPiece> {
    let mut pieces: Vec<ScanPiece> = Vec::new();
    let mut buf = String::new();
    let mut cache = TransformCache::default();
    let mut now: Option<chrono::DateTime<Local>> = None;
    let mut rest = input;
    while !rest.is_empty() {
        if rest.starts_with("%km_") {
            if let Some((len, name)) = variable_token(rest) {
                // 和剪贴板一样，变量的内容不再扫描
                buf.push_str(&crate::flow::var(name));
                rest = &rest[len..];
                continue;
            }
            if let Some((len, name)) = secret_token(rest) {
                if !buf.is_empty() {
                    pieces.push(ScanPiece::Text(std::mem::take(&mut buf)));
                }
                pieces.push(ScanPiece::Secret(name.trim().to_owned()));
                rest = &rest[len..];
                continue;
            }
            if let Some((len, kind)) = match_token(rest) {
                match kind {
                    TokenKind::Clipboard(t) => {
                        let value = cache.clipboard(*t, clipboard_text);
                        buf.push_str(value);
                    }
                    TokenKind::Selected(t) => {
                        let value = cache.selected(*t, selected_text);
                        buf.push_str(value);
                    }
                    TokenKind::DateTime(token) => {
                        let now = *now.get_or_insert_with(Local::now);
                        buf.push_str(&format_datetime_token(token, &now));
                    }
                    TokenKind::VirtualKey(tok, name) => {
                        if !buf.is_empty() {
                            pieces.push(ScanPiece::Text(std::mem::take(&mut buf)));
                        }
                        pieces.push(ScanPiece::Key(tok.clone(), name));
                    }
                }
                rest = &rest[len..];
                continue;
            }
        }
        // 普通字符：一次推进一个 char（令牌均为 ASCII，边界安全）
        let ch_len = rest.chars().next().map_or(1, |c| c.len_utf8());
        buf.push_str(&rest[..ch_len]);
        rest = &rest[ch_len..];
    }
    if !buf.is_empty() {
        pieces.push(ScanPiece::Text(buf));
    }
    pieces
}

/// 展开文本中的所有 %km_* 动态模板为纯文本（预览及非 Type Text 场景）。
///
/// 单次扫描原模板；剪贴板/选中文本作为不透明插入值，内部的 `%km_*`
/// 字样不会被展开。原模板中的 `%km_vk_*` 按键令牌以可读占位呈现
/// （如 `[Enter]`、`[Shift down]`），不会被当作文本输入。
pub fn expand_templates(input: &str, clipboard_text: &str, selected_text: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for piece in scan_template(input, clipboard_text, selected_text) {
        match piece {
            ScanPiece::Text(text) => out.push_str(&text),
            ScanPiece::Key(_tok, name) => {
                out.push('[');
                out.push_str(name);
                out.push(']');
            }
            // 保密内容不在这里展开，保留原来的写法
            ScanPiece::Secret(name) => {
                out.push_str("%km_secret{");
                out.push_str(&name);
                out.push('}');
            }
        }
    }
    out
}

/// 文字里用到的保密内容的名字。
pub fn secrets_in(input: &str) -> Vec<String> {
    let names = scan_template(input, "", "").into_iter().filter_map(|p| match p {
        ScanPiece::Secret(n) => Some(n),
        _ => None,
    });
    names.collect()
}

/// 和 `expand_templates` 一样，但把保密内容也填进去。只给填写控件用。
/// 取不到时返回那一项的名字。
pub fn expand_with_secrets(
    input: &str,
    clipboard_text: &str,
    selected_text: &str,
    get: impl Fn(&str) -> Option<Secret>,
) -> Result<Secret, String> {
    let mut out = Secret::default();
    for piece in scan_template(input, clipboard_text, selected_text) {
        match piece {
            ScanPiece::Text(text) => out.push(&text),
            ScanPiece::Key(_, name) => out.push(&format!("[{name}]")),
            ScanPiece::Secret(name) => out.push(&get(&name).ok_or(name)?),
        }
    }
    Ok(out)
}

/// 将原模板展开为 Type Text 执行序列：普通文本片段与虚拟按键令牌。
///
/// 这是引擎应使用的入口：单次扫描原模板，剪贴板/选中文本作为不透明
/// 插入值绝不二次解析（其中含 `%km_vk_enter` 也只会打出字面文本），
/// `%km_vk_*` 只从原模板解析，并做令牌边界检查
/// （`%km_cbtextfoo`、`%km_vk_upstairs` 不误触发）。
pub fn expand_to_tokens(input: &str, clipboard: &str, selected: &str) -> Vec<TypeToken> {
    scan_template(input, clipboard, selected)
        .into_iter()
        .map(|piece| match piece {
            ScanPiece::Text(text) => TypeToken::Text(text),
            ScanPiece::Key(tok, _name) => tok,
            ScanPiece::Secret(name) => TypeToken::Secret(name),
        })
        .collect()
}

/// 旧入口，保留兼容：**只接受原模板**（等价于 `expand_to_tokens(input, "", "")`，
/// 剪贴板/选中令牌展开为空）。
///
/// 不要再把 `expand_templates` 的展开结果喂给它——展开结果里可能含剪贴板
/// 原文，二次解析会让外部文本注入按键（审计 P0-4）。引擎应改用
/// [`expand_to_tokens`] 一步完成展开与切分。
pub fn tokenize_type_text(input: &str) -> Vec<TypeToken> {
    expand_to_tokens(input, "", "")
}

/// 构建双向布局映射表（先登记正向映射，共享字符以正向优先，与旧线性查找一致）。
fn build_layout_map(from: &str, to: &str) -> HashMap<char, char> {
    let from_chars: Vec<char> = from.chars().collect();
    let to_chars: Vec<char> = to.chars().collect();
    let mut map = HashMap::with_capacity(from_chars.len() * 2);
    for (i, &c) in from_chars.iter().enumerate() {
        if let Some(&t) = to_chars.get(i) {
            map.entry(c).or_insert(t);
        }
    }
    for (i, &c) in to_chars.iter().enumerate() {
        if let Some(&f) = from_chars.get(i) {
            map.entry(c).or_insert(f);
        }
    }
    map
}

fn switch_layout(s: &str, map: &HashMap<char, char>) -> String {
    s.chars()
        .map(|c| map.get(&c).copied().unwrap_or(c))
        .collect()
}

/// 英文/俄文键盘布局字符互转（对应原版 0x005a89c8 映射表）
pub fn switch_layout_en_ru(s: &str) -> String {
    static MAP: OnceLock<HashMap<char, char>> = OnceLock::new();
    let map = MAP.get_or_init(|| {
        build_layout_map(
            "qwertyuiop[]asdfghjkl;'zxcvbnm,./QWERTYUIOP{}ASDFGHJKL:\"ZXCVBNM<>?`~@#$^&",
            "йцукенгшщзхъфывапролджэячсмитьбю.ЙЦУКЕНГШЩЗХЪФЫВАПРОЛДЖЭЯЧСМИТЬБЮ,ёЁ\"№;:?",
        )
    });
    switch_layout(s, map)
}

/// 德文/俄文键盘布局字符互转（对应原版 0x005a8b00 映射表）
pub fn switch_layout_de_ru(s: &str) -> String {
    static MAP: OnceLock<HashMap<char, char>> = OnceLock::new();
    let map = MAP.get_or_init(|| {
        build_layout_map(
            "qwertzuiopü+asdfghjklöäyxcvbnm,.-QWERTZUIOPÜ*ASDFGHJKLÖÄYXCVBNM;:_",
            "йцукенгшщзхъфывапролджэячсмитьбю.ЙЦУКЕНГШЩЗХЪФЫВАПРОЛДЖЭЯЧСМИТЬБЮ,",
        )
    });
    switch_layout(s, map)
}

/// 模板中是否含某个类别的有效令牌（带边界检查，`%km_cbtextfoo` 不算）。
fn contains_token_kind(s: &str, want_clipboard: bool) -> bool {
    let mut rest = s;
    while !rest.is_empty() {
        if rest.starts_with("%km_") {
            if let Some((len, kind)) = match_token(rest) {
                let hit = if want_clipboard {
                    matches!(kind, TokenKind::Clipboard(_))
                } else {
                    matches!(kind, TokenKind::Selected(_))
                };
                if hit {
                    return true;
                }
                rest = &rest[len..];
                continue;
            }
        }
        let ch_len = rest.chars().next().map_or(1, |c| c.len_utf8());
        rest = &rest[ch_len..];
    }
    false
}

/// 是否包含需要抓取当前选中文本的模板
pub fn needs_selected_text(s: &str) -> bool {
    contains_token_kind(s, false)
}

/// 是否包含需要读取剪贴板的模板
pub fn needs_clipboard_text(s: &str) -> bool {
    contains_token_kind(s, true)
}

/// 常用日期时间模板预设列表（用于插入模板菜单）
pub fn preset_templates(zh: bool) -> Vec<(&'static str, &'static str)> {
    if zh {
        vec![
            ("YYYY-MM-DD", "%km_YYYY-%km_0M-%km_0D"),
            (
                "YYYY-MM-DD HH:mm:ss",
                "%km_YYYY-%km_0M-%km_0D %km_0H:%km_0m:%km_0s",
            ),
            ("DD.MM.YYYY", "%km_0D.%km_0M.%km_YYYY"),
            ("HH:mm:ss (24小时)", "%km_0H:%km_0m:%km_0s"),
            ("h:mm AM/PM", "%km_h:%km_0m %km_TOD"),
            ("星期 + 日期", "%km_Dow, %km_MMMM %km_D, %km_YYYY"),
            ("选中文本", "%km_seltext"),
            ("选中文本 (大写)", "%km_seltext_uc"),
            ("选中文本 (小写)", "%km_seltext_lc"),
            ("选中文本 (EN/RU 布局转换)", "%km_seltext_skl_enru"),
            ("剪贴板文本", "%km_cbtext"),
            ("剪贴板文本 (大写)", "%km_cbtext_uc"),
            ("剪贴板文本 (小写)", "%km_cbtext_lc"),
            ("变量（把“名称”换成变量名）", "%km_var{名称}"),
            ("按键: Enter", "%km_vk_enter"),
            ("按键: Tab", "%km_vk_tab"),
            ("按键: Esc", "%km_vk_esc"),
            ("按键: Backspace", "%km_vk_bs"),
            ("按键: Delete", "%km_vk_del"),
            ("按键: Left", "%km_vk_left"),
            ("按键: Right", "%km_vk_right"),
            ("按键: Up", "%km_vk_up"),
            ("按键: Down", "%km_vk_down"),
        ]
    } else {
        vec![
            ("YYYY-MM-DD", "%km_YYYY-%km_0M-%km_0D"),
            (
                "YYYY-MM-DD HH:mm:ss",
                "%km_YYYY-%km_0M-%km_0D %km_0H:%km_0m:%km_0s",
            ),
            ("MM/DD/YYYY", "%km_0M/%km_0D/%km_YYYY"),
            ("HH:mm:ss (24h)", "%km_0H:%km_0m:%km_0s"),
            ("h:mm AM/PM", "%km_h:%km_0m %km_TOD"),
            (
                "Weekday, Month D, YYYY",
                "%km_Dow, %km_MMMM %km_D, %km_YYYY",
            ),
            ("Selected text", "%km_seltext"),
            ("Selected text (UPPERCASE)", "%km_seltext_uc"),
            ("Selected text (lowercase)", "%km_seltext_lc"),
            ("Selected text (EN/RU layout)", "%km_seltext_skl_enru"),
            ("Clipboard text", "%km_cbtext"),
            ("Clipboard text (UPPERCASE)", "%km_cbtext_uc"),
            ("Clipboard text (lowercase)", "%km_cbtext_lc"),
            ("Variable (replace \"name\")", "%km_var{name}"),
            ("Key: Enter", "%km_vk_enter"),
            ("Key: Tab", "%km_vk_tab"),
            ("Key: Esc", "%km_vk_esc"),
            ("Key: Backspace", "%km_vk_bs"),
            ("Key: Delete", "%km_vk_del"),
            ("Key: Left", "%km_vk_left"),
            ("Key: Right", "%km_vk_right"),
            ("Key: Up", "%km_vk_up"),
            ("Key: Down", "%km_vk_down"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_cannot_inject_virtual_keys() {
        // 剪贴板里的 %km_vk_enter 只能作为字面文本出现
        let tokens = expand_to_tokens("%km_cbtext", "%km_vk_enter", "");
        assert_eq!(tokens, vec![TypeToken::Text("%km_vk_enter".to_string())]);

        let tokens = expand_to_tokens("a%km_seltext b", "", "%km_vk_tab%km_vk_esc");
        assert_eq!(
            tokens,
            vec![TypeToken::Text("a%km_vk_tab%km_vk_esc b".to_string())]
        );

        // 变换后的剪贴板内容同样不二次解析
        let tokens = expand_to_tokens("%km_cbtext_uc", "%km_vk_enter", "");
        assert_eq!(tokens, vec![TypeToken::Text("%KM_VK_ENTER".to_string())]);
    }

    #[test]
    fn variables_are_inserted_as_plain_text() {
        crate::flow::set_var("模板-甲", "%km_vk_enter%km_var{模板-甲}");
        let tokens = expand_to_tokens("a%km_var{模板-甲}b%km_vk_tab", "", "");
        let text = "a%km_vk_enter%km_var{模板-甲}b".to_string();
        assert_eq!(tokens, [TypeToken::Text(text), TypeToken::VirtualKeyPress(9)]);
        assert_eq!(expand_templates("%km_var{没有}|%km_var{|%km_var{}", "", ""), "|%km_var{|%km_var{}");
    }

    #[test]
    fn secrets_only_expand_when_asked() {
        let t = "a%km_secret{码}b%km_cbtext";
        assert_eq!(expand_templates(t, "c", ""), "a%km_secret{码}bc");
        assert_eq!(secrets_in(t), ["码"]);
        let get = |n: &str| (n == "码").then(|| Secret::new("1%km_cbtext2".into()));
        let s = expand_with_secrets(t, "c", "", get).unwrap();
        assert_eq!(&*s, "a1%km_cbtext2bc", "保密内容不再扫描");
        // 剪贴板里写着保密内容的名字，也取不出来
        let s = expand_with_secrets("%km_cbtext", "%km_secret{码}", "", get).unwrap();
        assert_eq!(&*s, "%km_secret{码}");
        assert_eq!(expand_to_tokens("%km_cbtext", "%km_secret{码}", "").len(), 1);
        assert_eq!(expand_with_secrets("%km_secret{无}", "", "", get).unwrap_err(), "无");
        assert!(secrets_in("%km_secret{}").is_empty());
    }

    #[test]
    fn clipboard_templates_not_reexpanded_in_preview() {
        let out = expand_templates("%km_cbtext %km_vk_enter", "%km_YYYY", "");
        assert_eq!(out, "%km_YYYY [Enter]");
    }

    #[test]
    fn vk_tokens_from_original_template() {
        let tokens = expand_to_tokens("hi%km_vk_tab%km_vk_shift_down X%km_vk_shift_up", "", "");
        assert_eq!(
            tokens,
            vec![
                TypeToken::Text("hi".to_string()),
                TypeToken::VirtualKeyPress(0x09),
                TypeToken::ModifierDown(0xA0),
                TypeToken::Text(" X".to_string()),
                TypeToken::ModifierUp(0xA0),
            ]
        );
    }

    #[test]
    fn token_boundary_checks() {
        // 后跟字母/下划线延续字符时不误触发
        assert_eq!(
            expand_to_tokens("%km_cbtextfoo", "CB", ""),
            vec![TypeToken::Text("%km_cbtextfoo".to_string())]
        );
        assert_eq!(
            expand_to_tokens("%km_vk_upstairs", "", ""),
            vec![TypeToken::Text("%km_vk_upstairs".to_string())]
        );
        assert_eq!(
            expand_to_tokens("%km_cbtext_ucx", "cb", ""),
            vec![TypeToken::Text("%km_cbtext_ucx".to_string())]
        );
        // 标点/结尾/空格后正常触发
        assert_eq!(
            expand_to_tokens("%km_cbtext!", "CB", ""),
            vec![TypeToken::Text("CB!".to_string())]
        );
        assert_eq!(
            expand_to_tokens("%km_vk_up ", "", ""),
            vec![
                TypeToken::VirtualKeyPress(0x26),
                TypeToken::Text(" ".to_string())
            ]
        );
        assert!(!needs_clipboard_text("%km_cbtextfoo"));
        assert!(needs_clipboard_text("x %km_cbtext_uc y"));
        assert!(!needs_selected_text("%km_seltext2"));
        assert!(needs_selected_text("%km_seltext"));
    }

    #[test]
    fn longest_match_wins() {
        // %km_MMMMM 不被 %km_MMMM 截断成「全名+M」；两者当前都展开为月份全名
        let five = expand_templates("%km_MMMMM", "", "");
        let four = expand_templates("%km_MMMM", "", "");
        assert_eq!(five, four);
        assert_eq!(five, month_full_name(Local::now().month()));
        // 六个 M 时边界检查使全部候选失效，按字面输出
        assert_eq!(expand_templates("%km_MMMMMM", "", ""), "%km_MMMMMM");
        // 剪贴板长后缀优先于短前缀
        assert_eq!(expand_templates("%km_cbtext_uc", "ab", ""), "AB");
        assert_eq!(expand_templates("%km_cbtext", "ab", ""), "ab");
    }

    #[test]
    fn date_expansion() {
        let now = Local::now();
        assert_eq!(
            expand_templates("%km_YYYY", "", ""),
            format!("{:04}", now.year())
        );
        assert_eq!(
            expand_templates("%km_0M", "", ""),
            format!("{:02}", now.month())
        );
        assert_eq!(month_short_name(9), "Sep");
        assert_eq!(month_full_name(9), "September");
    }

    #[test]
    fn layout_switch_roundtrip() {
        assert_eq!(switch_layout_en_ru("q"), "й");
        assert_eq!(switch_layout_en_ru("й"), "q");
        assert_eq!(switch_layout_de_ru("z"), "н");
        assert_eq!(switch_layout_en_ru("123"), "123");
    }

    #[test]
    fn tokenize_type_text_only_parses_original() {
        assert_eq!(
            tokenize_type_text("a%km_vk_enter"),
            vec![
                TypeToken::Text("a".to_string()),
                TypeToken::VirtualKeyPress(0x0D)
            ]
        );
        // 剪贴板令牌在旧入口展开为空，不会把外部文本带进来解析
        assert_eq!(tokenize_type_text("%km_cbtext"), Vec::<TypeToken>::new());
    }
}
