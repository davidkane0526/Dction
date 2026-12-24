//! 动作执行到一半时问用户：工作线程发出问题，界面弹出小窗，答了再接着往下走。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::model::AskHow;
use crate::vault::Secret;

/// 问题小窗的句柄，没有打开时为 0。
pub static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// 用户正在小窗里回答。这时按键只归小窗，不触发任何动作。
pub fn in_front() -> bool {
    let h = WINDOW.load(Ordering::Relaxed);
    h != 0
        && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } as isize
            == h
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Miss {
    /// 用户关掉了
    Cancelled,
    /// 到时间没人回答
    Late,
    /// 动作被中止
    Stopped,
}

#[derive(Debug, Default)]
struct Slot {
    answer: Mutex<Option<Option<Secret>>>,
    ready: Condvar,
    /// 不再等回答，小窗该自己关掉
    gone: AtomicBool,
}

/// 一个等着回答的问题。界面和工作线程各拿一份。
#[derive(Debug, Clone)]
pub struct Question {
    /// 哪个触发器问的
    pub title: String,
    pub how: AskHow,
    pub message: String,
    pub options: Vec<String>,
    pub preset: String,
    /// 断点停下来时的补充说明；有它就多一个“只走一步”
    pub detail: Option<String>,
    pub until: Instant,
    /// 问之前在最前面的窗口，答完切回去
    pub front: isize,
    slot: Arc<Slot>,
}

/// 断点处选了“只走一步”时的回答。
pub const ONE_STEP: &str = "step";

impl Question {
    pub fn new(title: String, how: AskHow, message: String, limit: Duration, front: isize) -> Self {
        Self {
            title,
            how,
            message,
            options: Vec::new(),
            preset: String::new(),
            detail: None,
            until: Instant::now() + limit,
            front,
            slot: Arc::default(),
        }
    }

    /// 回答，空表示取消。只认第一次。
    pub fn answer(&self, a: Option<Secret>) {
        let mut slot = self.slot.answer.lock().unwrap_or_else(|p| p.into_inner());
        slot.get_or_insert(a);
        self.slot.ready.notify_all();
    }

    /// 没有人在等这个回答了。
    pub fn gone(&self) -> bool {
        self.slot.gone.load(Ordering::SeqCst)
    }

    /// 等用户回答、到时间或动作被中止。
    pub fn wait(&self, stop: &AtomicBool) -> Result<Secret, Miss> {
        let mut slot = self.slot.answer.lock().unwrap_or_else(|p| p.into_inner());
        let miss = loop {
            if let Some(a) = slot.take() {
                self.slot.gone.store(true, Ordering::SeqCst);
                return a.ok_or(Miss::Cancelled);
            }
            if stop.load(Ordering::SeqCst) {
                break Miss::Stopped;
            }
            if Instant::now() >= self.until {
                break Miss::Late;
            }
            slot = match self
                .slot
                .ready
                .wait_timeout(slot, Duration::from_millis(50))
            {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        };
        self.slot.gone.store(true, Ordering::SeqCst);
        Err(miss)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(ms: u64) -> Question {
        let limit = Duration::from_millis(ms);
        Question::new("t".into(), AskHow::Secret, "m".into(), limit, 0)
    }

    #[test]
    fn answers_cancels_and_limits() {
        let stop = AtomicBool::new(false);
        let q = question(5_000);
        let other = q.clone();
        let t = std::thread::spawn(move || {
            other.answer(Some(Secret::new("123".into())));
            other.answer(None);
        });
        assert_eq!(q.wait(&stop).as_deref(), Ok("123"));
        t.join().unwrap();
        assert!(q.gone());

        let q = question(5_000);
        q.answer(None);
        assert_eq!(q.wait(&stop).err(), Some(Miss::Cancelled));

        let q = question(1);
        assert_eq!(q.wait(&stop).err(), Some(Miss::Late));
        assert!(q.gone(), "小窗要跟着关掉");

        stop.store(true, Ordering::SeqCst);
        assert_eq!(question(5_000).wait(&stop).err(), Some(Miss::Stopped));
    }
}
