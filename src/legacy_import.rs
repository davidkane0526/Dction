//! 原版 ATNSOFT Key Manager 配置迁移导入（profiles.kps / settings.dat）。
//!
//! 格式证据（不伪造解析，未知部分一律进导入报告而不是猜语义）：
//!
//! ## profiles.kps（OLE Compound File / CFB）
//! 实测样本（tests/fixtures/profiles.kps，原版安装目录真实文件）：
//! - 流：`VerInfo`（8 字节：u32 8, u32 7）、`Manager`（8 字节：u32 1, u32 2）、
//!   `Settings`（4 字节：u32 1）、数字命名的 profile 流（如 `"1"`）。
//! - profile 流：u32 名称字节数（含结尾 NUL 的 UTF-16LE 字节数），
//!   UTF-16LE 名称，u32 保留（样本为 0），随后 16 条 14 字节用户修饰键记录
//!   （空槽为 `02 00 00 00 00 00 FF×8`）。样本为空的 Default profile，
//!   修饰键记录之后无尾随数据。
//! - 动作树序列化位于修饰键记录之后，但无真实样本可验证其格式：
//!   本模块解析到修饰键为止；尾随字节若存在，在导入报告中明确报告
//!   字节数「未迁移」，绝不静默丢弃或伪造解析。非空修饰键记录的字段
//!   语义同样无证据，报告原始 hex，不猜测映射到全局用户修饰键。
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

use crate::model::{AppConfig, Profile, USER_MODIFIER_SLOTS};
use std::collections::HashSet;
use std::path::Path;

/// 导入文件大小上限（原版 profiles.kps 样本 16 KiB，settings.dat ≤60 字节；
/// 给足余量同时防呆）。
const MAX_LEGACY_FILE_BYTES: usize = 64 * 1024 * 1024;
/// 单个 CFB 流大小上限。
const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;
/// profile 名称字节数上限（含 NUL 的 UTF-16LE 字节数）。
const MAX_PROFILE_NAME_BYTES: usize = 1024;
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
        self.raw.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }
}

/// 一个原版 profile 流的解析结果（解析到修饰键记录为止）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyProfile {
    /// CFB 流名（如 "1"）。
    pub stream_name: String,
    pub name: String,
    /// 名称后 u32 保留字段（样本为 0，非 0 时进报告）。
    pub reserved: u32,
    pub modifiers: Vec<LegacyModifierRecord>,
    /// 修饰键记录之后的尾随字节数（动作树数据，格式无样本，未迁移）。
    pub trailing_bytes: usize,
}

/// profiles.kps 整体解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyProfilesFile {
    pub profiles: Vec<LegacyProfile>,
    /// VerInfo / Manager / Settings 等元数据流的说明行（进报告）。
    pub meta_notes: Vec<String>,
}

/// 解析单个 profile 流：名称 + u32 保留 + 16 条修饰键记录 + 尾随计数。
pub fn parse_profile_stream(stream_name: &str, data: &[u8]) -> Result<LegacyProfile, String> {
    let name_bytes = rd_u32(data, 0)? as usize;
    if name_bytes == 0 || name_bytes % 2 != 0 || name_bytes > MAX_PROFILE_NAME_BYTES {
        return Err(format!(
            "profile 流「{stream_name}」名称字节数异常（{name_bytes}），已拒绝导入"
        ));
    }
    let name_end = 4usize
        .checked_add(name_bytes)
        .ok_or("profile 流名称偏移溢出")?;
    let name_raw = data.get(4..name_end).ok_or_else(|| {
        format!("profile 流「{stream_name}」截断（名称 {name_bytes} 字节读不到），已拒绝导入")
    })?;
    let units: Vec<u16> = name_raw
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    // 去掉结尾 NUL（名称字节数含 NUL）。
    let units = match units.last() {
        Some(0) => &units[..units.len() - 1],
        _ => &units[..],
    };
    let name = String::from_utf16(units)
        .map_err(|_| format!("profile 流「{stream_name}」名称不是合法 UTF-16，已拒绝导入"))?;
    let reserved = rd_u32(data, name_end)?;
    let records_start = name_end + 4;
    let records_end = records_start + MODIFIER_RECORDS * MODIFIER_RECORD_BYTES;
    if data.len() < records_end {
        return Err(format!(
            "profile 流「{stream_name}」截断（修饰键记录需要到 {records_end} 字节，实际 {} 字节），已拒绝导入",
            data.len()
        ));
    }
    let mut modifiers = Vec::with_capacity(MODIFIER_RECORDS);
    for i in 0..MODIFIER_RECORDS {
        let off = records_start + i * MODIFIER_RECORD_BYTES;
        let mut raw = [0u8; MODIFIER_RECORD_BYTES];
        raw.copy_from_slice(&data[off..off + MODIFIER_RECORD_BYTES]);
        modifiers.push(LegacyModifierRecord { raw });
    }
    Ok(LegacyProfile {
        stream_name: stream_name.to_string(),
        name,
        reserved,
        modifiers,
        trailing_bytes: data.len() - records_end,
    })
}

/// 解析 profiles.kps 全部内容。
pub fn parse_profiles_kps(data: &[u8]) -> Result<LegacyProfilesFile, String> {
    let cfb = Cfb::parse(data)?;
    let mut profiles = Vec::new();
    let mut meta_notes = Vec::new();
    // 数字命名的流为 profile 流，按数值排序；其余流为元数据，进报告。
    let mut streams: Vec<&CfbEntry> = cfb.entries.iter().filter(|e| e.obj_type == 2).collect();
    streams.sort_by_key(|e| e.name.parse::<u64>().unwrap_or(u64::MAX));
    for entry in streams {
        if entry.name.chars().all(|c| c.is_ascii_digit()) && !entry.name.is_empty() {
            let bytes = cfb.read_stream(entry)?;
            profiles.push(parse_profile_stream(&entry.name, &bytes)?);
        } else {
            let bytes = cfb.read_stream(entry)?;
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
    if profiles.is_empty() {
        return Err(
            "profiles.kps 中没有数字命名的 profile 流，不是有效的原版配置文件，已拒绝导入".into(),
        );
    }
    Ok(LegacyProfilesFile {
        profiles,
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
    } else if (0..=1).contains(&f[4]) && f[5] > 1 {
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

/// profiles.kps → 以新 profile 形式追加（不覆盖现有），事务性。
fn apply_profiles(
    cfg: &mut AppConfig,
    parsed: &LegacyProfilesFile,
) -> Result<LegacyImportOutcome, String> {
    let mut candidate = cfg.clone();
    let mut report = String::new();
    let mut partial = false;
    let count = parsed.profiles.len();
    report.push_str(&format!(
        "已从原版 profiles.kps 导入 {count} 个配置文件（作为新 profile 追加，未覆盖现有配置）：\n"
    ));
    let mut total_trailing_bytes: usize = 0;
    let mut empty_with_trailing: usize = 0;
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
        let id = candidate.alloc_id();
        candidate.profiles.push(Profile {
            id,
            name: name.clone(),
            items: Vec::new(),
        });
        report.push_str(&format!(
            "- 「{name}」（原版流 {}）：名称已迁移。\n",
            lp.stream_name
        ));
        if lp.reserved != 0 {
            partial = true;
            report.push_str(&format!(
                "  名称后保留字段为 {}（样本为 0），语义未知，未迁移。\n",
                lp.reserved
            ));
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
        } else {
            report.push_str("  修饰键记录之后无动作数据（空 profile）。\n");
        }
    }
    if total_trailing_bytes > 0 {
        let header = format!(
            "注意：已创建 {count} 个空配置文件（其中 {empty_with_trailing} 个含未解析动作数据，共 {total_trailing_bytes} 字节）。\
             当前版本尚无包含动作条目的 profiles.kps 样本以解析动作树格式，因此条目未自动迁移；请保留原文件并提供含动作的 .kps 样本以便适配。\n"
        );
        report.insert_str(0, &header);
    }
    for note in &parsed.meta_notes {
        report.push_str(&format!("- {note}。\n"));
    }
    candidate.validate_and_clamp();
    *cfg = candidate;

    let severity = if partial {
        LegacyImportSeverity::Partial
    } else if count == 0 {
        LegacyImportSeverity::NoChange
    } else {
        LegacyImportSeverity::Success
    };
    let summary = if total_trailing_bytes > 0 {
        format!(
            "已创建 {count} 个空配置文件（{total_trailing_bytes} 字节动作数据暂未解析，请查看报告）"
        )
    } else if partial {
        format!("已导入 {count} 个原版配置文件（部分内容未迁移，请查看报告）")
    } else {
        format!("已导入 {count} 个原版配置文件")
    };
    Ok(LegacyImportOutcome {
        severity,
        changed_count: count,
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
        assert_eq!(p.reserved, 0);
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
        // 合成 profile 流：名称 + 保留 + 16 空记录 + 100 字节尾随动作数据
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
