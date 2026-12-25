//! 一个触发器里的动作按顺序增删和移动；“如果”“重复”连同里面的动作算一整块。

use std::collections::BTreeSet;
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
        pause: n.pause,
        folded: n.folded,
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
    (n.pause, n.folded) = (first.pause, first.folded);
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

/// 选中的这些步；选到“如果”“否则”“结束”这类边上的，就把整块包进来。从小到大。
pub fn whole(n: &ActionNode, picked: &BTreeSet<usize>) -> Vec<usize> {
    let mut all: BTreeSet<usize> = picked.range(..=n.extra.len()).copied().collect();
    let blocks = blocks(n).blocks;
    loop {
        let old = all.len();
        for b in &blocks {
            let edge = [Some(b.start), b.other, Some(b.end)];
            if edge.into_iter().flatten().any(|e| all.contains(&e)) {
                all.extend(b.start..=b.end.min(n.extra.len()));
            }
        }
        if all.len() == old {
            return all.into_iter().collect();
        }
    }
}

/// 弹出菜单、屏蔽按键只能当第一步，不能带走也不能去掉。
fn stays(n: &ActionNode, k: usize) -> bool {
    k == 0 && first_is_fixed(n)
}

pub fn copy_steps(n: &ActionNode, picked: &[usize]) -> Vec<ActionStep> {
    let all = unpack(n);
    let can = picked.iter().filter(|k| !stays(n, **k));
    can.filter_map(|k| all.get(*k).cloned()).collect()
}

/// 去掉这几步，返回去掉了多少；一步不剩时留一个空的。
pub fn delete_steps(n: &mut ActionNode, picked: &[usize]) -> usize {
    let all = unpack(n);
    let len = all.len();
    let gone = |k: usize| picked.contains(&k) && !stays(n, k);
    let left: Vec<_> = all.into_iter().enumerate().filter(|(k, _)| !gone(*k)).map(|s| s.1).collect();
    let count = len - left.len();
    pack(n, left);
    count
}

/// 接在第 `k` 步（或整块）后面；唯一的一步还空着时直接换掉它。
/// 返回新步骤的位置，放不下时什么也不做。
pub fn paste_steps(n: &mut ActionNode, k: usize, new: &[ActionStep]) -> Option<Range<usize>> {
    let blank = n.extra.is_empty() && n.kind.is_incomplete() && !first_is_fixed(n);
    let at = if blank { 0 } else { unit(n, k).end };
    let mut v = if blank { Vec::new() } else { unpack(n) };
    if new.is_empty() || v.len() + new.len() > MAX_EXTRA_STEPS + 1 {
        return None;
    }
    v.splice(at..at, new.iter().cloned());
    pack(n, v);
    Some(at..at + new.len())
}

/// 第 `k` 步的断点。
pub fn pause_mut(n: &mut ActionNode, k: usize) -> &mut bool {
    match k.checked_sub(1) {
        Some(i) => &mut n.extra[i].pause,
        None => &mut n.pause,
    }
}

pub fn fold_mut(n: &mut ActionNode, k: usize) -> &mut bool {
    match k.checked_sub(1) {
        Some(i) => &mut n.extra[i].folded,
        None => &mut n.folded,
    }
}

/// 断点能不能设在这一步：“重复”“编组”“否则”“结束”只管走向，不会停在上面。
pub fn can_pause(k: &ActionKind) -> bool {
    !k.is_mark() && !matches!(k, ActionKind::Repeat { .. }) && !k.is_folder()
}

pub fn paused(n: &ActionNode, k: usize) -> bool {
    k.checked_sub(1).map_or(n.pause, |i| n.extra[i].pause) && can_pause(step_kinds(n)[k])
}

/// 第 `k` 步收起了哪些；没有收起时为空。
pub fn hidden(n: &ActionNode, k: usize) -> Range<usize> {
    let on = k.checked_sub(1).map_or(n.folded, |i| n.extra[i].folded);
    match blocks(n).starting(k).filter(|_| on) {
        Some(b) => k + 1..(b.end + 1).min(n.extra.len() + 1),
        None => k + 1..k + 1,
    }
}

/// 列表里看得见的步骤。
pub fn shown(n: &ActionNode) -> Vec<usize> {
    let (mut out, mut k) = (Vec::new(), 0);
    while k <= n.extra.len() {
        out.push(k);
        k = hidden(n, k).end;
    }
    out
}

/// 展开收着第 `k` 步的那些块。
pub fn unfold_to(n: &mut ActionNode, k: usize) {
    for b in blocks(n).blocks {
        if b.start < k && k <= b.end {
            *fold_mut(n, b.start) = false;
        }
    }
}

/// 选中的这些能不能编成一组：要连在一起，也还放得下。
pub fn groupable(n: &ActionNode, picked: &[usize]) -> Option<Range<usize>> {
    let all = whole(n, &picked.iter().copied().collect());
    let part = *all.first()?..all.last()? + 1;
    let fits = n.extra.len() + 2 <= MAX_EXTRA_STEPS;
    (part.len() == all.len() && !stays(n, part.start) && fits).then_some(part)
}

/// 编成一组，返回编组所在的位置。
pub fn group_steps(n: &mut ActionNode, picked: &[usize], name: String) -> Option<usize> {
    let part = groupable(n, picked)?;
    let mut v = unpack(n);
    v.insert(part.end, end());
    let kind = ActionKind::Group { name };
    v.insert(part.start, ActionStep { kind, ..Default::default() });
    pack(n, v);
    Some(part.start)
}

/// 这些步是不是正好一个编组。
pub fn is_group(n: &ActionNode, picked: &[usize]) -> bool {
    let Some(&k) = picked.first() else { return false };
    matches!(step_kinds(n).get(k), Some(ActionKind::Group { .. })) && picked.iter().copied().eq(unit(n, k))
}

/// 取消第 `k` 步的编组，里面的动作留着。
/// 排第一的动作不能停用也不能先等待，遇到这种返回假，什么也不改。
pub fn ungroup(n: &mut ActionNode, k: usize) -> bool {
    let Some(b) = blocks(n).starting(k) else { return false };
    let mut v = unpack(n);
    if k == 0 && v.get(1).is_some_and(|s| b.end > 1 && (s.disabled || s.delay_ms > 0)) {
        return false;
    }
    if b.end < v.len() {
        v.remove(b.end);
    }
    v.remove(k);
    pack(n, v);
    true
}

/// 所有块都收起或展开。
pub fn fold_all(n: &mut ActionNode, on: bool) {
    for b in blocks(n).blocks {
        *fold_mut(n, b.start) = on;
    }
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
    let opener = kind.is_opener();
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
    // 收着的块看不见里面，接在整块后面
    let hidden = hidden(n, k);
    if !hidden.is_empty() {
        return if blocks.depth[k] > 0 { hidden.end } else { n.extra.len() + 1 };
    }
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
        if now.is_opener() && n.extra.len() < MAX_EXTRA_STEPS {
            n.extra.insert(k, end());
        }
        return;
    };
    let mut gone = Vec::new();
    if !now.is_opener() && b.end <= n.extra.len() {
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
    fn several_steps_are_taken_together() {
        let n = node(&[4, 15, 5, 16, 7, 18, 9]);
        let pick = |v: &[usize]| whole(&n, &v.iter().copied().collect());
        // 碰到块的边就要整块，只在里面则不用；不相邻的也行
        assert_eq!(pick(&[6]), [6]);
        assert_eq!(pick(&[0, 2, 6, 40]), [0, 2, 6]);
        assert_eq!(pick(&[0, 1]), [0, 1, 2, 3, 4, 5]);
        assert_eq!(pick(&[5, 6]), [1, 2, 3, 4, 5, 6]);
        assert_eq!(copy_steps(&n, &[0, 6]).len(), 2);
        let two = copy_steps(&n, &pick(&[0, 1]));
        let mut m = n.clone();
        assert_eq!((delete_steps(&mut m, &pick(&[1])), list(&m)), (5, vec![4, 9]));
        assert_eq!(paste_steps(&mut m, 0, &two), Some(1..7));
        assert_eq!(list(&m), [4, 4, 15, 5, 16, 7, 18, 9]);
        // 整块后面，不是插进块里
        assert_eq!(paste_steps(&mut m, 2, &two[..1]), Some(7..8));
        // 空的触发器直接换掉那一步
        let mut empty = node(&[4]);
        assert_eq!(paste_steps(&mut empty, 0, &two), Some(0..6));
        assert_eq!(list(&empty), [4, 15, 5, 16, 7, 18]);
        // 弹出菜单只能当第一步
        let mut menu = node(&[2, 4]);
        assert_eq!(copy_steps(&menu, &[0, 1]).len(), 1);
        assert_eq!((delete_steps(&mut menu, &[0, 1]), list(&menu)), (1, vec![2]));
        let many = vec![two[0].clone(); MAX_EXTRA_STEPS + 2];
        assert_eq!(paste_steps(&mut menu, 0, &many), None);
    }

    #[test]
    fn groups_need_neighbours_and_keep_blocks_whole() {
        let kinds = |n: &ActionNode| step_kinds(n).iter().map(|k| k.type_index()).collect::<Vec<_>>();
        let mut n = node(&[4, 15, 5, 18, 7]);
        assert_eq!(groupable(&n, &[0, 4]), None, "不连着的不能编");
        assert_eq!(groupable(&n, &[0, 1]), Some(0..4), "“如果”整块进来");
        assert_eq!(group_steps(&mut n, &[0, 1], "甲".into()), Some(0));
        assert_eq!(kinds(&n), [26, 4, 15, 5, 18, 18, 7]);
        assert!(is_group(&n, &[0, 1, 2, 3, 4, 5]) && !is_group(&n, &[0, 1]));
        // 收着时新动作接在外面
        *fold_mut(&mut n, 0) = true;
        assert_eq!(place_after(&n, 0), 7);
        n.extra[0].delay_ms = 5;
        assert!(!ungroup(&mut n, 0), "会丢掉等待时间");
        n.extra[0].delay_ms = 0;
        assert!(ungroup(&mut n, 0));
        assert_eq!(kinds(&n), [4, 15, 5, 18, 7]);
        // 菜单只能排第一，不能编进去
        let menu = node(&[0, 4]);
        assert_eq!((groupable(&menu, &[0, 1]), groupable(&menu, &[1])), (None, Some(1..2)));
    }

    #[test]
    fn folded_blocks_hide_their_steps() {
        // 如果[重复[5] 7] 9
        let mut n = node(&[15, 17, 5, 18, 7, 18, 9]);
        assert_eq!(shown(&n), [0, 1, 2, 3, 4, 5, 6]);
        *fold_mut(&mut n, 1) = true;
        assert_eq!((shown(&n), hidden(&n, 1)), (vec![0, 1, 4, 5, 6], 2..4));
        *fold_mut(&mut n, 0) = true;
        assert_eq!(shown(&n), [0, 6]);
        // 收着的块移动后还是收着的，断点也跟着走
        *pause_mut(&mut n, 2) = true;
        assert_eq!(move_step(&mut n, 0, 7), Some(1));
        assert_eq!((shown(&n), paused(&n, 3)), (vec![0, 1], true));
        // 要看里面的第 3 步，两层都打开
        unfold_to(&mut n, 3);
        assert_eq!(shown(&n).len(), 7);
        *pause_mut(&mut n, 2) = true;
        assert!(!paused(&n, 2), "“重复”上不会停");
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
