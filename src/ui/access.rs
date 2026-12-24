//! 控件树：把自绘界面的内容讲给 UI Automation，截图、朗读和自动化工具靠它认出控件。
//!
//! 界面每画完一帧，`Builder` 把登记过的控件和文字整理成一棵 `Tree`，放进 `Host`。系统在自己的
//! 线程上来问，只读这份快照，不碰界面状态；要求的操作先排队，由窗口线程在下一帧当作输入处理。
//! 没有人来问过就不收集。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use emath::{pos2, Pos2, Rect};
use windows::core::{implement, Error, IUnknown, Interface, Result, BSTR, PCWSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::VT_I4;
use windows::Win32::UI::Accessibility::*;

use super::ui::Id;

/// 根节点，即窗口本身。
const ROOT: Id = 0;
/// `UIA_E_ELEMENTNOTAVAILABLE`
const GONE: i32 = 0x8004_0201_u32 as i32;
/// `UIA_E_INVALIDOPERATION`
const REFUSED: i32 = 0x8013_1509_u32 as i32;
/// 一帧里逐个通知的属性变化上限，再多就只说“内容变了”。
const MAX_CHANGES: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Window,
    Group,
    Menu,
    Button,
    CheckBox,
    Radio,
    Combo,
    Edit,
    Slider,
    Progress,
    ListItem,
    TreeItem,
    MenuItem,
    Text,
}

impl Role {
    fn control_type(self) -> UIA_CONTROLTYPE_ID {
        match self {
            Role::Window => UIA_WindowControlTypeId,
            Role::Group => UIA_GroupControlTypeId,
            Role::Menu => UIA_MenuControlTypeId,
            Role::Button => UIA_ButtonControlTypeId,
            Role::CheckBox => UIA_CheckBoxControlTypeId,
            Role::Radio => UIA_RadioButtonControlTypeId,
            Role::Combo => UIA_ComboBoxControlTypeId,
            Role::Edit => UIA_EditControlTypeId,
            Role::Slider => UIA_SliderControlTypeId,
            Role::Progress => UIA_ProgressBarControlTypeId,
            Role::ListItem => UIA_ListItemControlTypeId,
            Role::TreeItem => UIA_TreeItemControlTypeId,
            Role::MenuItem => UIA_MenuItemControlTypeId,
            Role::Text => UIA_TextControlTypeId,
        }
    }
    fn container(self) -> bool {
        matches!(self, Role::Window | Role::Group | Role::Menu)
    }
}

/// 数值范围：当前、最小、最大。
pub type Span = (f64, f64, f64);

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: Id,
    pub parent: Id,
    pub role: Role,
    pub name: String,
    /// 名字之外的文字，例如列表项的第二行。
    pub help: String,
    pub value: Option<String>,
    /// 密码框：值不报出去
    pub secret: bool,
    pub range: Option<Span>,
    /// 露在外面的部分，逻辑像素；完全看不见时为空。
    pub rect: Rect,
    pub enabled: bool,
    pub focusable: bool,
    pub toggled: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    /// 真正管展开的那个控件。
    pub expander: Option<Id>,
    /// 没被裁剪过的范围，用来判断文字落在哪个控件里。
    pub(super) full: Rect,
    layer: u8,
}

/// 从系统那边来的操作。
#[derive(Clone, Debug, PartialEq)]
pub enum Remote {
    Press,
    Focus,
    Reveal,
    Close,
    Text(String),
    Number(f64),
}

// ---------------------------------------------------------------- 收集

/// 一帧里登记的控件和文字，按画的先后排列。
#[derive(Default)]
pub struct Builder {
    /// 有人来问过才收集。
    pub on: bool,
    nodes: Vec<Node>,
    parent: Id,
}

impl Builder {
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.parent = ROOT;
    }

    pub fn add(&mut self, id: Id, role: Role, full: Rect, clip: Rect, layer: u8) -> &mut Node {
        self.nodes.push(Node {
            id,
            parent: self.parent,
            role,
            name: String::new(),
            help: String::new(),
            value: None,
            secret: false,
            range: None,
            rect: full.intersect(clip),
            enabled: true,
            focusable: false,
            toggled: None,
            selected: None,
            expanded: None,
            expander: None,
            full,
            layer,
        });
        let last = self.nodes.len() - 1;
        &mut self.nodes[last]
    }

    /// 补充刚登记的控件。没在收集时什么也不做。
    pub fn set(&mut self, id: Id, f: impl FnOnce(&mut Node)) {
        if let Some(n) = self.nodes.iter_mut().rev().find(|n| n.id == id) {
            f(n);
        }
    }

    pub fn forget(&mut self, id: Id) {
        if self.nodes.last().is_some_and(|n| n.id == id) {
            self.nodes.pop();
        }
    }

    /// 从这里往后登记的文字可以用 `drop_text` 去掉。
    pub fn mark(&self) -> usize {
        self.nodes.len()
    }
    /// 文本框里的字已经是它的值，不再单独成项。
    pub fn drop_text(&mut self, mark: usize) {
        let mut i = 0;
        self.nodes.retain(|n| {
            i += 1;
            i <= mark || n.role != Role::Text
        });
    }
    pub fn has(&self, id: Id, mark: usize) -> bool {
        self.nodes[mark.min(self.nodes.len())..]
            .iter()
            .any(|n| n.id == id)
    }

    pub fn current(&self) -> Id {
        self.parent
    }

    /// 之后登记的都放进这个容器，直到 `leave`。
    pub fn enter(&mut self, id: Id) -> Id {
        std::mem::replace(&mut self.parent, id)
    }
    pub fn leave(&mut self, outer: Id) {
        self.parent = outer;
    }

    /// 整理成树：落在控件里的文字归那个控件，其余的自成一项。
    /// `modals` 之下的层被对话框挡着，算不可用。
    pub fn finish(&mut self, focus: Option<Id>, modals: u8, scale: f32) -> Tree {
        let mut nodes = std::mem::take(&mut self.nodes);
        let controls: Vec<(usize, Rect, u8)> = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.role.container() && !matches!(n.role, Role::Text | Role::Progress))
            .map(|(i, n)| (i, n.full, n.layer))
            .collect();
        let named: Vec<bool> = nodes.iter().map(|n| !n.name.is_empty()).collect();
        for i in 0..nodes.len() {
            if nodes[i].role != Role::Text {
                continue;
            }
            let (at, layer) = (nodes[i].full.center(), nodes[i].layer);
            let area = |r: &Rect| r.width() * r.height();
            let owner = controls
                .iter()
                .filter(|(_, r, l)| *l == layer && r.contains(at))
                .min_by(|a, b| area(&a.1).total_cmp(&area(&b.1)));
            if let Some(&(o, ..)) = owner {
                let text = std::mem::take(&mut nodes[i].name);
                nodes[o].absorb(&text, named[o]);
            }
        }
        nodes.retain(|n| n.role != Role::Text || !n.name.is_empty());

        let mut tree = Tree {
            focus,
            scale,
            ..Default::default()
        };
        for n in &mut nodes {
            n.enabled &= n.layer >= modals;
            if n.role == Role::Text {
                n.id = super::ui::id((n.parent, "text", &n.name));
            }
            let mut k = 1;
            while n.id == ROOT || tree.index.contains_key(&n.id) {
                n.id = super::ui::id((n.id, k));
                k += 1;
            }
            // 容器总在它的内容之前登记
            if n.parent == n.id || !tree.index.contains_key(&n.parent) {
                n.parent = ROOT;
            }
            let i = tree.index.len();
            tree.index.insert(n.id, i);
            tree.children.entry(n.parent).or_default().push(n.id);
        }
        tree.nodes = nodes;
        tree
    }
}

impl Node {
    fn absorb(&mut self, text: &str, named: bool) {
        let to = if !named {
            &mut self.name
        } else if self.name.contains(text) || self.value.as_ref().is_some_and(|v| v.contains(text))
        {
            return;
        } else if self.help.contains(text) {
            return;
        } else {
            &mut self.help
        };
        if !to.is_empty() {
            to.push(' ');
        }
        to.push_str(text);
    }
    fn hidden(&self) -> bool {
        !self.rect.is_positive()
    }
}

// ---------------------------------------------------------------- 快照

#[derive(Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    index: HashMap<Id, usize>,
    children: HashMap<Id, Vec<Id>>,
    pub focus: Option<Id>,
    scale: f32,
}

impl Tree {
    pub fn get(&self, id: Id) -> Option<&Node> {
        self.index.get(&id).map(|&i| &self.nodes[i])
    }
    pub fn children(&self, id: Id) -> &[Id] {
        self.children.get(&id).map_or(&[], Vec::as_slice)
    }
    /// 某一点上最上层、最小的一项。
    pub fn at(&self, p: Pos2) -> Option<&Node> {
        let area = |n: &Node| n.rect.width() * n.rect.height();
        self.nodes
            .iter()
            .filter(|n| !n.hidden() && n.rect.contains(p))
            .min_by(|a, b| b.layer.cmp(&a.layer).then(area(a).total_cmp(&area(b))))
    }
    fn step(&self, id: Id, dir: NavigateDirection) -> Option<Id> {
        let siblings = |d: isize| {
            let list = self.children(self.get(id)?.parent);
            let i = list.iter().position(|c| *c == id)?;
            list.get(i.checked_add_signed(d)?).copied()
        };
        #[allow(non_upper_case_globals)]
        match dir {
            NavigateDirection_Parent => self.get(id).map(|n| n.parent),
            NavigateDirection_FirstChild => self.children(id).first().copied(),
            NavigateDirection_LastChild => self.children(id).last().copied(),
            NavigateDirection_NextSibling => siblings(1),
            NavigateDirection_PreviousSibling => siblings(-1),
            _ => None,
        }
    }
}

/// 一次更新里值得告诉外面的变化。
#[derive(Default)]
pub struct Changes {
    structure: bool,
    focus: Option<Id>,
    props: Vec<(Id, UIA_PROPERTY_ID, VARIANT, VARIANT)>,
}

fn compare(old: &Tree, new: &Tree) -> Changes {
    let mut out = Changes {
        structure: old.nodes.len() != new.nodes.len()
            || old
                .nodes
                .iter()
                .zip(&new.nodes)
                .any(|(a, b)| (a.id, a.parent) != (b.id, b.parent)),
        focus: new
            .focus
            .filter(|f| old.focus != Some(*f) && new.get(*f).is_some()),
        ..Default::default()
    };
    for n in &new.nodes {
        let Some(o) = old.get(n.id) else { continue };
        if o.name != n.name {
            let v = |s: &str| VARIANT::from(BSTR::from(s));
            out.props
                .push((n.id, UIA_NamePropertyId, v(&o.name), v(&n.name)));
        }
        if o.value != n.value {
            let v = |s: &Option<String>| VARIANT::from(BSTR::from(s.as_deref().unwrap_or("")));
            out.props
                .push((n.id, UIA_ValueValuePropertyId, v(&o.value), v(&n.value)));
        }
        if o.toggled != n.toggled {
            let v = |b: Option<bool>| VARIANT::from(i32::from(b == Some(true)));
            out.props.push((
                n.id,
                UIA_ToggleToggleStatePropertyId,
                v(o.toggled),
                v(n.toggled),
            ));
        }
        if o.selected != n.selected {
            let v = |b: Option<bool>| VARIANT::from(b == Some(true));
            out.props.push((
                n.id,
                UIA_SelectionItemIsSelectedPropertyId,
                v(o.selected),
                v(n.selected),
            ));
        }
    }
    if out.props.len() > MAX_CHANGES {
        out.props.clear();
        out.structure = true;
    }
    out
}

// ---------------------------------------------------------------- 与系统之间

/// 窗口线程与系统线程共用的部分。
pub struct Host {
    hwnd: isize,
    tree: RwLock<Arc<Tree>>,
    queue: Mutex<Vec<(Id, Remote)>>,
    /// 有新操作排队时叫醒窗口线程。
    notify: fn(isize),
}

impl Host {
    pub fn new(hwnd: isize, notify: fn(isize)) -> Arc<Self> {
        Arc::new(Self {
            hwnd,
            tree: Default::default(),
            queue: Default::default(),
            notify,
        })
    }

    pub fn tree(&self) -> Arc<Tree> {
        match self.tree.read() {
            Ok(t) => t.clone(),
            Err(e) => e.into_inner().clone(),
        }
    }

    /// 换上新的一帧。返回的变化要等窗口状态不再被借用时交给 `raise`。
    pub fn publish(&self, new: Tree) -> Changes {
        let new = Arc::new(new);
        let old = match self.tree.write() {
            Ok(mut t) => std::mem::replace(&mut *t, new.clone()),
            Err(e) => std::mem::replace(&mut *e.into_inner(), new.clone()),
        };
        if unsafe { UiaClientsAreListening() }.as_bool() {
            compare(&old, &new)
        } else {
            Changes::default()
        }
    }

    pub fn raise(self: &Arc<Self>, c: Changes, active: bool) {
        unsafe {
            if c.structure {
                let _ = UiaRaiseStructureChangedEvent(
                    &self.root(),
                    StructureChangeType_ChildrenInvalidated,
                    std::ptr::null_mut(),
                    0,
                );
            }
            for (id, prop, old, new) in &c.props {
                let _ = UiaRaiseAutomationPropertyChangedEvent(&self.simple(*id), *prop, old, new);
            }
            if let Some(f) = c.focus.filter(|_| active) {
                let _ = UiaRaiseAutomationEvent(&self.simple(f), UIA_AutomationFocusChangedEventId);
            }
        }
    }

    pub fn take(&self) -> Vec<(Id, Remote)> {
        self.queue
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    /// 是不是来要控件树的 `WM_GETOBJECT`。
    pub fn wanted(lp: isize) -> bool {
        lp as i32 == UiaRootObjectId
    }

    /// 回答 `WM_GETOBJECT`。
    pub fn answer(self: &Arc<Self>, wp: usize, lp: isize) -> isize {
        let hwnd = HWND(self.hwnd as *mut _);
        unsafe { UiaReturnRawElementProvider(hwnd, WPARAM(wp), LPARAM(lp), &self.root()).0 }
    }

    /// 窗口要没了，让还拿着节点的程序放手。
    pub fn close(self: &Arc<Self>) {
        self.publish(Tree::default());
        unsafe {
            let hwnd = HWND(self.hwnd as *mut _);
            UiaReturnRawElementProvider(hwnd, WPARAM(0), LPARAM(0), None);
            let _ = UiaDisconnectProvider(&self.root());
        }
    }

    fn root(self: &Arc<Self>) -> IRawElementProviderSimple {
        Root { host: self.clone() }.into()
    }
    fn simple(self: &Arc<Self>, id: Id) -> IRawElementProviderSimple {
        Element {
            host: self.clone(),
            id,
        }
        .into()
    }
    fn fragment(self: &Arc<Self>, id: Id) -> IRawElementProviderFragment {
        if id == ROOT {
            Root { host: self.clone() }.into()
        } else {
            Element {
                host: self.clone(),
                id,
            }
            .into()
        }
    }
    fn send(&self, id: Id, r: Remote) {
        if let Ok(mut q) = self.queue.lock() {
            q.push((id, r));
        }
        (self.notify)(self.hwnd);
    }
    /// 客户区左上角在屏幕上的位置。
    fn origin(&self) -> (f64, f64) {
        let mut p = POINT::default();
        let _ = unsafe { ClientToScreen(HWND(self.hwnd as *mut _), &mut p) };
        (p.x as f64, p.y as f64)
    }
}

fn none<T>() -> Result<T> {
    Err(Error::empty())
}

fn fail<T>(code: i32) -> Result<T> {
    Err(windows::core::HRESULT(code).into())
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot
)]
struct Root {
    host: Arc<Host>,
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }
    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        none()
    }
    fn GetPropertyValue(&self, prop: UIA_PROPERTY_ID) -> Result<VARIANT> {
        // 其余的（标题、类名、位置）由系统按窗口回答
        Ok(match prop {
            UIA_FrameworkIdPropertyId => BSTR::from("Dction").into(),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        unsafe { UiaHostProviderFromHwnd(HWND(self.host.hwnd as *mut _)) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, dir: NavigateDirection) -> Result<IRawElementProviderFragment> {
        match self.host.tree().step(ROOT, dir) {
            Some(i) => Ok(self.host.fragment(i)),
            None => none(),
        }
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(UiaRect::default())
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root {
            host: self.host.clone(),
        }
        .into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let t = self.host.tree();
        if t.scale <= 0.0 {
            return Ok(self.host.fragment(ROOT));
        }
        let (ox, oy) = self.host.origin();
        let s = t.scale as f64;
        let p = pos2(((x - ox) / s) as f32, ((y - oy) / s) as f32);
        Ok(self.host.fragment(t.at(p).map_or(ROOT, |n| n.id)))
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let t = self.host.tree();
        match t.focus.filter(|f| t.get(*f).is_some()) {
            Some(f) => Ok(self.host.fragment(f)),
            None => none(),
        }
    }
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    IToggleProvider,
    IValueProvider,
    IRangeValueProvider,
    ISelectionItemProvider,
    IExpandCollapseProvider,
    IScrollItemProvider
)]
struct Element {
    host: Arc<Host>,
    id: Id,
}

impl Element {
    fn read<R>(&self, f: impl FnOnce(&Node, &Tree) -> R) -> Result<R> {
        let t = self.host.tree();
        match t.get(self.id) {
            Some(n) => Ok(f(n, &t)),
            None => fail(GONE),
        }
    }
    /// 对一个可用的控件排队一项操作。
    fn act(&self, r: Remote) -> Result<()> {
        if !self.read(|n, _| n.enabled)? {
            return fail(UIA_E_ELEMENTNOTENABLED as i32);
        }
        self.host.send(self.id, r);
        Ok(())
    }
    fn has(&self, n: &Node, pattern: UIA_PATTERN_ID) -> bool {
        #[allow(non_upper_case_globals)]
        match pattern {
            UIA_InvokePatternId => matches!(
                n.role,
                Role::Button | Role::MenuItem | Role::ListItem | Role::TreeItem | Role::Combo
            ),
            UIA_TogglePatternId => n.toggled.is_some(),
            UIA_ValuePatternId => n.value.is_some(),
            UIA_RangeValuePatternId => n.range.is_some(),
            UIA_SelectionItemPatternId => n.selected.is_some(),
            UIA_ExpandCollapsePatternId => n.expanded.is_some(),
            UIA_ScrollItemPatternId => !n.role.container(),
            _ => false,
        }
    }
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }
    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        if self.read(|n, _| self.has(n, pattern))? {
            self.host.simple(self.id).cast()
        } else {
            none()
        }
    }
    fn GetPropertyValue(&self, prop: UIA_PROPERTY_ID) -> Result<VARIANT> {
        #[allow(non_upper_case_globals)]
        self.read(|n, t| match prop {
            UIA_ControlTypePropertyId => n.role.control_type().0.into(),
            UIA_NamePropertyId => BSTR::from(&n.name).into(),
            UIA_HelpTextPropertyId if !n.help.is_empty() => BSTR::from(&n.help).into(),
            UIA_FrameworkIdPropertyId => BSTR::from("Dction").into(),
            UIA_IsEnabledPropertyId => n.enabled.into(),
            UIA_IsOffscreenPropertyId => n.hidden().into(),
            UIA_IsKeyboardFocusablePropertyId => (n.focusable && n.enabled).into(),
            UIA_HasKeyboardFocusPropertyId => (t.focus == Some(n.id)).into(),
            UIA_IsPasswordPropertyId => n.secret.into(),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => true.into(),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, dir: NavigateDirection) -> Result<IRawElementProviderFragment> {
        match self.read(|_, t| t.step(self.id, dir))? {
            Some(i) => Ok(self.host.fragment(i)),
            None => none(),
        }
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let parts = [
            UiaAppendRuntimeId as i32,
            (self.id >> 32) as i32,
            self.id as i32,
        ];
        unsafe {
            let a = SafeArrayCreateVector(VT_I4, 0, parts.len() as u32);
            if a.is_null() {
                return fail(0x8007_000E_u32 as i32);
            }
            for (i, p) in parts.iter().enumerate() {
                SafeArrayPutElement(a, &(i as i32), (p as *const i32).cast())?;
            }
            Ok(a)
        }
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let (r, s) = self.read(|n, t| (n.rect, t.scale as f64))?;
        if !r.is_positive() {
            return Ok(UiaRect::default());
        }
        let (x, y) = self.host.origin();
        Ok(UiaRect {
            left: x + (r.min.x as f64 * s).round(),
            top: y + (r.min.y as f64 * s).round(),
            width: (r.width() as f64 * s).round(),
            height: (r.height() as f64 * s).round(),
        })
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        self.act(Remote::Focus)
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root {
            host: self.host.clone(),
        }
        .into())
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        self.act(Remote::Press)
    }
}

impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        self.act(Remote::Press)
    }
    fn ToggleState(&self) -> Result<ToggleState> {
        self.read(|n, _| {
            if n.toggled == Some(true) {
                ToggleState_On
            } else {
                ToggleState_Off
            }
        })
    }
}

impl IValueProvider_Impl for Element_Impl {
    fn SetValue(&self, val: &PCWSTR) -> Result<()> {
        let s = unsafe { val.to_string() }.unwrap_or_default();
        if IValueProvider_Impl::IsReadOnly(self)?.as_bool() {
            return fail(REFUSED);
        }
        self.act(Remote::Text(s))
    }
    fn Value(&self) -> Result<BSTR> {
        self.read(|n, _| BSTR::from(n.value.as_deref().unwrap_or("")))
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        self.read(|n, _| (n.role != Role::Edit || !n.enabled).into())
    }
}

impl IRangeValueProvider_Impl for Element_Impl {
    fn SetValue(&self, val: f64) -> Result<()> {
        if IRangeValueProvider_Impl::IsReadOnly(self)?.as_bool() {
            return fail(REFUSED);
        }
        self.act(Remote::Number(val))
    }
    fn Value(&self) -> Result<f64> {
        self.read(|n, _| n.range.map_or(0.0, |r| r.0))
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        self.read(|n, _| (n.role != Role::Slider || !n.enabled).into())
    }
    fn Maximum(&self) -> Result<f64> {
        self.read(|n, _| n.range.map_or(0.0, |r| r.2))
    }
    fn Minimum(&self) -> Result<f64> {
        self.read(|n, _| n.range.map_or(0.0, |r| r.1))
    }
    fn LargeChange(&self) -> Result<f64> {
        self.read(|n, _| n.range.map_or(0.0, |r| (r.2 - r.1) / 10.0))
    }
    fn SmallChange(&self) -> Result<f64> {
        self.read(|n, _| n.range.map_or(0.0, |r| (r.2 - r.1) / 100.0))
    }
}

impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> Result<()> {
        self.act(Remote::Press)
    }
    fn AddToSelection(&self) -> Result<()> {
        self.act(Remote::Press)
    }
    fn RemoveFromSelection(&self) -> Result<()> {
        fail(REFUSED)
    }
    fn IsSelected(&self) -> Result<BOOL> {
        self.read(|n, _| (n.selected == Some(true)).into())
    }
    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IExpandCollapseProvider_Impl for Element_Impl {
    fn Expand(&self) -> Result<()> {
        match self.read(|n, _| (n.expanded, n.expander))? {
            (Some(false), Some(e)) => {
                self.host.send(e, Remote::Press);
                Ok(())
            }
            (Some(false), None) => self.act(Remote::Press),
            _ => Ok(()),
        }
    }
    fn Collapse(&self) -> Result<()> {
        match self.read(|n, _| (n.expanded, n.expander))? {
            (Some(true), Some(e)) => {
                self.host.send(e, Remote::Press);
                Ok(())
            }
            (Some(true), None) => {
                self.host.send(self.id, Remote::Close);
                Ok(())
            }
            _ => Ok(()),
        }
    }
    fn ExpandCollapseState(&self) -> Result<ExpandCollapseState> {
        self.read(|n, _| {
            if n.expanded == Some(true) {
                ExpandCollapseState_Expanded
            } else {
                ExpandCollapseState_Collapsed
            }
        })
    }
}

impl IScrollItemProvider_Impl for Element_Impl {
    fn ScrollIntoView(&self) -> Result<()> {
        self.act(Remote::Reveal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Rect = Rect::EVERYTHING;

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), emath::vec2(w, h))
    }

    fn text(b: &mut Builder, t: &str, rect: Rect, layer: u8) {
        b.add(1, Role::Text, rect, ALL, layer).name = t.into();
    }

    #[test]
    fn text_inside_a_control_names_it() {
        let mut b = Builder::default();
        b.add(10, Role::Button, r(0.0, 0.0, 100.0, 30.0), ALL, 0);
        text(&mut b, "保存", r(10.0, 5.0, 40.0, 20.0), 0);
        text(&mut b, "说明", r(10.0, 60.0, 40.0, 20.0), 0);
        let t = b.finish(None, 0, 1.0);
        assert_eq!(t.nodes.len(), 2);
        assert_eq!(t.get(10).unwrap().name, "保存");
        assert_eq!(t.nodes[1].name, "说明");
        assert_eq!(t.children(ROOT).len(), 2);
    }

    #[test]
    fn repeated_ids_stay_distinct_and_containers_nest() {
        let mut b = Builder::default();
        b.add(5, Role::Group, r(0.0, 0.0, 200.0, 200.0), ALL, 0);
        let outer = b.enter(5);
        b.add(7, Role::Button, r(0.0, 0.0, 20.0, 20.0), ALL, 0);
        b.add(7, Role::Button, r(30.0, 0.0, 20.0, 20.0), ALL, 0);
        b.leave(outer);
        let t = b.finish(None, 0, 1.0);
        assert_eq!(t.children(5).len(), 2);
        assert_ne!(t.nodes[1].id, t.nodes[2].id);
    }

    #[test]
    fn dialogs_cover_what_is_behind() {
        let mut b = Builder::default();
        b.add(2, Role::Button, r(0.0, 0.0, 20.0, 20.0), ALL, 0);
        b.add(3, Role::Group, r(0.0, 0.0, 200.0, 200.0), ALL, 1);
        // 滚出视野的部分点不到
        b.add(
            4,
            Role::Button,
            r(0.0, 300.0, 20.0, 20.0),
            r(0.0, 0.0, 200.0, 200.0),
            1,
        );
        let t = b.finish(None, 1, 1.0);
        assert!(!t.get(2).unwrap().enabled);
        assert!(t.get(3).unwrap().enabled);
        assert_eq!(t.at(pos2(5.0, 5.0)).unwrap().id, 3);
        assert!(t.get(4).unwrap().hidden());
        assert!(t.at(pos2(5.0, 305.0)).is_none());
    }
}
