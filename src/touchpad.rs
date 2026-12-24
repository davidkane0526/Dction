//! 触控板手势：读精确式触控板的原始触点，认出多指轻点和滑动。
//!
//! 只是旁听，系统自己的手势照常发生；要避免两边同时动作，得在 Windows 的触控板设置里
//! 把对应的手势关掉。没有配置触控板手势时不监听。

use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::mpsc::channel;
use std::sync::Mutex;
use std::time::Instant;

use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps, HidP_Input, HIDP_CAPS,
    HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, GetRawInputDeviceList, RegisterRawInputDevices,
    HRAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICELIST, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDEV_REMOVE,
    RIDI_DEVICEINFO, RIDI_PREPARSEDDATA, RID_DEVICE_INFO, RID_INPUT, RIM_TYPEHID,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    PostThreadMessageW, HWND_MESSAGE, MSG, WM_INPUT, WM_QUIT,
};

use crate::gesture::Dir;
use crate::model::TouchMotion;

/// 至少几指：两指是滚动和缩放，留给系统。
pub const MIN_FINGERS: u8 = 3;
pub const MAX_FINGERS: u8 = 5;

const TAP_MS: u64 = 300;
/// 轻点时手指允许的移动，触控板宽高的比例。
const TAP_SLOP: f32 = 0.04;
const SWIPE: f32 = 0.10;
/// 触控板扁，竖着走同样的距离占的比例更大。
const SWIPE_TALL: f32 = 0.15;
/// 手指很少同时落下，等这么久再认定是几指。
const SETTLE_MS: u64 = 50;

// ---------------------------------------------------------------- 识别

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contact {
    pub id: u32,
    /// 0 到 1，占触控板宽高的比例。
    pub x: f32,
    pub y: f32,
}

#[derive(Default)]
pub struct Recognizer {
    /// 每根手指的起点，手指变多时重新记。
    from: HashMap<u32, (f32, f32)>,
    began: u64,
    settled: u64,
    fingers: usize,
    travel: f32,
    fired: bool,
}

impl Recognizer {
    /// 一帧里正按着的全部手指。
    pub fn push(&mut self, now: &[Contact], ms: u64) -> Option<(u8, TouchMotion)> {
        if now.is_empty() {
            let r = std::mem::take(self);
            let quick = ms.saturating_sub(r.began) <= TAP_MS && r.travel <= TAP_SLOP;
            return (quick && !r.fired)
                .then(|| count(r.fingers))
                .flatten()
                .map(|n| (n, TouchMotion::Tap));
        }
        if self.fingers == 0 {
            self.began = ms;
        }
        if now.len() > self.fingers {
            self.fingers = now.len();
            self.settled = ms;
            self.from = now.iter().map(|c| (c.id, (c.x, c.y))).collect();
            return None;
        }
        let moves: Vec<(f32, f32)> = now
            .iter()
            .filter_map(|c| self.from.get(&c.id).map(|f| (c.x - f.0, c.y - f.1)))
            .collect();
        for (dx, dy) in &moves {
            self.travel = self.travel.max(dx.abs()).max(dy.abs());
        }
        // 已经抬起几根的，不再算滑动
        if self.fired || moves.len() < self.fingers || ms.saturating_sub(self.settled) < SETTLE_MS {
            return None;
        }
        let n = count(self.fingers)?;
        let mean =
            |f: fn(&(f32, f32)) -> f32| moves.iter().map(f).sum::<f32>() / moves.len() as f32;
        // 换成“走了几个阈值”，横竖就能直接比
        let (x, y) = (mean(|m| m.0) / SWIPE, mean(|m| m.1) / SWIPE_TALL);
        let dir = match (x.abs() >= y.abs(), x > 0.0, y > 0.0) {
            _ if x.abs().max(y.abs()) < 1.0 => return None,
            (true, true, _) => Dir::Right,
            (true, false, _) => Dir::Left,
            (false, _, true) => Dir::Down,
            (false, _, false) => Dir::Up,
        };
        // 每根手指都朝同一边走才算，张合和旋转不算
        let along = |m: &(f32, f32)| match dir {
            Dir::Right => m.0 / SWIPE,
            Dir::Left => -m.0 / SWIPE,
            Dir::Down => m.1 / SWIPE_TALL,
            Dir::Up => -m.1 / SWIPE_TALL,
        };
        if !moves.iter().all(|m| along(m) > 0.4) {
            return None;
        }
        self.fired = true;
        Some((n, TouchMotion::Swipe(dir)))
    }
}

fn count(n: usize) -> Option<u8> {
    let n = n as u8;
    (MIN_FINGERS..=MAX_FINGERS).contains(&n).then_some(n)
}

// ---------------------------------------------------------------- 设备

const PAGE_GENERIC: u16 = 0x01;
const PAGE_DIGITIZER: u16 = 0x0D;
const USAGE_TOUCHPAD: u16 = 0x05;
const USAGE_X: u16 = 0x30;
const USAGE_Y: u16 = 0x31;
const USAGE_TIP: u16 = 0x42;
const USAGE_CONFIDENCE: u16 = 0x47;
const USAGE_CONTACT_ID: u16 = 0x51;
const USAGE_CONTACT_COUNT: u16 = 0x54;

/// 一块触控板的报告格式，以及拼到一半的一帧。
struct Pad {
    /// 系统给的解析数据，按 8 字节对齐存放。
    parsed: Vec<u64>,
    /// 每根手指所在的集合和坐标范围。
    fingers: Vec<(u16, (i32, i32), (i32, i32))>,
    /// 这块触控板会不会标出手掌。
    palms: bool,
    frame: Vec<Contact>,
    left: u32,
    seen: Recognizer,
}

unsafe fn device_info(dev: HANDLE, what: u32) -> Option<Vec<u64>> {
    let mut size = 0u32;
    if GetRawInputDeviceInfoW(dev, what, null_mut(), &mut size) != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    let n = GetRawInputDeviceInfoW(dev, what, buf.as_mut_ptr().cast(), &mut size);
    (n != u32::MAX && n > 0).then_some(buf)
}

impl Pad {
    unsafe fn open(dev: HANDLE) -> Option<Self> {
        let parsed = device_info(dev, RIDI_PREPARSEDDATA)?;
        let data = parsed.as_ptr() as PHIDP_PREPARSED_DATA;
        let mut caps: HIDP_CAPS = std::mem::zeroed();
        if HidP_GetCaps(data, &mut caps) != HIDP_STATUS_SUCCESS {
            return None;
        }
        let mut n = caps.NumberInputValueCaps;
        let mut values: Vec<HIDP_VALUE_CAPS> = vec![std::mem::zeroed(); n as usize];
        if n == 0
            || HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut n, data)
                != HIDP_STATUS_SUCCESS
        {
            return None;
        }
        values.truncate(n as usize);
        let range = |link: u16, usage: u16| {
            values.iter().find_map(|v| {
                let id = if v.IsRange != 0 {
                    v.Anonymous.Range.UsageMin
                } else {
                    v.Anonymous.NotRange.Usage
                };
                let hit = v.UsagePage == PAGE_GENERIC && v.LinkCollection == link && id == usage;
                (hit && v.LogicalMax > v.LogicalMin).then_some((v.LogicalMin, v.LogicalMax))
            })
        };
        let mut links: Vec<u16> = values.iter().map(|v| v.LinkCollection).collect();
        links.sort_unstable();
        links.dedup();
        let fingers: Vec<_> = links
            .into_iter()
            .filter_map(|l| Some((l, range(l, USAGE_X)?, range(l, USAGE_Y)?)))
            .collect();
        (!fingers.is_empty()).then(|| Self {
            parsed,
            fingers,
            palms: false,
            frame: Vec::new(),
            left: 0,
            seen: Recognizer::default(),
        })
    }

    /// 一份报告装不下所有手指时，后面几份的手指数写 0，要拼起来。
    unsafe fn report(&mut self, bytes: &mut [u8], ms: u64) -> Option<(u8, TouchMotion)> {
        let data = self.parsed.as_ptr() as PHIDP_PREPARSED_DATA;
        let (ptr, len) = (bytes.as_mut_ptr(), bytes.len() as u32);
        let value = |page: u16, link: u16, usage: u16| {
            let mut v = 0u32;
            let r = HidP_GetUsageValue(HidP_Input, page, link, usage, &mut v, data, ptr, len);
            (r == HIDP_STATUS_SUCCESS).then_some(v)
        };
        let total = value(PAGE_DIGITIZER, 0, USAGE_CONTACT_COUNT)?;
        if total > 0 {
            self.left = total;
            self.frame.clear();
        }
        for &(link, x, y) in &self.fingers {
            if self.left == 0 {
                break;
            }
            self.left -= 1;
            let mut on = [0u16; 16];
            let mut n = on.len() as u32;
            let r = HidP_GetUsages(
                HidP_Input,
                PAGE_DIGITIZER,
                link,
                on.as_mut_ptr(),
                &mut n,
                data,
                ptr,
                len,
            );
            let on = if r == HIDP_STATUS_SUCCESS {
                &on[..n as usize]
            } else {
                &[]
            };
            let sure = on.contains(&USAGE_CONFIDENCE);
            self.palms |= sure;
            if !on.contains(&USAGE_TIP) || (self.palms && !sure) {
                continue;
            }
            let part = |v: u32, (lo, hi): (i32, i32)| (v as i32 - lo) as f32 / (hi - lo) as f32;
            if let (Some(id), Some(px), Some(py)) = (
                value(PAGE_DIGITIZER, link, USAGE_CONTACT_ID),
                value(PAGE_GENERIC, link, USAGE_X),
                value(PAGE_GENERIC, link, USAGE_Y),
            ) {
                self.frame.push(Contact {
                    id,
                    x: part(px, x),
                    y: part(py, y),
                });
            }
        }
        if self.left > 0 {
            return None;
        }
        let frame = std::mem::take(&mut self.frame);
        self.seen.push(&frame, ms)
    }
}

unsafe fn is_touchpad(dev: HANDLE) -> bool {
    let mut info: RID_DEVICE_INFO = std::mem::zeroed();
    let mut size = std::mem::size_of::<RID_DEVICE_INFO>() as u32;
    info.cbSize = size;
    let p = (&mut info as *mut RID_DEVICE_INFO).cast();
    let n = GetRawInputDeviceInfoW(dev, RIDI_DEVICEINFO, p, &mut size);
    n != u32::MAX
        && n > 0
        && info.dwType == RIM_TYPEHID
        && info.Anonymous.hid.usUsagePage == PAGE_DIGITIZER
        && info.Anonymous.hid.usUsage == USAGE_TOUCHPAD
}

fn touchpads() -> Vec<HANDLE> {
    unsafe {
        let size = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
        let mut n = 0u32;
        if GetRawInputDeviceList(null_mut(), &mut n, size) == u32::MAX || n == 0 {
            return Vec::new();
        }
        // 两次调用之间可能又插上几个
        n += 8;
        let mut list: Vec<RAWINPUTDEVICELIST> = vec![std::mem::zeroed(); n as usize];
        let got = GetRawInputDeviceList(list.as_mut_ptr(), &mut n, size);
        if got == u32::MAX {
            return Vec::new();
        }
        list.truncate(got as usize);
        list.iter()
            .map(|d| d.hDevice)
            .filter(|d| is_touchpad(*d))
            .collect()
    }
}

/// 有没有能用的触控板。界面每帧都会问，所以隔几秒才真查一次。
pub fn present() -> bool {
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    match *last {
        Some((at, v)) if at.elapsed().as_secs() < 3 => v,
        _ => {
            let v = !touchpads().is_empty();
            *last = Some((Instant::now(), v));
            v
        }
    }
}

// ---------------------------------------------------------------- 监听

pub type OnGesture = Box<dyn Fn(u8, TouchMotion) + Send>;

/// 在自己的线程上听触控板，丢掉就停。
pub struct Listener {
    thread: u32,
}

impl Listener {
    pub fn start(on: OnGesture) -> Option<Self> {
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("dction-touchpad".into())
            .stack_size(256 * 1024)
            .spawn(move || unsafe {
                let hwnd = open_window();
                let ok = !hwnd.is_null() && register(hwnd);
                let _ = tx.send(ok.then(|| GetCurrentThreadId()));
                if ok {
                    listen(&on);
                    register(null_mut());
                }
                if !hwnd.is_null() {
                    DestroyWindow(hwnd);
                }
            })
            .ok()?;
        let thread = rx.recv().ok().flatten()?;
        Some(Self { thread })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) };
    }
}

unsafe fn open_window() -> HWND {
    // 系统自带的窗口类就够用，原始输入直接从消息循环里取
    let class: Vec<u16> = "Static\0".encode_utf16().collect();
    let module = GetModuleHandleW(null());
    CreateWindowExW(
        0,
        class.as_ptr(),
        null(),
        0,
        0,
        0,
        0,
        0,
        HWND_MESSAGE,
        null_mut(),
        module,
        null(),
    )
}

/// `hwnd` 为空时取消登记。
unsafe fn register(hwnd: HWND) -> bool {
    let d = RAWINPUTDEVICE {
        usUsagePage: PAGE_DIGITIZER,
        usUsage: USAGE_TOUCHPAD,
        dwFlags: if hwnd.is_null() {
            RIDEV_REMOVE
        } else {
            RIDEV_INPUTSINK
        },
        hwndTarget: hwnd,
    };
    RegisterRawInputDevices(&d, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32) != 0
}

unsafe fn listen(on: &OnGesture) {
    let started = Instant::now();
    let mut pads: HashMap<isize, Option<Pad>> = HashMap::new();
    let mut buf: Vec<u64> = Vec::new();
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        if msg.message == WM_INPUT {
            let ms = started.elapsed().as_millis() as u64;
            if let Some((n, motion)) = read(msg.lParam as HRAWINPUT, &mut pads, &mut buf, ms) {
                on(n, motion);
            }
            clean(msg.hwnd, msg.wParam, msg.lParam);
        } else {
            DispatchMessageW(&msg);
        }
    }
}

/// 系统要求 `WM_INPUT` 最后交回默认处理，好释放数据。
unsafe fn clean(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, WM_INPUT, wp, lp)
}

unsafe fn read(
    input: HRAWINPUT,
    pads: &mut HashMap<isize, Option<Pad>>,
    buf: &mut Vec<u64>,
    ms: u64,
) -> Option<(u8, TouchMotion)> {
    let head = std::mem::size_of::<RAWINPUTHEADER>();
    let mut size = 0u32;
    GetRawInputData(input, RID_INPUT, null_mut(), &mut size, head as u32);
    if (size as usize) < head + 8 {
        return None;
    }
    buf.resize((size as usize).div_ceil(8), 0);
    let got = GetRawInputData(
        input,
        RID_INPUT,
        buf.as_mut_ptr().cast(),
        &mut size,
        head as u32,
    );
    if got == u32::MAX || (got as usize) < head + 8 {
        return None;
    }
    let h = &*(buf.as_ptr() as *const RAWINPUTHEADER);
    if h.dwType != RIM_TYPEHID {
        return None;
    }
    let pad = pads
        .entry(h.hDevice as isize)
        .or_insert_with(|| Pad::open(h.hDevice))
        .as_mut()?;
    let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, got as usize);
    // 头后面是每份的大小和份数，再往后是报告本身
    let int = |at: usize| u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let (each, n) = (int(head), int(head + 4));
    if each == 0 {
        return None;
    }
    let mut hit = None;
    for r in bytes[head + 8..].chunks_exact_mut(each).take(n) {
        hit = hit.or(pad.report(r, ms));
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` 根手指从 `from` 走到 `from + by`，每 10 ms 一帧，最后一起抬起。
    fn play(n: u32, by: (f32, f32), ms: u64) -> Vec<(u8, TouchMotion)> {
        let mut r = Recognizer::default();
        let mut out = Vec::new();
        let steps = (ms / 10).max(1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            // 手指一根根落下
            let down = n.min(i as u32 + 1);
            let f: Vec<_> = (0..down)
                .map(|k| Contact {
                    id: k,
                    x: 0.2 + 0.15 * k as f32 + by.0 * t,
                    y: 0.5 + by.1 * t,
                })
                .collect();
            out.extend(r.push(&f, i * 10));
        }
        out.extend(r.push(&[], ms + 10));
        out
    }

    #[test]
    fn taps_and_swipes() {
        use TouchMotion::{Swipe, Tap};
        assert_eq!(play(3, (0.0, 0.0), 120), [(3, Tap)]);
        assert_eq!(play(4, (0.01, 0.01), 150), [(4, Tap)]);
        assert_eq!(play(3, (0.3, 0.05), 250), [(3, Swipe(Dir::Right))]);
        assert_eq!(play(3, (-0.3, 0.05), 250), [(3, Swipe(Dir::Left))]);
        assert_eq!(play(4, (0.02, -0.4), 250), [(4, Swipe(Dir::Up))]);
        assert_eq!(play(5, (0.0, 0.4), 250), [(5, Swipe(Dir::Down))]);
    }

    #[test]
    fn scrolling_resting_and_pinching_are_left_alone() {
        assert!(play(1, (0.0, 0.0), 80).is_empty());
        assert!(play(2, (0.0, 0.5), 200).is_empty());
        assert!(play(3, (0.0, 0.0), 900).is_empty());
        assert!(play(3, (0.06, 0.0), 200).is_empty());
        let mut r = Recognizer::default();
        for i in 0..30u64 {
            let d = i as f32 * 0.01;
            let at = [(0.5 - d, 0.5), (0.5 + d, 0.5), (0.5 + d, 0.4)];
            let f: Vec<_> = at
                .iter()
                .zip(0..)
                .map(|(p, id)| Contact { id, x: p.0, y: p.1 })
                .collect();
            assert_eq!(r.push(&f, i * 10), None);
        }
        assert_eq!(r.push(&[], 310), None);
    }

    /// 本机有触控板时，核对能读懂它的报告格式。
    #[test]
    fn reads_the_layout_of_real_touchpads() {
        for dev in touchpads() {
            let pad = unsafe { Pad::open(dev) }.expect("读不出触控板的格式");
            println!("fingers {:?}", pad.fingers);
            for (_, x, y) in &pad.fingers {
                assert!(x.1 - x.0 > 100 && y.1 - y.0 > 100);
            }
        }
    }

    #[test]
    fn listener_starts_and_stops() {
        let l = Listener::start(Box::new(|_, _| {})).expect("没能开始监听");
        drop(l);
    }
}
