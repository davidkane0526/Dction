//! 一个触发器里的动作按顺序增删和移动；“如果”“重复”连同里面的动作算一整块。

use std::ops::Range;

use crate::flow::{Block, Blocks};
use crate::model::{ActionKind, ActionNode, ActionStep, MAX_EXTRA_STEPS};

pub fn step_kinds(n: &ActionNode) -> Vec<&ActionKind> {
    std::iter::once(&n.kind)
        .chain(n.extra.iter().map(|s| &s.kind))
        .collect()
}

pub fn blocks(n: &ActionNode) -> Blocks {
    Blocks::new(&step_kinds(n))
}

fn is_opener(k: &ActionKind) -> bool {
    matches!(k, ActionKind::If { .. } | ActionKind::Repeat { .. })
}

/// 菜单带着子项、屏蔽按键只对触发键有意义，这两种只能排在最前。
pub fn first_is_fixed(n: &ActionNode) -> bool {
    n.kind.is_folder() || matches!(n.kind, ActionKind::KeyBlocking { .. })
}

/// 移动第 `k` 步时一起走的范围。
pub fn unit(n: &ActionNode, k: usize) -> Range<usize> {
    let len = n.extra.len() + 1;
    match blocks(n).starting(k) {
        Some(b) => k..(b.end + 1).min(len),
        None => k..(k + 1).min(len),
    }
}

fn unpack(n: &ActionNode) -> Vec<ActionStep> {
    let main = ActionStep {
        kind: n.kind.clone(),
        ..Default::default()
    };
    std::iter::once(main).chain(n.extra.iter().cloned()).collect()
}

fn pack(n: &mut ActionNode, mut v: Vec<ActionStep>) {
    let first = if v.is_empty() {
        ActionStep {
            kind: ActionKind::default_for_index(1),
            ..Default::default()
        }
    } else {
        v.remove(0)
    };
    n.kind = first.kind;
    n.extra = v;
}

/// 把第 `k` 步（或整块）移到第 `gap` 条缝，第 0 条缝在最前。
/// 原地不动、会拆散“如果”和“结束”时返回空；否则返回新顺序和它现在的位置。
fn moved(n: &ActionNode, k: usize, gap: usize) -> Option<(Vec<ActionStep>, usize)> {
    let part = unit(n, k);
    if (part.start..=part.end).contains(&gap) || gap > n.extra.len() + 1 {
        return None;
    }
    if first_is_fixed(n) && (gap == 0 || part.start == 0) {
        return None;
    }
    let mut v = unpack(n);
    let taken: Vec<_> = v.drain(part.clone()).collect();
    let at = if gap > part.start { gap - taken.len() } else { gap };
    v.splice(at..at, taken);
    let kinds: Vec<_> = v.iter().map(|s| &s.kind).collect();
    let ok = Blocks::new(&kinds).loose <= blocks(n).loose
        && !ActionKind::needs_opening(kinds[0].type_index());
    ok.then_some((v, at))
}

pub fn can_move(n: &ActionNode, k: usize, gap: usize) -> bool {
    moved(n, k, gap).is_some()
}

pub fn move_step(n: &mut ActionNode, k: usize, gap: usize) -> Option<usize> {
    let (v, at) = moved(n, k, gap)?;
    pack(n, v);
    Some(at)
}

/// 上移或下移一格该去哪条缝。
pub fn neighbor(n: &ActionNode, k: usize, up: bool) -> Option<usize> {
    let part = unit(n, k);
    if up {
        (0..part.start).rev().find(|g| can_move(n, k, *g))
    } else {
        (part.end + 1..=n.extra.len() + 1).find(|g| can_move(n, k, *g))
    }
}

/// 删除第 `k` 步会去掉哪些：“如果”“重复”是整块，“否则”连同它那一半。
/// 配着对的“结束”不能单独删。
pub fn removal(n: &ActionNode, k: usize) -> Option<Range<usize>> {
    let all = blocks(n);
    if k == 0 && n.kind.is_folder() || all.blocks.iter().any(|b| b.end == k) {
        return None;
    }
    if let Some(b) = all.blocks.iter().find(|b| b.other == Some(k)) {
        return Some(k..b.end);
    }
    let part = unit(n, k);
    // 只有一个动作时没得删，换类型就行
    (!n.extra.is_empty()).then_some(part)
}

/// 返回去掉了几步。
pub fn delete_step(n: &mut ActionNode, k: usize) -> usize {
    let Some(part) = removal(n, k) else { return 0 };
    let mut v = unpack(n);
    v.drain(part.clone());
    pack(n, v);
    part.len()
}

fn end() -> ActionStep {
    ActionStep {
        kind: ActionKind::End,
        ..Default::default()
    }
}

/// 把新动作放在第 `at` 步；“如果”和“重复”连同“结束”一起加。
pub fn insert_step(n: &mut ActionNode, at: usize, kind: ActionKind) {
    let at = at.clamp(1, n.extra.len() + 1) - 1;
    let opener = is_opener(&kind);
    n.extra.insert(
        at,
        ActionStep {
            kind,
            ..Default::default()
        },
    );
    if opener && n.extra.len() < MAX_EXTRA_STEPS {
        n.extra.insert(at + 1, end());
    }
}

/// 新加的动作放在哪：选中的在“如果”或“重复”里面，就接在它后面，否则放到最后。
pub fn place_after(n: &ActionNode, k: usize) -> usize {
    let blocks = blocks(n);
    let k = k.min(n.extra.len());
    if blocks.starting(k).is_some() || blocks.depth[k] > 0 || blocks.is_else(k) {
        k + 1
    } else {
        n.extra.len() + 1
    }
}

/// 第 `at` 步的位置能不能放“否则”：外面最近的一块是还没有“否则”的“如果”。
pub fn else_fits(n: &ActionNode, at: usize) -> bool {
    let all = blocks(n);
    let around = |b: &&Block| b.start < at && at <= b.end;
    let inner = all.blocks.iter().filter(around).max_by_key(|b| b.start);
    inner.is_some_and(|b| {
        b.other.is_none() && matches!(step_kinds(n)[b.start], ActionKind::If { .. })
    })
}

/// 第 `k` 步换过类型，`old` 是它原来开头的那一块：补上或去掉配对的“否则”“结束”，里面的动作留着。
pub fn after_retype(n: &mut ActionNode, k: usize, old: Option<Block>) {
    let now = step_kinds(n)[k].clone();
    let Some(b) = old else {
        if is_opener(&now) && n.extra.len() < MAX_EXTRA_STEPS {
            n.extra.insert(k, end());
        }
        return;
    };
    let mut gone = Vec::new();
    if !is_opener(&now) && b.end <= n.extra.len() {
        gone.push(b.end);
    }
    if !matches!(now, ActionKind::If { .. }) {
        gone.extend(b.other);
    }
    // 从后往前删，前面的位置才不会变
    for i in gone {
        n.extra.remove(i - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kinds: &[usize]) -> ActionNode {
        let mut n = ActionNode::default();
        let step = |i: &usize| ActionStep {
            kind: ActionKind::default_for_index(*i),
            ..Default::default()
        };
        pack(&mut n, kinds.iter().map(step).collect());
        n
    }
    fn list(n: &ActionNode) -> Vec<usize> {
        step_kinds(n).iter().map(|k| k.type_index()).collect()
    }

    #[test]
    fn blocks_move_as_a_whole() {
        // 4、如果[5 否则 7]、9
        let mut n = node(&[4, 15, 5, 16, 7, 18, 9]);
        assert_eq!(move_step(&mut n, 1, 7), Some(2));
        assert_eq!(list(&n), [4, 9, 15, 5, 16, 7, 18]);
        assert_eq!(move_step(&mut n, 2, 0), Some(0));
        assert_eq!(list(&n), [15, 5, 16, 7, 18, 4, 9]);
        // 单步可以进到里面，整块不能放进自己
        assert_eq!(move_step(&mut n, 6, 1), Some(1));
        assert_eq!(list(&n), [15, 9, 5, 16, 7, 18, 4]);
        assert!((0..=6).all(|g| !can_move(&n, 0, g)));
    }

    #[test]
    fn markers_never_come_apart() {
        let n = node(&[4, 15, 5, 16, 7, 18, 9]);
        // “结束”不能越过“否则”，“否则”不能到“如果”之前或“结束”之后
        assert!(!can_move(&n, 5, 3) && !can_move(&n, 5, 0));
        assert!(!can_move(&n, 3, 1) && !can_move(&n, 3, 7));
        // 往下放一格，把后面的动作包进来
        assert!(can_move(&n, 5, 7));
        let full = node(&[2, 4]);
        assert!(!can_move(&full, 1, 0) && !can_move(&full, 0, 2));
    }

    #[test]
    fn arrows_step_in_and_out_of_blocks() {
        let mut n = node(&[15, 5, 18, 9]);
        let up = neighbor(&n, 3, true).unwrap();
        assert_eq!(move_step(&mut n, 3, up), Some(2));
        assert_eq!(list(&n), [15, 5, 9, 18]);
        let down = neighbor(&n, 2, false).unwrap();
        assert_eq!(move_step(&mut n, 2, down), Some(3));
        assert_eq!(list(&n), [15, 5, 18, 9]);
        assert_eq!(neighbor(&n, 0, true), None);
        let down = neighbor(&n, 0, false).unwrap();
        assert_eq!(move_step(&mut n, 0, down), Some(1));
        assert_eq!(list(&n), [9, 15, 5, 18]);
    }

    #[test]
    fn deleting_takes_the_whole_block() {
        let src = node(&[4, 15, 5, 16, 7, 18, 9]);
        let del = |k| {
            let mut n = src.clone();
            (delete_step(&mut n, k), list(&n))
        };
        assert_eq!(del(1), (5, vec![4, 9]));
        assert_eq!(del(3), (2, vec![4, 15, 5, 18, 9]));
        assert_eq!(del(5).0, 0);
        assert_eq!(del(0), (1, vec![15, 5, 16, 7, 18, 9]));
        let mut n = node(&[15, 5, 18]);
        assert_eq!(delete_step(&mut n, 0), 3);
        assert_eq!(list(&n), [1]);
    }

    #[test]
    fn changing_the_type_keeps_the_steps_inside() {
        let retype = |from: &[usize], k: usize, to: usize| {
            let mut n = node(from);
            let old = blocks(&n).starting(k);
            let mut v = unpack(&n);
            v[k].kind = ActionKind::default_for_index(to);
            pack(&mut n, v);
            after_retype(&mut n, k, old);
            list(&n)
        };
        let src = [4, 15, 5, 16, 7, 18, 9];
        assert_eq!(retype(&src, 1, 17), [4, 17, 5, 7, 18, 9]);
        assert_eq!(retype(&src, 1, 6), [4, 6, 5, 7, 9]);
        assert_eq!(retype(&src, 0, 15), [15, 18, 15, 5, 16, 7, 18, 9]);
        assert_eq!(retype(&src, 6, 15), [4, 15, 5, 16, 7, 18, 15, 18]);
    }

    #[test]
    fn else_goes_only_into_an_open_if() {
        let n = node(&[4, 15, 5, 18, 17, 7, 18]);
        assert!(else_fits(&n, 2) && else_fits(&n, 3));
        assert!(!else_fits(&n, 1) && !else_fits(&n, 4) && !else_fits(&n, 5));
        assert!(!else_fits(&node(&[15, 16, 5, 18]), 3));
    }
}
