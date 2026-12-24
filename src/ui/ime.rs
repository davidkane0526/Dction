//! 输入法：文本框自己画正在组的字，这里负责取文字、摆候选窗，
//! 并在没有编辑文字时关掉输入法，免得它截走快捷键与要绑定的按键。

use emath::Rect;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::UI::Input::Ime::{
    ImmAssociateContextEx, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
    ImmSetCandidateWindow, ImmSetCompositionWindow, CANDIDATEFORM, CFS_EXCLUDE, CFS_POINT,
    COMPOSITIONFORM, GCS_COMPSTR, GCS_CURSORPOS, GCS_RESULTSTR, IACE_DEFAULT,
    IME_COMPOSITION_STRING, ISC_SHOWUICOMPOSITIONWINDOW,
};

use super::ui::Compose;

/// 输入法当前的开关与位置，没变就不重复设置。
#[derive(Default)]
pub struct Ime {
    at: Option<Option<(i32, i32, i32)>>,
}

impl Ime {
    /// 让输入法跟着光标；`at` 为空表示没有在编辑文字。
    pub fn follow(&mut self, hwnd: HWND, at: Option<Rect>, scale: f32) {
        let px = |v: f32| (v * scale).round() as i32;
        let at = at.map(|r| (px(r.min.x), px(r.min.y), px(r.max.y)));
        if self.at == Some(at) {
            return;
        }
        let was = self.at.replace(at).flatten().is_some();
        unsafe {
            let Some((x, top, bottom)) = at else {
                ImmAssociateContextEx(hwnd, std::ptr::null_mut(), 0);
                return;
            };
            if !was {
                ImmAssociateContextEx(hwnd, std::ptr::null_mut(), IACE_DEFAULT);
            }
            let imc = ImmGetContext(hwnd);
            if imc.is_null() {
                return;
            }
            let area = RECT {
                left: x,
                top,
                right: x + 1,
                bottom,
            };
            let form = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT { x, y: top },
                rcArea: area,
            };
            ImmSetCompositionWindow(imc, &form);
            // 候选窗放在这一行下方，不压住正在输入的文字
            let form = CANDIDATEFORM {
                dwIndex: 0,
                dwStyle: CFS_EXCLUDE,
                ptCurrentPos: POINT { x, y: bottom },
                rcArea: area,
            };
            ImmSetCandidateWindow(imc, &form);
            ImmReleaseContext(hwnd, imc);
        }
    }
}

/// 去掉 `WM_IME_SETCONTEXT` 里“由系统显示组字窗”的标志。
pub fn without_composition(lp: LPARAM) -> LPARAM {
    lp & !(ISC_SHOWUICOMPOSITIONWINDOW as LPARAM)
}

/// 处理 `WM_IME_COMPOSITION`：返回 (已确定的文字, 仍在组的文字)。
pub unsafe fn read(hwnd: HWND, lp: LPARAM) -> (Option<String>, Option<Compose>) {
    let imc = ImmGetContext(hwnd);
    if imc.is_null() {
        return (None, None);
    }
    let get = |what: IME_COMPOSITION_STRING| {
        let n = ImmGetCompositionStringW(imc, what, std::ptr::null_mut(), 0);
        let mut buf = vec![0u16; n.max(0) as usize / 2];
        if !buf.is_empty() {
            ImmGetCompositionStringW(imc, what, buf.as_mut_ptr().cast(), n as u32);
        }
        String::from_utf16_lossy(&buf)
    };
    let has = |flag: IME_COMPOSITION_STRING| lp as u32 & flag != 0;
    let done = has(GCS_RESULTSTR).then(|| get(GCS_RESULTSTR));
    let text = if has(GCS_COMPSTR) {
        get(GCS_COMPSTR)
    } else {
        String::new()
    };
    let compose = (!text.is_empty()).then(|| Compose {
        caret: ImmGetCompositionStringW(imc, GCS_CURSORPOS, std::ptr::null_mut(), 0).max(0)
            as usize,
        text,
    });
    ImmReleaseContext(hwnd, imc);
    (done, compose)
}
