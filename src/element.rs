//! 在别的程序窗口里找控件并操作它：经 Windows 的 UI Automation，靠名称、类型和编号，不靠坐标。
//!
//! 只在动作线程和拾取线程里用。跨进程调用可能卡住，所以都设了超时；等待期间随时能中止。

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{Interface, BSTR, VARIANT};
use windows::Win32::Foundation::{HWND as WHWND, POINT as WPOINT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::*;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_MOUSE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow, GetParent, GetWindow,
    GetWindowLongW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SendMessageTimeoutW, SetForegroundWindow, ShowWindow, WindowFromPoint,
    GA_ROOT, GA_ROOTOWNER, GWL_ID, GWL_STYLE, GW_OWNER, SMTO_ABORTIFHUNG, SW_RESTORE, WM_COMMAND,
};

use crate::flow::say;
use crate::flow::same_app;
use crate::model::{FindBy, Press, UiTarget, WaitWhat};
use crate::ocr;

/// 跨进程调用最多等这么久。
const CALL_MS: u32 = 3_000;
/// 按下按钮后最多等对方这么久：弹出对话框的要等对话框关掉才返回，不能跟着等。
const PRESS_MS: u32 = 900;
const POLL: Duration = Duration::from_millis(150);
/// `UIA_E_TIMEOUT`：按下的按钮弹出了对话框，对方迟迟不返回，其实已经按下去了。
const E_TIMEOUT: i32 = 0x8013_1505u32 as i32;
const MAX_TEXT: i32 = 20_000;

/// 没做成的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Miss {
    NotFound,
    Stopped,
    Failed(String),
}

pub enum Op<'a> {
    Click(Press),
    Fill(&'a str),
    Read,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Done {
    Ok,
    Text(String),
    /// 控件已经得到焦点，但不接受直接写入，要由调用方打字进去。
    Type,
}

/// 调用方提供的鼠标点击，坐标是屏幕像素。
pub type ClickAt<'a> = &'a dyn Fn(i32, i32, Press) -> bool;

// ---------------------------------------------------------------- 窗口

fn title_of(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn pid_of(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    pid
}

/// 从上到下的可见窗口，不含 Dction 自己的。
fn windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> i32 {
        let out = &mut *(lp as *mut Vec<HWND>);
        let mut cloaked = 0u32;
        let own = !cfg!(test) && pid_of(h) == GetCurrentProcessId();
        if own || IsWindowVisible(h) == 0 {
            return 1;
        }
        DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            4,
        );
        if cloaked == 0 {
            out.push(h);
        }
        1
    }
    let mut out: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(each), (&mut out as *mut Vec<HWND>) as LPARAM) };
    out
}

fn contains(all: &str, part: &str) -> bool {
    all.to_lowercase().contains(&part.trim().to_lowercase())
}

/// 目标可能在的窗口，靠前的优先。程序和标题都没写就是当前窗口。
fn windows_of(t: &UiTarget) -> Vec<HWND> {
    let (app, title) = (t.app.trim(), t.title.trim());
    if app.is_empty() && title.is_empty() {
        let h = unsafe { GetForegroundWindow() };
        // 菜单和下拉列表是同一个程序的另一个窗口
        let pid = pid_of(h);
        let mut out = vec![h];
        out.extend(
            windows()
                .into_iter()
                .filter(|w| *w != h && pid_of(*w) == pid),
        );
        out.retain(|h| !h.is_null());
        return out;
    }
    let fits = |h: &HWND| {
        let owner = unsafe { GetAncestor(*h, GA_ROOTOWNER) };
        let titled =
            title.is_empty() || contains(&title_of(*h), title) || contains(&title_of(owner), title);
        titled && (app.is_empty() || crate::ui::program_of(*h).is_some_and(|p| same_app(&p, app)))
    };
    windows().into_iter().filter(fits).collect()
}

/// 有标题的才算“窗口”，提示条之类的不算。
fn main_window(t: &UiTarget) -> Option<HWND> {
    let title = t.title.trim();
    windows_of(t).into_iter().find(|h| {
        let s = title_of(*h);
        !s.trim().is_empty() && contains(&s, title)
    })
}

/// 有没有标题含这段文字、或属于这个程序的窗口。
pub fn window_exists(what: &str) -> bool {
    let what = what.trim();
    !what.is_empty()
        && windows().into_iter().any(|h| {
            let s = title_of(h);
            !s.trim().is_empty()
                && (contains(&s, what)
                    || crate::ui::program_of(h).is_some_and(|p| same_app(&p, what)))
        })
}

/// 切到这个窗口，返回有没有切成。
pub fn raise(h: HWND) -> bool {
    unsafe {
        let front = || {
            let f = GetForegroundWindow();
            f == h || !f.is_null() && GetAncestor(f, GA_ROOTOWNER) == GetAncestor(h, GA_ROOTOWNER)
        };
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        } else if front() {
            return true;
        }
        SetForegroundWindow(h);
        if !front() {
            // 系统只许刚有过输入的程序切换窗口，先发一个什么都不做的鼠标事件
            let mut i: INPUT = std::mem::zeroed();
            i.r#type = INPUT_MOUSE;
            SendInput(1, &i, std::mem::size_of::<INPUT>() as i32);
            SetForegroundWindow(h);
        }
        let until = Instant::now() + Duration::from_millis(400);
        while !front() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(15));
        }
        front()
    }
}

pub fn activate(t: &UiTarget) -> Result<Done, Miss> {
    let h = main_window(t).ok_or(Miss::NotFound)?;
    match raise(h) {
        true => Ok(Done::Ok),
        false => Err(Miss::Failed("系统没有允许切换到这个窗口".into())),
    }
}

// ---------------------------------------------------------------- 控件

fn failed(e: windows::core::Error) -> Miss {
    Miss::Failed(e.message())
}

/// 每条线程一份。
fn client() -> Result<IUIAutomation, Miss> {
    thread_local! {
        static UIA: RefCell<Option<IUIAutomation>> = const { RefCell::new(None) };
    }
    UIA.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(u) = &*c {
            return Ok(u.clone());
        }
        let u: IUIAutomation = unsafe {
            // 线程已经是别的模式时照样能用
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(failed)?
        };
        if let Ok(u2) = u.cast::<IUIAutomation2>() {
            unsafe {
                let _ = u2.SetConnectionTimeout(CALL_MS);
                let _ = u2.SetTransactionTimeout(CALL_MS);
            }
        }
        *c = Some(u.clone());
        Ok(u)
    })
}

/// 同类控件里挑哪一个：编号对得上的优先，剩下的按第几个取。
fn choose(ids: &[String], t: &UiTarget) -> Option<usize> {
    let id = t.id.trim();
    let same: Vec<usize> = (0..ids.len())
        .filter(|i| !id.is_empty() && ids[*i] == id)
        .collect();
    let left = if same.is_empty() {
        (0..ids.len()).collect()
    } else {
        same
    };
    match left.len() {
        // 只剩一个就是它，界面上多了少了别的同名控件也不受影响
        1 => Some(left[0]),
        _ => left.get(t.nth as usize).copied(),
    }
}

type Element = IUIAutomationElement;

unsafe fn list(a: IUIAutomationElementArray) -> Vec<Element> {
    (0..a.Length().unwrap_or(0))
        .filter_map(|i| a.GetElement(i).ok())
        .collect()
}

/// 窗口里所有对得上的控件，先要求名称完全一致，没有再看包含。
unsafe fn matches(u: &IUIAutomation, h: HWND, t: &UiTarget) -> windows::core::Result<Vec<Element>> {
    let root = u.ElementFromHandle(WHWND(h))?;
    let role = |c: IUIAutomationCondition| -> windows::core::Result<IUIAutomationCondition> {
        if t.role == 0 {
            return Ok(c);
        }
        let r = u.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(t.role))?;
        u.CreateAndCondition(&c, &r)
    };
    let cache = u.CreateCacheRequest()?;
    cache.AddProperty(UIA_NamePropertyId)?;
    cache.AddProperty(UIA_AutomationIdPropertyId)?;
    let find = |c: &IUIAutomationCondition| -> windows::core::Result<Vec<Element>> {
        Ok(list(root.FindAllBuildCache(
            TreeScope_Subtree,
            c,
            &cache,
        )?))
    };
    let name = t.name.trim();
    if name.is_empty() {
        let any = if t.id.trim().is_empty() {
            u.ControlViewCondition()?
        } else {
            let id = VARIANT::from(BSTR::from(t.id.trim()));
            u.CreatePropertyCondition(UIA_AutomationIdPropertyId, &id)?
        };
        return find(&role(any)?);
    }
    let text = VARIANT::from(BSTR::from(name));
    let same =
        u.CreatePropertyConditionEx(UIA_NamePropertyId, &text, PropertyConditionFlags_IgnoreCase)?;
    let exact = find(&role(same)?)?;
    if !exact.is_empty() {
        return Ok(exact);
    }
    let mut all = find(&role(u.ControlViewCondition()?)?)?;
    all.retain(|e| e.CachedName().is_ok_and(|n| contains(&n.to_string(), name)));
    Ok(all)
}

unsafe fn rect_of(e: &Element) -> Option<RECT> {
    let r = e.CurrentBoundingRectangle().ok()?;
    (r.right > r.left && r.bottom > r.top).then_some(RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    })
}

/// 标签和控件离得多远，越小越像一对。标签通常在左边或上面，所以控件在它右边、下面的优先。
fn apart(label: &RECT, c: &RECT) -> i64 {
    let gap = |a0: i32, a1: i32, b0: i32, b1: i32| {
        (b0 as i64 - a1 as i64).max(a0 as i64 - b1 as i64).max(0)
    };
    let dx = gap(label.left, label.right, c.left, c.right);
    let dy = gap(label.top, label.bottom, c.top, c.bottom);
    let mut s = dx + dy * 2;
    if c.right <= label.left {
        s += dx / 2 + 4;
    }
    if c.bottom <= label.top {
        s += dy * 2 + 8;
    }
    // 斜着的多半不是一对
    if dx > 0 && dy > 0 {
        s *= 2;
    }
    s
}

/// 离这些标签最近的那个控件。
fn nearest(labels: &[RECT], all: &[RECT]) -> Option<usize> {
    let far = |c: &RECT| labels.iter().map(|l| apart(l, c)).min();
    (0..all.len())
        .filter_map(|i| Some((far(&all[i])?, i)))
        .min()
        .map(|(_, i)| i)
}

/// `t.near` 指的那些文字在哪里。
unsafe fn labels(u: &IUIAutomation, h: HWND, near: &str) -> Vec<RECT> {
    let t = UiTarget {
        name: near.to_owned(),
        ..Default::default()
    };
    let all = matches(u, h, &t).unwrap_or_default();
    // 名称碰巧含有这段文字的大容器不算标签
    let small = |e: &Element| {
        let role = e.CurrentControlType().map_or(0, |c| c.0);
        ![
            UIA_WindowControlTypeId.0,
            UIA_PaneControlTypeId.0,
            UIA_DocumentControlTypeId.0,
        ]
        .contains(&role)
    };
    all.iter()
        .filter(|e| small(e))
        .filter_map(|e| rect_of(e))
        .collect()
}

fn locate(t: &UiTarget) -> Result<Option<(HWND, Element)>, Miss> {
    let u = client()?;
    for h in windows_of(t) {
        unsafe {
            // 没有大小的是藏起来的
            let Ok(all) = matches(&u, h, t) else { continue };
            let mut all: Vec<Element> = all.into_iter().filter(|e| rect_of(e).is_some()).collect();
            if !t.near.trim().is_empty() && all.len() > 1 {
                let rects: Vec<RECT> = all.iter().filter_map(|e| rect_of(e)).collect();
                let hit = nearest(&labels(&u, h, t.near.trim()), &rects);
                match hit.filter(|_| rects.len() == all.len()) {
                    Some(i) => return Ok(Some((h, all.swap_remove(i)))),
                    None => continue,
                }
            }
            let id = |e: &Element| {
                e.CachedAutomationId()
                    .map(|s| s.to_string())
                    .unwrap_or_default()
            };
            let ids: Vec<String> = all.iter().map(id).collect();
            if let Some(i) = choose(&ids, t) {
                return Ok(Some((h, all[i].clone())));
            }
        }
    }
    Ok(None)
}

/// 画面上的一段文字。
struct Seen {
    h: HWND,
    at: (i32, i32),
    /// 它所在的那一行
    line: String,
}

fn look(t: &UiTarget) -> Result<Option<Seen>, Miss> {
    client()?; // 顺带把本线程的 COM 准备好
    let mut trouble = None;
    for h in windows_of(t).into_iter().take(4) {
        let lines = match ocr::lines(h) {
            Ok(l) => l,
            Err(e) => {
                trouble = Some(e);
                continue;
            }
        };
        let hits = ocr::find(&lines, &t.name);
        let hit = if hits.len() == 1 {
            hits.first()
        } else {
            hits.get(t.nth as usize)
        };
        if let Some((i, r)) = hit {
            return Ok(Some(Seen {
                h,
                at: ((r[0] + r[2]) / 2, (r[1] + r[3]) / 2),
                line: lines[*i].text.clone(),
            }));
        }
    }
    trouble.map_or(Ok(None), |e| Err(Miss::Failed(e)))
}

fn there(t: &UiTarget) -> Result<bool, Miss> {
    match t.by {
        FindBy::Text => look(t).map(|s| s.is_some()),
        FindBy::Point => Ok(main_window(t).is_some()),
        FindBy::Control => locate(t).map(|e| e.is_some()),
    }
}

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn exists(t: &UiTarget) -> bool {
    thread_local! {
        static WARM: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
    }
    if there(t).unwrap_or(false) {
        return true;
    }
    // Chrome 一类的程序被问到了才开始准备网页内容，头一次问多等一会儿
    let cold = t.by == FindBy::Control
        && windows_of(t).into_iter().any(|h| {
            class_of(h).starts_with("Chrome_WidgetWin")
                && WARM.with(|w| w.borrow_mut().insert(h as usize))
        });
    cold && (0..4).any(|_| {
        std::thread::sleep(Duration::from_millis(200));
        there(t).unwrap_or(false)
    })
}

/// 控件上现在的文字，找不到或读不了为空。
pub fn text(t: &UiTarget) -> Option<String> {
    let stop = AtomicBool::new(false);
    match act(t, Op::Read, Duration::ZERO, &stop, &|_, _, _| false) {
        Ok(Done::Text(s)) => Some(s),
        _ => None,
    }
}

/// 反复试到成功、到时间或被中止为止；至少试一次。
fn until<T>(
    limit: Duration,
    stop: &AtomicBool,
    mut f: impl FnMut() -> Result<Option<T>, Miss>,
) -> Result<T, Miss> {
    let end = Instant::now() + limit;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(Miss::Stopped);
        }
        let began = Instant::now();
        if let Some(v) = f()? {
            return Ok(v);
        }
        // 控件很多的窗口查一次就慢，相应少查几次，不给对方添负担
        let next = Instant::now() + began.elapsed().max(POLL);
        if next > end {
            return Err(Miss::NotFound);
        }
        while Instant::now() < next {
            if stop.load(Ordering::SeqCst) {
                return Err(Miss::Stopped);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

pub fn wait(
    what: WaitWhat,
    t: &UiTarget,
    limit: Duration,
    stop: &AtomicBool,
) -> Result<Done, Miss> {
    until(limit, stop, || {
        let ok = match what {
            WaitWhat::WindowOpens => main_window(t).is_some(),
            WaitWhat::WindowCloses => main_window(t).is_none(),
            WaitWhat::Appears => there(t)?,
            // 画面上的文字、固定位置没有“灰掉”一说
            WaitWhat::Ready if t.by != FindBy::Control => there(t)?,
            WaitWhat::Ready => locate(t)?.is_some_and(|(_, e)| unsafe {
                e.CurrentIsEnabled().is_ok_and(|b| b.as_bool())
                    && !e.CurrentIsOffscreen().is_ok_and(|b| b.as_bool())
            }),
            WaitWhat::Goes => !there(t)?,
        };
        Ok(ok.then_some(Done::Ok))
    })
}

unsafe fn pattern<T: Interface>(e: &Element, id: UIA_PATTERN_ID) -> Option<T> {
    e.GetCurrentPatternAs::<T>(id).ok()
}

/// 不动鼠标就能按下去的，直接按。返回假表示它不支持。
unsafe fn press(e: &Element) -> bool {
    let u2 = client().ok().and_then(|u| u.cast::<IUIAutomation2>().ok());
    let limit = |ms| {
        if let Some(u) = &u2 {
            let _ = u.SetTransactionTimeout(ms);
        }
    };
    limit(PRESS_MS);
    let ok = press_now(e);
    limit(CALL_MS);
    ok
}

unsafe fn press_now(e: &Element) -> bool {
    let done = |r: windows::core::Result<()>| match r {
        Ok(()) => true,
        Err(e) => e.code().0 == E_TIMEOUT,
    };
    let select = || {
        let p = pattern::<IUIAutomationSelectionItemPattern>(e, UIA_SelectionItemPatternId)?;
        Some(done(p.Select()))
    };
    // 点一下列表项是选中它；它的“执行”往往是双击的意思，也可能什么都不做
    let role = e.CurrentControlType().map_or(0, |c| c.0);
    let item = [
        UIA_ListItemControlTypeId,
        UIA_TreeItemControlTypeId,
        UIA_TabItemControlTypeId,
        UIA_DataItemControlTypeId,
    ];
    if item.iter().any(|r| r.0 == role) {
        if let Some(true) = select() {
            return true;
        }
    }
    if let Some(p) = pattern::<IUIAutomationInvokePattern>(e, UIA_InvokePatternId) {
        return done(p.Invoke());
    }
    if let Some(p) = pattern::<IUIAutomationTogglePattern>(e, UIA_TogglePatternId) {
        return done(p.Toggle());
    }
    if let Some(ok) = select() {
        return ok;
    }
    if let Some(p) = pattern::<IUIAutomationExpandCollapsePattern>(e, UIA_ExpandCollapsePatternId) {
        let now = p.CurrentExpandCollapseState();
        return match now {
            Ok(s) if s == ExpandCollapseState_LeafNode => false,
            Ok(s) if s == ExpandCollapseState_Expanded => done(p.Collapse()),
            _ => done(p.Expand()),
        };
    }
    false
}

/// 点屏幕上的一点。先切到那个窗口，并确认点下去的确实是它。
fn click_point(h: HWND, (x, y): (i32, i32), how: Press, click: ClickAt) -> Result<(), Miss> {
    if !raise(h) {
        return Err(Miss::Failed(say("系统没有允许切换到目标窗口", "Windows did not allow switching to the target window")));
    }
    let hit = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
    if hit.is_null() {
        return Err(Miss::Failed(say("目标在屏幕外面", "the target is off the screen")));
    }
    if hit != h {
        let by = crate::ui::program_of(hit).unwrap_or_default();
        let by = by.rsplit('\\').next().unwrap_or("").to_owned();
        return Err(Miss::Failed(format!("{} {by}", say("目标被别的窗口挡住了：", "another window covers the target:")).trim().to_owned()));
    }
    match click(x, y, how) {
        true => Ok(()),
        false => Err(Miss::Failed(say(
            "点击没有发出去，目标程序可能以管理员身份运行",
            "the click was blocked; the target app may be running as administrator",
        ))),
    }
}

fn middle(r: &RECT) -> (i32, i32) {
    ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
}

/// 让控件滚进视野：先请它自己滚，不行就滚外面那层。
unsafe fn reveal(u: &IUIAutomation, e: &Element) {
    let hidden = || e.CurrentIsOffscreen().is_ok_and(|b| b.as_bool());
    if !hidden() {
        return;
    }
    if let Some(p) = pattern::<IUIAutomationScrollItemPattern>(e, UIA_ScrollItemPatternId) {
        let _ = p.ScrollIntoView();
        std::thread::sleep(Duration::from_millis(80));
        if !hidden() {
            return;
        }
    }
    let Ok(walker) = u.ControlViewWalker() else {
        return;
    };
    let mut at = e.clone();
    for _ in 0..12 {
        let Ok(up) = walker.GetParentElement(&at) else {
            return;
        };
        at = up;
        let Some(p) = pattern::<IUIAutomationScrollPattern>(&at, UIA_ScrollPatternId) else {
            continue;
        };
        let tall = p.CurrentVerticallyScrollable().is_ok_and(|b| b.as_bool());
        let wide = p.CurrentHorizontallyScrollable().is_ok_and(|b| b.as_bool());
        if !tall && !wide {
            continue;
        }
        for _ in 0..40 {
            let (Some(view), Some(r)) = (rect_of(&at), rect_of(e)) else {
                return;
            };
            let way = |can: bool, at: i32, low: i32, high: i32| match can {
                true if at >= high => ScrollAmount_LargeIncrement,
                true if at < low => ScrollAmount_LargeDecrement,
                _ => ScrollAmount_NoAmount,
            };
            let (x, y) = middle(&r);
            let x = way(wide, x, view.left, view.right);
            let y = way(tall, y, view.top, view.bottom);
            if x == ScrollAmount_NoAmount && y == ScrollAmount_NoAmount {
                break;
            }
            if p.Scroll(x, y).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
            // 滚到头了
            if rect_of(e).is_none_or(|n| (n.left, n.top) == (r.left, r.top)) {
                break;
            }
        }
        // 外面可能还套着一层能滚的
        if !hidden() {
            return;
        }
    }
}

/// 等它停下来不再移动，免得点在动画半路上。
unsafe fn settled(e: &Element) -> Option<RECT> {
    let key = |r: &RECT| (r.left, r.top, r.right, r.bottom);
    let mut last = rect_of(e)?;
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(30));
        let now = rect_of(e)?;
        if key(&now) == key(&last) {
            return Some(now);
        }
        last = now;
    }
    Some(last)
}

/// 点在这里，收到的是不是它：它自己、它里面的东西，或者没把它单独报出来的外层。
unsafe fn receives(u: &IUIAutomation, e: &Element, area: &RECT, at: (i32, i32)) -> bool {
    let Ok(hit) = u.ElementFromPoint(WPOINT { x: at.0, y: at.1 }) else {
        return true;
    };
    if rect_of(&hit).is_some_and(|r| {
        r.left >= area.left && r.top >= area.top && r.right <= area.right && r.bottom <= area.bottom
    }) {
        return true;
    }
    let Ok(walker) = u.RawViewWalker() else {
        return true;
    };
    let within = |inner: &Element, outer: &Element| {
        let mut at = inner.clone();
        for _ in 0..40 {
            if u.CompareElements(&at, outer).is_ok_and(|b| b.as_bool()) {
                return true;
            }
            match walker.GetParentElement(&at) {
                Ok(p) => at = p,
                Err(_) => break,
            }
        }
        false
    };
    within(&hit, e) || within(e, &hit)
}

unsafe fn click_element(h: HWND, e: &Element, how: Press, click: ClickAt) -> Result<(), Miss> {
    let u = client()?;
    raise(h);
    reveal(&u, e);
    let end = Instant::now() + Duration::from_millis(1_200);
    loop {
        let r = settled(e).ok_or(Miss::NotFound)?;
        let mut p = WPOINT::default();
        let at = match e.GetClickablePoint(&mut p) {
            Ok(b) if b.as_bool() => (p.x, p.y),
            _ => middle(&r),
        };
        if receives(&u, e, &r, at) {
            return click_point(h, at, how, click);
        }
        // 提示条、遮罩之类的常常一会儿就没了
        if Instant::now() > end {
            return Err(Miss::Failed(say("目标被窗口里的别的东西挡住了", "something in the window covers the target")));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 给控件发消息，对方没反应时不死等。
unsafe fn send(h: HWND, m: u32, w: usize, l: isize) -> Option<isize> {
    let mut out = 0usize;
    let ok = SendMessageTimeoutW(h, m, w, l, SMTO_ABORTIFHUNG, PRESS_MS, &mut out);
    (ok != 0).then_some(out as isize)
}

/// 老式下拉框：直接改文字的话程序不知道，要按用户选了一项的样子通知它。
/// 返回空表示它不是这种，或者列表里没有但允许自己打字。
unsafe fn choose_native(e: &Element, text: &str) -> Option<Result<Done, Miss>> {
    const CB_FINDSTRINGEXACT: u32 = 0x158;
    const CB_SETCURSEL: u32 = 0x14E;
    const CBN_SELCHANGE: usize = 1;
    const CBN_SELENDOK: usize = 9;
    let h = e.CurrentNativeWindowHandle().ok()?.0 as HWND;
    let class = class_of(h).to_uppercase();
    if h.is_null() || !class.contains("COMBOBOX") || class.contains("COMBOBOXEX") {
        return None;
    }
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let i = send(h, CB_FINDSTRINGEXACT, usize::MAX, wide.as_ptr() as isize)?;
    if i < 0 {
        let list_only = GetWindowLongW(h, GWL_STYLE) & 3 == 3;
        return list_only.then(|| Err(Miss::Failed(say("下拉框里没有这一项", "the list has no such option"))));
    }
    send(h, CB_SETCURSEL, i as usize, 0)?;
    let id = GetWindowLongW(h, GWL_ID) as usize & 0xFFFF;
    for code in [CBN_SELENDOK, CBN_SELCHANGE] {
        send(GetParent(h), WM_COMMAND, id | code << 16, h as isize);
    }
    Some(Ok(Done::Ok))
}

/// 其他下拉框：展开，选中同名的那一项，再收起来。没有这一项时返回假。
unsafe fn choose_option(h: HWND, e: &Element, text: &str) -> bool {
    let Ok(u) = client() else { return false };
    let Some(p) = pattern::<IUIAutomationExpandCollapsePattern>(e, UIA_ExpandCollapsePatternId)
    else {
        return false;
    };
    let _ = p.Expand();
    let find = || -> windows::core::Result<Element> {
        let name = VARIANT::from(BSTR::from(text.trim()));
        let name = u.CreatePropertyConditionEx(
            UIA_NamePropertyId,
            &name,
            PropertyConditionFlags_IgnoreCase,
        )?;
        let role = VARIANT::from(UIA_ListItemControlTypeId.0);
        let c = u.CreateAndCondition(
            &name,
            &u.CreatePropertyCondition(UIA_ControlTypePropertyId, &role)?,
        )?;
        // 列表可能在它里面，也可能是另外弹出的窗口
        let pid = pid_of(h);
        let popups = windows()
            .into_iter()
            .filter(|w| *w != h && pid_of(*w) == pid);
        let roots = popups.filter_map(|w| u.ElementFromHandle(WHWND(w)).ok());
        let mut last = e.FindFirst(TreeScope_Descendants, &c);
        for r in roots {
            if last.is_ok() {
                break;
            }
            last = r.FindFirst(TreeScope_Descendants, &c);
        }
        last
    };
    let mut done = false;
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(80));
        if let Ok(o) = find() {
            done = pattern::<IUIAutomationSelectionItemPattern>(&o, UIA_SelectionItemPatternId)
                .is_some_and(|p| p.Select().is_ok())
                || press(&o);
            break;
        }
    }
    let _ = p.Collapse();
    done
}

/// 焦点是不是在它里面的某个控件上。
unsafe fn holds_focus(u: &IUIAutomation, e: &Element) -> bool {
    let (Ok(mut at), Ok(walker)) = (u.GetFocusedElement(), u.ControlViewWalker()) else {
        return false;
    };
    for _ in 0..4 {
        if u.CompareElements(&at, e).is_ok_and(|b| b.as_bool()) {
            return true;
        }
        match walker.GetParentElement(&at) {
            Ok(p) => at = p,
            Err(_) => return false,
        }
    }
    false
}

/// 打字之后看一眼：读得到，而且一直是空的，多半没写进去。
pub fn still_empty(t: &UiTarget) -> bool {
    (0..6).all(|_| {
        std::thread::sleep(Duration::from_millis(100));
        text(t).is_some_and(|s| s.trim().is_empty())
    })
}

unsafe fn fill(h: HWND, e: &Element, text: &str, click: ClickAt) -> Result<Done, Miss> {
    let role = e.CurrentControlType().map_or(0, |c| c.0);
    let mut typed = false;
    if role == UIA_ComboBoxControlTypeId.0 {
        if let Some(r) = choose_native(e, text) {
            return r;
        }
        if choose_option(h, e, text) {
            return Ok(Done::Ok);
        }
        // 列表里没有，只能当成自己打字
        typed = true;
    }
    if let Some(p) = pattern::<IUIAutomationRangeValuePattern>(e, UIA_RangeValuePatternId) {
        if let Ok(v) = text.trim().trim_end_matches('%').parse::<f64>() {
            let low = p.CurrentMinimum().unwrap_or(f64::MIN);
            let high = p.CurrentMaximum().unwrap_or(f64::MAX);
            if !(low..=high).contains(&v) {
                return Err(Miss::Failed(format!("{} {low} – {high}", say("超出了范围", "outside the range"))));
            }
            if p.SetValue(v).is_ok() {
                return Ok(Done::Ok);
            }
        }
    }
    if let Some(p) = pattern::<IUIAutomationValuePattern>(e, UIA_ValuePatternId) {
        if p.CurrentIsReadOnly().is_ok_and(|b| b.as_bool()) {
            let why = if typed {
                say("下拉框里没有这一项", "the list has no such option")
            } else {
                say("这个控件是只读的", "the control is read-only")
            };
            return Err(Miss::Failed(why));
        }
        let now = || {
            p.CurrentValue()
                .map(|s| s.to_string().replace('\r', ""))
                .ok()
        };
        let old = now();
        if !typed && p.SetValue(&BSTR::from(text)).is_ok() {
            let want = text.replace('\r', "");
            let secret = e.CurrentIsPassword().is_ok_and(|b| b.as_bool());
            // 有的控件收下了却不当回事，读回来看看；变了但不一样的是它自己改了格式
            for _ in 0..8 {
                let new = now();
                if secret || new.is_none() || new.as_ref() == Some(&want) || new != old {
                    return Ok(Done::Ok);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }
    }
    if !raise(h) {
        return Err(Miss::Failed(say("系统没有允许切换到目标窗口", "Windows did not allow switching to the target window")));
    }
    let u = client()?;
    // 有的控件过一会儿才得到焦点；焦点也可能落在它里面的输入框上
    let focused = || (0..8).any(|_| {
        std::thread::sleep(Duration::from_millis(60));
        e.CurrentHasKeyboardFocus().is_ok_and(|b| b.as_bool()) || holds_focus(&u, e)
    });
    reveal(&u, e);
    let _ = e.SetFocus();
    if !focused() {
        click_element(h, e, Press::Click, click)?;
        // 焦点没过去就不打字，免得打进别的地方
        if !focused() {
            return Err(Miss::Failed(say("这个控件没有得到输入焦点", "the control did not take keyboard focus")));
        }
    }
    Ok(Done::Type)
}

unsafe fn read(e: &Element) -> Result<String, Miss> {
    if e.CurrentIsPassword().is_ok_and(|b| b.as_bool()) {
        return Err(Miss::Failed(say("不读取密码框", "password boxes are not read")));
    }
    if let Some(p) = pattern::<IUIAutomationValuePattern>(e, UIA_ValuePatternId) {
        if let Ok(s) = p.CurrentValue() {
            if !s.is_empty() {
                return Ok(s.to_string());
            }
        }
    }
    if let Some(p) = pattern::<IUIAutomationTextPattern>(e, UIA_TextPatternId) {
        if let Ok(s) = p.DocumentRange().and_then(|r| r.GetText(MAX_TEXT)) {
            return Ok(s.to_string().replace("\r\n", "\n").replace('\r', "\n"));
        }
    }
    if let Some(p) = pattern::<IUIAutomationTogglePattern>(e, UIA_TogglePatternId) {
        if let Ok(s) = p.CurrentToggleState() {
            return Ok(if s == ToggleState_On { "1" } else { "0" }.into());
        }
    }
    // 空的输入框读出来就是空的，不拿它的名称充数
    if pattern::<IUIAutomationValuePattern>(e, UIA_ValuePatternId).is_some() {
        return Ok(String::new());
    }
    Ok(e.CurrentName().map_err(failed)?.to_string())
}

/// 等控件出现并可用，再操作它。
pub fn act(
    t: &UiTarget,
    op: Op,
    limit: Duration,
    stop: &AtomicBool,
    click: ClickAt,
) -> Result<Done, Miss> {
    if let (Op::Click(how), true) = (&op, t.by == FindBy::Point) {
        let h = until(limit, stop, || Ok(main_window(t)))?;
        // 最小化的窗口位置没有意义，先还原
        raise(h);
        let at = point_in(h, t).ok_or(Miss::NotFound)?;
        return click_point(h, at, *how, click).map(|()| Done::Ok);
    }
    if t.by == FindBy::Text {
        // 最小化的窗口没有画面
        if let Some(h) = main_window(t).filter(|h| unsafe { IsIconic(*h) } != 0) {
            raise(h);
        }
        let s = until(limit, stop, || look(t))?;
        return match op {
            Op::Click(how) => click_point(s.h, s.at, how, click).map(|()| Done::Ok),
            Op::Read => Ok(Done::Text(s.line)),
            Op::Fill(_) => Err(Miss::Failed(say("画面上的文字不能填写", "on-screen text cannot be filled in"))),
        };
    }
    let (h, e) = until(limit, stop, || {
        let hit = locate(t)?;
        // 灰着的按钮接着等
        let busy = |e: &Element| unsafe { e.CurrentIsEnabled().is_ok_and(|b| !b.as_bool()) };
        Ok(hit.filter(|(_, e)| matches!(op, Op::Read) || !busy(e)))
    })?;
    unsafe {
        match op {
            Op::Click(how) => {
                if how != Press::Click || !press(&e) {
                    click_element(h, &e, how, click)?;
                }
                Ok(Done::Ok)
            }
            Op::Fill(text) => fill(h, &e, text, click),
            Op::Read => read(&e).map(Done::Text),
        }
    }
}

/// 现在能找到的所有目标在屏幕上的位置，以及执行时会用第几个。
pub fn preview(t: &UiTarget, window: bool) -> Result<(Vec<RECT>, usize), Miss> {
    let frame = |h: HWND| {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe { GetWindowRect(h, &mut r) };
        r
    };
    if window {
        let h = main_window(t).ok_or(Miss::NotFound)?;
        return Ok((vec![frame(h)], 0));
    }
    let dot = |(x, y): (i32, i32)| RECT { left: x - 8, top: y - 8, right: x + 8, bottom: y + 8 };
    match t.by {
        FindBy::Point => {
            let h = main_window(t).ok_or(Miss::NotFound)?;
            Ok((vec![dot(point_in(h, t).ok_or(Miss::NotFound)?)], 0))
        }
        FindBy::Text => look(t)?.map(|s| (vec![dot(s.at)], 0)).ok_or(Miss::NotFound),
        FindBy::Control => {
            // 网页要被问过才开始提供控件
            if !exists(t) {
                return Err(Miss::NotFound);
            }
            let (h, e) = locate(t)?.ok_or(Miss::NotFound)?;
            let u = client()?;
            unsafe {
                let one = rect_of(&e).ok_or(Miss::NotFound)?;
                let mut all = matches(&u, h, t).unwrap_or_default();
                let id = |e: &Element| e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default();
                if !t.id.is_empty() && all.iter().any(|e| id(e).trim() == t.id) {
                    all.retain(|e| id(e).trim() == t.id);
                }
                let key = |r: &RECT| (r.left, r.top, r.right, r.bottom);
                let rects: Vec<RECT> = all.iter().filter_map(|e| rect_of(e)).collect();
                match rects.iter().position(|r| key(r) == key(&one)) {
                    Some(i) => Ok((rects, i)),
                    None => Ok((vec![one], 0)),
                }
            }
        }
    }
}

/// 记下的位置按窗口现在的缩放换算成屏幕坐标。
fn point_in(h: HWND, t: &UiTarget) -> Option<(i32, i32)> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let dpi = unsafe {
        if GetWindowRect(h, &mut r) == 0 {
            return None;
        }
        GetDpiForWindow(h).max(96) as i64
    };
    let px = |v: i32| (v as i64 * dpi / 96) as i32;
    let at = (
        r.left.saturating_add(px(t.x)),
        r.top.saturating_add(px(t.y)),
    );
    (at.0 < r.right && at.1 < r.bottom).then_some(at)
}

// ---------------------------------------------------------------- 清单

/// 开着的窗口：程序文件名和标题，靠前的在前。
pub fn open_windows() -> Vec<(String, String)> {
    let named = |h: HWND| {
        let title = title_of(h);
        let app = crate::ui::program_of(h)?;
        let app = app.rsplit('\\').next()?.to_owned();
        (!title.trim().is_empty()).then_some((app, title))
    };
    windows().into_iter().filter_map(named).collect()
}

/// 窗口里的控件，附带是不是灰着；第二项说明还有没有没列出来的。
///
/// 编号和第几个的数法与执行时一致，拿去就能用。
pub fn controls(t: &UiTarget, find: &str, max: usize) -> Result<(Vec<(UiTarget, bool)>, bool), Miss> {
    let u = client()?;
    let h = main_window(t).ok_or(Miss::NotFound)?;
    let mut all = unsafe { snapshot(&u, h) }.map_err(failed)?;
    if class_of(h).starts_with("Chrome_WidgetWin") {
        // 网页被问到了才开始准备内容
        std::thread::sleep(Duration::from_millis(600));
        all = unsafe { snapshot(&u, h) }.map_err(failed)?;
    }
    let app = crate::ui::program_of(h).unwrap_or_default();
    let app = app.rsplit('\\').next().unwrap_or("").to_owned();
    let mut out: Vec<(UiTarget, bool)> = Vec::new();
    let mut more = false;
    for (i, (role, name, id, off)) in all.iter().enumerate() {
        let bare = name.is_empty() && id.is_empty();
        let layout = [
            UIA_WindowControlTypeId.0,
            UIA_PaneControlTypeId.0,
            UIA_GroupControlTypeId.0,
            UIA_CustomControlTypeId.0,
        ];
        let box_like = [UIA_EditControlTypeId.0, UIA_ComboBoxControlTypeId.0, UIA_CheckBoxControlTypeId.0];
        if layout.contains(role) && name.is_empty() || bare && !box_like.contains(role) {
            continue;
        }
        if !find.is_empty() && !contains(name, find) && !contains(id, find) {
            continue;
        }
        if out.len() == max {
            more = true;
            break;
        }
        // 同样的控件里排第几：名称、类型相同的，编号也相同的优先
        let lower = name.to_lowercase();
        let twin = |o: &&Control| {
            o.0 == *role
                && (lower.is_empty() || o.1.to_lowercase() == lower)
                && (id.is_empty() || o.2 == *id)
        };
        out.push((
            UiTarget {
                app: app.clone(),
                title: t.title.clone(),
                name: name.clone(),
                id: id.clone(),
                role: *role,
                nth: all[..i].iter().filter(twin).count() as u32,
                ..Default::default()
            },
            *off,
        ));
    }
    Ok((out, more))
}

type Control = (i32, String, String, bool);

/// 一次取回所有看得见的控件，不逐个去问。
unsafe fn snapshot(u: &IUIAutomation, h: HWND) -> windows::core::Result<Vec<Control>> {
    let cache = u.CreateCacheRequest()?;
    for p in [
        UIA_NamePropertyId,
        UIA_AutomationIdPropertyId,
        UIA_ControlTypePropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_IsEnabledPropertyId,
    ] {
        cache.AddProperty(p)?;
    }
    let root = u.ElementFromHandle(WHWND(h))?;
    let found = root.FindAllBuildCache(TreeScope_Subtree, &u.ControlViewCondition()?, &cache)?;
    let short = |s: windows::core::Result<BSTR>| -> String {
        s.map(|s| s.to_string()).unwrap_or_default().trim().chars().take(200).collect()
    };
    Ok(list(found)
        .iter()
        .filter(|e| e.CachedBoundingRectangle().is_ok_and(|r| r.right > r.left && r.bottom > r.top))
        .map(|e| {
            (
                e.CachedControlType().map_or(0, |c| c.0),
                short(e.CachedName()),
                short(e.CachedAutomationId()),
                !e.CachedIsEnabled().is_ok_and(|b| b.as_bool()),
            )
        })
        .collect())
}

// ---------------------------------------------------------------- 拾取

/// 光标下面是什么，以及它在屏幕上的位置。
pub fn under(at: (i32, i32), clicking: bool) -> Option<(UiTarget, RECT)> {
    let u = client().ok()?;
    unsafe {
        let h = GetAncestor(WindowFromPoint(POINT { x: at.0, y: at.1 }), GA_ROOT);
        if h.is_null() || pid_of(h) == GetCurrentProcessId() {
            return None;
        }
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetWindowRect(h, &mut frame);
        let dpi = GetDpiForWindow(h).max(96) as i64;
        let dip = |v: i32| (v as i64 * 96 / dpi) as i32;
        let title = title_of(h);
        let app = crate::ui::program_of(h).unwrap_or_default();
        let mut t = UiTarget {
            app: app.rsplit('\\').next().unwrap_or("").to_owned(),
            // 对话框靠标题认；主窗口的标题常带文件名，会变
            title: if GetWindow(h, GW_OWNER).is_null() {
                String::new()
            } else {
                title
            },
            x: dip(at.0 - frame.left),
            y: dip(at.1 - frame.top),
            by: FindBy::Point,
            ..Default::default()
        };
        let Ok(mut e) = u.ElementFromPoint(WPOINT { x: at.0, y: at.1 }) else {
            return Some((t, frame));
        };
        if clicking {
            e = clickable(&u, e);
        }
        let text = |s: windows::core::Result<BSTR>| s.map(|s| s.to_string()).unwrap_or_default();
        t.role = e.CurrentControlType().map_or(0, |c| c.0);
        t.name = text(e.CurrentName()).trim().chars().take(200).collect();
        t.id = text(e.CurrentAutomationId())
            .trim()
            .chars()
            .take(200)
            .collect();
        let vague = [
            UIA_WindowControlTypeId,
            UIA_PaneControlTypeId,
            UIA_DocumentControlTypeId,
        ]
        .iter()
        .any(|r| r.0 == t.role);
        let nameless = t.name.is_empty() && t.id.is_empty();
        t.by = if clicking && (vague || nameless) || t.role == 0 {
            FindBy::Point
        } else {
            FindBy::Control
        };
        if t.by == FindBy::Control {
            t.nth = order(&u, h, &t, &e);
        }
        Some((t, rect_of(&e).unwrap_or(frame)))
    }
}

/// 选定之后再补上更可靠的线索：没名称的控件记下旁边的文字，认不出的看画面上写着什么。
pub fn refine(mut t: UiTarget, at: (i32, i32), clicking: bool) -> UiTarget {
    let Ok(u) = client() else { return t };
    unsafe {
        let h = GetAncestor(WindowFromPoint(POINT { x: at.0, y: at.1 }), GA_ROOT);
        match t.by {
            FindBy::Point if clicking => {
                let Ok(lines) = ocr::lines(h) else { return t };
                let inside =
                    |r: &[i32; 4]| (r[0]..=r[2]).contains(&at.0) && (r[1]..=r[3]).contains(&at.1);
                let Some(l) = lines.iter().find(|l| {
                    let all = l.words.iter().map(|w| w.1);
                    all.reduce(|p, q| {
                        [
                            p[0].min(q[0]),
                            p[1].min(q[1]),
                            p[2].max(q[2]),
                            p[3].max(q[3]),
                        ]
                    })
                    .is_some_and(|r| inside(&r))
                }) else {
                    return t;
                };
                let text: String = l.text.trim().chars().take(60).collect();
                let hits = ocr::find(&lines, &text);
                if let Some(n) = hits.iter().position(|(_, r)| inside(r)) {
                    (t.by, t.name, t.id, t.role, t.nth) =
                        (FindBy::Text, text, String::new(), 0, n as u32);
                }
            }
            FindBy::Control if t.name.is_empty() && t.role != UIA_TextControlTypeId.0 => {
                let Ok(e) = u.ElementFromPoint(WPOINT { x: at.0, y: at.1 }) else {
                    return t;
                };
                let e = if clicking { clickable(&u, e) } else { e };
                if let Some(near) = label_of(&u, h, &t, &e) {
                    t.near = near;
                }
            }
            _ => {}
        }
    }
    t
}

/// 控件旁边最近的文字，而且用它找回来的还是这个控件。
unsafe fn label_of(u: &IUIAutomation, h: HWND, t: &UiTarget, e: &Element) -> Option<String> {
    let me = rect_of(e)?;
    let texts = UiTarget {
        role: UIA_TextControlTypeId.0,
        ..Default::default()
    };
    let mut near: Vec<(i64, String)> = Vec::new();
    for l in matches(u, h, &texts).ok()? {
        let name = l.CachedName().map(|s| s.to_string()).unwrap_or_default();
        let name = name.trim();
        // 太长的是正文，不是标签
        if name.is_empty() || name.chars().count() > 40 {
            continue;
        }
        near.extend(rect_of(&l).map(|r| (apart(&r, &me), name.to_owned())));
    }
    near.sort();
    let rects: Vec<RECT> = matches(u, h, t)
        .ok()?
        .iter()
        .filter_map(|e| rect_of(e))
        .collect();
    let same = |i: usize| middle(&rects[i]) == middle(&me);
    near.into_iter()
        .take(3)
        .map(|n| n.1)
        .find(|n| nearest(&labels(u, h, n), &rects).is_some_and(same))
}

/// 点中按钮里的文字或图标时，改认外面那层能按的。
unsafe fn clickable(u: &IUIAutomation, e: Element) -> Element {
    let can = |e: &Element| {
        [
            UIA_InvokePatternId,
            UIA_TogglePatternId,
            UIA_SelectionItemPatternId,
            UIA_ExpandCollapsePatternId,
        ]
        .iter()
        .any(|p| e.GetCurrentPattern(*p).is_ok())
    };
    let Ok(walker) = u.ControlViewWalker() else {
        return e;
    };
    let mut at = e.clone();
    for _ in 0..4 {
        if can(&at) {
            return at;
        }
        match walker.GetParentElement(&at) {
            Ok(p) => at = p,
            Err(_) => break,
        }
    }
    e
}

/// 它是同名控件里的第几个，算法要与查找时一致。
unsafe fn order(u: &IUIAutomation, h: HWND, t: &UiTarget, e: &Element) -> u32 {
    let Ok(all) = matches(u, h, t) else { return 0 };
    let id = |e: &Element| {
        e.CachedAutomationId()
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let mut all: Vec<Element> = all.into_iter().filter(|e| rect_of(e).is_some()).collect();
    if !t.id.is_empty() {
        all.retain(|e| id(e).trim() == t.id);
    }
    let same = |o: &Element| u.CompareElements(o, e).is_ok_and(|b| b.as_bool());
    all.iter().position(same).unwrap_or(0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::mpsc;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    #[test]
    fn the_right_one_of_several_is_chosen() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let t = |id: &str, nth| UiTarget {
            id: id.into(),
            nth,
            ..Default::default()
        };
        assert_eq!(choose(&ids(&["a", "b", "c"]), &t("b", 0)), Some(1));
        assert_eq!(choose(&ids(&["a", "b", "b"]), &t("b", 1)), Some(2));
        // 编号变了就按次序
        assert_eq!(choose(&ids(&["x", "y"]), &t("b", 1)), Some(1));
        // 只剩一个就是它；多个又没有第三个时宁可不点
        assert_eq!(choose(&ids(&["x"]), &t("", 2)), Some(0));
        assert_eq!(choose(&ids(&["x", "y"]), &t("", 2)), None);
        assert_eq!(choose(&[], &t("", 0)), None);
    }

    #[test]
    fn the_control_beside_its_label_is_nearest() {
        let r = |x, y, w, h| RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        // 两行“标签 + 输入框”
        let boxes = [r(100, 0, 200, 30), r(100, 40, 200, 30)];
        assert_eq!(nearest(&[r(0, 5, 60, 20)], &boxes), Some(0));
        assert_eq!(nearest(&[r(0, 45, 60, 20)], &boxes), Some(1));
        // 标签在上面：取下面那个，不取上面更近的
        let stacked = [r(0, 20, 200, 30), r(0, 80, 200, 30)];
        assert_eq!(nearest(&[r(0, 56, 60, 18)], &stacked), Some(1));
        // 勾选框在文字左边
        assert_eq!(
            nearest(&[r(30, 0, 60, 20)], &[r(0, 0, 20, 20), r(0, 60, 20, 20)]),
            Some(0)
        );
        assert_eq!(nearest(&[], &boxes), None);
    }

    /// 对另一个进程里的界面实测。程序名由环境变量给出，由测试的人先开好。
    #[test]
    #[ignore = "需要先开一个预览窗口"]
    fn live_other_process() {
        let app = std::env::var("DCTION_PROBE").unwrap();
        let stop = AtomicBool::new(false);
        let never = |_: i32, _: i32, _: Press| -> bool { panic!("不该动鼠标") };
        let t = |name: &str, role: i32| UiTarget {
            app: app.clone(),
            name: name.into(),
            role,
            ..Default::default()
        };
        let s = Duration::from_secs(5);
        let time = |what: &str, f: &dyn Fn() -> Result<Done, Miss>| {
            let began = Instant::now();
            println!("{what}: {:?} {} ms", f(), began.elapsed().as_millis());
        };
        for text in ["依次执行", "Chrome", "右键 + 滚轮", "没有这几个字"] {
            let seen = UiTarget {
                by: FindBy::Text,
                ..t(text, 0)
            };
            time(&format!("识字“{text}”"), &|| {
                act(&seen, Op::Read, Duration::ZERO, &stop, &never)
            });
        }
        let find = t("搜索", 50004);
        time("等搜索框", &|| wait(WaitWhat::Appears, &find, s, &stop));
        time("填写", &|| act(&find, Op::Fill("Page"), s, &stop, &never));
        std::thread::sleep(Duration::from_millis(300));
        time("读取", &|| act(&find, Op::Read, s, &stop, &never));
        time("点击选项", &|| {
            act(&t("选项", 50000), Op::Click(Press::Click), s, &stop, &never)
        });
        time("主页搜索框消失", &|| {
            wait(WaitWhat::Goes, &find, s, &stop)
        });
        time("找不到的", &|| {
            act(
                &t("没有这个", 0),
                Op::Read,
                Duration::from_millis(500),
                &stop,
                &never,
            )
        });
        // 光标下是什么：窗口可能被别的盖住，只在对得上时比较
        let h = main_window(&t("", 0)).unwrap();
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe { GetWindowRect(h, &mut r) };
        let (w, hh) = (r.right - r.left, r.bottom - r.top);
        for (fx, fy) in [(1, 3), (5, 3), (5, 6), (9, 1)] {
            let at = (r.left + w * fx / 10, r.top + hh * fy / 10);
            let began = Instant::now();
            let hit = under(at, true).filter(|(u, _)| same_app(&u.app, &app));
            println!(
                "拾取 {fx},{fy}: {:?} {} ms",
                hit.map(|(u, _)| (u.label(true), u.nth, u.by)),
                began.elapsed().as_millis()
            );
        }
    }

    static PRESSED: AtomicU32 = AtomicU32::new(0);

    /// 屏幕外的一个真窗口，不抢焦点：两个同名按钮、一个输入框、一个灰着的按钮。
    fn window(title: &str) -> (HWND, std::thread::JoinHandle<()>) {
        unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
            if m == WM_COMMAND && w & 0xFFFF == 13 && w >> 16 == 1 {
                PRESSED.fetch_add(10_000, Ordering::SeqCst);
                return 0;
            }
            // 像弹出对话框那样，很久才返回
            if m == WM_COMMAND && w & 0xFFFF == 14 {
                std::thread::sleep(Duration::from_millis(2_000));
                return 0;
            }
            if m == WM_COMMAND && (1..3).contains(&(w & 0xFFFF)) {
                PRESSED.fetch_add([1, 100][(w & 0xFFFF) - 1], Ordering::SeqCst);
            }
            if m == WM_DESTROY {
                PostQuitMessage(0);
            }
            DefWindowProcW(h, m, w, l)
        }
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (tx, rx) = mpsc::channel();
        let title = title.to_owned();
        let t = std::thread::spawn(move || unsafe {
            let class = wide("DctionElementTest");
            let mut c: WNDCLASSW = std::mem::zeroed();
            c.lpfnWndProc = Some(proc);
            c.lpszClassName = class.as_ptr();
            RegisterClassW(&c);
            let none = std::ptr::null_mut();
            let make = |ex, class: &str, text: &str, style, y, w, h, parent, id: usize| {
                let (class, text) = (wide(class), wide(text));
                let x = if (parent as HWND).is_null() {
                    -20_000
                } else {
                    10
                };
                CreateWindowExW(
                    ex,
                    class.as_ptr(),
                    text.as_ptr(),
                    style,
                    x,
                    y,
                    w,
                    h,
                    parent,
                    id as _,
                    none,
                    std::ptr::null(),
                )
            };
            let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let h = make(
                ex,
                "DctionElementTest",
                &title,
                WS_POPUP,
                -20_000,
                400,
                300,
                none,
                0,
            );
            let child = WS_CHILD | WS_VISIBLE;
            make(0, "BUTTON", "继续", child, 10, 100, 30, h, 1);
            make(0, "BUTTON", "继续", child, 50, 100, 30, h, 2);
            make(0, "BUTTON", "灰的", child | WS_DISABLED, 90, 100, 30, h, 11);
            make(0, "EDIT", "原来", child, 130, 100, 30, h, 12);
            make(0, "STATIC", "备注", child, 170, 100, 20, h, 15);
            make(0, "EDIT", "", child, 192, 100, 24, h, 16);
            // 高度包括展开后的列表
            let combo = make(
                0,
                "COMBOBOX",
                "",
                child | CBS_DROPDOWNLIST as u32,
                222,
                100,
                200,
                h,
                13,
            );
            for s in ["红", "绿"] {
                SendMessageW(combo, CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
            }
            make(0, "BUTTON", "Export report", child, 256, 160, 34, h, 14);
            ShowWindow(h, SW_SHOWNOACTIVATE);
            tx.send(h as usize).unwrap();
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, none, 0, 0) > 0 {
                DispatchMessageW(&m);
            }
        });
        (rx.recv().unwrap() as HWND, t)
    }

    /// 对一个真窗口走完查找、点击、填写、读取和等待。
    #[test]
    fn works_on_a_real_window() {
        let title = format!("Dction 控件测试 {}", std::process::id());
        let (h, thread) = window(&title);
        let stop = AtomicBool::new(false);
        let never = |_: i32, _: i32, _: Press| -> bool { panic!("不该动鼠标") };
        let t = |name: &str, role: i32| UiTarget {
            title: title.clone(),
            name: name.into(),
            role,
            ..Default::default()
        };
        let s = Duration::from_secs(5);
        let click = |t: &UiTarget, limit| act(t, Op::Click(Press::Click), limit, &stop, &never);

        assert_eq!(
            click(&t("继续", UIA_ButtonControlTypeId.0), s),
            Ok(Done::Ok)
        );
        assert_eq!(
            click(
                &UiTarget {
                    nth: 1,
                    ..t("继续", 0)
                },
                s
            ),
            Ok(Done::Ok)
        );
        let end = Instant::now() + s;
        while PRESSED.load(Ordering::SeqCst) != 101 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(PRESSED.load(Ordering::SeqCst), 101);

        let short = Duration::from_millis(200);
        assert_eq!(click(&t("灰的", 0), short), Err(Miss::NotFound));
        assert_eq!(click(&t("没有", 0), short), Err(Miss::NotFound));
        let ready = |n: &str| wait(WaitWhat::Ready, &t(n, 0), short, &stop);
        assert_eq!(ready("灰的"), Err(Miss::NotFound));
        // 两个同名的都列出来，并说清会用哪个
        let second = UiTarget { nth: 1, ..t("继续", 0) };
        let (all, at) = preview(&second, false).unwrap();
        assert_eq!((all.len(), at), (2, 1));
        assert!(all[1].top > all[0].top);
        assert!(preview(&t("没有", 0), false).is_err());
        assert_eq!(preview(&t("", 0), true).unwrap().0.len(), 1);
        // 名称写一部分也行
        assert!(exists(&t("灰", 0)) && !exists(&t("灰", UIA_EditControlTypeId.0)));

        // 没名称的输入框靠旁边的文字认；第一个输入框不受影响
        let note = UiTarget {
            near: "备注".into(),
            ..t("", UIA_EditControlTypeId.0)
        };
        assert_eq!(act(&note, Op::Fill("旁边"), s, &stop, &never), Ok(Done::Ok));
        assert_eq!(
            act(&note, Op::Read, s, &stop, &never),
            Ok(Done::Text("旁边".into()))
        );
        let lost = UiTarget {
            near: "没有这个标签".into(),
            ..note.clone()
        };
        assert_eq!(
            act(&lost, Op::Read, short, &stop, &never),
            Err(Miss::NotFound)
        );

        // 下拉框：程序要收到通知，没有的项要报错
        let combo = t("", UIA_ComboBoxControlTypeId.0);
        assert_eq!(act(&combo, Op::Fill("绿"), s, &stop, &never), Ok(Done::Ok));
        assert_eq!(
            act(&combo, Op::Read, s, &stop, &never),
            Ok(Done::Text("绿".into()))
        );
        assert_eq!(PRESSED.load(Ordering::SeqCst), 10_101);
        assert!(matches!(
            act(&combo, Op::Fill("蓝"), s, &stop, &never),
            Err(Miss::Failed(_))
        ));

        // 画面上的文字；机器上没有识别语言时跳过
        let seen = UiTarget {
            by: FindBy::Text,
            ..t("export", 0)
        };
        match act(&seen, Op::Read, s, &stop, &never) {
            Err(Miss::Failed(e)) if e.contains("语言包") => println!("跳过识字：{e}"),
            r => {
                let Ok(Done::Text(line)) = r else {
                    panic!("{r:?}")
                };
                assert!(ocr::squeeze(&line).contains("exportreport"), "{line}");
                assert!(!exists(&UiTarget {
                    name: "nothing here".into(),
                    ..seen
                }));
            }
        }

        let edit = UiTarget {
            id: "12".into(),
            ..t("", UIA_EditControlTypeId.0)
        };
        assert_eq!(
            act(&edit, Op::Read, s, &stop, &never),
            Ok(Done::Text("原来".into()))
        );
        assert_eq!(
            act(&edit, Op::Fill("新的 1"), s, &stop, &never),
            Ok(Done::Ok)
        );
        assert_eq!(
            act(&edit, Op::Read, s, &stop, &never),
            Ok(Done::Text("新的 1".into()))
        );

        // 按下后迟迟不返回的，不跟着等
        let began = Instant::now();
        assert_eq!(click(&t("Export report", 0), s), Ok(Done::Ok));
        assert!(
            began.elapsed() < Duration::from_millis(1_800),
            "{:?}",
            began.elapsed()
        );
        std::thread::sleep(Duration::from_millis(1_300));

        assert!(window_exists(&title) && !window_exists("没有这个窗口 zxq"));
        assert_eq!(
            wait(WaitWhat::WindowOpens, &t("", 0), short, &stop),
            Ok(Done::Ok)
        );
        assert_eq!(
            wait(WaitWhat::Goes, &t("继续", 0), short, &stop),
            Err(Miss::NotFound)
        );
        stop.store(true, Ordering::SeqCst);
        assert_eq!(
            wait(WaitWhat::Appears, &t("继续", 0), s, &stop),
            Err(Miss::Stopped)
        );
        stop.store(false, Ordering::SeqCst);
        unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
        assert_eq!(
            wait(WaitWhat::WindowCloses, &t("", 0), s, &stop),
            Ok(Done::Ok)
        );
        thread.join().unwrap();
    }
}
