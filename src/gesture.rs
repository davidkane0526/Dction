//! 鼠标手势：按住一个鼠标键画出的方向序列。只有识别逻辑，不碰系统。

use serde::{Deserialize, Serialize};

/// 一次手势最多几笔。
pub const MAX_STROKES: usize = 4;
/// 走这么远（物理像素）才算一笔，手抖不算。
const STROKE_LEN: i32 = 36;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    pub const ALL: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

    pub fn arrow(self) -> &'static str {
        match self {
            Dir::Up => "↑",
            Dir::Down => "↓",
            Dir::Left => "←",
            Dir::Right => "→",
        }
    }
}

pub fn arrows(dirs: &[Dir]) -> String {
    dirs.iter().map(|d| d.arrow()).collect()
}

/// 把光标轨迹化成方向序列。
#[derive(Debug, Clone)]
pub struct Recognizer {
    anchor: (i32, i32),
    strokes: Vec<Dir>,
    /// 笔画超出上限，不再可能匹配。
    overflow: bool,
}

impl Recognizer {
    pub fn new(at: (i32, i32)) -> Self {
        Self {
            anchor: at,
            strokes: Vec::new(),
            overflow: false,
        }
    }

    pub fn push(&mut self, at: (i32, i32)) {
        let (dx, dy) = (at.0 - self.anchor.0, at.1 - self.anchor.1);
        let (ax, ay) = (dx.abs(), dy.abs());
        if ax.max(ay) < STROKE_LEN {
            return;
        }
        // 接近 45 度时看不出方向，等走得更明显
        if ax.max(ay) * 2 < ax.min(ay) * 3 && ax.max(ay) < STROKE_LEN * 3 {
            return;
        }
        let dir = match (ax >= ay, dx >= 0, dy >= 0) {
            (true, true, _) => Dir::Right,
            (true, false, _) => Dir::Left,
            (false, _, true) => Dir::Down,
            (false, _, false) => Dir::Up,
        };
        self.anchor = at;
        if self.strokes.last() == Some(&dir) {
            return;
        }
        if self.strokes.len() == MAX_STROKES {
            self.overflow = true;
        } else {
            self.strokes.push(dir);
        }
    }

    /// 已经画出笔画（不再是单击）。
    pub fn moved(&self) -> bool {
        !self.strokes.is_empty()
    }

    /// 可以拿去匹配的方向序列。
    pub fn strokes(&self) -> Option<&[Dir]> {
        (self.moved() && !self.overflow).then_some(&self.strokes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(points: &[(i32, i32)]) -> Recognizer {
        let mut r = Recognizer::new(points[0]);
        for w in points.windows(2) {
            for i in 1..=20 {
                let at = |a: i32, b: i32| a + (b - a) * i / 20;
                r.push((at(w[0].0, w[1].0), at(w[0].1, w[1].1)));
            }
        }
        r
    }

    #[test]
    fn straight_and_bent_paths() {
        use Dir::*;
        assert_eq!(draw(&[(0, 0), (200, 10)]).strokes(), Some(&[Right][..]));
        assert_eq!(draw(&[(0, 0), (-8, -200)]).strokes(), Some(&[Up][..]));
        let l = draw(&[(0, 0), (5, 200), (200, 205)]);
        assert_eq!(l.strokes(), Some(&[Down, Right][..]));
        let back = draw(&[(0, 0), (200, 0), (0, 0)]);
        assert_eq!(back.strokes(), Some(&[Right, Left][..]));
    }

    #[test]
    fn jitter_is_a_click_and_scribble_never_matches() {
        assert!(!draw(&[(0, 0), (12, 9), (0, 0)]).moved());
        let mut path = vec![(0, 0)];
        for i in 0..4 {
            path.push((200, i));
            path.push((0, i));
        }
        let r = draw(&path);
        assert!(r.moved() && r.strokes().is_none());
    }
}
