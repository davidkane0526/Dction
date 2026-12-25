//! 原版 ATNSOFT Key Manager 配置迁移导入（profiles.kps / settings.dat）。
//!
//! 格式证据（不伪造解析，未知部分一律进导入报告而不是猜语义）：
//!
//! ## profiles.kps（OLE Compound File / CFB）
//! 实测样本（空 Default profile + 含动作真实样本）+ 反编译（FUN_00427a2b / FUN_00428535 /
//! FUN_00428997 / FUN_00429730 / FUN_004445b8 / FUN_004480ab）：
//! - 元数据流：`VerInfo`（8 字节：u32 major, u32 minor）、`Settings`（4 字节：当前活动
//!   profile 流 ID）、`Manager`（4 + count×4 字节：1-based 流 ID → 对象类型 ID 索引表：
//!   0=空槽、2=Profile、3=KeyCombination、6=LaunchProgram、9=SystemCommand、
//!   12=KeyBlocking、14=KeyManagerControl）。
//! - `Limitations`（可选）：应用例外规则列表（0-based 索引被动作条件 `lim_idx` 引用），
//!   模式 `0=ExceptIn / 1=OnlyIn`，条目类型 `1=AppFolder / 2=ExePath / 3=WindowTitle`。
//! - `ClipboardActions`（可选）：原版内部复制/剪切动作剪贴板记录，其流 ID 不作为活动动作
//!   也不误报为孤立流。
//! - Profile 流（type=2）：`WStr name` + `u32 entry_count` + `entry_count×12B (stream_id, flag1, flag2)`
//!   + 16×14B 用户修饰键记录（空槽 `02 00 00 00 00 00 FF×8`）。`stream_id <= 0` 为占位槽；
//!   `flag1 != 0` 导入为禁用（`enabled = false`）并提示用户。修饰键后仍有尾随字节时进报告。
//! - 动作流（通用 53B `TriggerCondition` + 类型专属载荷）：
//!   - type=3 `KeyCombination`：`WStr name` + `u32 flag_before` + `53B TriggerCondition`
//!     + `(i32 target_vk, i32 target_scan, u32 target_mods)`。
//!   - type=6 `LaunchProgram`：`WStr name` + `u32 flag_before` + `WStr path`
//!     + `53B TriggerCondition` + `u32 show_mode (SW_* 0..=11)` + `WStr params`。
//!   - type=9 `SystemCommand`：`WStr name` + `53B TriggerCondition` + `[u32; 10]`（40B）。
//!     当前仅解码已验证的「显示器电源 — 关闭」签名；未知 `[u32; 10]` 载荷绝不猜测，跳过并报告。
//!   - 其余未见载荷的类型（含 12 / 14）跳过、保留报告并标记 `Partial`。
//!
//! ## settings.dat（反编译 FUN_00426f98 / FUN_00428535 / FUN_00428997 / FUN_00427a2b）
//! - i32 version（3 或 4），随后 9 个 i32 字段；v4 时再 2 个 8 字节
//!   宏录制热键结构（vk u32 + scan u32，默认 VK_F12=0x7B / scan 0x58）；
//!   最后 i32 footer version（与 header 相同）。v3 无热键结构，默认 F12。
//! - 9 个字段的精确全局地址：
//!   - `f[0]` = `DAT_006172b4` (.data)
//!   - `f[1]` = `DAT_006172b8` (.data)
//!   - `f[2]` = `DAT_006172bc` → **反编译已确认**：`remap_programmatic_mouse`（FUN_00428997）
//!   - `f[3]` = `DAT_006172c0` → **反编译已确认**：`remap_programmatic_keys`（FUN_00428535）
//!   - `f[4]` = `DAT_006172c4` (.data)
//!   - `f[5]` = `DAT_006172cc` (.data)
//!   - `f[6]` = `DAT_0061ea54` (.bss，零初始化默认值)
//!   - `f[7]` = `DAT_006172d0` (.data)
//!   - `f[8]` = `DAT_0061ea50` → **反编译已确认**：`paused`（FUN_00427a2b / FUN_0040b5c3）
//! - 其余 5 个字段根据数值特征自动识别 `LayoutBssBoolAt6` 与 `LayoutBoolAt4` 两种排列
//!   （详见 [`detect_settings_layout`]），并在导入报告中逐项标明变更前→变更后、未变化项与
//!   跳过项；明显不合形状的值（布尔非 0/1、延时超范围）不应用，只报告原始值。
//!
//! 导入一律事务性：在候选副本上组装，全部成功才一次性替换 `cfg`，
//! 任一步失败现有配置原样不动。profiles.kps 导入为**新** profile，
//! 不覆盖现有；settings.dat 只更新选项 + 暂停 + 录制热键，不动 profiles。

use crate::keys::{is_valid_vk, InputKey, ModifierFlags};
use crate::model::{
    ActionKind, ActionNode, AppConfig, ConditionSpec, ExceptionEntry, ExceptionMode,
    ExceptionRule, ExceptionScope, MonitorOp, Profile, ScreenModeCondition, SysCommandKind,
    TriState, TriggerSpec, WindowShowMode, USER_MODIFIER_SLOTS,
};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// 导入文件大小上限（原版 profiles.kps 样本 16 KiB，settings.dat ≤60 字节；
/// 给足余量同时防呆）。
const MAX_LEGACY_FILE_BYTES: usize = 64 * 1024 * 1024;
/// 单个 CFB 流大小上限。
const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;
/// profile 名称字节数上限（含 NUL 的 UTF-16LE 字节数）。
const MAX_PROFILE_NAME_BYTES: usize = 1024;
/// 动作/规则名称及路径/参数字节数上限（含 NUL 的 UTF-16LE 字节数）。
const MAX_ACTION_STR_BYTES: usize = 65_536;
/// Manager 表项上限 / 单列表条目上限（防损坏文件 OOM）。
const MAX_MANAGER_ENTRIES: usize = 100_000;
const MAX_TREE_ENTRIES: usize = 100_000;
const MAX_LIMITATIONS: usize = 10_000;
const MAX_LIMITATION_ENTRIES: usize = 10_000;
/// 通用触发器 + 条件块固定字节数。
const TRIGGER_COND_BYTES: usize = 53;
/// 用户修饰键记录条数与单条字节数（实测样本）。
const MODIFIER_RECORDS: usize = 16;
const MODIFIER_RECORD_BYTES: usize = 14;
/// 空修饰键记录的实测字节模式。
const EMPTY_MODIFIER_RECORD: [u8; MODIFIER_RECORD_BYTES] = [
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
];

const CFB_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

// ================================================================ CFB 只读解析

/// 最小只读 OLE Compound File（CFB）解析器：header / DIFAT / FAT /
/// 目录链 / miniFAT / mini stream。只读、不写；所有链遍历带环检测与
/// 边界检查，损坏文件返回 Err 而不是 panic 或死循环。
struct Cfb<'a> {
    data: &'a [u8],
    sector_size: usize,
    mini_sector_size: usize,
    mini_cutoff: usize,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    mini_stream: Vec<u8>,
    entries: Vec<CfbEntry>,
}

#[derive(Debug, Clone)]
struct CfbEntry {
    name: String,
    /// 1=storage, 2=stream, 5=root
    obj_type: u8,
    start_sector: u32,
    size: u64,
}

fn rd_u16(data: &[u8], off: usize) -> Result<u16, String> {
    data.get(off..off + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "文件截断（读取 u16 越界）".to_string())
}

fn rd_u32(data: &[u8], off: usize) -> Result<u32, String> {
    data.get(off..off + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "文件截断（读取 u32 越界）".to_string())
}

fn rd_u64(data: &[u8], off: usize) -> Result<u64, String> {
    data.get(off..off + 8)
        .map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")))
        .ok_or_else(|| "文件截断（读取 u64 越界）".to_string())
}

fn rd_i32(data: &[u8], off: usize) -> Result<i32, String> {
    rd_u32(data, off).map(|v| v as i32)
}

fn rd_wstr(data: &[u8], off: usize, max_bytes: usize) -> Result<(String, usize), String> {
    let byte_len = rd_u32(data, off)? as usize;
    if byte_len % 2 != 0 || byte_len > max_bytes {
        return Err(format!("UTF-16 字符串字节长度异常（{byte_len}）"));
    }
    let start = off
        .checked_add(4)
        .ok_or_else(|| "UTF-16 字符串偏移溢出".to_string())?;
    let end = start
        .checked_add(byte_len)
        .ok_or_else(|| "UTF-16 字符串结束偏移溢出".to_string())?;
    let raw = data
        .get(start..end)
        .ok_or_else(|| format!("文件截断（需要读取 {byte_len} 字节 UTF-16 字符串）"))?;
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let units = match units.last() {
        Some(0) => &units[..units.len() - 1],
        _ => &units[..],
    };
    let s = String::from_utf16(units).map_err(|_| "字符串不是合法 UTF-16LE".to_string())?;
    Ok((s, end))
}

impl<'a> Cfb<'a> {
    fn parse(data: &'a [u8]) -> Result<Self, String> {
        if data.len() < 512 {
            return Err(format!(
                "文件太小（{} 字节），不是有效的 profiles.kps（OLE 复合文件至少 512 字节）",
                data.len()
            ));
        }
        if data[..8] != CFB_MAGIC {
            return Err("文件头不是 OLE Compound File（D0CF11E0），不是有效的 profiles.kps".into());
        }
        let sector_shift = rd_u16(data, 30)?;
        let mini_sector_shift = rd_u16(data, 32)?;
        // 规范：sector 512（v3）或 4096（v4）；mini sector 64。
        if !(9..=12).contains(&sector_shift) {
            return Err(format!("CFB sector 大小异常（shift={sector_shift}），已拒绝导入"));
        }
        if !(6..=sector_shift).contains(&mini_sector_shift) {
            return Err(format!(
                "CFB mini sector 大小异常（shift={mini_sector_shift}），已拒绝导入"
            ));
        }
        let sector_size = 1usize << sector_shift;
        let mini_sector_size = 1usize << mini_sector_shift;
        let first_dir_sector = rd_u32(data, 48)?;
        let mini_cutoff = rd_u32(data, 56)? as usize;
        let first_mini_fat_sector = rd_u32(data, 60)?;
        let first_difat_sector = rd_u32(data, 68)?;

        let sector = |idx: u32| -> Result<&'a [u8], String> {
            let start = 512usize
                .checked_add((idx as usize).checked_mul(sector_size).ok_or("CFB sector 偏移溢出")?)
                .ok_or("CFB sector 偏移溢出")?;
            data.get(start..start + sector_size)
                .ok_or_else(|| format!("CFB sector {idx} 超出文件范围，文件已损坏"))
        };

        // DIFAT：header 内 109 项 + 额外 DIFAT sector 链（末项为下一 DIFAT sector）。
        let mut fat_sectors: Vec<u32> = Vec::new();
        for i in 0..109 {
            let v = rd_u32(data, 76 + i * 4)?;
            if v < 0xFFFF_FFFA {
                fat_sectors.push(v);
            }
        }
        let mut difat_sector = first_difat_sector;
        let mut seen = HashSet::new();
        while difat_sector < 0xFFFF_FFFA {
            if !seen.insert(difat_sector) {
                return Err("CFB DIFAT 链成环，文件已损坏".into());
            }
            let sec = sector(difat_sector)?;
            let per = sector_size / 4;
            for i in 0..per - 1 {
                let v = rd_u32(sec, i * 4)?;
                if v < 0xFFFF_FFFA {
                    fat_sectors.push(v);
                }
            }
            difat_sector = rd_u32(sec, (per - 1) * 4)?;
        }

        // FAT
        let mut fat: Vec<u32> = Vec::new();
        for &fs in &fat_sectors {
            let sec = sector(fs)?;
            for i in 0..sector_size / 4 {
                fat.push(rd_u32(sec, i * 4)?);
            }
        }
        if fat.is_empty() {
            return Err("CFB 无 FAT，文件已损坏".into());
        }

        // 沿 FAT 链读取（带环检测与大小上限）。
        let read_fat_chain = |start: u32, size: usize| -> Result<Vec<u8>, String> {
            if size > MAX_STREAM_BYTES {
                return Err(format!("CFB 流过大（{size} 字节），已拒绝导入"));
            }
            let mut out = Vec::with_capacity(size);
            let mut cur = start;
            let mut seen = HashSet::new();
            while cur < 0xFFFF_FFFA {
                if !seen.insert(cur) {
                    return Err("CFB FAT 链成环，文件已损坏".into());
                }
                out.extend_from_slice(sector(cur)?);
                if out.len() >= size && size > 0 {
                    break;
                }
                cur = *fat
                    .get(cur as usize)
                    .ok_or_else(|| format!("CFB FAT 下标 {cur} 越界，文件已损坏"))?;
            }
            if out.len() < size {
                return Err(format!(
                    "CFB 流截断（期望 {size} 字节，链上只有 {} 字节），文件已损坏",
                    out.len()
                ));
            }
            out.truncate(size);
            Ok(out)
        };

        // 目录链：每项 128 字节，整链读取（大小未知，上限 1 MiB）。
        let dir_bytes = {
            let mut out = Vec::new();
            let mut cur = first_dir_sector;
            let mut seen = HashSet::new();
            while cur < 0xFFFF_FFFA {
                if !seen.insert(cur) {
                    return Err("CFB 目录链成环，文件已损坏".into());
                }
                out.extend_from_slice(sector(cur)?);
                if out.len() > (1 << 20) {
                    return Err("CFB 目录过大，已拒绝导入".into());
                }
                cur = *fat
                    .get(cur as usize)
                    .ok_or_else(|| format!("CFB FAT 下标 {cur} 越界，文件已损坏"))?;
            }
            out
        };
        let mut entries = Vec::new();
        for chunk in dir_bytes.chunks_exact(128) {
            let name_len = rd_u16(chunk, 64)? as usize; // 含结尾 NUL 的字节数
            if name_len == 0 {
                continue;
            }
            if name_len > 64 || name_len % 2 != 0 {
                return Err(format!("CFB 目录项名称长度异常（{name_len}），文件已损坏"));
            }
            let units: Vec<u16> = chunk[..name_len - 2]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            let name = String::from_utf16(&units)
                .map_err(|_| "CFB 目录项名称不是合法 UTF-16，文件已损坏".to_string())?;
            entries.push(CfbEntry {
                name,
                obj_type: chunk[66],
                start_sector: rd_u32(chunk, 116)?,
                size: rd_u64(chunk, 120)?,
            });
        }
        if entries.is_empty() {
            return Err("CFB 目录为空，文件已损坏".into());
        }

        // miniFAT
        let mut mini_fat: Vec<u32> = Vec::new();
        if first_mini_fat_sector < 0xFFFF_FFFA {
            let mf = {
                let mut out = Vec::new();
                let mut cur = first_mini_fat_sector;
                let mut seen = HashSet::new();
                while cur < 0xFFFF_FFFA {
                    if !seen.insert(cur) {
                        return Err("CFB miniFAT 链成环，文件已损坏".into());
                    }
                    out.extend_from_slice(sector(cur)?);
                    if out.len() > MAX_STREAM_BYTES {
                        return Err("CFB miniFAT 过大，已拒绝导入".into());
                    }
                    cur = *fat
                        .get(cur as usize)
                        .ok_or_else(|| format!("CFB FAT 下标 {cur} 越界，文件已损坏"))?;
                }
                out
            };
            for i in 0..mf.len() / 4 {
                mini_fat.push(rd_u32(&mf, i * 4)?);
            }
        }

        // root entry 的普通流即 mini stream 容器。
        let root = entries
            .iter()
            .find(|e| e.obj_type == 5)
            .ok_or("CFB 无 root entry，文件已损坏")?;
        let mini_stream = if root.size == 0 {
            Vec::new()
        } else {
            read_fat_chain(root.start_sector, root.size as usize)?
        };

        Ok(Self {
            data,
            sector_size,
            mini_sector_size,
            mini_cutoff,
            fat,
            mini_fat,
            mini_stream,
            entries,
        })
    }

    fn sector(&self, idx: u32) -> Result<&'a [u8], String> {
        let start = 512usize
            .checked_add(
                (idx as usize)
                    .checked_mul(self.sector_size)
                    .ok_or("CFB sector 偏移溢出")?,
            )
            .ok_or("CFB sector 偏移溢出")?;
        self.data
            .get(start..start + self.sector_size)
            .ok_or_else(|| format!("CFB sector {idx} 超出文件范围，文件已损坏"))
    }

    /// 读取一个 stream entry 的全部内容（mini stream 与普通流自动区分）。
    fn read_stream(&self, entry: &CfbEntry) -> Result<Vec<u8>, String> {
        let size = entry.size as usize;
        if size > MAX_STREAM_BYTES {
            return Err(format!(
                "CFB 流「{}」过大（{size} 字节），已拒绝导入",
                entry.name
            ));
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        if size < self.mini_cutoff && entry.obj_type != 5 {
            // mini stream：沿 miniFAT 链在 mini_stream 容器内取 mini sector。
            let mut out = Vec::with_capacity(size);
            let mut cur = entry.start_sector;
            let mut seen = HashSet::new();
            while cur < 0xFFFF_FFFA {
                if !seen.insert(cur) {
                    return Err(format!("CFB 流「{}」miniFAT 链成环，文件已损坏", entry.name));
                }
                let start = (cur as usize)
                    .checked_mul(self.mini_sector_size)
                    .ok_or("CFB mini sector 偏移溢出")?;
                let chunk = self
                    .mini_stream
                    .get(start..start + self.mini_sector_size)
                    .ok_or_else(|| {
                        format!("CFB 流「{}」mini sector {cur} 越界，文件已损坏", entry.name)
                    })?;
                out.extend_from_slice(chunk);
                if out.len() >= size {
                    break;
                }
                cur = *self
                    .mini_fat
                    .get(cur as usize)
                    .ok_or_else(|| format!("CFB miniFAT 下标 {cur} 越界，文件已损坏"))?;
            }
            if out.len() < size {
                return Err(format!(
                    "CFB 流「{}」截断（期望 {size} 字节，链上只有 {} 字节），文件已损坏",
                    entry.name,
                    out.len()
                ));
            }
            out.truncate(size);
            Ok(out)
        } else {
            let mut out = Vec::with_capacity(size);
            let mut cur = entry.start_sector;
            let mut seen = HashSet::new();
            while cur < 0xFFFF_FFFA {
                if !seen.insert(cur) {
                    return Err(format!("CFB 流「{}」FAT 链成环，文件已损坏", entry.name));
                }
                out.extend_from_slice(self.sector(cur)?);
                if out.len() >= size {
                    break;
                }
                cur = *self
                    .fat
                    .get(cur as usize)
                    .ok_or_else(|| format!("CFB FAT 下标 {cur} 越界，文件已损坏"))?;
            }
            if out.len() < size {
                return Err(format!(
                    "CFB 流「{}」截断（期望 {size} 字节，链上只有 {} 字节），文件已损坏",
                    entry.name,
                    out.len()
                ));
            }
            out.truncate(size);
            Ok(out)
        }
    }
}

// ================================================================ profiles.kps

/// 一条用户修饰键记录（14 字节原始数据；字段语义无证据，不猜测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyModifierRecord {
    pub raw: [u8; MODIFIER_RECORD_BYTES],
}

impl LegacyModifierRecord {
    pub fn is_empty(&self) -> bool {
        self.raw == EMPTY_MODIFIER_RECORD
    }
    pub fn hex(&self) -> String {
        self.raw
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Profile 流中的动作树条目（12 字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyTreeEntry {
    pub stream_id: i32,
    /// 实测：0=启用，非 0（样本中为 1）导入为禁用并进报告。
    pub flag1: i32,
    pub flag2: i32,
}

/// `Limitations` 流中的单条匹配项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyLimitationEntry {
    pub value: String,
    /// 1=AppFolder, 2=ExePath, 3=WindowTitle（FUN_004445b8）。
    pub entry_type: u32,
    /// 0=顶级项，非 0=嵌套窗口标题子过滤。
    pub sub_flag: u32,
}

/// `Limitations` 流中的一条命名例外规则（0-based 索引被 `lim_idx` 引用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyLimitation {
    pub name: String,
    pub auto_name: bool,
    /// 0=ExceptIn, 1=OnlyIn（FUN_004445b8）。
    pub mode: u32,
    pub entries: Vec<LegacyLimitationEntry>,
}

/// 动作流中通用的 53 字节 Trigger + Condition 块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyTriggerCondition {
    pub trigger_vk: i32,
    pub trigger_scan: i32,
    pub trigger_mods: u32,
    pub long_press_tacts: i32,
    pub second_press_scan: i32,
    pub second_press_vk: i32,
    pub unk6: i32,
    pub lim_idx: i32,
    pub caps_lock: u16,
    pub num_lock: u16,
    pub scroll_lock: u16,
    pub fullscreen: u16,
    pub reserved_tristates: [u16; 3],
    pub tail7: [u8; 7],
}

/// 原版动作流的类型专属载荷。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyActionPayload {
    /// type=3：按键或组合键
    KeyCombination {
        flag_before: u32,
        target_vk: i32,
        target_scan: i32,
        target_mods: u32,
    },
    /// type=6：启动程序或打开文件
    LaunchProgram {
        flag_before: u32,
        path: String,
        show_mode: u32,
        params: String,
    },
    /// type=9：系统命令（40 字节原始载荷，仅解码已验证签名）
    SystemCommand { raw: [u32; 10] },
    /// 暂不支持或未验证载荷格式的类型
    Unsupported { reason: String },
}

/// 解析后的单个原版动作流。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyActionStream {
    pub stream_id: u32,
    pub type_id: u32,
    pub name: String,
    pub trigger_cond: Option<LegacyTriggerCondition>,
    pub payload: LegacyActionPayload,
}

/// 一个原版 profile 流的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyProfile {
    /// CFB 流名（如 "1"）。
    pub stream_name: String,
    pub name: String,
    pub tree_entries: Vec<LegacyTreeEntry>,
    pub modifiers: Vec<LegacyModifierRecord>,
    /// 修饰键记录之后的尾随字节数（若存在，在导入报告中明确标示未迁移）。
    pub trailing_bytes: usize,
}

/// profiles.kps 整体解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyProfilesFile {
    pub profiles: Vec<LegacyProfile>,
    pub actions: BTreeMap<u32, LegacyActionStream>,
    pub limitations: Vec<LegacyLimitation>,
    pub active_profile_stream_id: Option<u32>,
    pub clipboard_stream_ids: HashSet<u32>,
    /// VerInfo / Manager / Settings / ClipboardActions 等元数据流的说明行（进报告）。
    pub meta_notes: Vec<String>,
}

fn legacy_type_name(type_id: u32) -> &'static str {
    match type_id {
        0 => "空槽",
        2 => "Profile",
        3 => "KeyCombination",
        6 => "LaunchProgram",
        9 => "SystemCommand",
        12 => "KeyBlocking",
        14 => "KeyManagerControl",
        _ => "未知类型",
    }
}

/// 解码原版修饰键位掩码（FUN_00428535 / FUN_00428997）。
/// 返回 `(ModifierFlags, has_unknown_high_bits)`。
fn decode_legacy_modifiers(bits: u32) -> (ModifierFlags, bool) {
    let flags = ModifierFlags {
        l_alt: (bits & 0x01) != 0,
        r_alt: (bits & 0x02) != 0,
        l_ctrl: (bits & 0x04) != 0,
        r_ctrl: (bits & 0x08) != 0,
        l_shift: (bits & 0x10) != 0,
        r_shift: (bits & 0x20) != 0,
        l_win: (bits & 0x40) != 0,
        r_win: (bits & 0x80) != 0,
        user_mods: ((bits >> 8) & 0xFFFF) as u16,
    };
    (flags, (bits >> 24) != 0)
}

/// 解码原版 (vk, scan) 到 `(InputKey, extended)`；`-1` 表示无按键。
fn decode_legacy_key(vk: i32, scan: i32) -> Result<Option<(InputKey, bool)>, String> {
    if vk == -1 && (scan == -1 || scan == 0) {
        return Ok(None);
    }
    // 鼠标内部扫描码（FUN_00428997：0xF4236..=0xF423E）
    match scan {
        0xF4236 => return Ok(Some((InputKey::MouseLeft, false))),
        0xF4237 => return Ok(Some((InputKey::MouseRight, false))),
        0xF4238 => return Ok(Some((InputKey::MouseMiddle, false))),
        0xF4239 => return Ok(Some((InputKey::MouseX1, false))),
        0xF423A => return Ok(Some((InputKey::MouseX2, false))),
        0xF423B => return Ok(Some((InputKey::MouseWheelDown, false))),
        0xF423C => return Ok(Some((InputKey::MouseWheelUp, false))),
        0xF423D => return Ok(Some((InputKey::MouseWheelLeft, false))),
        0xF423E => return Ok(Some((InputKey::MouseWheelRight, false))),
        _ => {}
    }
    // 鼠标 VK 兜底（FUN_00429730）
    match vk {
        1 => return Ok(Some((InputKey::MouseLeft, false))),
        2 => return Ok(Some((InputKey::MouseRight, false))),
        4 => return Ok(Some((InputKey::MouseMiddle, false))),
        5 => return Ok(Some((InputKey::MouseX1, false))),
        6 => return Ok(Some((InputKey::MouseX2, false))),
        0x9C => return Ok(Some((InputKey::MouseWheelLeft, false))),
        0x9D => return Ok(Some((InputKey::MouseWheelRight, false))),
        0x9E => return Ok(Some((InputKey::MouseWheelDown, false))),
        0x9F => return Ok(Some((InputKey::MouseWheelUp, false))),
        _ => {}
    }
    if (0..=u16::MAX as i32).contains(&vk) && is_valid_vk(vk as u16) {
        let extended = (scan & 0x100) != 0;
        Ok(Some((InputKey::VirtualKey(vk as u16), extended)))
    } else {
        Err(format!("无法识别的按键码 (vk={vk:#x}, scan={scan:#x})"))
    }
}

fn decode_legacy_tristate(val: u16) -> Result<TriState, u16> {
    match val {
        0 => Ok(TriState::Off),
        1 => Ok(TriState::On),
        2 => Ok(TriState::Ignore),
        other => Err(other),
    }
}

fn decode_legacy_screen_mode(val: u16) -> Result<ScreenModeCondition, u16> {
    match val {
        0 => Ok(ScreenModeCondition::Windowed),
        1 => Ok(ScreenModeCondition::Fullscreen),
        2 => Ok(ScreenModeCondition::Ignore),
        other => Err(other),
    }
}

/// 解析动作流中 53 字节的通用 Trigger + Condition 块。
fn parse_trigger_condition(data: &[u8], off: usize) -> Result<LegacyTriggerCondition, String> {
    let end = off
        .checked_add(TRIGGER_COND_BYTES)
        .ok_or("TriggerCondition 偏移溢出")?;
    if data.len() < end {
        return Err(format!(
            "动作流截断（TriggerCondition 需要 {TRIGGER_COND_BYTES} 字节，位于偏移 {off}）"
        ));
    }
    let trigger_vk = rd_i32(data, off)?;
    let trigger_scan = rd_i32(data, off + 4)?;
    let trigger_mods = rd_u32(data, off + 8)?;
    let long_press_tacts = rd_i32(data, off + 12)?;
    let second_press_scan = rd_i32(data, off + 16)?;
    let second_press_vk = rd_i32(data, off + 20)?;
    let unk6 = rd_i32(data, off + 24)?;
    let lim_idx = rd_i32(data, off + 28)?;
    let caps_lock = rd_u16(data, off + 32)?;
    let num_lock = rd_u16(data, off + 34)?;
    let scroll_lock = rd_u16(data, off + 36)?;
    let fullscreen = rd_u16(data, off + 38)?;
    let reserved_tristates = [
        rd_u16(data, off + 40)?,
        rd_u16(data, off + 42)?,
        rd_u16(data, off + 44)?,
    ];
    let mut tail7 = [0u8; 7];
    tail7.copy_from_slice(&data[off + 46..off + 53]);
    Ok(LegacyTriggerCondition {
        trigger_vk,
        trigger_scan,
        trigger_mods,
        long_press_tacts,
        second_press_scan,
        second_press_vk,
        unk6,
        lim_idx,
        caps_lock,
        num_lock,
        scroll_lock,
        fullscreen,
        reserved_tristates,
        tail7,
    })
}

/// 解析 `Limitations` 流。
fn parse_limitations_stream(data: &[u8]) -> Result<Vec<LegacyLimitation>, String> {
    let count = rd_u32(data, 0)? as usize;
    if count > MAX_LIMITATIONS {
        return Err(format!("Limitations 规则数量异常（{count}），已拒绝导入"));
    }
    let mut off = 4usize;
    let mut out = Vec::with_capacity(count.min(64));
    for i in 0..count {
        let (name, next) = rd_wstr(data, off, MAX_ACTION_STR_BYTES)
            .map_err(|e| format!("Limitations 规则 #{i} 名称解析失败：{e}"))?;
        off = next;
        let auto_name_raw = rd_u32(data, off)?;
        let mode = rd_u32(data, off + 4)?;
        let entry_count = rd_u32(data, off + 8)? as usize;
        off += 12;
        if mode > 1 {
            return Err(format!(
                "Limitations 规则 #{i} 模式值异常（{mode}，应为 0/1），已拒绝导入"
            ));
        }
        if entry_count > MAX_LIMITATION_ENTRIES {
            return Err(format!(
                "Limitations 规则 #{i} 条目数量异常（{entry_count}），已拒绝导入"
            ));
        }
        let mut entries = Vec::with_capacity(entry_count.min(32));
        for j in 0..entry_count {
            let (value, next) = rd_wstr(data, off, MAX_ACTION_STR_BYTES)
                .map_err(|e| format!("Limitations 规则 #{i} 条目 #{j} 解析失败：{e}"))?;
            off = next;
            let entry_type = rd_u32(data, off)?;
            let sub_flag = rd_u32(data, off + 4)?;
            off += 8;
            if !(1..=3).contains(&entry_type) {
                return Err(format!(
                    "Limitations 规则 #{i} 条目 #{j} 类型异常（{entry_type}，应为 1..=3），已拒绝导入"
                ));
            }
            entries.push(LegacyLimitationEntry {
                value,
                entry_type,
                sub_flag,
            });
        }
        out.push(LegacyLimitation {
            name,
            auto_name: auto_name_raw != 0,
            mode,
            entries,
        });
    }
    if off != data.len() {
        return Err(format!(
            "Limitations 流长度不匹配（已解析 {off} 字节，实际 {} 字节），已拒绝导入",
            data.len()
        ));
    }
    Ok(out)
}

/// 解析 `ClipboardActions` 流（原版内部复制/剪切动作剪贴板）。
fn parse_clipboard_actions_stream(data: &[u8]) -> Result<(HashSet<u32>, String), String> {
    let count = rd_u32(data, 0)? as usize;
    let expected = 4usize
        .checked_add(count.checked_mul(12).ok_or("ClipboardActions 长度溢出")?)
        .ok_or("ClipboardActions 长度溢出")?;
    if data.len() != expected {
        return Err(format!(
            "ClipboardActions 流长度异常（count={count} 期望 {expected} 字节，实际 {} 字节）",
            data.len()
        ));
    }
    let mut ids = HashSet::new();
    let mut id_list = Vec::new();
    for i in 0..count {
        let sid = rd_i32(data, 4 + i * 12)?;
        if sid > 0 {
            ids.insert(sid as u32);
            id_list.push(sid.to_string());
        }
    }
    let note = if id_list.is_empty() {
        format!("元数据流 ClipboardActions（{} 字节，0 个剪贴板动作）仅记录、未迁移", data.len())
    } else {
        format!(
            "元数据流 ClipboardActions（引用内部剪贴板动作流 {}）已排除、未导入为活动动作",
            id_list.join(", ")
        )
    };
    Ok((ids, note))
}

/// 解析单个原版动作流（按 Manager 索引表给定的 `type_id` 分派）。
fn parse_action_stream(
    stream_id: u32,
    type_id: u32,
    data: &[u8],
) -> Result<LegacyActionStream, String> {
    let (name, off) = rd_wstr(data, 0, MAX_ACTION_STR_BYTES)
        .map_err(|e| format!("动作流「{stream_id}」(type={type_id}) 名称解析失败：{e}"))?;
    match type_id {
        3 => {
            let flag_before = rd_u32(data, off)?;
            let tc_off = off + 4;
            let tc = parse_trigger_condition(data, tc_off)?;
            let tail_off = tc_off + TRIGGER_COND_BYTES;
            if tail_off + 12 != data.len() {
                return Err(format!(
                    "KeyCombination 动作流「{stream_id}」尾部长度异常（期望 {} 字节，实际 {} 字节）",
                    tail_off + 12,
                    data.len()
                ));
            }
            let target_vk = rd_i32(data, tail_off)?;
            let target_scan = rd_i32(data, tail_off + 4)?;
            let target_mods = rd_u32(data, tail_off + 8)?;
            Ok(LegacyActionStream {
                stream_id,
                type_id,
                name,
                trigger_cond: Some(tc),
                payload: LegacyActionPayload::KeyCombination {
                    flag_before,
                    target_vk,
                    target_scan,
                    target_mods,
                },
            })
        }
        6 => {
            let flag_before = rd_u32(data, off)?;
            let (path, tc_off) = rd_wstr(data, off + 4, MAX_ACTION_STR_BYTES)
                .map_err(|e| format!("LaunchProgram 动作流「{stream_id}」路径解析失败：{e}"))?;
            let tc = parse_trigger_condition(data, tc_off)?;
            let tail_off = tc_off + TRIGGER_COND_BYTES;
            let show_mode = rd_u32(data, tail_off)?;
            let (params, end) = rd_wstr(data, tail_off + 4, MAX_ACTION_STR_BYTES)
                .map_err(|e| format!("LaunchProgram 动作流「{stream_id}」参数解析失败：{e}"))?;
            if end != data.len() {
                return Err(format!(
                    "LaunchProgram 动作流「{stream_id}」尾部长度异常（已解析 {end} 字节，实际 {} 字节）",
                    data.len()
                ));
            }
            Ok(LegacyActionStream {
                stream_id,
                type_id,
                name,
                trigger_cond: Some(tc),
                payload: LegacyActionPayload::LaunchProgram {
                    flag_before,
                    path,
                    show_mode,
                    params,
                },
            })
        }
        9 => {
            let tc = parse_trigger_condition(data, off)?;
            let tail_off = off + TRIGGER_COND_BYTES;
            if tail_off + 40 != data.len() {
                return Err(format!(
                    "SystemCommand 动作流「{stream_id}」尾部长度异常（期望 {} 字节，实际 {} 字节）",
                    tail_off + 40,
                    data.len()
                ));
            }
            let mut raw = [0u32; 10];
            for (i, slot) in raw.iter_mut().enumerate() {
                *slot = rd_u32(data, tail_off + i * 4)?;
            }
            Ok(LegacyActionStream {
                stream_id,
                type_id,
                name,
                trigger_cond: Some(tc),
                payload: LegacyActionPayload::SystemCommand { raw },
            })
        }
        other => Ok(LegacyActionStream {
            stream_id,
            type_id: other,
            name,
            trigger_cond: None,
            payload: LegacyActionPayload::Unsupported {
                reason: format!(
                    "暂不支持的原版动作类型 {other}（{}，{} 字节），未猜测解析",
                    legacy_type_name(other),
                    data.len()
                ),
            },
        }),
    }
}

/// 解析单个 profile 流：名称 + u32 条目数 + N×12B 树条目 + 16×14B 修饰键记录 + 尾随计数。
pub fn parse_profile_stream(stream_name: &str, data: &[u8]) -> Result<LegacyProfile, String> {
    let name_bytes = rd_u32(data, 0)? as usize;
    if name_bytes == 0 || name_bytes % 2 != 0 || name_bytes > MAX_PROFILE_NAME_BYTES {
        return Err(format!(
            "profile 流「{stream_name}」名称字节数异常（{name_bytes}），已拒绝导入"
        ));
    }
    let (name, off) = rd_wstr(data, 0, MAX_PROFILE_NAME_BYTES)
        .map_err(|e| format!("profile 流「{stream_name}」{e}，已拒绝导入"))?;
    let entry_count = rd_u32(data, off)? as usize;
    if entry_count > MAX_TREE_ENTRIES {
        return Err(format!(
            "profile 流「{stream_name}」动作树条目数量异常（{entry_count}），已拒绝导入"
        ));
    }
    let entries_start = off + 4;
    let entries_bytes = entry_count
        .checked_mul(12)
        .ok_or("profile 流动作树偏移溢出")?;
    let records_start = entries_start
        .checked_add(entries_bytes)
        .ok_or("profile 流修饰键偏移溢出")?;
    let records_end = records_start
        .checked_add(MODIFIER_RECORDS * MODIFIER_RECORD_BYTES)
        .ok_or("profile 流结束偏移溢出")?;
    if data.len() < records_end {
        return Err(format!(
            "profile 流「{stream_name}」截断（需要到 {records_end} 字节，实际 {} 字节），已拒绝导入",
            data.len()
        ));
    }
    let mut tree_entries = Vec::with_capacity(entry_count.min(256));
    for i in 0..entry_count {
        let eoff = entries_start + i * 12;
        tree_entries.push(LegacyTreeEntry {
            stream_id: rd_i32(data, eoff)?,
            flag1: rd_i32(data, eoff + 4)?,
            flag2: rd_i32(data, eoff + 8)?,
        });
    }
    let mut modifiers = Vec::with_capacity(MODIFIER_RECORDS);
    for i in 0..MODIFIER_RECORDS {
        let moff = records_start + i * MODIFIER_RECORD_BYTES;
        let mut raw = [0u8; MODIFIER_RECORD_BYTES];
        raw.copy_from_slice(&data[moff..moff + MODIFIER_RECORD_BYTES]);
        modifiers.push(LegacyModifierRecord { raw });
    }
    Ok(LegacyProfile {
        stream_name: stream_name.to_string(),
        name,
        tree_entries,
        modifiers,
        trailing_bytes: data.len() - records_end,
    })
}

/// 解析 profiles.kps 全部内容。
pub fn parse_profiles_kps(data: &[u8]) -> Result<LegacyProfilesFile, String> {
    let cfb = Cfb::parse(data)?;
    let mut profiles = Vec::new();
    let mut actions = BTreeMap::new();
    let mut limitations = Vec::new();
    let mut active_profile_stream_id = None;
    let mut clipboard_stream_ids = HashSet::new();
    let mut manager_types: Option<Vec<u32>> = None;
    let mut meta_notes = Vec::new();

    let mut streams: Vec<&CfbEntry> = cfb.entries.iter().filter(|e| e.obj_type == 2).collect();
    streams.sort_by_key(|e| e.name.parse::<u64>().unwrap_or(u64::MAX));

    // 先解析元数据流（尤其 Manager 索引表，用于准确分派数字流）。
    let mut numeric_streams = Vec::new();
    for entry in streams {
        if entry.name.chars().all(|c| c.is_ascii_digit()) && !entry.name.is_empty() {
            numeric_streams.push(entry);
            continue;
        }
        let bytes = cfb.read_stream(entry)?;
        match entry.name.as_str() {
            "Manager" => {
                let count = rd_u32(&bytes, 0)? as usize;
                if count > MAX_MANAGER_ENTRIES {
                    return Err(format!("Manager 索引表数量异常（{count}），已拒绝导入"));
                }
                let expected = 4usize
                    .checked_add(count.checked_mul(4).ok_or("Manager 索引表长度溢出")?)
                    .ok_or("Manager 索引表长度溢出")?;
                if bytes.len() != expected {
                    return Err(format!(
                        "Manager 流长度异常（count={count} 期望 {expected} 字节，实际 {} 字节），已拒绝导入",
                        bytes.len()
                    ));
                }
                let mut types = Vec::with_capacity(count);
                for i in 0..count {
                    types.push(rd_u32(&bytes, 4 + i * 4)?);
                }
                let words: Vec<String> = std::iter::once(count as u32)
                    .chain(types.iter().copied())
                    .map(|v| v.to_string())
                    .collect();
                meta_notes.push(format!(
                    "元数据流 Manager（{} 字节：{}）已用于索引对象类型",
                    bytes.len(),
                    words.join(", ")
                ));
                manager_types = Some(types);
            }
            "Settings" => {
                let words: Vec<String> = bytes
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]).to_string())
                    .collect();
                if bytes.len() >= 4 {
                    let active_id = rd_u32(&bytes, 0)?;
                    if active_id > 0 {
                        active_profile_stream_id = Some(active_id);
                    }
                }
                meta_notes.push(format!(
                    "元数据流 Settings（{} 字节：{}）已读取活动配置流 ID",
                    bytes.len(),
                    words.join(", ")
                ));
            }
            "Limitations" => {
                limitations = parse_limitations_stream(&bytes)?;
                meta_notes.push(format!(
                    "元数据流 Limitations（{} 字节）：解析出 {} 条应用例外规则",
                    bytes.len(),
                    limitations.len()
                ));
            }
            "ClipboardActions" => {
                let (ids, note) = parse_clipboard_actions_stream(&bytes)?;
                clipboard_stream_ids = ids;
                meta_notes.push(note);
            }
            _ => {
                let words: Vec<String> = bytes
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]).to_string())
                    .collect();
                meta_notes.push(format!(
                    "元数据流 {}（{} 字节：{}）仅记录、未迁移",
                    entry.name,
                    bytes.len(),
                    words.join(", ")
                ));
            }
        }
    }

    // 再按 Manager 索引表分派数字命名的对象流。
    for entry in numeric_streams {
        let bytes = cfb.read_stream(entry)?;
        if let Some(types) = &manager_types {
            let sid = entry
                .name
                .parse::<u32>()
                .map_err(|_| format!("对象流编号溢出：「{}」", entry.name))?;
            if sid == 0 {
                meta_notes.push(format!("忽略编号为 0 的流（{} 字节）", bytes.len()));
                continue;
            }
            let type_id = types.get((sid - 1) as usize).copied().unwrap_or(0);
            match type_id {
                0 => {
                    if !bytes.is_empty() {
                        meta_notes.push(format!(
                            "空槽流「{sid}」（Manager 标记为 0 或越界，{} 字节）已跳过",
                            bytes.len()
                        ));
                    }
                }
                2 => {
                    profiles.push(parse_profile_stream(&entry.name, &bytes)?);
                }
                _ => {
                    let action = parse_action_stream(sid, type_id, &bytes)?;
                    actions.insert(sid, action);
                }
            }
        } else {
            // 无 Manager 流时回退：所有数字流按 profile 解析（兼容极简合成样本）。
            profiles.push(parse_profile_stream(&entry.name, &bytes)?);
        }
    }

    if profiles.is_empty() {
        return Err(
            "profiles.kps 中没有有效的 profile 流，不是有效的原版配置文件，已拒绝导入".into(),
        );
    }
    Ok(LegacyProfilesFile {
        profiles,
        actions,
        limitations,
        active_profile_stream_id,
        clipboard_stream_ids,
        meta_notes,
    })
}

// ================================================================ settings.dat

/// settings.dat 解析结果（字段语义见模块头注释）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacySettings {
    pub version: i32,
    /// 9 个 i32 字段原值（f[2]=mouse, f[3]=keys, f[8]=paused 已反编译确认）。
    pub fields: [i32; 9],
    /// v4 的录制开始/停止热键 (vk, scan)；v3 为 None（默认 F12）。
    pub record_start: Option<(u32, u32)>,
    pub record_stop: Option<(u32, u32)>,
}

/// 识别出的 settings.dat 非确认字段排列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsLayout {
    /// `f[4]=paste_delay`, `f[5]=key_seq_delay`, `f[6]=restore_clipboard` (`.bss` 零初值),
    /// `f[7]=type_text_delay`。
    LayoutBssBoolAt6,
    /// `f[4]=restore_clipboard`, `f[5]=paste_delay`, `f[6]=key_seq_delay`, `f[7]=type_text_delay`。
    LayoutBoolAt4,
}

/// 根据 9 个原始 i32 字段的数值形状识别未反编译确认字段的排列。
pub fn detect_settings_layout(f: &[i32; 9]) -> SettingsLayout {
    if f[4] > 1 && f[4] <= 100_000 {
        SettingsLayout::LayoutBssBoolAt6
    } else if f[6] > 1 && f[6] <= 30_000 {
        SettingsLayout::LayoutBoolAt4
    } else if (0..=1).contains(&f[4]) && (0..=100_000).contains(&f[5]) {
        SettingsLayout::LayoutBoolAt4
    } else {
        SettingsLayout::LayoutBssBoolAt6
    }
}

/// 原版配置导入严重级别，用于驱动 UI 报告样式与 Toast。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyImportSeverity {
    /// 全部可识别内容均已应用且至少改动了 1 项。
    Success,
    /// 部分字段被跳过，或 `profiles.kps` 含未迁移的修饰键/尾随动作字节。
    Partial,
    /// 解析成功，但没有任何配置项发生实际变化。
    NoChange,
}

/// 原版配置导入的结构化结果。
#[derive(Debug, Clone)]
pub struct LegacyImportOutcome {
    pub severity: LegacyImportSeverity,
    pub changed_count: usize,
    /// 单行 Toast 摘要。
    pub summary: String,
    /// 多行详细迁移报告（含旧值 → 新值对比与未迁移说明）。
    pub report: String,
}

/// 解析 settings.dat：v3 应为 44 字节，v4 应为 60 字节，header/footer 版本一致。
pub fn parse_settings_dat(data: &[u8]) -> Result<LegacySettings, String> {
    if data.len() < 4 {
        return Err(format!(
            "文件太小（{} 字节），不是有效的 settings.dat",
            data.len()
        ));
    }
    let version = rd_u32(data, 0)? as i32;
    let expected = match version {
        3 => 4 + 9 * 4 + 4,
        4 => 4 + 9 * 4 + 16 + 4,
        v => {
            return Err(format!(
                "settings.dat 版本 {v} 不受支持（仅支持原版 v3 / v4），已拒绝导入"
            ))
        }
    };
    if data.len() != expected {
        return Err(format!(
            "settings.dat v{version} 应为 {expected} 字节，实际 {} 字节，文件已损坏或不是原版设置文件，已拒绝导入",
            data.len()
        ));
    }
    let mut fields = [0i32; 9];
    for (i, f) in fields.iter_mut().enumerate() {
        *f = rd_u32(data, 4 + i * 4)? as i32;
    }
    let (record_start, record_stop, footer_off) = if version == 4 {
        let start = (rd_u32(data, 40)?, rd_u32(data, 44)?);
        let stop = (rd_u32(data, 48)?, rd_u32(data, 52)?);
        (Some(start), Some(stop), 56)
    } else {
        (None, None, 40)
    };
    let footer = rd_u32(data, footer_off)? as i32;
    if footer != version {
        return Err(format!(
            "settings.dat 头尾版本不一致（header v{version}，footer v{footer}），文件已损坏，已拒绝导入"
        ));
    }
    Ok(LegacySettings {
        version,
        fields,
        record_start,
        record_stop,
    })
}

// ================================================================ 事务性导入

/// 从文件导入原版配置（按文件头识别 profiles.kps / settings.dat，
/// 扩展名仅作提示）。事务性：失败时 `cfg` 原样不动。
pub fn import_legacy_file(cfg: &mut AppConfig, path: &Path) -> Result<LegacyImportOutcome, String> {
    let data = std::fs::read(path)
        .map_err(|e| format!("读取 {} 失败：{e}（当前配置未改动）", path.display()))?;
    if data.len() > MAX_LEGACY_FILE_BYTES {
        return Err(format!(
            "文件过大（{} 字节，上限 {MAX_LEGACY_FILE_BYTES}），已拒绝导入（当前配置未改动）",
            data.len()
        ));
    }
    let hint = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    import_legacy_bytes(cfg, &data, &hint)
}

/// 在目录中查找原版文件名（大小写不敏感）。
pub fn find_legacy_file_in_dir(folder: &Path, target_lower: &str) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(folder).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.eq_ignore_ascii_case(target_lower) {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// 从目录迁移原版 `profiles.kps` 与/或 `settings.dat`（大小写不敏感查找）。
/// 事务性：在候选副本上依次导入，全部成功才一次性替换 `cfg`。
pub fn import_legacy_folder(
    cfg: &mut AppConfig,
    folder: &Path,
) -> Result<LegacyImportOutcome, String> {
    let kps_path = find_legacy_file_in_dir(folder, "profiles.kps");
    let dat_path = find_legacy_file_in_dir(folder, "settings.dat");
    if kps_path.is_none() && dat_path.is_none() {
        return Err(format!(
            "在文件夹 {} 中未找到原版配置文件（profiles.kps 或 settings.dat）。（当前配置未改动）",
            folder.display()
        ));
    }
    let mut candidate = cfg.clone();
    let mut outcomes = Vec::new();
    if let Some(kps) = &kps_path {
        outcomes.push(import_legacy_file(&mut candidate, kps)?);
    }
    if let Some(dat) = &dat_path {
        outcomes.push(import_legacy_file(&mut candidate, dat)?);
    }
    *cfg = candidate;
    Ok(merge_outcomes(outcomes))
}

fn merge_outcomes(mut outcomes: Vec<LegacyImportOutcome>) -> LegacyImportOutcome {
    if outcomes.len() == 1 {
        return outcomes.pop().unwrap();
    }
    let changed_count: usize = outcomes.iter().map(|o| o.changed_count).sum();
    let has_partial = outcomes
        .iter()
        .any(|o| o.severity == LegacyImportSeverity::Partial);
    let severity = if has_partial {
        LegacyImportSeverity::Partial
    } else if changed_count == 0 {
        LegacyImportSeverity::NoChange
    } else {
        LegacyImportSeverity::Success
    };
    let summary = outcomes
        .iter()
        .map(|o| o.summary.as_str())
        .collect::<Vec<_>>()
        .join("；");
    let report = outcomes
        .iter()
        .map(|o| o.report.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    LegacyImportOutcome {
        severity,
        changed_count,
        summary,
        report,
    }
}

/// 同 [`import_legacy_file`]，但直接吃字节（便于测试）。
pub fn import_legacy_bytes(
    cfg: &mut AppConfig,
    data: &[u8],
    file_name_hint: &str,
) -> Result<LegacyImportOutcome, String> {
    if data.len() > MAX_LEGACY_FILE_BYTES {
        return Err("文件过大，已拒绝导入（当前配置未改动）".into());
    }
    if data.len() >= 8 && data[..8] == CFB_MAGIC {
        let parsed =
            parse_profiles_kps(data).map_err(|e| format!("{e}（当前配置未改动）"))?;
        apply_profiles(cfg, &parsed)
    } else {
        // 非 CFB：按 settings.dat 尝试（版本/长度校验会拒绝其他文件）。
        let parsed = parse_settings_dat(data).map_err(|e| {
            format!(
                "{e}。提示：原版导入仅支持 profiles.kps（OLE 复合文件）与 settings.dat（v3/v4），\
                 文件「{file_name_hint}」两者都不是（当前配置未改动）"
            )
        })?;
        apply_settings(cfg, &parsed)
    }
}

/// 从 53 字节原版触发条件块构建 Dction 的 `TriggerSpec` 与 `ConditionSpec`。
/// 返回 `(TriggerSpec, ConditionSpec, lim_missing)`；无法解码触发键时返回 `None`。
fn build_trigger_and_condition(
    tc: &LegacyTriggerCondition,
    lim_id_map: &[Option<u64>],
    stream_id: u32,
    action_name: &str,
    notes: &mut Vec<String>,
    partial: &mut bool,
) -> Option<(TriggerSpec, ConditionSpec, bool)> {
    let (trig_key, trig_ext) = match decode_legacy_key(tc.trigger_vk, tc.trigger_scan) {
        Ok(Some((k, ext))) => (Some(k), ext),
        Ok(None) => (None, false),
        Err(e) => {
            *partial = true;
            notes.push(format!(
                "  ⚠ 流 {stream_id}「{action_name}」触发键未识别（{e}），已跳过该动作。"
            ));
            return None;
        }
    };
    let (second_press, _) = match decode_legacy_key(tc.second_press_vk, tc.second_press_scan) {
        Ok(Some((k, ext))) => (Some(k), ext),
        Ok(None) => (None, false),
        Err(e) => {
            *partial = true;
            notes.push(format!(
                "  ⚠ 流 {stream_id}「{action_name}」二次按键未识别（{e}），已留空。"
            ));
            (None, false)
        }
    };
    let (trig_mods, trig_high) = decode_legacy_modifiers(tc.trigger_mods);
    if trig_high {
        *partial = true;
        notes.push(format!(
            "  ⚠ 流 {stream_id}「{action_name}」触发修饰键含未知高位（{:#x}），高位已忽略。",
            tc.trigger_mods
        ));
    }
    let (long_press, long_press_tacts) = if tc.long_press_tacts == 0 {
        (false, 2)
    } else if (1..=50).contains(&tc.long_press_tacts) {
        (true, tc.long_press_tacts as u32)
    } else if tc.long_press_tacts > 50 {
        *partial = true;
        notes.push(format!(
            "  ⚠ 流 {stream_id}「{action_name}」长按拍数 {} 超出 1..=50，已截断到 50。",
            tc.long_press_tacts
        ));
        (true, 50)
    } else {
        *partial = true;
        notes.push(format!(
            "  ⚠ 流 {stream_id}「{action_name}」长按拍数为异常负值 {}，已关闭长按。",
            tc.long_press_tacts
        ));
        (false, 2)
    };

    let mut lim_missing = false;
    let scope = if tc.lim_idx == -1 {
        ExceptionScope::Everywhere
    } else if tc.lim_idx < -1 {
        *partial = true;
        lim_missing = true;
        notes.push(format!(
            "  ⚠ 流 {stream_id}「{action_name}」引用了异常例外索引 {}，已安全禁用该动作。",
            tc.lim_idx
        ));
        ExceptionScope::Everywhere
    } else {
        match lim_id_map.get(tc.lim_idx as usize).copied().flatten() {
            Some(id) => ExceptionScope::Exception(id),
            None => {
                *partial = true;
                lim_missing = true;
                notes.push(format!(
                    "  ⚠ 流 {stream_id}「{action_name}」引用的例外规则索引 {} 不存在或为空，已安全禁用该动作。",
                    tc.lim_idx
                ));
                ExceptionScope::Everywhere
            }
        }
    };

    let decode_lock = |label: &str, v: u16, notes: &mut Vec<String>, partial: &mut bool| {
        decode_legacy_tristate(v).unwrap_or_else(|other| {
            *partial = true;
            notes.push(format!(
                "  ⚠ 流 {stream_id}「{action_name}」{label} 条件值异常（{other}），已置为忽略。"
            ));
            TriState::Ignore
        })
    };
    let caps_lock = decode_lock("Caps Lock", tc.caps_lock, notes, partial);
    let num_lock = decode_lock("Num Lock", tc.num_lock, notes, partial);
    let scroll_lock = decode_lock("Scroll Lock", tc.scroll_lock, notes, partial);
    let fullscreen = decode_legacy_screen_mode(tc.fullscreen).unwrap_or_else(|other| {
        *partial = true;
        notes.push(format!(
            "  ⚠ 流 {stream_id}「{action_name}」全屏条件值异常（{other}），已置为忽略。"
        ));
        ScreenModeCondition::Ignore
    });

    if tc.unk6 != 0 {
        *partial = true;
        notes.push(format!(
            "  ⚠ 流 {stream_id}「{action_name}」触发块保留字段 unk6={} 非零，未迁移。",
            tc.unk6
        ));
    }
    if tc.reserved_tristates.iter().any(|&v| v != 2) {
        *partial = true;
        notes.push(format!(
            "  ⚠ 流 {stream_id}「{action_name}」保留三态字段 {:?} 非默认值 2，未迁移。",
            tc.reserved_tristates
        ));
    }
    if tc.tail7.iter().any(|&b| b != 0) {
        *partial = true;
        let hx = tc
            .tail7
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ");
        notes.push(format!(
            "  ⚠ 流 {stream_id}「{action_name}」条件扩展字段（键盘布局等）非零 [{hx}]，未迁移。"
        ));
    }

    let trigger = TriggerSpec {
        key: trig_key,
        modifiers: trig_mods,
        extended: trig_ext,
        second_press,
        long_press,
        long_press_tacts,
        ..Default::default()
    };
    let condition = ConditionSpec {
        scope,
        keyboard_layout: String::new(),
        caps_lock,
        num_lock,
        scroll_lock,
        fullscreen,
        ..Default::default()
    };
    Some((trigger, condition, lim_missing))
}

fn is_verified_monitor_turn_off(raw: &[u32; 10]) -> bool {
    raw[0] <= 1
        && raw[1] == 3
        && raw[2..7] == [0, 0, 0, 0, 0]
        && raw[7] == 1
        && raw[8] <= 1
        && raw[9] == 0
}

/// profiles.kps → 事务性导入例外规则、配置文件与动作条目（不覆盖现有配置）。
fn apply_profiles(
    cfg: &mut AppConfig,
    parsed: &LegacyProfilesFile,
) -> Result<LegacyImportOutcome, String> {
    let mut candidate = cfg.clone();
    let mut report = String::new();
    let mut partial = false;
    let count = parsed.profiles.len();

    let mut exceptions_added: usize = 0;
    let mut exceptions_reused: usize = 0;
    let mut lim_id_map: Vec<Option<u64>> = Vec::with_capacity(parsed.limitations.len());
    let mut lim_notes: Vec<String> = Vec::new();

    // 1. 导入应用例外规则（Limitations）
    for (idx, lim) in parsed.limitations.iter().enumerate() {
        let mode = if lim.mode == 0 {
            ExceptionMode::ExceptIn
        } else {
            ExceptionMode::OnlyIn
        };
        let mut entries = Vec::with_capacity(lim.entries.len());
        let mut sub_flag_count = 0usize;
        for e in &lim.entries {
            if e.sub_flag != 0 {
                sub_flag_count += 1;
            }
            entries.push(match e.entry_type {
                1 => ExceptionEntry::AppFolder(e.value.clone()),
                2 => ExceptionEntry::ExePath(e.value.clone()),
                _ => ExceptionEntry::WindowTitle(e.value.clone()),
            });
        }
        if entries.is_empty() {
            partial = true;
            lim_id_map.push(None);
            lim_notes.push(format!(
                "  ⚠ 例外规则 #{idx}「{}」为空条目，已跳过。",
                lim.name
            ));
            continue;
        }
        if let Some(existing) = candidate
            .exceptions
            .iter()
            .find(|r| r.mode == mode && r.entries == entries)
        {
            exceptions_reused += 1;
            lim_id_map.push(Some(existing.id));
            lim_notes.push(format!(
                "  - [复用] 例外规则「{}」（与现有规则内容相同，直接关联）。",
                existing.name
            ));
            continue;
        }
        let base_name = if lim.name.trim().is_empty() {
            format!("Legacy Exception {}", idx + 1)
        } else {
            lim.name.trim().to_string()
        };
        let mut name = base_name.clone();
        let mut suffix = 2usize;
        let mut suffixed = false;
        while candidate
            .exceptions
            .iter()
            .any(|r| r.name.trim().eq_ignore_ascii_case(&name))
        {
            name = format!("{base_name} ({suffix})");
            suffix += 1;
            suffixed = true;
        }
        let id = candidate.alloc_id();
        candidate.exceptions.push(ExceptionRule {
            id,
            name: name.clone(),
            auto_name: if suffixed { false } else { lim.auto_name },
            mode,
            entries,
        });
        exceptions_added += 1;
        lim_id_map.push(Some(id));
        let rename_note = if suffixed {
            format!("（原名「{base_name}」重名，已自动去重）")
        } else {
            String::new()
        };
        lim_notes.push(format!("  - [新增] 例外规则「{name}」{rename_note}。"));
        if sub_flag_count > 0 {
            lim_notes.push(format!(
                "    说明：该规则含 {sub_flag_count} 条嵌套窗口标题子过滤项（sub_flag≠0），已一并导入。"
            ));
        }
    }

    report.push_str(&format!(
        "已从原版 profiles.kps 导入 {count} 个配置文件（作为新 profile 追加，未覆盖现有配置）：\n"
    ));

    let mut total_trailing_bytes: usize = 0;
    let mut empty_with_trailing: usize = 0;
    let mut imported_actions: usize = 0;
    let mut skipped_actions: usize = 0;
    let mut referenced_action_ids: HashSet<u32> = HashSet::new();
    let mut imported_profile_indices: Vec<(Option<u32>, usize)> = Vec::with_capacity(count);

    // 2. 导入 Profiles 与其动作树条目
    for lp in &parsed.profiles {
        // 名称去重：重名加后缀，避免与现有 profile 混淆。
        let base = if lp.name.trim().is_empty() {
            format!("原版 profile {}", lp.stream_name)
        } else {
            lp.name.clone()
        };
        let mut name = base.clone();
        let mut n = 2;
        while candidate.profiles.iter().any(|p| p.name == name) {
            name = format!("{base}（原版导入 {n}）");
            n += 1;
        }
        let mut items = Vec::new();
        let mut profile_notes = Vec::new();
        let mut placeholder_count = 0usize;
        let mut profile_imported = 0usize;
        let mut profile_skipped = 0usize;

        for entry in &lp.tree_entries {
            if entry.stream_id <= 0 {
                placeholder_count += 1;
                continue;
            }
            let sid = entry.stream_id as u32;
            referenced_action_ids.insert(sid);
            let Some(action) = parsed.actions.get(&sid) else {
                partial = true;
                skipped_actions += 1;
                profile_skipped += 1;
                profile_notes.push(format!(
                    "  ⚠ 动作流 {sid} 在文件中缺失或已标记为空槽，已跳过。"
                ));
                continue;
            };
            let built: Option<(ActionKind, TriggerSpec, ConditionSpec, bool)> =
                match &action.payload {
                    LegacyActionPayload::KeyCombination {
                        target_vk,
                        target_scan,
                        target_mods,
                        ..
                    } => {
                        let tc = action.trigger_cond.as_ref().expect("type 3 has tc");
                        build_trigger_and_condition(
                            tc,
                            &lim_id_map,
                            sid,
                            &action.name,
                            &mut profile_notes,
                            &mut partial,
                        )
                        .and_then(|(trigger, condition, lim_missing)| {
                            let (tkey, text) = match decode_legacy_key(*target_vk, *target_scan) {
                                Ok(Some((k, ext))) => (Some(k), ext),
                                Ok(None) => (None, false),
                                Err(e) => {
                                    partial = true;
                                    profile_notes.push(format!(
                                        "  ⚠ 流 {sid}「{}」目标按键未识别（{e}），已跳过该动作。",
                                        action.name
                                    ));
                                    return None;
                                }
                            };
                            let (tmods, t_high) = decode_legacy_modifiers(*target_mods);
                            if t_high {
                                partial = true;
                                profile_notes.push(format!(
                                    "  ⚠ 流 {sid}「{}」目标修饰键含未知高位（{:#x}），高位已忽略。",
                                    action.name, target_mods
                                ));
                            }
                            Some((
                                ActionKind::KeyCombination {
                                    key: tkey,
                                    modifiers: tmods,
                                    extended: text,
                                    direct_global_remap: false,
                                },
                                trigger,
                                condition,
                                lim_missing,
                            ))
                        })
                    }
                    LegacyActionPayload::LaunchProgram {
                        path,
                        show_mode,
                        params,
                        ..
                    } => {
                        let tc = action.trigger_cond.as_ref().expect("type 6 has tc");
                        build_trigger_and_condition(
                            tc,
                            &lim_id_map,
                            sid,
                            &action.name,
                            &mut profile_notes,
                            &mut partial,
                        )
                        .map(|(trigger, condition, lim_missing)| {
                            let sw = WindowShowMode::from_win32_sw(*show_mode).unwrap_or_else(
                                || {
                                    partial = true;
                                    profile_notes.push(format!(
                                        "  ⚠ 流 {sid}「{}」窗口显示模式值 {show_mode} 未知，已回退为 Normal。",
                                        action.name
                                    ));
                                    WindowShowMode::Normal
                                },
                            );
                            (
                                ActionKind::LaunchProgram {
                                    path: path.clone(),
                                    params: params.clone(),
                                    show_mode: sw,
                                },
                                trigger,
                                condition,
                                lim_missing,
                            )
                        })
                    }
                    LegacyActionPayload::SystemCommand { raw } => {
                        if !is_verified_monitor_turn_off(raw) {
                            partial = true;
                            profile_notes.push(format!(
                                "  ⚠ 流 {sid}「{}」（SystemCommand）载荷尚未在样本中验证：{raw:?}，为避免误操作已跳过。",
                                action.name
                            ));
                            None
                        } else {
                            let tc = action.trigger_cond.as_ref().expect("type 9 has tc");
                            build_trigger_and_condition(
                                tc,
                                &lim_id_map,
                                sid,
                                &action.name,
                                &mut profile_notes,
                                &mut partial,
                            )
                            .map(|(trigger, condition, lim_missing)| {
                                (
                                    ActionKind::SystemCommand {
                                        command: SysCommandKind::Monitor {
                                            op: MonitorOp::TurnOff,
                                        },
                                    },
                                    trigger,
                                    condition,
                                    lim_missing,
                                )
                            })
                        }
                    }
                    LegacyActionPayload::Unsupported { reason } => {
                        partial = true;
                        profile_notes.push(format!(
                            "  ⚠ 流 {sid}「{}」已跳过：{reason}。",
                            action.name
                        ));
                        None
                    }
                };

            let Some((kind, trigger, condition, lim_missing)) = built else {
                skipped_actions += 1;
                profile_skipped += 1;
                continue;
            };
            let enabled = entry.flag1 == 0 && !lim_missing;
            if entry.flag1 != 0 && !lim_missing {
                profile_notes.push(format!(
                    "  - 流 {sid}「{}」原版树标记 flag1={}，已导入为禁用状态（可随时勾选启用）。",
                    action.name, entry.flag1
                ));
            }
            let node_name = if action.name.trim().is_empty() {
                kind.auto_name(&[], true)
            } else {
                action.name.clone()
            };
            let node_id = candidate.alloc_id();
            items.push(ActionNode {
                id: node_id,
                enabled,
                name: node_name,
                auto_name: false,
                trigger,
                condition,
                kind,
                children: Vec::new(),
                expanded: false,
                extra: Vec::new(),
                rest_s: 0,
                pause: false,
                folded: false,
                draft: false,
            });
            imported_actions += 1;
            profile_imported += 1;
        }

        let prof_idx = candidate.profiles.len();
        let id = candidate.alloc_id();
        candidate.profiles.push(Profile {
            id,
            name: name.clone(),
            items,
        });
        imported_profile_indices.push((lp.stream_name.parse::<u32>().ok(), prof_idx));

        report.push_str(&format!(
            "- 「{name}」（原版流 {}）：已导入 {profile_imported} 个动作",
            lp.stream_name
        ));
        if profile_skipped > 0 {
            report.push_str(&format!("，跳过 {profile_skipped} 个"));
        }
        if placeholder_count > 0 {
            report.push_str(&format!("，忽略 {placeholder_count} 个空占位槽"));
        }
        report.push_str("。\n");
        for note in profile_notes {
            report.push_str(&format!("{note}\n"));
        }

        let non_empty: Vec<(usize, &LegacyModifierRecord)> = lp
            .modifiers
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.is_empty())
            .collect();
        if non_empty.is_empty() {
            report.push_str(&format!(
                "  {} 条用户修饰键记录均为空槽，无需迁移。\n",
                lp.modifiers.len()
            ));
        } else {
            partial = true;
            report.push_str(&format!(
                "  {} 条用户修饰键记录中有 {} 条非空；其字段语义无反编译证据，\
                 未猜测映射到全局用户修饰键，原始字节如下（请按需在「自定义修饰键」页手动重建）：\n",
                lp.modifiers.len(),
                non_empty.len()
            ));
            for (i, m) in non_empty {
                report.push_str(&format!("    槽 {}：{}\n", i + 1, m.hex()));
            }
        }
        if lp.trailing_bytes > 0 {
            partial = true;
            total_trailing_bytes += lp.trailing_bytes;
            empty_with_trailing += 1;
            report.push_str(&format!(
                "  ⚠ 修饰键记录之后有 {} 字节动作树数据：原版动作序列化格式无样本可验证，\
                 这部分动作未迁移（新 profile 为空），未静默丢弃——原文件请保留备份。\n",
                lp.trailing_bytes
            ));
        } else if profile_imported == 0 && profile_skipped == 0 {
            report.push_str("  修饰键记录之后无动作数据（空 profile）。\n");
        }
    }

    // 3. 检查未被任何 Profile 或 ClipboardActions 引用的孤立动作流
    let orphans: Vec<&LegacyActionStream> = parsed
        .actions
        .values()
        .filter(|a| {
            !referenced_action_ids.contains(&a.stream_id)
                && !parsed.clipboard_stream_ids.contains(&a.stream_id)
        })
        .collect();
    if !orphans.is_empty() {
        partial = true;
        report.push_str(&format!(
            "- ⚠ 检测到 {} 个未被任何配置文件引用的孤立动作流（未自动添加）：\n",
            orphans.len()
        ));
        for a in orphans {
            report.push_str(&format!(
                "    流 {}「{}」（type={} {}）\n",
                a.stream_id,
                a.name,
                a.type_id,
                legacy_type_name(a.type_id)
            ));
        }
    }

    if !lim_notes.is_empty() {
        report.push_str(&format!(
            "- 应用例外规则：新增 {exceptions_added} 条，复用 {exceptions_reused} 条：\n"
        ));
        for note in lim_notes {
            report.push_str(&format!("{note}\n"));
        }
    }

    if total_trailing_bytes > 0 && imported_actions == 0 {
        let header = format!(
            "注意：已创建 {count} 个空配置文件（其中 {empty_with_trailing} 个含未解析动作数据，共 {total_trailing_bytes} 字节）。\
             当前版本尚无包含动作条目的 profiles.kps 样本以解析动作树格式，因此条目未自动迁移；请保留原文件并提供含动作的 .kps 样本以便适配。\n"
        );
        report.insert_str(0, &header);
    }

    for note in &parsed.meta_notes {
        report.push_str(&format!("- {note}。\n"));
    }

    // 自动切换到新导入的活动 profile（匹配 Settings 流 ID，否则取首个新导入 profile）。
    if let Some((_, target_idx)) = parsed
        .active_profile_stream_id
        .and_then(|aid| imported_profile_indices.iter().find(|(sid, _)| *sid == Some(aid)))
        .or_else(|| imported_profile_indices.first())
    {
        candidate.active_profile_idx = *target_idx;
    }

    candidate.validate_and_clamp();
    *cfg = candidate;

    let changed_count = count + imported_actions + exceptions_added;
    let severity = if partial {
        LegacyImportSeverity::Partial
    } else if changed_count == 0 {
        LegacyImportSeverity::NoChange
    } else {
        LegacyImportSeverity::Success
    };
    let summary = if total_trailing_bytes > 0 && imported_actions == 0 {
        format!(
            "已创建 {count} 个空配置文件（{total_trailing_bytes} 字节动作数据暂未解析，请查看报告）"
        )
    } else if partial {
        if skipped_actions > 0 {
            format!(
                "已导入 {count} 个配置文件、{imported_actions} 个动作、{exceptions_added} 条例外规则（跳过 {skipped_actions} 个暂不支持或有未迁移项，请查看报告）"
            )
        } else if imported_actions > 0 || exceptions_added > 0 {
            format!(
                "已导入 {count} 个配置文件、{imported_actions} 个动作、{exceptions_added} 条例外规则（部分内容未迁移，请查看报告）"
            )
        } else {
            format!("已导入 {count} 个原版配置文件（部分内容未迁移，请查看报告）")
        }
    } else if imported_actions > 0 || exceptions_added > 0 {
        format!(
            "已导入 {count} 个配置文件、{imported_actions} 个动作、{exceptions_added} 条例外规则"
        )
    } else {
        format!("已导入 {count} 个原版配置文件")
    };
    Ok(LegacyImportOutcome {
        severity,
        changed_count,
        summary,
        report: report.trim_end().to_string(),
    })
}

/// settings.dat → 只更新选项 + 暂停 + 录制热键，不动 profiles，事务性。
/// 精确记录每项变更前→变更后、未变化项与跳过项。
fn apply_settings(cfg: &mut AppConfig, s: &LegacySettings) -> Result<LegacyImportOutcome, String> {
    let mut candidate = cfg.clone();
    let f = &s.fields;
    let layout = detect_settings_layout(f);
    struct SettingsReport {
        changed_count: usize,
        unchanged_count: usize,
        skipped_count: usize,
        lines: Vec<String>,
    }
    impl SettingsReport {
        fn apply_bool(
            &mut self,
            idx: usize,
            raw: i32,
            label: &str,
            provenance: &str,
            slot: &mut bool,
        ) {
            match raw {
                0 | 1 => {
                    let old = *slot;
                    let new = raw != 0;
                    *slot = new;
                    let old_s = if old { "开" } else { "关" };
                    let new_s = if new { "开" } else { "关" };
                    if old != new {
                        self.changed_count += 1;
                        self.lines.push(format!(
                            "- [已更新] {label}：{old_s} → {new_s}（字段 {} 原值 {raw}，{provenance}）",
                            idx + 1
                        ));
                    } else {
                        self.unchanged_count += 1;
                        self.lines.push(format!(
                            "- [未变化] {label}：{new_s}（字段 {} 原值 {raw}，{provenance}）",
                            idx + 1
                        ));
                    }
                }
                _ => {
                    self.skipped_count += 1;
                    self.lines.push(format!(
                        "- [已跳过] {label}：字段 {} 原值 {raw} 不是布尔值 0/1，保留当前设置（{provenance}）",
                        idx + 1
                    ));
                }
            }
        }

        fn apply_delay(
            &mut self,
            idx: usize,
            raw: i32,
            label: &str,
            max: u32,
            provenance: &str,
            slot: &mut u32,
        ) {
            if raw < 0 || raw as u32 > max.saturating_mul(10) {
                self.skipped_count += 1;
                self.lines.push(format!(
                    "- [已跳过] {label}：字段 {} 原值 {raw} 超出合理范围 0..={max}，保留当前设置（{provenance}）",
                    idx + 1
                ));
            } else {
                let old = *slot;
                let new = (raw as u32).min(max);
                *slot = new;
                let clamp_note = if new != raw as u32 {
                    format!("，已 clamp 到上限 {max}")
                } else {
                    String::new()
                };
                if old != new {
                    self.changed_count += 1;
                    self.lines.push(format!(
                        "- [已更新] {label}：{old} ms → {new} ms（字段 {} 原值 {raw}{clamp_note}，{provenance}）",
                        idx + 1
                    ));
                } else {
                    self.unchanged_count += 1;
                    self.lines.push(format!(
                        "- [未变化] {label}：{new} ms（字段 {} 原值 {raw}{clamp_note}，{provenance}）",
                        idx + 1
                    ));
                }
            }
        }
    }

    let mut rep = SettingsReport {
        changed_count: 0,
        unchanged_count: 0,
        skipped_count: 0,
        lines: Vec::new(),
    };

    // 反编译已确认：f[8] = DAT_0061ea50 (paused)。
    match f[8] {
        0 | 1 => {
            let old = candidate.paused;
            let new = f[8] != 0;
            candidate.paused = new;
            let old_s = if old { "暂停" } else { "运行" };
            let new_s = if new { "暂停" } else { "运行" };
            if old != new {
                rep.changed_count += 1;
                rep.lines.push(format!(
                    "- [已更新] 暂停状态：{old_s} → {new_s}（字段 9 原值 {}，反编译已确认）",
                    f[8]
                ));
            } else {
                rep.unchanged_count += 1;
                rep.lines.push(format!(
                    "- [未变化] 暂停状态：{new_s}（字段 9 原值 {}，反编译已确认）",
                    f[8]
                ));
            }
        }
        other => {
            rep.skipped_count += 1;
            rep.lines.push(format!(
                "- [已跳过] 暂停状态：字段 9 原值 {other} 不是布尔值 0/1，保留当前设置（反编译已确认字段位置）"
            ));
        }
    }

    let o = &mut candidate.options;
    rep.apply_bool(
        0,
        f[0],
        "在任务栏显示图标",
        "推断映射",
        &mut o.show_in_taskbar,
    );
    rep.apply_bool(
        1,
        f[1],
        "恢复修饰键原始状态",
        "推断映射",
        &mut o.restore_modifiers,
    );
    // 反编译已确认：f[2] = DAT_006172bc (remap_programmatic_mouse)，f[3] = DAT_006172c0 (remap_programmatic_keys)。
    rep.apply_bool(
        2,
        f[2],
        "重映射程序模拟的鼠标按键",
        "反编译已确认",
        &mut o.remap_programmatic_mouse,
    );
    rep.apply_bool(
        3,
        f[3],
        "重映射程序模拟的键盘按键",
        "反编译已确认",
        &mut o.remap_programmatic_keys,
    );

    match layout {
        SettingsLayout::LayoutBssBoolAt6 => {
            rep.apply_delay(
                4,
                f[4],
                "粘贴/获取选中文本延时",
                10_000,
                "推断映射 · BSS布局",
                &mut o.paste_delay_ms,
            );
            rep.apply_delay(
                5,
                f[5],
                "按键序列步间延时",
                3_000,
                "推断映射 · BSS布局",
                &mut o.key_sequence_delay_ms,
            );
            rep.apply_bool(
                6,
                f[6],
                "粘贴后恢复原剪贴板",
                "推断映射 · BSS布局",
                &mut o.restore_clipboard,
            );
            rep.apply_delay(
                7,
                f[7],
                "模拟输入文本字间延时",
                3_000,
                "推断映射 · BSS布局",
                &mut o.type_text_delay_ms,
            );
        }
        SettingsLayout::LayoutBoolAt4 => {
            rep.apply_bool(
                4,
                f[4],
                "粘贴后恢复原剪贴板",
                "推断映射 · 布尔前置布局",
                &mut o.restore_clipboard,
            );
            rep.apply_delay(
                5,
                f[5],
                "粘贴/获取选中文本延时",
                10_000,
                "推断映射 · 布尔前置布局",
                &mut o.paste_delay_ms,
            );
            rep.apply_delay(
                6,
                f[6],
                "按键序列步间延时",
                3_000,
                "推断映射 · 布尔前置布局",
                &mut o.key_sequence_delay_ms,
            );
            rep.apply_delay(
                7,
                f[7],
                "模拟输入文本字间延时",
                3_000,
                "推断映射 · 布尔前置布局",
                &mut o.type_text_delay_ms,
            );
        }
    }

    let SettingsReport {
        mut changed_count,
        mut unchanged_count,
        mut skipped_count,
        mut lines,
    } = rep;

    // 录制热键：v4 读结构（vk 校验 0x08..=0xFE），v3 按原版默认 F12。
    let mut apply_hotkey = |label: &str, parsed: Option<(u32, u32)>, slot: &mut u16| match parsed {
        Some((vk, scan)) => {
            if (0x08..=0xFE).contains(&vk) {
                let old = *slot;
                let new = vk as u16;
                *slot = new;
                let old_name = crate::keys::vk_name(old);
                let new_name = crate::keys::vk_name(new);
                if old != new {
                    changed_count += 1;
                    lines.push(format!(
                        "- [已更新] {label}录制热键：{old_name} (0x{old:02X}) → {new_name} (0x{vk:02X}, scan 0x{scan:02X}，反编译已确认结构)"
                    ));
                } else {
                    unchanged_count += 1;
                    lines.push(format!(
                        "- [未变化] {label}录制热键：{new_name} (0x{vk:02X}, scan 0x{scan:02X}，反编译已确认结构)"
                    ));
                }
            } else {
                skipped_count += 1;
                lines.push(format!(
                    "- [已跳过] {label}录制热键：VK 0x{vk:X} 不在合法范围 0x08..=0xFE，保留当前设置"
                ));
            }
        }
        None => {
            let old = *slot;
            let new = 0x7B; // VK_F12
            *slot = new;
            if old != new {
                changed_count += 1;
                lines.push(format!(
                    "- [已更新] {label}录制热键：{} (0x{old:02X}) → F12 (0x7B)（settings.dat v3 无热键结构，按原版默认）",
                    crate::keys::vk_name(old)
                ));
            } else {
                unchanged_count += 1;
                lines.push(format!(
                    "- [未变化] {label}录制热键：F12 (0x7B)（settings.dat v3 无热键结构，按原版默认）"
                ));
            }
        }
    };
    apply_hotkey(
        "开始",
        s.record_start,
        &mut candidate.options.record_start_vk,
    );
    apply_hotkey(
        "停止",
        s.record_stop,
        &mut candidate.options.record_stop_vk,
    );

    candidate.validate_and_clamp();
    *cfg = candidate;

    let layout_name = match layout {
        SettingsLayout::LayoutBssBoolAt6 => "BSS布局 (字段7为布尔)",
        SettingsLayout::LayoutBoolAt4 => "布尔前置布局 (字段5为布尔)",
    };
    let header = if changed_count == 0 {
        format!(
            "已解析原版 settings.dat（v{}，{layout_name}），但未改动任何设置（更新 0 项，未变化 {unchanged_count} 项，跳过 {skipped_count} 项）：",
            s.version
        )
    } else if skipped_count > 0 {
        format!(
            "已部分导入原版 settings.dat（v{}，{layout_name}）：更新 {changed_count} 项，未变化 {unchanged_count} 项，跳过 {skipped_count} 项：",
            s.version
        )
    } else {
        format!(
            "已从原版 settings.dat（v{}，{layout_name}）导入设置：更新 {changed_count} 项，未变化 {unchanged_count} 项：",
            s.version
        )
    };

    let mut report_lines = Vec::with_capacity(lines.len() + 5);
    report_lines.push(header);
    report_lines.push(
        "注意：settings.dat 仅保存全局选项、暂停状态与录制热键（44/60 字节），不包含任何动作、热键或配置文件（动作配置位于 profiles.kps 中）。".into(),
    );
    if changed_count == 0 && skipped_count == 0 {
        report_lines.push("说明：文件中所有可识别的选项均与当前设置相同，因此界面不会看到变化。".into());
    } else if changed_count == 0 && skipped_count > 0 {
        report_lines.push("说明：可识别项均与当前设置相同，其余异常字段已跳过未应用。".into());
    }
    report_lines.extend(lines);
    report_lines.push(
        "- 「启动时自启」原版由注册表管理、不在 settings.dat 内，未改动；\
         「导出含扩展剪贴板」为本程序新增选项，未改动。"
            .into(),
    );
    report_lines.push(format!(
        "原始 9 字段：{:?}。除字段 3（鼠标重映射）、字段 4（键盘重映射）、字段 9（暂停标志）与录制热键结构外，其余字段为推断映射，如与原版设置不符请在「选项」页核对修正。",
        s.fields
    ));

    let severity = if changed_count == 0 {
        LegacyImportSeverity::NoChange
    } else if skipped_count > 0 {
        LegacyImportSeverity::Partial
    } else {
        LegacyImportSeverity::Success
    };
    let summary = if changed_count == 0 {
        if skipped_count > 0 {
            format!("settings.dat 无变更（跳过 {skipped_count} 项异常字段）")
        } else {
            "settings.dat 已读取：所有识别项与当前设置相同，无变更".into()
        }
    } else if skipped_count > 0 {
        format!("settings.dat 已更新 {changed_count} 项（跳过 {skipped_count} 项）")
    } else {
        format!("settings.dat 已更新 {changed_count} 项设置")
    };

    Ok(LegacyImportOutcome {
        severity,
        changed_count,
        summary,
        report: report_lines.join("\n"),
    })
}

// 保持与 model 常量一致性（修饰键槽数）。
const _: () = assert!(MODIFIER_RECORDS == USER_MODIFIER_SLOTS);

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE_KPS: &[u8] = include_bytes!("../tests/fixtures/profiles.kps");

    #[test]
    fn real_profiles_kps_fixture_parses() {
        let parsed = parse_profiles_kps(FIXTURE_KPS).expect("real sample must parse");
        assert_eq!(parsed.profiles.len(), 1);
        let p = &parsed.profiles[0];
        assert_eq!(p.stream_name, "1");
        assert_eq!(p.name, "Default profile");
        assert!(p.tree_entries.is_empty());
        assert_eq!(p.modifiers.len(), 16);
        assert!(
            p.modifiers.iter().all(|m| m.is_empty()),
            "sample modifiers all empty"
        );
        assert_eq!(p.trailing_bytes, 0);
        // 元数据流进报告
        assert!(parsed
            .meta_notes
            .iter()
            .any(|n| n.contains("VerInfo") && n.contains("8, 7")));
        assert!(parsed
            .meta_notes
            .iter()
            .any(|n| n.contains("Manager") && n.contains("1, 2")));
        assert!(parsed.meta_notes.iter().any(|n| n.contains("Settings")));
    }

    #[test]
    fn import_kps_appends_new_profile_transactionally() {
        let mut cfg = AppConfig::default();
        let before = cfg.profiles.len();
        let outcome = import_legacy_bytes(&mut cfg, FIXTURE_KPS, "profiles.kps").expect("import");
        assert_eq!(outcome.severity, LegacyImportSeverity::Success);
        assert_eq!(outcome.changed_count, 1);
        assert_eq!(cfg.profiles.len(), before + 1);
        // 与现有 Default profile 重名 → 加后缀，不覆盖
        assert!(cfg
            .profiles
            .iter()
            .any(|p| p.name.starts_with("Default profile（原版导入")));
        assert!(outcome.report.contains("空槽"));
        assert!(outcome.report.contains("VerInfo"));
        // ID 不冲突
        let mut ids: Vec<u64> = cfg.profiles.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), cfg.profiles.len());
    }

    fn push_wstr(out: &mut Vec<u8>, s: &str) {
        let units: Vec<u16> = s.encode_utf16().chain([0]).collect();
        out.extend_from_slice(&((units.len() * 2) as u32).to_le_bytes());
        for u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_tc(
        out: &mut Vec<u8>,
        trig_vk: i32,
        trig_scan: i32,
        trig_mods: u32,
        long_tacts: i32,
        second_scan: i32,
        second_vk: i32,
        lim_idx: i32,
        locks: [u16; 4],
        tail7: [u8; 7],
    ) {
        out.extend_from_slice(&trig_vk.to_le_bytes());
        out.extend_from_slice(&trig_scan.to_le_bytes());
        out.extend_from_slice(&trig_mods.to_le_bytes());
        out.extend_from_slice(&long_tacts.to_le_bytes());
        out.extend_from_slice(&second_scan.to_le_bytes());
        out.extend_from_slice(&second_vk.to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes()); // unk6
        out.extend_from_slice(&lim_idx.to_le_bytes());
        for l in locks {
            out.extend_from_slice(&l.to_le_bytes());
        }
        for _ in 0..3 {
            out.extend_from_slice(&2u16.to_le_bytes());
        }
        out.extend_from_slice(&tail7);
    }

    fn build_profile_bytes(name: &str, entries: &[(i32, i32, i32)]) -> Vec<u8> {
        let mut out = Vec::new();
        push_wstr(&mut out, name);
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for &(sid, f1, f2) in entries {
            out.extend_from_slice(&sid.to_le_bytes());
            out.extend_from_slice(&f1.to_le_bytes());
            out.extend_from_slice(&f2.to_le_bytes());
        }
        for _ in 0..16 {
            out.extend_from_slice(&EMPTY_MODIFIER_RECORD);
        }
        out
    }

    /// 构造合法的 512 字节扇区 CFB v3 文件（mini_cutoff=0，全部流走常规 FAT 链）。
    fn build_synthetic_cfb(streams: &[(&str, Vec<u8>)]) -> Vec<u8> {
        const SEC: usize = 512;
        const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
        const FATSECT: u32 = 0xFFFF_FFFD;
        const FREESECT: u32 = 0xFFFF_FFFF;
        const NOSTREAM: u32 = 0xFFFF_FFFF;

        let mut sectors: Vec<[u8; SEC]> = Vec::new();
        let mut fat: Vec<u32> = Vec::new();

        // 预留流数据扇区
        let mut stream_meta: Vec<(&str, u32, u64)> = Vec::with_capacity(streams.len());
        for (name, data) in streams {
            if data.is_empty() {
                stream_meta.push((name, ENDOFCHAIN, 0));
                continue;
            }
            let start = sectors.len() as u32;
            let chunks: Vec<&[u8]> = data.chunks(SEC).collect();
            for (i, ch) in chunks.iter().enumerate() {
                let mut sec = [0u8; SEC];
                sec[..ch.len()].copy_from_slice(ch);
                sectors.push(sec);
                let next = if i + 1 == chunks.len() {
                    ENDOFCHAIN
                } else {
                    sectors.len() as u32
                };
                fat.push(next);
            }
            stream_meta.push((name, start, data.len() as u64));
        }

        // 目录项：0=Root, 1..=N=streams
        let total_entries = 1 + stream_meta.len();
        let dir_secs = (total_entries * 128).div_ceil(SEC);
        let first_dir = sectors.len() as u32;
        let mut dir_buf = vec![0u8; dir_secs * SEC];

        let write_dir_entry = |buf: &mut [u8],
                               idx: usize,
                               name: &str,
                               obj_type: u8,
                               child: u32,
                               start: u32,
                               size: u64| {
            let off = idx * 128;
            let units: Vec<u16> = name.encode_utf16().chain([0]).collect();
            for (i, u) in units.iter().enumerate() {
                buf[off + i * 2..off + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            buf[off + 64..off + 66].copy_from_slice(&((units.len() * 2) as u16).to_le_bytes());
            buf[off + 66] = obj_type;
            buf[off + 67] = 1; // black node
            buf[off + 68..off + 72].copy_from_slice(&NOSTREAM.to_le_bytes());
            buf[off + 72..off + 76].copy_from_slice(&NOSTREAM.to_le_bytes());
            buf[off + 76..off + 80].copy_from_slice(&child.to_le_bytes());
            buf[off + 116..off + 120].copy_from_slice(&start.to_le_bytes());
            buf[off + 120..off + 128].copy_from_slice(&size.to_le_bytes());
        };
        write_dir_entry(
            &mut dir_buf,
            0,
            "Root Entry",
            5,
            if stream_meta.is_empty() { NOSTREAM } else { 1 },
            ENDOFCHAIN,
            0,
        );
        for (i, &(name, start, size)) in stream_meta.iter().enumerate() {
            write_dir_entry(&mut dir_buf, i + 1, name, 2, NOSTREAM, start, size);
        }
        for i in 0..dir_secs {
            let mut sec = [0u8; SEC];
            sec.copy_from_slice(&dir_buf[i * SEC..(i + 1) * SEC]);
            sectors.push(sec);
            let next = if i + 1 == dir_secs {
                ENDOFCHAIN
            } else {
                sectors.len() as u32
            };
            fat.push(next);
        }

        // FAT 扇区
        let fat_sector_idx = sectors.len() as u32;
        fat.push(FATSECT);
        assert!(fat.len() <= SEC / 4, "synthetic CFB fits in one FAT sector");
        let mut fat_sec = [0xFFu8; SEC];
        for (i, &val) in fat.iter().enumerate() {
            fat_sec[i * 4..i * 4 + 4].copy_from_slice(&val.to_le_bytes());
        }
        sectors.push(fat_sec);

        // 512B header
        let mut out = vec![0u8; SEC + sectors.len() * SEC];
        out[..8].copy_from_slice(&CFB_MAGIC);
        out[24..26].copy_from_slice(&0x003Eu16.to_le_bytes()); // minor version
        out[26..28].copy_from_slice(&0x0003u16.to_le_bytes()); // major v3
        out[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes()); // little-endian
        out[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector_shift = 512
        out[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini_sector_shift = 64
        out[44..48].copy_from_slice(&1u32.to_le_bytes()); // num FAT sectors
        out[48..52].copy_from_slice(&first_dir.to_le_bytes());
        out[56..60].copy_from_slice(&0u32.to_le_bytes()); // mini_cutoff = 0
        out[60..64].copy_from_slice(&ENDOFCHAIN.to_le_bytes()); // no miniFAT
        out[68..72].copy_from_slice(&ENDOFCHAIN.to_le_bytes()); // no extra DIFAT
        for i in 0..109 {
            let v = if i == 0 { fat_sector_idx } else { FREESECT };
            out[76 + i * 4..80 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, sec) in sectors.iter().enumerate() {
            out[SEC + i * SEC..SEC + (i + 1) * SEC].copy_from_slice(sec);
        }
        out
    }

    fn build_key_combo_bytes(
        name: &str,
        flag_before: u32,
        trig: (i32, i32, u32, i32, i32, i32, i32, [u16; 4], [u8; 7]),
        target: (i32, i32, u32),
    ) -> Vec<u8> {
        let mut out = Vec::new();
        push_wstr(&mut out, name);
        out.extend_from_slice(&flag_before.to_le_bytes());
        push_tc(
            &mut out, trig.0, trig.1, trig.2, trig.3, trig.4, trig.5, trig.6, trig.7, trig.8,
        );
        out.extend_from_slice(&target.0.to_le_bytes());
        out.extend_from_slice(&target.1.to_le_bytes());
        out.extend_from_slice(&target.2.to_le_bytes());
        out
    }

    fn build_launch_bytes(
        name: &str,
        flag_before: u32,
        path: &str,
        trig: (i32, i32, u32, i32, i32, i32, i32),
        show_mode: u32,
        params: &str,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        push_wstr(&mut out, name);
        out.extend_from_slice(&flag_before.to_le_bytes());
        push_wstr(&mut out, path);
        push_tc(
            &mut out,
            trig.0,
            trig.1,
            trig.2,
            trig.3,
            trig.4,
            trig.5,
            trig.6,
            [2, 2, 2, 2],
            [0; 7],
        );
        out.extend_from_slice(&show_mode.to_le_bytes());
        push_wstr(&mut out, params);
        out
    }

    fn build_syscmd_bytes(
        name: &str,
        trig: (i32, i32, u32, i32, i32, i32, i32, [u16; 4]),
        raw: [u32; 10],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        push_wstr(&mut out, name);
        push_tc(
            &mut out, trig.0, trig.1, trig.2, trig.3, trig.4, trig.5, trig.6, trig.7, [0; 7],
        );
        for v in raw {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn build_limitations_bytes(rules: &[(&str, u32, u32, &[(&str, u32, u32)])]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(rules.len() as u32).to_le_bytes());
        for &(name, auto_name, mode, entries) in rules {
            push_wstr(&mut out, name);
            out.extend_from_slice(&auto_name.to_le_bytes());
            out.extend_from_slice(&mode.to_le_bytes());
            out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for &(val, entry_type, sub_flag) in entries {
                push_wstr(&mut out, val);
                out.extend_from_slice(&entry_type.to_le_bytes());
                out.extend_from_slice(&sub_flag.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn synthetic_full_profiles_kps_roundtrip() {
        let ver: Vec<u8> = [8u32, 7].iter().flat_map(|v| v.to_le_bytes()).collect();
        let settings: Vec<u8> = 1u32.to_le_bytes().to_vec();
        let mgr: Vec<u8> = [6u32, 2, 6, 3, 9, 3, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let clip_actions: Vec<u8> = [1i32, 5, 2, 0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let lims = build_limitations_bytes(&[
            (
                "Only in Browser",
                1,
                1,
                &[(r"C:\Program Files\Browser\browser.exe", 2, 0)],
            ),
            ("Only in Editor", 1, 1, &[(r"C:\Apps\Editor", 1, 0)]),
            ("Only in Editor", 1, 0, &[("Untitled", 3, 0)]),
        ]);
        let prof1 = build_profile_bytes(
            "Work",
            &[
                (2, 1, 0),   // disabled LaunchProgram
                (3, 0, 0),   // MouseX1 -> LCtrl + M in Browser
                (4, 0, 0),   // Monitor TurnOff with long press + second press + locks/fullscreen
                (0, 0, 0),   // placeholder
                (-1, 0, 0),  // placeholder
                (6, 0, 0),   // keyboard -> extended Delete in Editor (2)
            ],
        );
        let s2 = build_launch_bytes(
            "Open tool.exe",
            1,
            r"C:\Apps\tool.exe",
            (0x71, 0x3C, 0, 0, -1, -1, -1),
            5, // SW_SHOW
            "--flag",
        );
        let s3 = build_key_combo_bytes(
            "Press LCtrl + M",
            0,
            (5, 0xF4239, 0, 0, -1, -1, 0, [2, 2, 2, 2], [0; 7]),
            (0x4D, 0x32, 0x04),
        );
        let s4 = build_syscmd_bytes(
            "Monitor power - Turn off",
            (0x2D, 0x152, 0, 2, 0x25, 0x4B, -1, [1, 0, 2, 1]),
            [1, 3, 0, 0, 0, 0, 0, 1, 1, 0],
        );
        let s5 = build_key_combo_bytes(
            "Clipboard Copy",
            0,
            (0x41, 0x1E, 0, 0, -1, -1, -1, [2, 2, 2, 2], [0; 7]),
            (0x42, 0x30, 0),
        );
        let s6 = build_key_combo_bytes(
            "Press Delete",
            1,
            (0x2C, 0x137, 0x10, 0, -1, -1, 2, [2, 2, 2, 2], [0; 7]),
            (0x2E, 0x153, 0),
        );
        let kps = build_synthetic_cfb(&[
            ("VerInfo", ver),
            ("Settings", settings),
            ("Manager", mgr),
            ("Limitations", lims),
            ("ClipboardActions", clip_actions),
            ("1", prof1),
            ("2", s2),
            ("3", s3),
            ("4", s4),
            ("5", s5),
            ("6", s6),
        ]);

        let mut cfg = AppConfig::default();
        let outcome = import_legacy_bytes(&mut cfg, &kps, "profiles.kps").expect("import");
        assert_eq!(outcome.severity, LegacyImportSeverity::Success);
        assert_eq!(outcome.changed_count, 1 + 4 + 3);
        assert_eq!(cfg.profiles.len(), 2);
        assert_eq!(cfg.active_profile_idx, 1, "switches to imported profile");
        assert_eq!(cfg.exceptions.len(), 3);
        assert_eq!(cfg.exceptions[0].mode, ExceptionMode::OnlyIn);
        assert_eq!(
            cfg.exceptions[0].entries,
            vec![ExceptionEntry::ExePath(
                r"C:\Program Files\Browser\browser.exe".into()
            )]
        );
        assert_eq!(cfg.exceptions[1].name, "Only in Editor");
        assert_eq!(
            cfg.exceptions[1].entries,
            vec![ExceptionEntry::AppFolder(r"C:\Apps\Editor".into())]
        );
        assert_eq!(cfg.exceptions[2].name, "Only in Editor (2)");
        assert_eq!(cfg.exceptions[2].mode, ExceptionMode::ExceptIn);
        assert_eq!(
            cfg.exceptions[2].entries,
            vec![ExceptionEntry::WindowTitle("Untitled".into())]
        );

        let items = &cfg.active_profile().items;
        assert_eq!(items.len(), 4);
        assert!(!items[0].enabled, "flag1=1 imports disabled");
        assert!(matches!(
            &items[0].kind,
            ActionKind::LaunchProgram { path, params, show_mode }
                if path == r"C:\Apps\tool.exe"
                    && params == "--flag"
                    && *show_mode == WindowShowMode::Show
        ));
        assert!(items[1].enabled);
        assert_eq!(items[1].trigger.key, Some(InputKey::MouseX1));
        assert_eq!(
            items[1].condition.scope,
            ExceptionScope::Exception(cfg.exceptions[0].id)
        );
        assert!(matches!(
            &items[1].kind,
            ActionKind::KeyCombination {
                key: Some(InputKey::VirtualKey(0x4D)),
                modifiers,
                extended: false,
                direct_global_remap: false,
            } if modifiers.l_ctrl && !modifiers.r_ctrl
        ));
        assert!(items[2].trigger.long_press);
        assert_eq!(items[2].trigger.long_press_tacts, 2);
        assert_eq!(
            items[2].trigger.second_press,
            Some(InputKey::VirtualKey(0x4B))
        );
        assert_eq!(items[2].condition.caps_lock, TriState::On);
        assert_eq!(items[2].condition.num_lock, TriState::Off);
        assert_eq!(items[2].condition.scroll_lock, TriState::Ignore);
        assert_eq!(
            items[2].condition.fullscreen,
            ScreenModeCondition::Fullscreen
        );
        assert!(matches!(
            &items[2].kind,
            ActionKind::SystemCommand {
                command: SysCommandKind::Monitor {
                    op: MonitorOp::TurnOff
                }
            }
        ));
        assert!(items[3].trigger.modifiers.l_shift);
        assert_eq!(
            items[3].condition.scope,
            ExceptionScope::Exception(cfg.exceptions[2].id)
        );
        assert!(matches!(
            &items[3].kind,
            ActionKind::KeyCombination {
                key: Some(InputKey::VirtualKey(0x2E)),
                extended: true,
                ..
            }
        ));
        assert!(!outcome.report.contains("孤立动作流"));
        assert!(outcome.report.contains("忽略 2 个空占位槽"));

        // 重复导入：复用完全相同的 3 条例外规则，不产生重复规则
        let outcome2 = import_legacy_bytes(&mut cfg, &kps, "profiles.kps").expect("re-import");
        assert_eq!(outcome2.severity, LegacyImportSeverity::Success);
        assert_eq!(cfg.exceptions.len(), 3);
        assert_eq!(outcome2.changed_count, 1 + 4);
        assert_eq!(cfg.active_profile_idx, 2);
        assert!(outcome2.report.contains("复用 3 条"));
    }

    #[test]
    fn unsupported_action_and_unseen_syscmd_skipped_as_partial() {
        let mgr: Vec<u8> = [4u32, 2, 3, 12, 9]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let prof1 = build_profile_bytes("Mixed", &[(2, 0, 0), (3, 0, 0), (4, 0, 0)]);
        let s2 = build_key_combo_bytes(
            "Valid",
            0,
            (0x41, 0x1E, 0, 0, -1, -1, -1, [2, 2, 2, 2], [0; 7]),
            (0x42, 0x30, 0),
        );
        let mut s3 = Vec::new();
        push_wstr(&mut s3, "Block Key");
        s3.extend_from_slice(&[0u8; 32]);
        let s4 = build_syscmd_bytes(
            "Unknown SysCmd",
            (0x72, 0x3D, 0, 0, -1, -1, -1, [2, 2, 2, 2]),
            [2, 9, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        let kps = build_synthetic_cfb(&[
            ("Manager", mgr),
            ("1", prof1),
            ("2", s2),
            ("3", s3),
            ("4", s4),
        ]);
        let mut cfg = AppConfig::default();
        let outcome = import_legacy_bytes(&mut cfg, &kps, "profiles.kps").expect("import");
        assert_eq!(outcome.severity, LegacyImportSeverity::Partial);
        assert_eq!(cfg.active_profile().items.len(), 1);
        assert_eq!(cfg.active_profile().items[0].name, "Valid");
        assert!(outcome.report.contains("Block Key"));
        assert!(outcome.report.contains("Unknown SysCmd"));
        assert!(outcome.report.contains("跳过 2 个"));
    }

    #[test]
    fn out_of_range_lim_and_nonzero_tail7_reported_and_disabled() {
        let mgr: Vec<u8> = [2u32, 2, 3].iter().flat_map(|v| v.to_le_bytes()).collect();
        let prof1 = build_profile_bytes("Edge", &[(2, 0, 0)]);
        let s2 = build_key_combo_bytes(
            "Edge Key",
            0,
            (0x41, 0x1E, 0, 0, -1, -1, 99, [2, 2, 2, 2], [9, 0, 0, 0, 0, 0, 0]),
            (0x42, 0x30, 0),
        );
        let kps = build_synthetic_cfb(&[("Manager", mgr), ("1", prof1), ("2", s2)]);
        let mut cfg = AppConfig::default();
        let outcome = import_legacy_bytes(&mut cfg, &kps, "profiles.kps").expect("import");
        assert_eq!(outcome.severity, LegacyImportSeverity::Partial);
        assert_eq!(cfg.active_profile().items.len(), 1);
        assert!(!cfg.active_profile().items[0].enabled);
        assert!(outcome.report.contains("索引 99 不存在或为空"));
        assert!(outcome.report.contains("09 00 00 00 00 00 00"));
    }

    #[test]
    fn corrupt_manager_limitations_and_action_rejected() {
        let mut cfg = AppConfig::default();
        let snapshot = serde_json::to_string(&cfg).unwrap();

        let bad_mgr = build_synthetic_cfb(&[
            ("Manager", 5u32.to_le_bytes().to_vec()),
            ("1", build_profile_bytes("P", &[])),
        ]);
        assert!(import_legacy_bytes(&mut cfg, &bad_mgr, "profiles.kps").is_err());

        let bad_lim = build_synthetic_cfb(&[
            ("Manager", [1u32, 2].iter().flat_map(|v| v.to_le_bytes()).collect()),
            ("Limitations", [2u32, 0].iter().flat_map(|v| v.to_le_bytes()).collect()),
            ("1", build_profile_bytes("P", &[])),
        ]);
        assert!(import_legacy_bytes(&mut cfg, &bad_lim, "profiles.kps").is_err());

        let mut bad_action = Vec::new();
        push_wstr(&mut bad_action, "Short");
        bad_action.extend_from_slice(&[0u8; 10]);
        let bad_kps = build_synthetic_cfb(&[
            ("Manager", [2u32, 2, 3].iter().flat_map(|v| v.to_le_bytes()).collect()),
            ("1", build_profile_bytes("P", &[(2, 0, 0)])),
            ("2", bad_action),
        ]);
        assert!(import_legacy_bytes(&mut cfg, &bad_kps, "profiles.kps").is_err());

        assert_eq!(serde_json::to_string(&cfg).unwrap(), snapshot);
    }

    #[test]
    fn settings_v4_bool_at_4_zero_delay_and_real_shape_detected() {
        assert_eq!(
            detect_settings_layout(&[1, 0, 1, 1, 1, 300, 0, 10, 0]),
            SettingsLayout::LayoutBoolAt4
        );
        assert_eq!(
            detect_settings_layout(&[1, 0, 1, 1, 1, 0, 0, 10, 0]),
            SettingsLayout::LayoutBoolAt4
        );
    }

    fn settings_bytes(version: i32, fields: [i32; 9], hotkeys: Option<[(u32, u32); 2]>) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&version.to_le_bytes());
        for f in fields {
            out.extend_from_slice(&f.to_le_bytes());
        }
        if version == 4 {
            for (vk, scan) in hotkeys.expect("v4 hotkeys") {
                out.extend_from_slice(&vk.to_le_bytes());
                out.extend_from_slice(&scan.to_le_bytes());
            }
        }
        out.extend_from_slice(&version.to_le_bytes());
        out
    }

    #[test]
    fn settings_v4_bss_layout_and_proven_fields() {
        // BSS 布局：f[0]=taskbar, f[1]=restore_mods, f[2]=mouse(1), f[3]=keys(0),
        // f[4]=paste(300), f[5]=seq(20), f[6]=restore_clip(0), f[7]=type(15), f[8]=paused(1)
        let bytes = settings_bytes(
            4,
            [0, 1, 1, 0, 300, 20, 0, 15, 1],
            Some([(0x70, 0x3B), (0x71, 0x3C)]),
        );
        assert_eq!(bytes.len(), 60);
        let parsed = parse_settings_dat(&bytes).expect("v4 parse");
        assert_eq!(detect_settings_layout(&parsed.fields), SettingsLayout::LayoutBssBoolAt6);

        let mut cfg = AppConfig::default();
        cfg.options.paste_delay_ms = 999;
        let profiles_before = cfg.profiles.clone();
        let outcome =
            import_legacy_bytes(&mut cfg, &bytes, "settings.dat").expect("import v4");
        assert_eq!(outcome.severity, LegacyImportSeverity::Success);
        assert!(outcome.changed_count >= 6);
        assert!(cfg.paused, "f[8] is proven paused");
        assert!(!cfg.options.show_in_taskbar);
        assert!(cfg.options.restore_modifiers);
        assert!(cfg.options.remap_programmatic_mouse, "f[2] is proven mouse");
        assert!(!cfg.options.remap_programmatic_keys, "f[3] is proven keys");
        assert_eq!(cfg.options.paste_delay_ms, 300);
        assert_eq!(cfg.options.key_sequence_delay_ms, 20);
        assert!(!cfg.options.restore_clipboard);
        assert_eq!(cfg.options.type_text_delay_ms, 15);
        assert_eq!(cfg.options.record_start_vk, 0x70);
        assert_eq!(cfg.options.record_stop_vk, 0x71);
        assert_eq!(cfg.profiles.len(), profiles_before.len(), "profiles untouched");
        assert!(outcome.report.contains("不包含任何动作"));
        assert!(outcome.report.contains("反编译已确认"));
    }

    #[test]
    fn settings_v4_bool_at_4_layout_detected() {
        // 布尔前置布局：f[4]=restore_clip(1), f[5]=paste(450), f[6]=seq(12), f[7]=type(25), f[8]=paused(0)
        let bytes = settings_bytes(
            4,
            [1, 1, 0, 1, 1, 450, 12, 25, 0],
            Some([(0x7B, 0x58), (0x7B, 0x58)]),
        );
        let parsed = parse_settings_dat(&bytes).expect("parse");
        assert_eq!(detect_settings_layout(&parsed.fields), SettingsLayout::LayoutBoolAt4);

        let mut cfg = AppConfig::default();
        let outcome = import_legacy_bytes(&mut cfg, &bytes, "settings.dat").expect("import");
        assert_eq!(outcome.severity, LegacyImportSeverity::Success);
        assert!(!cfg.paused);
        assert!(!cfg.options.remap_programmatic_mouse, "f[2] proven mouse");
        assert!(cfg.options.remap_programmatic_keys, "f[3] proven keys");
        assert!(cfg.options.restore_clipboard);
        assert_eq!(cfg.options.paste_delay_ms, 450);
        assert_eq!(cfg.options.key_sequence_delay_ms, 12);
        assert_eq!(cfg.options.type_text_delay_ms, 25);
    }

    #[test]
    fn settings_v3_defaults_f12_and_paused() {
        let bytes = settings_bytes(3, [0, 1, 1, 0, 500, 20, 0, 30, 1], None);
        assert_eq!(bytes.len(), 44);
        let mut cfg = AppConfig::default();
        cfg.options.record_start_vk = 0x70; // F1，应被 v3 默认 F12 覆盖
        let outcome = import_legacy_bytes(&mut cfg, &bytes, "settings.dat").expect("import v3");
        assert!(cfg.paused, "f[8] = paused");
        assert!(!cfg.options.show_in_taskbar);
        assert!(cfg.options.remap_programmatic_mouse, "f[2] proven mouse");
        assert!(!cfg.options.remap_programmatic_keys, "f[3] proven keys");
        assert_eq!(cfg.options.paste_delay_ms, 500);
        assert_eq!(cfg.options.type_text_delay_ms, 30);
        assert_eq!(cfg.options.record_start_vk, 0x7B);
        assert_eq!(cfg.options.record_stop_vk, 0x7B);
        assert!(outcome.report.contains("v3 无热键结构"));
    }

    #[test]
    fn settings_no_change_reports_no_change_severity() {
        // 与 AppConfig::default() 完全一致（LayoutBoolAt4）
        let bytes = settings_bytes(
            4,
            [1, 1, 0, 0, 1, 300, 10, 10, 0],
            Some([(0x7B, 0x58), (0x7B, 0x58)]),
        );
        let mut cfg = AppConfig::default();
        let outcome = import_legacy_bytes(&mut cfg, &bytes, "settings.dat").expect("import");
        assert_eq!(outcome.severity, LegacyImportSeverity::NoChange);
        assert_eq!(outcome.changed_count, 0);
        assert!(outcome.summary.contains("无变更"));
        assert!(outcome.report.contains("所有可识别的选项均与当前设置相同"));
    }

    #[test]
    fn settings_implausible_values_not_applied_and_partial() {
        // 布尔字段为 7、延时为负/天文数字 → 不应用、报告原始值且标记 Partial
        let bytes = settings_bytes(
            4,
            [7, 1, 0, 0, -5, 999_999, 0, 10, 1],
            Some([(0x07, 0), (0x7B, 0x58)]),
        );
        let mut cfg = AppConfig::default();
        let paste_before = cfg.options.paste_delay_ms;
        let outcome = import_legacy_bytes(&mut cfg, &bytes, "settings.dat").expect("import");
        assert_eq!(outcome.severity, LegacyImportSeverity::Partial);
        assert!(cfg.options.show_in_taskbar, "bool field 7 not applied, keeps current");
        assert_eq!(cfg.options.paste_delay_ms, paste_before);
        assert_eq!(cfg.options.record_start_vk, 0x7B, "invalid VK keeps current");
        assert!(cfg.paused, "valid f[8]=1 still applied");
        assert!(outcome.report.contains("[已跳过]"));
    }

    #[test]
    fn import_legacy_folder_merges_kps_and_dat() {
        let dir = std::env::temp_dir().join(format!("km-legacy-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("Profiles.KPS"), FIXTURE_KPS).expect("write kps");
        let dat = settings_bytes(4, [0, 1, 0, 1, 350, 15, 0, 12, 1], Some([(0x7B, 0x58), (0x7B, 0x58)]));
        std::fs::write(dir.join("Settings.DAT"), dat).expect("write dat");

        let mut cfg = AppConfig::default();
        let profiles_before = cfg.profiles.len();
        let outcome = import_legacy_folder(&mut cfg, &dir).expect("folder import");
        assert_eq!(cfg.profiles.len(), profiles_before + 1);
        assert!(cfg.paused);
        assert_eq!(cfg.options.paste_delay_ms, 350);
        assert!(cfg.options.remap_programmatic_keys);
        assert!(outcome.report.contains("profiles.kps"));
        assert!(outcome.report.contains("settings.dat"));

        let empty_dir = dir.join("empty");
        std::fs::create_dir_all(&empty_dir).expect("mkdir empty");
        assert!(import_legacy_folder(&mut cfg, &empty_dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_files_rejected_and_cfg_untouched() {
        let mut cfg = AppConfig::default();
        let snapshot = serde_json::to_string(&cfg).unwrap();

        // 随机垃圾
        assert!(
            import_legacy_bytes(&mut cfg, b"not a legacy file at all........", "x.dat").is_err()
        );
        // settings 版本不支持
        let bad_ver = settings_bytes(9, [0; 9], None);
        assert!(import_legacy_bytes(&mut cfg, &bad_ver, "settings.dat").is_err());
        // settings 头尾版本不一致
        let mut bad_footer = settings_bytes(4, [0; 9], Some([(0x7B, 0x58), (0x7B, 0x58)]));
        *bad_footer.last_mut().unwrap() = 3;
        assert!(import_legacy_bytes(&mut cfg, &bad_footer, "settings.dat").is_err());
        // settings 长度不对
        let mut truncated = settings_bytes(4, [0; 9], Some([(0x7B, 0x58), (0x7B, 0x58)]));
        truncated.truncate(50);
        assert!(import_legacy_bytes(&mut cfg, &truncated, "settings.dat").is_err());
        // CFB 魔数对但内容截断
        let mut kps_trunc = FIXTURE_KPS.to_vec();
        kps_trunc.truncate(1024);
        assert!(import_legacy_bytes(&mut cfg, &kps_trunc, "profiles.kps").is_err());
        // CFB 魔数对但 FAT 指向文件外
        let mut kps_bad = FIXTURE_KPS.to_vec();
        kps_bad[76..80].copy_from_slice(&0x000F_FFFFu32.to_le_bytes()); // DIFAT[0] 指向不存在 sector
        assert!(import_legacy_bytes(&mut cfg, &kps_bad, "profiles.kps").is_err());

        assert_eq!(
            serde_json::to_string(&cfg).unwrap(),
            snapshot,
            "cfg untouched after all failed imports"
        );
    }

    #[test]
    fn trailing_action_bytes_reported_not_dropped() {
        // 合成 profile 流：名称 + 条目数 0 + 16 空记录 + 100 字节尾随动作数据
        let name: Vec<u16> = "Test".encode_utf16().chain([0]).collect();
        let mut data = Vec::new();
        data.extend_from_slice(&((name.len() * 2) as u32).to_le_bytes());
        for u in &name {
            data.extend_from_slice(&u.to_le_bytes());
        }
        data.extend_from_slice(&0u32.to_le_bytes());
        for _ in 0..16 {
            data.extend_from_slice(&EMPTY_MODIFIER_RECORD);
        }
        data.extend_from_slice(&[0xAB; 100]);
        let p = parse_profile_stream("2", &data).expect("synthetic stream");
        assert_eq!(p.name, "Test");
        assert_eq!(p.trailing_bytes, 100);

        // 经 apply 路径报告尾随字节未迁移且标记 Partial
        let parsed = LegacyProfilesFile {
            profiles: vec![p],
            actions: BTreeMap::new(),
            limitations: vec![],
            active_profile_stream_id: None,
            clipboard_stream_ids: HashSet::new(),
            meta_notes: vec![],
        };
        let mut cfg = AppConfig::default();
        let outcome = apply_profiles(&mut cfg, &parsed).expect("apply");
        assert_eq!(outcome.severity, LegacyImportSeverity::Partial);
        assert!(outcome.report.contains("100 字节动作树数据"));
        assert!(outcome.report.contains("未迁移"));
    }

    #[test]
    fn non_empty_modifier_records_reported_with_hex() {
        let name: Vec<u16> = "Mods".encode_utf16().chain([0]).collect();
        let mut data = Vec::new();
        data.extend_from_slice(&((name.len() * 2) as u32).to_le_bytes());
        for u in &name {
            data.extend_from_slice(&u.to_le_bytes());
        }
        data.extend_from_slice(&0u32.to_le_bytes());
        let mut first = EMPTY_MODIFIER_RECORD;
        first[4] = 0x14;
        data.extend_from_slice(&first);
        for _ in 1..16 {
            data.extend_from_slice(&EMPTY_MODIFIER_RECORD);
        }
        let p = parse_profile_stream("1", &data).expect("synthetic stream");
        assert!(!p.modifiers[0].is_empty());
        assert!(p.modifiers[1..].iter().all(|m| m.is_empty()));
        let parsed = LegacyProfilesFile {
            profiles: vec![p],
            actions: BTreeMap::new(),
            limitations: vec![],
            active_profile_stream_id: None,
            clipboard_stream_ids: HashSet::new(),
            meta_notes: vec![],
        };
        let mut cfg = AppConfig::default();
        let outcome = apply_profiles(&mut cfg, &parsed).expect("apply");
        assert_eq!(outcome.severity, LegacyImportSeverity::Partial);
        assert!(outcome.report.contains("1 条非空"));
        assert!(outcome.report.contains("槽 1"));
        // 全局用户修饰键未被猜测改动
        assert!(cfg.user_modifiers.iter().all(|m| m.key.is_none()));
    }

    #[test]
    fn profile_stream_truncation_rejected() {
        assert!(parse_profile_stream("1", &[0x20, 0, 0]).is_err());
        // 名称声明 32 字节但流只有 10 字节
        let mut data = Vec::new();
        data.extend_from_slice(&32u32.to_le_bytes());
        data.extend_from_slice(&[0; 6]);
        assert!(parse_profile_stream("1", &data).is_err());
        // 名称正常但修饰键记录不全
        let name: Vec<u16> = "A".encode_utf16().chain([0]).collect();
        let mut data = Vec::new();
        data.extend_from_slice(&((name.len() * 2) as u32).to_le_bytes());
        for u in &name {
            data.extend_from_slice(&u.to_le_bytes());
        }
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&EMPTY_MODIFIER_RECORD); // 只有 1 条
        assert!(parse_profile_stream("1", &data).is_err());
    }
}
