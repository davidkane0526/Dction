//! 按键以外的触发方式怎么认：双击修饰键、停在屏幕角落、打出缩写。只有逻辑，不碰系统。

use crate::keys::InputKey;
use crate::model::{CornerAnchor, ModKey, Side, MAX_TYPED};

// ---------------------------------------------------------------- 双击修饰键

/// 每一下最多按多久，两下之间最多隔多久。
const TAP_MS: u64 = 250;
const GAP_MS: u64 = 300;

#[derive(Default)]
pub struct TapWatch {
    held: Option<(InputKey, u64)>,
    /// 刚单独按过一下的键和松开的时刻。
    first: Option<(InputKey, u64)>,
}

impl TapWatch {
    /// 按键按下或松开（自动重复不算）。第二下松开时返回按的是哪个键；
    /// 松开才算，免得动作发出去时修饰键还按着。
    pub fn on(&mut self, key: InputKey, down: bool, ms: u64) -> Option<InputKey> {
        if !key.is_standard_modifier() {
            // 松开别的键不要紧，按下就说明是组合键
            if down {
                *self = Self::default();
            }
            return None;
        }
        if down {
            let alone = self.held.is_none();
            let again = self
                .first
                .is_some_and(|(k, t)| k == key && ms.saturating_sub(t) <= GAP_MS);
            if !again || !alone {
                self.first = None;
            }
            self.held = Some((key, if alone { ms } else { 0 }));
            return None;
        }
        let (held, at) = self.held.take()?;
        if held != key || at == 0 || ms.saturating_sub(at) > TAP_MS {
            self.first = None;
            return None;
        }
        if self.first.take().is_some() {
            return Some(key);
        }
        self.first = Some((key, ms));
        None
    }
}

pub fn same_modifier(key: InputKey, want: ModKey, side: Side) -> bool {
    let InputKey::VirtualKey(vk) = key else {
        return false;
    };
    let (l, r) = match want {
        ModKey::Shift => (0xA0, 0xA1),
        ModKey::Ctrl => (0xA2, 0xA3),
        ModKey::Alt => (0xA4, 0xA5),
        ModKey::Win => (0x5B, 0x5C),
    };
    vk == l && side != Side::Right || vk == r && side != Side::Left
}

// ---------------------------------------------------------------- 屏幕角落

/// 离角几个像素算到了，离开多远才能再次触发。
const NEAR: i32 = 2;
const AWAY: i32 = 40;

#[derive(Default)]
pub struct CornerWatch {
    at: Option<(CornerAnchor, u64)>,
    last: Option<CornerAnchor>,
    /// 这个角已经触发过的等待时间，离开后清空。
    done: Vec<u32>,
}

fn corner_of(p: (i32, i32), r: (i32, i32, i32, i32), reach: i32) -> Option<CornerAnchor> {
    let (l, t) = (p.0 - r.0 <= reach, p.1 - r.1 <= reach);
    let (rt, b) = (r.2 - 1 - p.0 <= reach, r.3 - 1 - p.1 <= reach);
    match (l, t, rt, b) {
        (true, true, _, _) => Some(CornerAnchor::UpperLeft),
        (_, true, true, _) => Some(CornerAnchor::UpperRight),
        (true, _, _, true) => Some(CornerAnchor::LowerLeft),
        (_, _, true, true) => Some(CornerAnchor::LowerRight),
        _ => None,
    }
}

impl CornerWatch {
    /// 光标位置和所在屏幕的边界（左上右下）。返回停在哪个角、停了多久，
    /// `took` 之后要等光标离开才会再报。
    pub fn on(
        &mut self,
        p: (i32, i32),
        screen: (i32, i32, i32, i32),
        ms: u64,
    ) -> Option<(CornerAnchor, u64)> {
        if corner_of(p, screen, AWAY).is_none() {
            self.done.clear();
        }
        let Some(now) = corner_of(p, screen, NEAR) else {
            self.at = None;
            return None;
        };
        match self.at {
            Some((c, since)) if c == now => Some((c, ms.saturating_sub(since))),
            _ => {
                if self.last.replace(now) != Some(now) {
                    self.done.clear();
                }
                self.at = Some((now, ms));
                Some((now, 0))
            }
        }
    }

    /// 等待时间不同的几个触发器可以共用一个角，各报一次。
    pub fn take(&mut self, wait_ms: u32) -> bool {
        let new = !self.done.contains(&wait_ms);
        if new {
            self.done.push(wait_ms);
        }
        new
    }

    /// 正在拖东西：重新计时。
    pub fn reset(&mut self) {
        self.at = None;
    }
}

// ---------------------------------------------------------------- 缩写

/// 刚打出的几个字，只留在内存里，也不写日志。
#[derive(Default)]
pub struct Typed(String);

impl Typed {
    pub fn push(&mut self, c: char) {
        self.0.push(c);
        let extra = self.0.chars().count().saturating_sub(MAX_TYPED + 1);
        if extra > 0 {
            self.0 = self.0.chars().skip(extra).collect();
        }
    }
    pub fn back(&mut self) {
        self.0.pop();
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// 刚好打完 `text`。以字母数字开头的缩写不能是别的词的后半截。
    pub fn ends_with(&self, text: &str) -> bool {
        let Some(before) = self.0.strip_suffix(text) else {
            return false;
        };
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        !text.is_empty() && !(word(text.chars().next()) && word(before.chars().last()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: InputKey = InputKey::VirtualKey(0xA2);
    const SHIFT: InputKey = InputKey::VirtualKey(0xA0);
    const C: InputKey = InputKey::VirtualKey(0x43);

    fn taps(events: &[(InputKey, bool, u64)]) -> Vec<InputKey> {
        let mut w = TapWatch::default();
        events
            .iter()
            .filter_map(|e| w.on(e.0, e.1, e.2 + 1))
            .collect()
    }

    #[test]
    fn two_quick_taps_count_once() {
        let two = [
            (CTRL, true, 0),
            (CTRL, false, 80),
            (CTRL, true, 200),
            (CTRL, false, 280),
        ];
        assert_eq!(taps(&two), [CTRL]);
        let mut three = two.to_vec();
        three.extend([(CTRL, true, 400), (CTRL, false, 480)]);
        assert_eq!(taps(&three), [CTRL]);
        let slow = [
            (CTRL, true, 0),
            (CTRL, false, 80),
            (CTRL, true, 600),
            (CTRL, false, 680),
        ];
        assert!(taps(&slow).is_empty());
        let held = [
            (CTRL, true, 0),
            (CTRL, false, 80),
            (CTRL, true, 200),
            (CTRL, false, 900),
        ];
        assert!(taps(&held).is_empty());
    }

    #[test]
    fn shortcuts_are_not_taps() {
        let copy_twice = [
            (CTRL, true, 0),
            (C, true, 20),
            (C, false, 40),
            (CTRL, false, 60),
            (CTRL, true, 120),
            (C, true, 140),
            (CTRL, false, 160),
            (C, false, 170),
        ];
        assert!(taps(&copy_twice).is_empty());
        let mixed = [
            (CTRL, true, 0),
            (CTRL, false, 50),
            (SHIFT, true, 90),
            (SHIFT, false, 130),
        ];
        assert!(taps(&mixed).is_empty());
        let both = [
            (CTRL, true, 0),
            (SHIFT, true, 10),
            (SHIFT, false, 50),
            (CTRL, false, 60),
            (SHIFT, true, 100),
            (SHIFT, false, 150),
        ];
        assert!(taps(&both).is_empty());
        assert!(same_modifier(CTRL, ModKey::Ctrl, Side::Any));
        assert!(same_modifier(CTRL, ModKey::Ctrl, Side::Left));
        assert!(!same_modifier(CTRL, ModKey::Ctrl, Side::Right));
        assert!(!same_modifier(CTRL, ModKey::Alt, Side::Any));
    }

    #[test]
    fn corners_wait_and_rearm_after_leaving() {
        let r = (0, 0, 1920, 1080);
        let mut w = CornerWatch::default();
        assert_eq!(w.on((900, 500), r, 0), None);
        assert_eq!(w.on((1919, 0), r, 10), Some((CornerAnchor::UpperRight, 0)));
        assert_eq!(
            w.on((1918, 1), r, 310),
            Some((CornerAnchor::UpperRight, 300))
        );
        assert!(w.take(300) && !w.take(300) && w.take(800));
        // 在角附近抖动不会再来一次
        assert_eq!(w.on((1900, 10), r, 400), None);
        w.on((1919, 0), r, 450);
        assert!(!w.take(300));
        w.on((900, 500), r, 900);
        w.on((1919, 1079), r, 950);
        assert!(w.take(300));
        // 左边的屏幕坐标是负的
        let left = (-1920, 0, 0, 1080);
        assert_eq!(
            w.on((-1920, 1079), left, 999),
            Some((CornerAnchor::LowerLeft, 0))
        );
        assert_eq!(w.on((-1920, 500), left, 1000), None);
    }

    #[test]
    fn abbreviations_match_whole_words() {
        let mut t = Typed::default();
        let mut feed = |s: &str| {
            t.clear();
            s.chars().for_each(|c| t.push(c));
            (t.ends_with("btw"), t.ends_with(";sig"))
        };
        assert_eq!(feed("btw"), (true, false));
        assert_eq!(feed("so btw"), (true, false));
        assert_eq!(feed("xbtw"), (false, false));
        assert_eq!(feed("name;sig"), (false, true));
        let long = "a".repeat(500) + ";sig";
        assert!(feed(&long).1);
        t.back();
        t.push('g');
        assert!(t.ends_with(";sig") && t.0.chars().count() <= MAX_TYPED + 1);
    }
}
