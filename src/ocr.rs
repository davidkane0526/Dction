//! 认出窗口画面上的文字，用的是 Windows 自带的离线识别，画面不离开这台电脑。
//!
//! 给不提供控件信息的程序用。画面直接向窗口要，被别的窗口挡住也能认。

use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    SetBrushOrgEx, SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HALFTONE, HBITMAP, HDC, SRCCOPY,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic};

/// `PW_RENDERFULLCONTENT`：连同用显卡画的内容。
const FULL: u32 = 2;
/// 小字放大一倍认得更准；画面已经很大时不放大，免得太慢。
const ENLARGE_BELOW: i32 = 2_600;

/// 画面上的一行字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// 每个词和它的左、上、右、下，屏幕像素
    pub words: Vec<(String, [i32; 4])>,
}

/// 一张内存里的位图。
struct Canvas {
    dc: HDC,
    bmp: HBITMAP,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let mut i: BITMAPINFO = std::mem::zeroed();
            i.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            (i.bmiHeader.biWidth, i.bmiHeader.biHeight) = (w, -h);
            (i.bmiHeader.biPlanes, i.bmiHeader.biBitCount) = (1, 32);
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &i, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() {
                DeleteDC(dc);
                return None;
            }
            SelectObject(dc, bmp);
            let bits = bits.cast();
            Some(Self {
                dc,
                bmp,
                bits,
                w,
                h,
            })
        }
    }

    fn bytes(&self) -> &[u8] {
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts(self.bits, self.w as usize * self.h as usize * 4)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.dc);
            DeleteObject(self.bmp);
        }
    }
}

fn engine() -> Result<OcrEngine, String> {
    let none = "系统里没有文字识别语言包，请在 Windows 设置的“语言”里添加";
    OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let all = OcrEngine::AvailableRecognizerLanguages()?;
            let first: Language = all.GetAt(0)?;
            OcrEngine::TryCreateFromLanguage(&first)
        })
        .map_err(|_| none.to_owned())
}

/// 窗口现在画面上的文字。最小化或没有大小的窗口什么都没有。
pub fn lines(hwnd: HWND) -> Result<Vec<Line>, String> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        if IsIconic(hwnd) != 0 || GetWindowRect(hwnd, &mut r) == 0 {
            return Ok(Vec::new());
        }
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let engine = engine()?;
    let max = OcrEngine::MaxImageDimension().unwrap_or(2_600) as i32;
    if w < 8 || h < 8 || w > max || h > max {
        return Ok(Vec::new());
    }
    let cant = || "取不到窗口的画面".to_owned();
    let mut shot = Canvas::new(w, h).ok_or_else(cant)?;
    if unsafe { PrintWindow(hwnd, shot.dc, FULL) } == 0 {
        return Err(cant());
    }
    let big = w.max(h);
    let k = if big < ENLARGE_BELOW && big * 2 <= max {
        2
    } else {
        1
    };
    if k > 1 {
        let large = Canvas::new(w * k, h * k).ok_or_else(cant)?;
        unsafe {
            SetStretchBltMode(large.dc, HALFTONE);
            SetBrushOrgEx(large.dc, 0, 0, std::ptr::null_mut());
            StretchBlt(large.dc, 0, 0, w * k, h * k, shot.dc, 0, 0, w, h, SRCCOPY);
        }
        shot = large;
    }
    recognize(&engine, &shot, (r.left, r.top), k)
        .map_err(|e| format!("识别文字出错：{}", e.message()))
}

fn recognize(
    engine: &OcrEngine,
    c: &Canvas,
    at: (i32, i32),
    k: i32,
) -> windows::core::Result<Vec<Line>> {
    let w = DataWriter::new()?;
    w.WriteBytes(c.bytes())?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(
        &w.DetachBuffer()?,
        BitmapPixelFormat::Bgra8,
        c.w,
        c.h,
    )?;
    let mut out = Vec::new();
    for l in engine.RecognizeAsync(&bmp)?.get()?.Lines()? {
        let mut words = Vec::new();
        for w in l.Words()? {
            let r = w.BoundingRect()?;
            let px = |v: f32, o: i32| o + (v / k as f32).round() as i32;
            let b = [
                px(r.X, at.0),
                px(r.Y, at.1),
                px(r.X + r.Width, at.0),
                px(r.Y + r.Height, at.1),
            ];
            words.push((w.Text()?.to_string(), b));
        }
        out.push(Line {
            text: join(&words),
            words,
        });
    }
    Ok(out)
}

/// 把一行里的词连起来：中文、日文的字之间不留空格。
fn join(words: &[(String, [i32; 4])]) -> String {
    let wide = |c: Option<char>| {
        c.is_some_and(|c| matches!(c as u32, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF))
    };
    let mut out = String::new();
    for (w, _) in words {
        if !out.is_empty() && !(wide(out.chars().last()) && wide(w.chars().next())) {
            out.push(' ');
        }
        out += w;
    }
    out
}

/// 去掉空白、不分大小写：识别时中文字之间常多出空格。
pub fn squeeze(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 含有这段文字的地方，返回第几行和这段文字的范围。有整行就是它的，就不看只是含有的。
pub fn find(lines: &[Line], text: &str) -> Vec<(usize, [i32; 4])> {
    let want = squeeze(text);
    if want.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        // 每个字节属于哪个词
        let (mut all, mut owner) = (String::new(), Vec::new());
        for (n, (w, _)) in l.words.iter().enumerate() {
            all += &squeeze(w);
            owner.resize(all.len(), n);
        }
        let whole = all == want;
        for (from, _) in all.match_indices(&want) {
            let (a, b) = (owner[from], owner[from + want.len() - 1]);
            let area = l.words[a..=b].iter().map(|w| w.1);
            let area = area.reduce(|p, q| {
                [
                    p[0].min(q[0]),
                    p[1].min(q[1]),
                    p[2].max(q[2]),
                    p[3].max(q[3]),
                ]
            });
            hits.extend(area.map(|r| (whole, i, r)));
        }
    }
    let exact = hits.iter().any(|h| h.0);
    hits.into_iter()
        .filter(|h| h.0 || !exact)
        .map(|(_, i, r)| (i, r))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_found_across_split_words() {
        let line = |words: &[(&str, i32, i32)]| Line {
            text: words.iter().map(|w| w.0).collect::<Vec<_>>().join(" "),
            words: words
                .iter()
                .map(|w| (w.0.to_owned(), [w.1, 10, w.2, 20]))
                .collect(),
        };
        let all = [
            line(&[
                ("另", 0, 10),
                ("存", 12, 20),
                ("为", 22, 30),
                ("副本", 32, 50),
            ]),
            line(&[("Save", 0, 40), ("As", 50, 70)]),
        ];
        assert_eq!(find(&all, "存为"), [(0, [12, 10, 30, 20])]);
        assert_eq!(find(&all, "save as"), [(1, [0, 10, 70, 20])]);
        assert_eq!(find(&all, "ave"), [(1, [0, 10, 40, 20])]);
        assert!(find(&all, " ").is_empty() && find(&all, "没有").is_empty());
        let words = ["进", "度", "：", "45", "%", "Page", "2"].map(|w| (w.to_owned(), [0; 4]));
        assert_eq!(join(&words), "进度： 45 % Page 2");
        // 整行就是它的优先
        let two = [
            line(&[("保存", 0, 20), ("全部", 30, 50)]),
            line(&[("保存", 0, 20)]),
        ];
        assert_eq!(find(&two, "保存"), [(1, [0, 10, 20, 20])]);
    }
}
