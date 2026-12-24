//! 动作树的查找、移动、搜索与展开：与界面实现无关，两套界面共用。

use crate::model::{ActionKind, ActionNode, AppConfig, ExceptionScope};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPos {
    Before,
    After,
    Into,
}

pub struct SearchCache {
    pub query: String,
    pub config_version: u64,
    pub visible: HashSet<u64>,
    pub matched: HashSet<u64>,
}

impl SearchCache {
    /// 按名称、触发键与类型名查找；匹配项的祖先一并可见。`query` 须已去空白并转小写。
    pub fn build(cfg: &AppConfig, query: String, config_version: u64) -> Self {
        let user_mod_names = cfg.user_mod_names();
        let mut matched = HashSet::new();
        let mut visible = HashSet::new();
        // 迭代 DFS 记录路径，深层匹配自动展开祖先路径
        let mut stack: Vec<(&ActionNode, Vec<u64>)> = cfg
            .active_profile()
            .items
            .iter()
            .map(|n| (n, Vec::new()))
            .collect();
        while let Some((node, path)) = stack.pop() {
            let trig = node.trigger.display_summary(&user_mod_names).to_lowercase();
            let hit = node.name.to_lowercase().contains(&query)
                || trig.contains(&query)
                || (node.trigger.special.iter())
                    .any(|s| s.summary(false).to_lowercase().contains(&query))
                || ActionKind::type_name_by_index(node.kind.type_index(), true)
                    .to_lowercase()
                    .contains(&query)
                || ActionKind::type_name_by_index(node.kind.type_index(), false)
                    .to_lowercase()
                    .contains(&query);
            if hit {
                matched.insert(node.id);
                visible.insert(node.id);
                for ancestor in &path {
                    visible.insert(*ancestor);
                }
            }
            let mut child_path = path;
            child_path.push(node.id);
            for child in &node.children {
                stack.push((child, child_path.clone()));
            }
        }
        Self {
            query,
            config_version,
            visible,
            matched,
        }
    }
}

/// 迭代展平可见行；搜索时仅显示匹配+祖先路径并自动展开。
pub fn flatten_visible<'a>(
    items: &'a [ActionNode],
    search: Option<&SearchCache>,
) -> Vec<(&'a ActionNode, usize)> {
    const MAX_DEPTH: usize = 64;
    let mut rows = Vec::new();
    let mut stack: Vec<(&ActionNode, usize)> = items.iter().rev().map(|n| (n, 0)).collect();
    while let Some((node, depth)) = stack.pop() {
        if let Some(cache) = search {
            if !cache.visible.contains(&node.id) {
                continue;
            }
        }
        rows.push((node, depth));
        let expanded = if search.is_some() {
            true
        } else {
            node.expanded
        };
        if node.kind.is_folder() && expanded && depth < MAX_DEPTH {
            for child in node.children.iter().rev() {
                stack.push((child, depth + 1));
            }
        }
    }
    rows
}

// ================================================================ 树工具（深度受限递归）

pub const MAX_TREE_DEPTH: usize = 256;

pub fn find_node(nodes: &[ActionNode], id: u64) -> Option<&ActionNode> {
    let mut stack: Vec<&ActionNode> = nodes.iter().collect();
    while let Some(n) = stack.pop() {
        if n.id == id {
            return Some(n);
        }
        stack.extend(n.children.iter());
    }
    None
}

pub fn node_has_parent(nodes: &[ActionNode], id: u64) -> bool {
    let mut stack: Vec<(&ActionNode, bool)> = nodes.iter().map(|n| (n, false)).collect();
    while let Some((n, has_parent)) = stack.pop() {
        if n.id == id {
            return has_parent;
        }
        stack.extend(n.children.iter().map(|c| (c, true)));
    }
    false
}

pub fn count_descendants(node: &ActionNode) -> usize {
    let mut count = 0;
    let mut stack: Vec<&ActionNode> = node.children.iter().collect();
    while let Some(n) = stack.pop() {
        count += 1;
        stack.extend(n.children.iter());
    }
    count
}

pub fn is_descendant(nodes: &[ActionNode], ancestor_id: u64, id: u64) -> bool {
    let Some(ancestor) = find_node(nodes, ancestor_id) else {
        return false;
    };
    find_node(&ancestor.children, id).is_some()
}

pub fn count_exception_refs(cfg: &AppConfig, exception_id: u64) -> usize {
    let mut count = 0;
    for profile in &cfg.profiles {
        let mut stack: Vec<&ActionNode> = profile.items.iter().collect();
        while let Some(n) = stack.pop() {
            if n.condition.scope == ExceptionScope::Exception(exception_id) {
                count += 1;
            }
            stack.extend(n.children.iter());
        }
    }
    count
}

pub fn reset_exception_refs(cfg: &mut AppConfig, exception_id: u64) {
    fn walk(nodes: &mut [ActionNode], exception_id: u64, depth: usize) {
        if depth > MAX_TREE_DEPTH {
            return;
        }
        for n in nodes.iter_mut() {
            if n.condition.scope == ExceptionScope::Exception(exception_id) {
                n.condition.scope = ExceptionScope::Everywhere;
            }
            walk(&mut n.children, exception_id, depth + 1);
        }
    }
    for profile in cfg.profiles.iter_mut() {
        walk(&mut profile.items, exception_id, 0);
    }
}

pub fn find_node_mut(nodes: &mut [ActionNode], id: u64) -> Option<&mut ActionNode> {
    fn walk<'a>(nodes: &'a mut [ActionNode], id: u64, depth: usize) -> Option<&'a mut ActionNode> {
        if depth > MAX_TREE_DEPTH {
            return None;
        }
        for n in nodes.iter_mut() {
            if n.id == id {
                return Some(n);
            }
            if let Some(found) = walk(&mut n.children, id, depth + 1) {
                return Some(found);
            }
        }
        None
    }
    walk(nodes, id, 0)
}

/// 替换节点；文件夹改普通动作时子项移到上一级（紧跟该节点之后），不删除。
pub fn replace_node(nodes: &mut Vec<ActionNode>, updated: ActionNode) -> bool {
    fn walk(nodes: &mut Vec<ActionNode>, updated: &ActionNode, depth: usize) -> bool {
        if depth > MAX_TREE_DEPTH {
            return false;
        }
        for i in 0..nodes.len() {
            if nodes[i].id == updated.id {
                let old_children = std::mem::take(&mut nodes[i].children);
                let was_folder = nodes[i].kind.is_folder();
                nodes[i] = updated.clone();
                if nodes[i].kind.is_folder() {
                    if nodes[i].children.is_empty() {
                        nodes[i].children = old_children;
                    }
                } else if was_folder && !old_children.is_empty() {
                    // 子项移到上一级，自己身上不再留一份
                    nodes[i].children.clear();
                    let mut tail: Vec<ActionNode> = nodes.drain(i + 1..).collect();
                    nodes.extend(old_children);
                    nodes.append(&mut tail);
                }
                return true;
            }
            if walk(&mut nodes[i].children, updated, depth + 1) {
                return true;
            }
        }
        false
    }
    walk(nodes, &updated, 0)
}

pub fn insert_child_node(nodes: &mut [ActionNode], parent_id: u64, child: ActionNode) -> bool {
    if let Some(parent) = find_node_mut(nodes, parent_id) {
        if parent.kind.is_folder() {
            parent.expanded = true;
            parent.children.push(child);
            return true;
        }
    }
    false
}

pub fn remove_node(nodes: &mut Vec<ActionNode>, id: u64) -> Option<ActionNode> {
    fn walk(nodes: &mut Vec<ActionNode>, id: u64, depth: usize) -> Option<ActionNode> {
        if depth > MAX_TREE_DEPTH {
            return None;
        }
        if let Some(pos) = nodes.iter().position(|n| n.id == id) {
            return Some(nodes.remove(pos));
        }
        for n in nodes.iter_mut() {
            if let Some(removed) = walk(&mut n.children, id, depth + 1) {
                return Some(removed);
            }
        }
        None
    }
    walk(nodes, id, 0)
}

pub fn move_node(nodes: &mut Vec<ActionNode>, id: u64, delta: i32) -> bool {
    fn walk(nodes: &mut Vec<ActionNode>, id: u64, delta: i32, depth: usize) -> bool {
        if depth > MAX_TREE_DEPTH {
            return false;
        }
        if let Some(pos) = nodes.iter().position(|n| n.id == id) {
            let new_pos =
                (pos as i32 + delta).clamp(0, nodes.len().saturating_sub(1) as i32) as usize;
            if new_pos != pos {
                nodes.swap(pos, new_pos);
                return true;
            }
            return false;
        }
        for n in nodes.iter_mut() {
            if walk(&mut n.children, id, delta, depth + 1) {
                return true;
            }
        }
        false
    }
    walk(nodes, id, delta, 0)
}

/// 拖拽移动：把 src 移到 target 前/后/内部（文件夹）。
pub fn move_node_to(
    nodes: &mut Vec<ActionNode>,
    src_id: u64,
    target_id: u64,
    pos: DropPos,
) -> bool {
    let Some(node) = remove_node(nodes, src_id) else {
        return false;
    };
    fn insert_relative(
        nodes: &mut Vec<ActionNode>,
        target_id: u64,
        pos: DropPos,
        node: &mut Option<ActionNode>,
        depth: usize,
    ) -> bool {
        if depth > MAX_TREE_DEPTH {
            return false;
        }
        for i in 0..nodes.len() {
            if nodes[i].id == target_id {
                match pos {
                    DropPos::Before => {
                        nodes.insert(i, node.take().unwrap());
                    }
                    DropPos::After => {
                        nodes.insert(i + 1, node.take().unwrap());
                    }
                    DropPos::Into => {
                        if nodes[i].kind.is_folder() {
                            nodes[i].expanded = true;
                            nodes[i].children.push(node.take().unwrap());
                        } else {
                            nodes.insert(i + 1, node.take().unwrap());
                        }
                    }
                }
                return true;
            }
            if insert_relative(&mut nodes[i].children, target_id, pos, node, depth + 1) {
                return true;
            }
        }
        false
    }
    let mut slot = Some(node);
    if insert_relative(nodes, target_id, pos, &mut slot, 0) {
        true
    } else {
        // 目标消失时放回根级末尾，绝不丢失节点
        if let Some(node) = slot.take() {
            nodes.push(node);
        }
        false
    }
}

pub fn reassign_ids(nodes: &mut [ActionNode], cfg: &mut AppConfig) {
    for n in nodes.iter_mut() {
        reassign_single_and_children(n, cfg);
    }
}

pub fn reassign_single_and_children(node: &mut ActionNode, cfg: &mut AppConfig) {
    // 迭代重分配 id，防深层树递归溢出
    let mut stack: Vec<&mut ActionNode> = vec![node];
    while let Some(n) = stack.pop() {
        n.id = cfg.alloc_id();
        for c in n.children.iter_mut() {
            stack.push(c);
        }
    }
}

// ================================================================ 弹出菜单

pub fn first_enabled(items: &[ActionNode]) -> Option<u64> {
    items
        .iter()
        .find(|n| n.enabled && !n.kind.is_separator())
        .map(|n| n.id)
}

/// 展平可见菜单行（迭代，深度上限防栈溢出）：(节点引用, 深度, 父 id)
pub fn flatten_menu<'a>(
    items: &'a [ActionNode],
    expanded: &HashSet<u64>,
) -> Vec<(&'a ActionNode, usize, Option<u64>)> {
    const MAX_DEPTH: usize = 24;
    let mut rows = Vec::new();
    let mut stack: Vec<(&ActionNode, usize, Option<u64>)> =
        items.iter().rev().map(|n| (n, 0, None)).collect();
    while let Some((node, depth, parent)) = stack.pop() {
        rows.push((node, depth, parent));
        if node.kind.is_folder() && expanded.contains(&node.id) && depth < MAX_DEPTH {
            for child in node.children.iter().rev() {
                stack.push((child, depth + 1, Some(node.id)));
            }
        }
    }
    rows
}

pub fn clean_menu_name(name: &str) -> String {
    name.replace("&&", "\u{1}")
        .replace('&', "")
        .replace('\u{1}', "&")
}

pub fn extract_mnemonic(name: &str) -> Option<char> {
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                continue;
            }
            if let Some(next) = chars.next() {
                return Some(next.to_ascii_lowercase());
            }
        }
    }
    None
}

/// 把菜单左上角（逻辑点）钳制进工作区（逻辑点 (left, top, right, bottom)），
/// 四边留 margin；菜单比工作区还大时贴齐工作区左/上边。
pub fn clamp_menu_pos(
    pos: (f32, f32),
    size: (f32, f32),
    work: (f32, f32, f32, f32),
    margin: f32,
) -> (f32, f32) {
    let max_x = (work.2 - size.0 - margin).max(work.0 + margin);
    let max_y = (work.3 - size.1 - margin).max(work.1 + margin);
    (
        pos.0.clamp(work.0 + margin, max_x),
        pos.1.clamp(work.1 + margin, max_y),
    )
}
