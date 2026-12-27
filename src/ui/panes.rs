//! 主窗口里的下拉菜单、对话框、提示和通知：画面由 `Ui` 照常排好，这里给每块配一个小窗并挂上
//! DKMaterial，玻璃、描边和阴影才能由它来画。
//!
//! 小窗归主窗口所有、不接收鼠标：点击穿过它落到主窗口，命中、焦点、键盘和控件树都和
//! 直接画在主窗口里时一样。收起的小窗留一会儿再用，省得每次都重新编译玻璃。

use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::first_frame;
use super::gfx::{Gfx, PaneView};
use super::material::{MaterialPrefs, MaterialSession, SurfaceRole};

struct Pane {
    hwnd: HWND,
    session: MaterialSession,
    role: SurfaceRole,
    shown: bool,
    /// 相对主窗口客户区的位置，物理像素。
    at: (i32, i32),
    size: (i32, i32),
}

impl Drop for Pane {
    fn drop(&mut self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
            self.session.detach();
            DestroyWindow(self.hwnd);
        }
    }
}

/// 更新之后的情况。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Shown,
    /// 有小窗还在等玻璃，要接着画。
    Waiting,
    /// 挂不上材质，改回画在主窗口里。
    Failed,
}

#[derive(Default)]
pub struct Panes {
    list: Vec<Pane>,
}

fn class_name() -> *const u16 {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| {
        let name: Vec<u16> = "DctionPane\0".encode_utf16().collect();
        unsafe {
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(DefWindowProcW);
            wc.hInstance = GetModuleHandleW(null());
            wc.lpszClassName = name.as_ptr();
            RegisterClassW(&wc);
        }
        name
    })
    .as_ptr()
}

impl Pane {
    fn new(owner: HWND, role: SurfaceRole) -> Option<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name(),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                owner,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        (!hwnd.is_null()).then(|| Self {
            hwnd,
            session: MaterialSession::with_role(role),
            role,
            shown: false,
            at: (0, 0),
            size: (0, 0),
        })
    }

    fn present(&mut self, v: &PaneView, origin: POINT) {
        let pos = POINT {
            x: origin.x + v.at.0,
            y: origin.y + v.at.1,
        };
        let (size, zero) = (SIZE { cx: v.size.0, cy: v.size.1 }, POINT { x: 0, y: 0 });
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &pos,
                &size,
                v.dc.0,
                &zero,
                0,
                &blend,
                ULW_ALPHA,
            );
        }
        self.at = v.at;
        if self.size != v.size {
            self.size = v.size;
            self.session.sync();
        }
    }

    /// 紧贴着放到 `below` 上面。不能直接提到最前，否则会盖住别的程序。
    fn show(&mut self, below: HWND) {
        const HOW: u32 = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        unsafe {
            let mut above = GetWindow(below, GW_HWNDPREV);
            if above == self.hwnd {
                above = GetWindow(above, GW_HWNDPREV);
            }
            // null 即 HWND_TOP
            SetWindowPos(self.hwnd, above, 0, 0, 0, 0, HOW);
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.shown = true;
    }

    fn hide(&mut self) {
        if std::mem::replace(&mut self.shown, false) {
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }
    }
}

impl Panes {
    /// 照刚画好的一帧摆好所有小窗。`origin` 是主窗口客户区左上角的屏幕位置。
    pub fn update(
        &mut self,
        owner: HWND,
        origin: POINT,
        g: &Gfx,
        prefs: &MaterialPrefs,
        dark: bool,
    ) -> Outcome {
        let mut out = Outcome::Shown;
        let mut below = owner;
        let mut used = 0;
        for v in g.panes() {
            // 用过的排在前面，次序与画面一致；后面找一个同类的接着用
            let i = match self.list[used..].iter().position(|p| p.role == v.role) {
                Some(i) => used + i,
                None => match Pane::new(owner, v.role) {
                    Some(p) => {
                        self.list.push(p);
                        self.list.len() - 1
                    }
                    None => return self.fail(),
                },
            };
            self.list.swap(used, i);
            let p = &mut self.list[used];
            used += 1;
            let key = p.hwnd as usize;
            if !p.session.apply(key, prefs, dark, v.radius) {
                return self.fail();
            }
            first_frame::watch(key, true);
            first_frame::attached(key);
            p.present(&v, origin);
            if !p.shown {
                p.show(below);
                // 分层窗口的内容在显示前就已提交
                first_frame::frame(key);
            }
            first_frame::frame(key);
            if first_frame::is_waiting(key) {
                out = Outcome::Waiting;
            }
            below = p.hwnd;
        }
        for p in &mut self.list[used..] {
            p.hide();
        }
        out
    }

    fn fail(&mut self) -> Outcome {
        self.list.clear();
        Outcome::Failed
    }

    /// 主窗口挪了位置。
    pub fn follow(&self, origin: POINT) {
        const HOW: u32 = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        for p in self.list.iter().filter(|p| p.shown) {
            let (x, y) = (origin.x + p.at.0, origin.y + p.at.1);
            unsafe { SetWindowPos(p.hwnd, null_mut(), x, y, 0, 0, HOW) };
        }
    }

    /// 别的窗口可能插到了小窗和它的玻璃之间。
    pub fn heal(&self) {
        for p in self.list.iter().filter(|p| p.shown) {
            p.session.sync();
        }
    }

    pub fn has_idle(&self) -> bool {
        self.list.iter().any(|p| !p.shown)
    }

    /// 放掉收起的小窗。
    pub fn drop_idle(&mut self) {
        self.list.retain(|p| p.shown);
    }

    pub fn clear(&mut self) {
        self.list.clear();
    }

    #[cfg(test)]
    pub fn windows(&self) -> Vec<(HWND, SurfaceRole, bool)> {
        self.list.iter().map(|p| (p.hwnd, p.role, p.shown)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::material::{native_host, native_ready};
    use super::super::ui::testing;
    use super::*;
    use ecolor::Color32;
    use emath::{pos2, vec2, Rect};
    use std::time::{Duration, Instant};

    fn pump(ms: u64) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(ms) {
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// 需要真实桌面会话；窗口在屏幕外，不抢焦点。
    #[test]
    #[ignore]
    fn panes_live() {
        let owner = Pane::new(null_mut(), SurfaceRole::MainPanel).unwrap();
        unsafe { ShowWindow(owner.hwnd, SW_SHOWNOACTIVATE) };
        let mut u = testing::ui();
        let mut draw = |roles: &[(SurfaceRole, f32)]| {
            u.g.begin(600, 400, 1.0).unwrap();
            for (i, (role, radius)) in roles.iter().enumerate() {
                let r = Rect::from_min_size(pos2(20.0 + 180.0 * i as f32, 20.0), vec2(160.0, 120.0));
                assert!(u.g.open_pane(r, *radius, 1.0, *role));
                u.g.fill(r.shrink(1.0), radius - 1.0, Color32::from_white_alpha(180));
                u.g.close_pane();
            }
            u.g.end().unwrap();
            &u.g as *const Gfx
        };
        let at = POINT { x: -20000, y: -20000 };
        let prefs = MaterialPrefs::default();
        let mut p = Panes::default();
        let mut show = |p: &mut Panes, roles: &[(SurfaceRole, f32)]| {
            let g = draw(roles);
            p.update(owner.hwnd, at, unsafe { &*g }, &prefs, true)
        };
        let all = [
            (SurfaceRole::Dialog, 12.0),
            (SurfaceRole::Menu, 10.0),
            (SurfaceRole::Tooltip, 6.0),
        ];
        let start = Instant::now();
        let mut out = show(&mut p, &all);
        while out == Outcome::Waiting && start.elapsed() < Duration::from_secs(2) {
            pump(10);
            out = show(&mut p, &all);
        }
        println!("first: {} ms", start.elapsed().as_millis());
        assert_eq!(out, Outcome::Shown);
        for (hwnd, role, shown) in p.windows() {
            assert!(shown && native_ready(hwnd as usize));
            assert_ne!(native_host(hwnd as usize), 0, "{role:?} 没有挂上玻璃");
            let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
            assert_ne!(style & WS_EX_TRANSPARENT, 0, "不能挡住主窗口的鼠标");
            assert_eq!(unsafe { GetWindow(hwnd, GW_OWNER) }, owner.hwnd);
        }
        for q in &p.list {
            assert_eq!(q.session.rim(1.0), 1.0, "没有浮起");
        }

        // 收起菜单后再打开，用的是同一个小窗
        let menu = p.windows()[1].0;
        show(&mut p, &all[..1]);
        assert!(p.has_idle());
        assert_eq!(unsafe { IsWindowVisible(menu) }, 0);
        let start = Instant::now();
        let mut out = show(&mut p, &all[..2]);
        while out == Outcome::Waiting && start.elapsed() < Duration::from_secs(2) {
            pump(10);
            out = show(&mut p, &all[..2]);
        }
        println!("again: {} ms", start.elapsed().as_millis());
        assert!(p.windows().iter().any(|w| w.0 == menu && w.2));

        p.drop_idle();
        assert_eq!(p.windows().len(), 2);
        p.clear();
        assert_eq!(unsafe { IsWindow(menu) }, 0);
        // 合成器绑定在测试线程上，线程退出时会卡在清理里；直接结束进程
        std::process::exit(0);
    }

    /// 反复开关浮层，看内存和句柄会不会一直涨。需要真实桌面会话。
    #[test]
    #[ignore]
    fn panes_do_not_leak_live() {
        use windows_sys::Win32::System::ProcessStatus::*;
        use windows_sys::Win32::System::Threading::*;
        let used = || unsafe {
            let me = GetCurrentProcess();
            let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            let n = std::mem::size_of_val(&m) as u32;
            GetProcessMemoryInfo(me, (&mut m as *mut PROCESS_MEMORY_COUNTERS_EX).cast(), n);
            let mut handles = 0;
            GetProcessHandleCount(me, &mut handles);
            let gui = GetGuiResources(me, GR_GDIOBJECTS) + GetGuiResources(me, GR_USEROBJECTS);
            (m.PrivateUsage as f64 / 1048576.0, handles as i32, gui as i32)
        };
        let owner = Pane::new(null_mut(), SurfaceRole::MainPanel).unwrap();
        unsafe { ShowWindow(owner.hwnd, SW_SHOWNOACTIVATE) };
        let mut u = testing::ui();
        let at = POINT { x: -20000, y: -20000 };
        let prefs = MaterialPrefs::default();
        let mut p = Panes::default();
        let mut seen = Vec::new();
        for round in 0..=60 {
            for open in [true, true, true, false] {
                u.g.begin(800, 600, 1.0).unwrap();
                if open {
                    let r = Rect::from_min_size(pos2(20.0, 20.0), vec2(500.0, 400.0));
                    assert!(u.g.open_pane(r, 12.0, 1.0, SurfaceRole::Dialog));
                    u.g.close_pane();
                }
                u.g.end().unwrap();
                assert_ne!(p.update(owner.hwnd, at, &u.g, &prefs, true), Outcome::Failed);
                pump(20);
            }
            // 一半复用，一半整个放掉重来
            if round % 2 == 0 {
                p.drop_idle();
                super::super::material::native_trim();
            }
            if round % 20 == 0 {
                pump(300);
                seen.push(used());
                println!("round {round}: {:?}", seen.last().unwrap());
            }
        }
        let (a, b) = (seen[1], seen[3]);
        assert!(b.0 - a.0 < 4.0, "内存一直在涨");
        assert!(b.1 - a.1 < 40 && b.2 - a.2 < 10, "句柄一直在涨");
        std::process::exit(0);
    }
}
