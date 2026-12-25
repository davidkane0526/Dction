//! 变量、条件，以及一串动作里“如果 / 否则 / 重复 / 结束”的配对。只有逻辑，不碰系统。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::model::{ActionKind, CmpOp, Param, Subject, Test, UiLanguage, UiTarget, VarOp};

const MAX_VARS: usize = 1_000;
const MAX_VALUE_CHARS: usize = 64 * 1024;

// ---------------------------------------------------------------- 语言

/// 失败原因会显示给用户看，跟着界面语言走。
static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn speak(l: UiLanguage) {
    ENGLISH.store(l == UiLanguage::English, Ordering::Relaxed);
}

pub fn say(cn: &str, en: &str) -> String {
    if ENGLISH.load(Ordering::Relaxed) { en } else { cn }.to_owned()
}

// ---------------------------------------------------------------- 变量

/// 变量只在运行期间保留，退出 Dction 后清空。
static VARS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

fn vars() -> MutexGuard<'static, BTreeMap<String, String>> {
    VARS.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn valid_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.chars().count() <= 64
        && !name.contains(|c: char| c.is_control() || matches!(c, '{' | '}' | '='))
}

/// 参数页里填好的值，跟着配置走。
static PARAMS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

pub fn set_params(all: &[Param]) {
    let new = all.iter().map(|p| (p.name.clone(), p.value.clone())).collect();
    *PARAMS.lock().unwrap_or_else(|p| p.into_inner()) = new;
}

/// 没设过的变量用同名参数的值，再没有就是空的。
pub fn var(name: &str) -> String {
    let name = name.trim();
    if let Some(v) = vars().get(name) {
        return v.clone();
    }
    let params = PARAMS.lock().unwrap_or_else(|p| p.into_inner());
    params.get(name).cloned().unwrap_or_default()
}

/// 名字不合规或变量太多时不写，返回假。
pub fn set_var(name: &str, value: &str) -> bool {
    if !valid_name(name) {
        return false;
    }
    let name = name.trim();
    let mut all = vars();
    if value.is_empty() {
        all.remove(name);
        return true;
    }
    if all.len() >= MAX_VARS && !all.contains_key(name) {
        return false;
    }
    all.insert(
        name.to_owned(),
        value.chars().take(MAX_VALUE_CHARS).collect(),
    );
    true
}

/// 变量和参数，同名的以变量为准。
pub fn all_vars() -> Vec<(String, String)> {
    let mut all = PARAMS.lock().unwrap_or_else(|p| p.into_inner()).clone();
    all.extend(set_vars());
    all.into_iter().collect()
}

/// 运行中赋过值的变量。
pub fn set_vars() -> Vec<(String, String)> {
    vars().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

fn number(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// 货币的写法；`¥` 既是日元也是人民币。
const MONEY: [(&str, &str); 28] = [
    ("jpy", "円"), ("日元", "円"), ("日圆", "円"), ("円", "円"),
    ("cny", "元"), ("rmb", "元"), ("人民币", "元"), ("元", "元"),
    ("¥", "¥"), ("￥", "¥"),
    ("us$", "$"), ("usd", "$"), ("美元", "$"),
    ("hk$", "hk$"), ("hkd", "hk$"), ("港币", "hk$"),
    ("s$", "s$"), ("sgd", "s$"), ("nt$", "nt$"), ("twd", "nt$"),
    ("$", "$"),
    ("€", "€"), ("eur", "€"), ("欧元", "€"),
    ("£", "£"), ("gbp", "£"),
    ("₩", "₩"), ("krw", "₩"),
];

/// 认出 `¥10,000`、`10,000円`、全角数字这样的金额，连同货币。
/// 除了一种货币和一个写法规矩的数，还有别的字就不认。
fn amount(s: &str) -> Option<(f64, &'static str)> {
    if let Some(v) = number(s) {
        return Some((v, ""));
    }
    let plain: String = s
        .chars()
        .map(|c| match c {
            '！'..='～' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' | '\u{A0}' => ' ',
            '−' => '-',
            c => c,
        })
        .collect::<String>()
        .to_lowercase();
    let mut rest = plain.trim();
    // 负号写在货币前面，如 -$5
    let mut sign = 1.0;
    if let Some(cut) = rest.strip_prefix('-') {
        (sign, rest) = (-1.0, cut.trim_start());
    }
    let mut unit = "";
    for _ in 0..2 {
        for (mark, u) in MONEY {
            let cut = rest.strip_prefix(mark).or_else(|| rest.strip_suffix(mark));
            if let Some(cut) = cut {
                if !unit.is_empty() && !same_money(unit, u) {
                    return None;
                }
                if unit.is_empty() || unit == "¥" {
                    unit = u;
                }
                rest = cut.trim();
                break;
            }
        }
    }
    let digits = match rest.strip_prefix('-') {
        Some(d) if sign > 0.0 => {
            sign = -1.0;
            d.trim_start()
        }
        _ => rest,
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    // 千分位要三位一组，`1,5` 说不清是一点五还是十五
    let mut groups = whole.split(',');
    let first = groups.next().unwrap_or("");
    let grouped = whole.contains(',');
    let ok = !first.is_empty()
        && all_digits(first)
        && (!grouped || first.len() <= 3)
        && groups.all(|g| g.len() == 3 && all_digits(g))
        && all_digits(part);
    let v = ok.then(|| number(&format!("{}.{part}0", whole.replace(',', ""))))??;
    Some((sign * v, unit))
}

fn same_money(a: &str, b: &str) -> bool {
    a.is_empty() || b.is_empty() || a == b || matches!((a, b), ("¥", "円" | "元") | ("円" | "元", "¥"))
}

/// 变量经过一次操作后的新值。
pub fn changed(op: VarOp, old: &str, value: &str) -> String {
    match op {
        VarOp::Set => value.to_owned(),
        VarOp::Add => {
            let sum = number(old).unwrap_or(0.0) + number(value).unwrap_or(0.0);
            // 0.1 + 0.2 之类的尾差不留给用户看
            let sum = (sum * 1e9).round() / 1e9;
            format!("{sum}")
        }
        VarOp::Toggle => {
            let on = !matches!(old.trim(), "" | "0");
            if on { "0" } else { "1" }.to_owned()
        }
    }
}

// ---------------------------------------------------------------- 条件

/// 程序名的比较：不分大小写，路径和 .exe 可写可不写。
pub fn same_app(a: &str, b: &str) -> bool {
    let stem = |s: &str| {
        let s = s.trim().trim_matches('"').to_lowercase();
        let s = s.rsplit(['\\', '/']).next().unwrap_or("").to_owned();
        s.strip_suffix(".exe").map(str::to_owned).unwrap_or(s)
    };
    let a = stem(a);
    !a.is_empty() && a == stem(b)
}

/// `22:00-7:00` 这样的时段，换成从零点起的分钟数。
pub fn parse_span(s: &str) -> Option<(u32, u32)> {
    let at = |s: &str| {
        let (h, m) = s.trim().split_once([':', '：'])?;
        let (h, m) = (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?);
        (h < 24 && m < 60 || (h, m) == (24, 0)).then_some(h * 60 + m)
    };
    let (a, b) = s.split_once(['-', '~', '～', '—'])?;
    Some((at(a)?, at(b)?))
}

/// 时段含开头、不含结尾，可以跨过零点。
pub fn in_span(now: u32, (from, to): (u32, u32)) -> bool {
    if from <= to {
        (from..to).contains(&now)
    } else {
        now >= from || now < to
    }
}

fn compare(op: CmpOp, a: &str, b: &str) -> bool {
    if op == CmpOp::Contains {
        return a.to_lowercase().contains(&b.to_lowercase());
    }
    let order = match (amount(a), amount(b)) {
        // 货币不同就没法比
        (Some((x, m)), Some((y, n))) => x.partial_cmp(&y).filter(|_| same_money(m, n)),
        // 一边是数、一边不是，谈不上大小；没设过的变量当作 0
        (Some(_), None) | (None, Some(_)) if matches!(op, CmpOp::Gt | CmpOp::Lt) => {
            let zero = |s: &str| if s.trim().is_empty() { Some(0.0) } else { amount(s).map(|v| v.0) };
            zero(a).zip(zero(b)).and_then(|(x, y)| x.partial_cmp(&y))
        }
        _ => Some(a.trim().to_lowercase().cmp(&b.trim().to_lowercase())),
    };
    match op {
        CmpOp::Eq => order == Some(std::cmp::Ordering::Equal),
        CmpOp::Ne => order != Some(std::cmp::Ordering::Equal),
        CmpOp::Gt => order == Some(std::cmp::Ordering::Greater),
        CmpOp::Lt => order == Some(std::cmp::Ordering::Less),
        CmpOp::Contains => false,
    }
}

/// 判断条件要向系统打听的事。
pub trait World {
    /// 前台程序的路径。
    fn app(&self) -> String;
    fn title(&self) -> String;
    fn clipboard(&self) -> String;
    fn running(&self) -> Vec<String>;
    fn exists(&self, path: &str) -> bool;
    /// 从零点起的分钟数。
    fn minute(&self) -> u32;
    /// 标题含这段文字、或属于这个程序的窗口开着。
    fn window(&self, what: &str) -> bool;
    fn element(&self, t: &UiTarget) -> bool;
    /// 控件上的文字，读不到为空。
    fn text(&self, t: &UiTarget) -> Option<String>;
}

/// `value` 是展开过模板的比较对象。
pub fn holds(t: &Test, value: &str, w: &dyn World) -> bool {
    // 这些条件只有“是”和“不是”
    let yes = |hit: bool| hit != (t.op == CmpOp::Ne);
    match t.subject {
        Subject::Variable => compare(t.op, &var(&t.name), value),
        Subject::Title => compare(t.op, &w.title(), value),
        Subject::Clipboard => compare(t.op, &w.clipboard(), value),
        Subject::App => yes(same_app(&w.app(), value)),
        Subject::Running => yes(w.running().iter().any(|p| same_app(p, value))),
        Subject::File => yes(w.exists(value.trim().trim_matches('"'))),
        Subject::Window => yes(w.window(value)),
        Subject::Element => t.target.as_ref().is_some_and(|e| yes(w.element(e))),
        // 读不到就说不上对不对，“不等于”也不算成立
        Subject::ElementText => (t.target.as_ref())
            .and_then(|e| w.text(e))
            .is_some_and(|s| compare(t.op, s.trim(), value)),
        // 时段写错时不当作成立
        Subject::Time => parse_span(value).is_some_and(|s| yes(in_span(w.minute(), s))),
    }
}

/// 核对没通过时告诉用户现在是什么。剪贴板里可能有要紧的东西，不说。
pub fn found(t: &Test, w: &dyn World) -> Option<String> {
    let s = match t.subject {
        Subject::Variable => var(&t.name),
        Subject::Title => w.title(),
        Subject::ElementText => w.text(t.target.as_ref()?)?,
        _ => return None,
    };
    let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(line.chars().take(60).collect())
}

/// 触发条件里的变量判断，钩子里也能用。
pub fn var_holds(t: &Test) -> bool {
    compare(t.op, &var(&t.name), &t.value)
}

// ---------------------------------------------------------------- 配对

/// 一串动作里的一段：`end` 是配对的“结束”，没写就到末尾。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    pub start: usize,
    pub other: Option<usize>,
    pub end: usize,
}

#[derive(Debug, Default)]
pub struct Blocks {
    pub blocks: Vec<Block>,
    /// 每一步缩进几层。
    pub depth: Vec<usize>,
    /// 没配上对的“如果”“重复”“编组”“否则”“结束”有几个。
    pub loose: usize,
}

impl Blocks {
    pub fn new(kinds: &[&ActionKind]) -> Self {
        let mut out = Self::default();
        let mut open: Vec<usize> = Vec::new();
        for (i, k) in kinds.iter().enumerate() {
            let mut depth = open.len();
            match k {
                k if k.is_opener() => {
                    open.push(out.blocks.len());
                    out.blocks.push(Block {
                        start: i,
                        other: None,
                        end: kinds.len(),
                    });
                }
                ActionKind::Else => {
                    let mut paired = false;
                    if let Some(&b) = open.last() {
                        let b = &mut out.blocks[b];
                        if b.other.is_none() && matches!(kinds[b.start], ActionKind::If { .. }) {
                            b.other = Some(i);
                            depth -= 1;
                            paired = true;
                        }
                    }
                    out.loose += usize::from(!paired);
                }
                ActionKind::End => {
                    if let Some(b) = open.pop() {
                        out.blocks[b].end = i;
                        depth -= 1;
                    } else {
                        out.loose += 1;
                    }
                }
                _ => {}
            }
            out.depth.push(depth);
        }
        out.loose += open.len();
        out
    }

    pub fn starting(&self, i: usize) -> Option<Block> {
        self.blocks.iter().copied().find(|b| b.start == i)
    }
    pub fn is_else(&self, i: usize) -> bool {
        self.split_at(i).is_some()
    }
    fn split_at(&self, i: usize) -> Option<Block> {
        self.blocks.iter().copied().find(|b| b.other == Some(i))
    }
}

/// 第 `i` 个在用户看来是第几步，一共几步；“否则”“结束”和编组不算。
pub fn step_number(kinds: &[&ActionKind], i: usize) -> (usize, usize) {
    let count = |k: &[&ActionKind]| k.iter().filter(|k| !k.is_mark()).count();
    (count(&kinds[..(i + 1).min(kinds.len())]).max(1), count(kinds).max(1))
}

/// 走到哪一步。没有配对的“否则”和“结束”直接跳过。
pub struct Walk<'a> {
    kinds: &'a [&'a ActionKind],
    blocks: Blocks,
    /// 正在重复的段和还要跑几遍。
    loops: Vec<(Block, u32)>,
    at: usize,
}

/// 接下来该做的事。
#[derive(Debug, PartialEq)]
pub enum Next {
    /// 执行第几步，做完再问下一步。
    Run(usize),
    /// 判断第几步的条件，用 `decide` 回答。
    Ask(usize),
    Done,
}

impl<'a> Walk<'a> {
    pub fn new(kinds: &'a [&'a ActionKind]) -> Self {
        Self {
            kinds,
            blocks: Blocks::new(kinds),
            loops: Vec::new(),
            at: 0,
        }
    }

    /// `off` 说明某一步是否停用；停用“如果”或“重复”就整段不执行。
    pub fn next(&mut self, off: impl Fn(usize) -> bool) -> Next {
        loop {
            // 走到正在重复的段尾：再来一遍，或者出来
            if let Some((b, left)) = self.loops.last_mut() {
                if self.at == b.end {
                    if *left > 1 {
                        *left -= 1;
                        self.at = b.start + 1;
                        if self.at == b.end {
                            *left = 1;
                        }
                    } else {
                        self.at = b.end + 1;
                        self.loops.pop();
                    }
                    continue;
                }
            }
            let i = self.at;
            let Some(kind) = self.kinds.get(i) else {
                return Next::Done;
            };
            self.at += 1;
            match kind {
                k if k.is_opener() && off(i) => self.skip(i),
                ActionKind::If { .. } => return Next::Ask(i),
                ActionKind::Repeat { times: 0 } => self.skip(i),
                ActionKind::Repeat { times } => {
                    if let Some(b) = self.blocks.starting(i) {
                        self.loops.push((b, *times));
                    }
                }
                ActionKind::Else => {
                    // 从成立的那一半走过来，跳过另一半
                    if let Some(b) = self.blocks.split_at(i) {
                        self.at = b.end;
                    }
                }
                ActionKind::End | ActionKind::Group { .. } => {}
                _ if off(i) => {}
                _ => return Next::Run(i),
            }
        }
    }

    fn skip(&mut self, start: usize) {
        if let Some(b) = self.blocks.starting(start) {
            self.at = b.end;
        }
    }

    /// 回答 `Ask`。
    pub fn decide(&mut self, i: usize, yes: bool) {
        if !yes {
            if let Some(b) = self.blocks.starting(i) {
                self.at = b.other.map_or(b.end, |o| o + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act() -> ActionKind {
        ActionKind::default_for_index(4)
    }
    fn when() -> ActionKind {
        ActionKind::If {
            test: Test::default(),
        }
    }
    fn times(times: u32) -> ActionKind {
        ActionKind::Repeat { times }
    }

    /// 依次执行到的步骤；`answers` 按次序回答每个条件。
    fn walk(kinds: &[ActionKind], answers: &[bool], off: &[usize]) -> Vec<usize> {
        let refs: Vec<&ActionKind> = kinds.iter().collect();
        let mut w = Walk::new(&refs);
        let mut answers = answers.iter();
        let mut out = Vec::new();
        for _ in 0..1000 {
            match w.next(|i| off.contains(&i)) {
                Next::Run(i) => out.push(i),
                Next::Ask(i) => w.decide(i, *answers.next().unwrap()),
                Next::Done => return out,
            }
        }
        panic!("没有停下来");
    }

    #[test]
    fn branches_take_one_side() {
        use ActionKind::{Else, End};
        let k = [act(), when(), act(), Else, act(), End, act()];
        assert_eq!(walk(&k, &[true], &[]), [0, 2, 6]);
        assert_eq!(walk(&k, &[false], &[]), [0, 4, 6]);
        // 停用“如果”就整段不执行
        assert_eq!(walk(&k, &[], &[1]), [0, 6]);
        assert_eq!(walk(&k, &[true], &[2]), [0, 6]);
    }

    #[test]
    fn missing_or_stray_ends_are_harmless() {
        use ActionKind::{Else, End};
        assert_eq!(walk(&[when(), act(), act()], &[true], &[]), [1, 2]);
        assert_eq!(walk(&[when(), act(), act()], &[false], &[]), [0usize; 0]);
        assert_eq!(walk(&[act(), End, Else, act()], &[], &[]), [0, 3]);
        assert_eq!(walk(&[times(2), act()], &[], &[]), [1, 1]);
        assert_eq!(walk(&[times(900), End, act()], &[], &[]), [2]);
        assert!(walk(&[times(900)], &[], &[]).is_empty());
    }

    #[test]
    fn repeats_nest_with_conditions() {
        use ActionKind::End;
        let k = [
            times(2),
            when(),
            act(),
            End,
            times(2),
            act(),
            End,
            End,
            act(),
        ];
        assert_eq!(walk(&k, &[true, false], &[]), [2, 5, 5, 5, 5, 8]);
        assert_eq!(walk(&[times(0), act(), End, act()], &[], &[]), [3]);
        let refs: Vec<&ActionKind> = k.iter().collect();
        assert_eq!(Blocks::new(&refs).depth, [0, 1, 2, 1, 1, 2, 1, 0, 0]);
    }

    #[test]
    fn variables_compare_as_numbers_when_they_can() {
        assert!(set_var("流程-甲", "10"));
        let t = |op, value: &str| Test {
            name: "流程-甲".into(),
            op,
            value: value.into(),
            ..Default::default()
        };
        assert!(var_holds(&t(CmpOp::Gt, "9")) && var_holds(&t(CmpOp::Eq, "10.0")));
        assert!(var_holds(&t(CmpOp::Ne, "abc")) && var_holds(&t(CmpOp::Contains, "0")));
        assert!(!set_var("a=b", "1") && !set_var(" ", "1"));
        assert_eq!(changed(VarOp::Add, "0.1", "0.2"), "0.3");
        assert_eq!(changed(VarOp::Add, "", "-1"), "-1");
        assert_eq!(changed(VarOp::Toggle, "", ""), "1");
        assert_eq!(changed(VarOp::Toggle, "1", ""), "0");
        set_var("流程-甲", "");
        assert_eq!(var("流程-甲"), "");
    }

    struct Fake;
    impl World for Fake {
        fn app(&self) -> String {
            r"C:\Program Files\Chrome\chrome.exe".into()
        }
        fn title(&self) -> String {
            "收件箱 - Mail".into()
        }
        fn clipboard(&self) -> String {
            "42".into()
        }
        fn running(&self) -> Vec<String> {
            vec!["Code.exe".into()]
        }
        fn exists(&self, path: &str) -> bool {
            path == r"C:\a b.txt"
        }
        fn minute(&self) -> u32 {
            23 * 60
        }
        fn window(&self, what: &str) -> bool {
            what == "另存为"
        }
        fn element(&self, t: &UiTarget) -> bool {
            t.name == "继续"
        }
        fn text(&self, t: &UiTarget) -> Option<String> {
            (t.name == "合计").then(|| " ¥10,000 ".into())
        }
    }

    #[test]
    fn amounts_compare_by_value() {
        let eq = |a, b| compare(CmpOp::Eq, a, b);
        assert!(eq("¥10,000", "10000"));
        assert!(eq("10,000円", "￥１０，０００"));
        assert!(eq("10,000 JPY", "10000円"));
        assert!(eq("US$ 1,234.50", "1234.5"));
        assert!(eq("-$5", "-5"));
        assert!(!eq("¥10,000", "$10,000"), "货币不同");
        assert!(!eq("10円", "10元"), "货币不同");
        assert!(!eq("¥10,000", "1000"));
        assert!(!eq("1,00", "100"), "不像千分位");
        assert!(!eq("合计 10000", "10000"), "有别的字就当文字比");
        assert!(compare(CmpOp::Ne, "¥10,000", "$10,000"));
        assert!(compare(CmpOp::Lt, "¥9,999", "10000"));
        for op in [CmpOp::Lt, CmpOp::Gt] {
            assert!(!compare(op, "加载中", "10000"), "不是数就没有大小");
            assert!(!compare(op, "¥1", "$2"));
        }
        assert!(compare(CmpOp::Lt, "", "3"), "没设过的变量当 0");
    }

    #[test]
    fn unreadable_text_never_passes() {
        let mut t = Test {
            subject: Subject::ElementText,
            target: Some(UiTarget {
                name: "合计".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(holds(&t, "10000", &Fake));
        assert_eq!(found(&t, &Fake).as_deref(), Some("¥10,000"));
        t.target.as_mut().unwrap().name = "别的".into();
        for op in [CmpOp::Eq, CmpOp::Ne, CmpOp::Contains, CmpOp::Lt] {
            t.op = op;
            assert!(!holds(&t, "", &Fake));
        }
    }

    #[test]
    fn conditions_read_the_world() {
        let yes = |subject, op, v: &str| {
            let t = Test {
                subject,
                op,
                ..Default::default()
            };
            holds(&t, v, &Fake)
        };
        assert!(yes(Subject::App, CmpOp::Eq, "Chrome"));
        assert!(yes(Subject::App, CmpOp::Ne, "code.exe"));
        assert!(yes(Subject::Title, CmpOp::Contains, "mail"));
        assert!(yes(Subject::Clipboard, CmpOp::Lt, "100"));
        assert!(yes(Subject::Running, CmpOp::Eq, r"D:\VS\code.exe"));
        assert!(yes(Subject::File, CmpOp::Eq, "\"C:\\a b.txt\""));
        assert!(yes(Subject::Time, CmpOp::Eq, "22:00-7:00"));
        assert!(yes(Subject::Time, CmpOp::Ne, "9:00-18:00"));
        assert!(!yes(Subject::Time, CmpOp::Ne, "乱写") && !yes(Subject::App, CmpOp::Eq, ""));
    }
}
