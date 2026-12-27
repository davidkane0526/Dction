//! 编辑器以外的对话框：确认、配置命名、例外规则、导入导出、关于。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::{app_mark, App, AppSlot, Confirm, Dialog, GlassEdit, Pick, Tone, Wake};
use super::access::Role;
use super::actions::Act;
use super::apps::{self, AppInfo, Pic};
use super::gfx::{font, strong};
use super::icons::Icon;
use super::material::Look as GlassLook;
use super::options::{glass_title, OptionsState};
use super::text::TextOpt;
use super::tr;
use super::transfer::{ImportMode, IoDone, Job, StatusKind};
use super::tree::{
    count_descendants, count_exception_refs, find_node, reassign_ids, reset_exception_refs,
};
use super::ui::{Look, Ui, CTRL_H};
use super::validate::{entry_eq, validate_exception};
use super::widgets::Note;
use crate::model::{ActionKind, ExceptionEntry, ExceptionMode, ExceptionRule, ExceptionScope, Profile};
use crate::updater;
use crate::win_engine::{enumerate_running_windows, RunningWindowInfo};

// ---------------------------------------------------------------- 配置命名

pub struct ProfileState {
    rename: bool,
    name: String,
    copy: bool,
    error: Option<String>,
    /// 刚打开，要把焦点放进输入框。
    fresh: bool,
}

impl ProfileState {
    pub fn new(name: String, rename: bool) -> Self {
        Self {
            rename,
            name,
            copy: false,
            error: None,
            fresh: true,
        }
    }
}

// ---------------------------------------------------------------- 例外规则

/// 选软件：列出在运行和已安装的，可以搜索。
pub struct AppPicker {
    search: String,
    pub list: Vec<AppInfo>,
    /// 名单还在后台整理。
    rx: Option<Receiver<Vec<AppInfo>>>,
    fresh: bool,
}

/// 在选软件的对话框里做了什么。
#[derive(Default)]
struct Chosen {
    app: Option<AppInfo>,
    browse: bool,
    close: bool,
}

impl AppPicker {
    pub fn open(wake: Option<Wake>) -> Self {
        Self::with(apps::list(wake, true))
    }

    /// 只要在运行的，直接列在动作里。
    pub fn running(wake: Option<Wake>) -> Self {
        Self::with(apps::list(wake, false))
    }

    fn with(rx: Receiver<Vec<AppInfo>>) -> Self {
        Self {
            search: String::new(),
            list: Vec::new(),
            rx: Some(rx),
            fresh: true,
        }
    }

    #[cfg(test)]
    pub fn fixed(list: Vec<AppInfo>) -> Self {
        Self {
            search: String::new(),
            list,
            rx: None,
            fresh: true,
        }
    }

    pub fn poll(&mut self) {
        loop {
            match self.rx.as_ref().map(Receiver::try_recv) {
                Some(Ok(v)) => self.list = v,
                Some(Err(TryRecvError::Disconnected)) => self.rx = None,
                _ => return,
            }
        }
    }

    /// `usable`：哪些能选；`picked`：哪些已经选上，只选一个时不给。
    fn show(
        &mut self,
        ui: &mut Ui,
        zh: bool,
        title: &str,
        usable: impl Fn(&AppInfo) -> bool,
        picked: Option<&dyn Fn(&AppInfo) -> bool>,
    ) -> Chosen {
        const H: f32 = 48.0;
        const HEAD: f32 = 30.0;
        self.poll();
        let mut out = Chosen::default();
        let room = (ui.size.y - 260.0).clamp(H * 3.0, 620.0);
        let width = (ui.size.x * 0.46).clamp(560.0, 760.0);
        let mut done = false;
        let close = ui.dialog("apps", width, (title, ""), tr(zh, "关闭", "Close"), |ui, at, w| {
            if std::mem::take(&mut self.fresh) {
                ui.focus_text("find");
            }
            let opt = TextOpt {
                hint: tr(zh, "搜索软件", "Search apps"),
                icon: Some(Icon::Search),
                ..Default::default()
            };
            let r = Rect::from_min_size(at, vec2(w, CTRL_H));
            let typed = ui.text_box("find", r, &mut self.search, opt);
            if typed.changed {
                ui.scroll_home("apps");
                ui.redo();
            }
            let hits: Vec<&AppInfo> = self.list.iter().filter(|a| usable(a) && a.matches(&self.search)).collect();
            if typed.submitted {
                out.app = hits.first().map(|a| (*a).clone());
            }
            let view = Rect::from_min_size(at + vec2(-4.0, CTRL_H + 8.0), vec2(w + 8.0, room));
            if hits.is_empty() {
                let t = if self.rx.is_some() {
                    tr(zh, "正在查找…", "Looking for apps…")
                } else {
                    tr(zh, "没有找到，可以点“浏览文件”自己选", "Nothing found. Use “Browse files” instead")
                };
                ui.text_center(view.center(), t, font(13.0), ui.pal.text_hint);
            }
            ui.scroll_box("apps", view, |ui, top| {
                let mut y = top.y;
                let mut last = None;
                for a in &hits {
                    if last != Some(a.running) {
                        last = Some(a.running);
                        let t = if a.running {
                            tr(zh, "正在运行", "Running")
                        } else {
                            tr(zh, "已安装", "Installed")
                        };
                        let at = pos2(top.x + 8.0, y + HEAD / 2.0);
                        ui.text(at, t, font(12.0), ui.pal.text_muted, w);
                        y += HEAD;
                    }
                    let r = Rect::from_min_size(pos2(top.x, y), vec2(view.width() - 14.0, H));
                    y += H;
                    if !view.intersects(r) && !ui.acc.on {
                        continue;
                    }
                    let on = picked.is_some_and(|f| f(a));
                    let row = if picked.is_some() { r.with_max_x(r.max.x - 36.0) } else { r };
                    let pic = Pic::App(&a.path, Icon::Window);
                    let sub = if a.entry.is_none() {
                        tr(zh, "商店应用", "Store app")
                    } else {
                        &a.path
                    };
                    if ui.list_item(("app", &a.path), row, Some(pic), &a.name, sub, on).clicked {
                        out.app = Some((*a).clone());
                    }
                    if picked.is_none() {
                        continue;
                    }
                    let (icon, c) = if on {
                        (Icon::Check, ui.pal.accent)
                    } else {
                        (Icon::Plus, ui.pal.text_hint)
                    };
                    ui.icon(icon, pos2(r.max.x - 18.0, r.center().y), 16.0, c);
                }
                y - top.y
            });
            let y = view.max.y + 16.0;
            let mut left = pos2(at.x, y + CTRL_H / 2.0);
            let t = tr(zh, "浏览文件", "Browse files");
            if ui.button_left(&mut left, t, Look::Secondary, Some(Icon::Browse)) {
                out.browse = true;
            }
            let mut right = pos2(at.x + w, y + CTRL_H / 2.0);
            done = match picked {
                Some(_) => ui.button(&mut right, tr(zh, "完成", "Done"), Look::Primary, None),
                None => ui.button(&mut right, tr(zh, "取消", "Cancel"), Look::Secondary, None),
            };
            y + CTRL_H - at.y
        });
        out.close = close || done;
        out
    }
}

pub struct RuleState {
    pub is_new: bool,
    pub rule: ExceptionRule,
    title: String,
    windows: Vec<RunningWindowInfo>,
    picking: bool,
    apps: Option<AppPicker>,
    pub status: Option<(Note, String)>,
}

impl RuleState {
    pub fn new(i: u64) -> Self {
        Self {
            is_new: true,
            ..Self::edit(ExceptionRule {
                id: i,
                ..Default::default()
            })
        }
    }

    pub fn edit(rule: ExceptionRule) -> Self {
        let mut st = Self {
            is_new: false,
            rule,
            title: String::new(),
            windows: Vec::new(),
            picking: false,
            apps: None,
            status: None,
        };
        st.name_from_entries();
        st
    }

    /// 直接打开选程序的对话框。
    pub fn with_apps(mut self) -> Self {
        self.apps = Some(AppPicker::open(None));
        self
    }

    #[cfg(test)]
    pub fn with_list(mut self, list: Vec<AppInfo>) -> Self {
        self.apps = Some(AppPicker::fixed(list));
        self
    }

    pub fn add(&mut self, entry: ExceptionEntry, zh: bool) {
        if self.rule.entries.iter().any(|e| entry_eq(e, &entry)) {
            let t = tr(
                zh,
                "该条目已在列表中，未重复添加。",
                "That entry is already in the list.",
            );
            self.status = Some((Note::Warning, t.into()));
            return;
        }
        self.status = None;
        self.rule.entries.push(entry);
        self.name_from_entries();
    }

    fn name_from_entries(&mut self) {
        if self.rule.auto_name {
            self.rule.name = if self.rule.entries.is_empty() {
                String::new()
            } else {
                self.rule.compute_auto_name()
            };
        }
    }

    /// 规则的全部字段，页面与对话框共用。返回高度；要选文件时写进 `pick`。
    pub fn show(
        &mut self,
        ui: &mut Ui,
        at: Pos2,
        w: f32,
        zh: bool,
        pick: &mut Option<Pick>,
    ) -> f32 {
        let mut y = at.y;
        if let Some((note, s)) = &self.status {
            y += ui.banner(pos2(at.x, y), w, *note, s) + 12.0;
        }
        self.name_from_entries();

        y += ui.label(pos2(at.x, y), tr(zh, "名称", "Name"));
        let auto = tr(zh, "按条目自动命名", "Name from entries");
        let aw = ui.g.text_width(auto, font(14.0)) + 28.0;
        let r = Rect::from_min_size(pos2(at.x, y), vec2(w - aw - 24.0, CTRL_H));
        let opt = TextOpt {
            hint: tr(zh, "添加条目后自动生成", "Generated from entries"),
            enabled: !self.rule.auto_name,
            ..Default::default()
        };
        ui.text_box("name", r, &mut self.rule.name, opt);
        if ui
            .checkbox(
                pos2(r.max.x + 16.0, r.center().y),
                &mut self.rule.auto_name,
                auto,
            )
            .0
        {
            ui.redo();
        }
        y += CTRL_H + 16.0;

        y += ui.label(
            pos2(at.x, y),
            tr(zh, "动作在哪里生效", "Where actions work"),
        );
        let modes = [
            (
                ExceptionMode::OnlyIn,
                tr(zh, "仅在列表中", "Only in the list"),
            ),
            (
                ExceptionMode::ExceptIn,
                tr(zh, "列表之外", "Everywhere else"),
            ),
        ];
        let c = pos2(at.x, y + CTRL_H / 2.0);
        if ui.segmented_left("mode", c, &mut self.rule.mode, &modes, &[]) {
            ui.redo();
        }
        y += CTRL_H + 16.0;

        let t = tr(
            zh,
            "程序、文件夹和窗口标题",
            "Applications, folders and window titles",
        );
        y += ui.label(pos2(at.x, y), t);
        y += self.entries(ui, pos2(at.x, y), w, zh) + 12.0;

        let mut left = pos2(at.x, y + CTRL_H / 2.0);
        let t = tr(zh, "添加程序", "Add application");
        if ui.button_left(&mut left, t, Look::Secondary, Some(Icon::Apps)) {
            self.apps = Some(AppPicker::open(ui.icons.wake.clone()));
            ui.redo();
        }
        let t = tr(zh, "添加文件夹", "Add folder");
        if ui.button_left(&mut left, t, Look::Secondary, Some(Icon::Folder)) {
            *pick = Some(Pick::RuleFolder);
        }
        let t = tr(zh, "从运行窗口选择", "Pick running window");
        if left.x + ui.button_width(t, true) > at.x + w {
            y += CTRL_H + 8.0;
            left = pos2(at.x, y + CTRL_H / 2.0);
        }
        if ui.button_left(&mut left, t, Look::Secondary, Some(Icon::Cursor)) {
            self.picking = !self.picking;
            self.windows = if self.picking {
                enumerate_running_windows()
            } else {
                Vec::new()
            };
            if self.picking && self.windows.is_empty() {
                self.picking = false;
                let t = tr(
                    zh,
                    "没有找到可见窗口。打开目标程序后再试一次。",
                    "No visible windows found. Open the target app and try again.",
                );
                self.status = Some((Note::Warning, t.into()));
            }
            ui.redo();
        }
        y += CTRL_H + 12.0;
        if self.picking {
            y += self.running(ui, pos2(at.x, y), w, zh) + 12.0;
        }

        let mut right = pos2(at.x + w, y + CTRL_H / 2.0);
        let clicked = ui.button(
            &mut right,
            tr(zh, "添加标题", "Add title"),
            Look::Secondary,
            None,
        );
        let r = Rect::from_min_max(pos2(at.x, y), pos2(right.x, y + CTRL_H));
        let opt = TextOpt {
            hint: tr(zh, "窗口标题，区分大小写", "Window title, case-sensitive"),
            ..Default::default()
        };
        let out = ui.text_box("title", r, &mut self.title, opt);
        if clicked || out.submitted {
            let t = self.title.trim().to_owned();
            if t.is_empty() {
                ui.focus_text("title");
            } else {
                self.add(ExceptionEntry::WindowTitle(t), zh);
                self.title.clear();
                ui.redo();
            }
        }
        y + CTRL_H - at.y
    }

    fn entries(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        const H: f32 = 36.0;
        let n = self.rule.entries.len();
        let h = if n == 0 {
            56.0
        } else {
            (n as f32 * H).min((ui.size.y * 0.36).max(200.0))
        } + 8.0;
        let card = Rect::from_min_size(at, vec2(w, h));
        super::editor::well(ui, card);
        if n == 0 {
            let t = tr(
                zh,
                "还没有条目，用下面的按钮添加",
                "No entries yet. Add one with the buttons below",
            );
            ui.text_center(card.center(), t, font(12.0), ui.pal.text_hint);
            return h;
        }
        let view = card.shrink(4.0);
        let mut gone = None;
        let outer = ui.region(super::ui::id("entries"), Role::Group, tr(zh, "条目", "Entries"), card);
        ui.scroll_box("entries", view, |ui, top| {
            for (i, e) in self.rule.entries.iter().enumerate() {
                let (text, kind) = match e {
                    ExceptionEntry::ExePath(p) => (p, tr(zh, "程序", "Application")),
                    ExceptionEntry::AppFolder(f) => (f, tr(zh, "文件夹", "Folder")),
                    ExceptionEntry::WindowTitle(t) => (t, tr(zh, "窗口标题", "Window title")),
                };
                let r =
                    Rect::from_min_size(top + vec2(0.0, i as f32 * H), vec2(view.width() - 8.0, H));
                let cy = r.center().y;
                let row = r.with_max_x(r.max.x - 36.0);
                ui.pic(Pic::of_entry(e), pos2(r.min.x + 20.0, cy), 20.0, ui.pal.text_muted);
                ui.text(
                    pos2(r.min.x + 40.0, cy),
                    text,
                    font(14.0),
                    ui.pal.text,
                    row.width() - 48.0,
                );
                let hover = ui.interact(super::ui::id(("entry", i)), row, false);
                ui.acc.set(hover.id, |n| n.role = Role::ListItem);
                ui.tooltip(&hover, row, &format!("{kind}\n{text}"));
                let b = Rect::from_min_size(pos2(r.max.x - 34.0, cy - 16.0), Vec2::splat(CTRL_H));
                if ui
                    .icon_button(
                        &format!("entry{i}"),
                        b,
                        Icon::Close,
                        false,
                        tr(zh, "移除", "Remove"),
                    )
                    .clicked
                {
                    gone = Some(i);
                }
            }
            n as f32 * H
        });
        ui.acc.leave(outer);
        if let Some(i) = gone {
            self.rule.entries.remove(i);
            self.status = None;
            ui.redo();
        }
        h
    }

    /// 选程序的对话框，叠在规则上面。点一下加进规则，再点一下拿掉。
    pub fn picker(&mut self, ui: &mut Ui, zh: bool, pick: &mut Option<Pick>) {
        let Some(mut p) = self.apps.take() else { return };
        let title = tr(zh, "添加程序", "Add applications");
        let entries = &self.rule.entries;
        let on = |a: &AppInfo| {
            let e = a.entry.as_ref();
            e.is_some_and(|e| entries.iter().any(|x| entry_eq(x, e)))
        };
        let out = p.show(ui, zh, title, |a| a.entry.is_some(), Some(&on));
        if let Some(e) = out.app.and_then(|a| a.entry) {
            let had = self.rule.entries.len();
            self.rule.entries.retain(|x| !entry_eq(x, &e));
            if self.rule.entries.len() == had {
                self.add(e, zh);
            }
            self.status = None;
            self.name_from_entries();
            ui.redo();
        }
        if out.browse {
            *pick = Some(Pick::RuleExe);
        }
        if out.close || out.browse {
            ui.redo();
        } else {
            self.apps = Some(p);
        }
    }

    fn running(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        const H: f32 = 44.0;
        let n = self.windows.len();
        let h = (n as f32 * H).min(184.0) + 8.0;
        let card = Rect::from_min_size(at, vec2(w, h));
        super::editor::well(ui, card);
        let view = card.shrink(4.0);
        let mut add = None;
        ui.scroll_box("running", view, |ui, top| {
            for (i, win) in self.windows.iter().enumerate() {
                let r =
                    Rect::from_min_size(top + vec2(0.0, i as f32 * H), vec2(view.width() - 8.0, H));
                let cy = r.center().y;
                let mut right = pos2(r.max.x, cy);
                ui.scoped(i, |ui| {
                    if ui.button(&mut right, tr(zh, "按标题", "By title"), Look::Ghost, None) {
                        add = Some(ExceptionEntry::WindowTitle(win.title.clone()));
                    }
                    if ui.button(&mut right, tr(zh, "按程序", "By app"), Look::Ghost, None) {
                        add = Some(ExceptionEntry::ExePath(win.exe_path.clone()));
                    }
                });
                let p = Pic::App(&win.exe_path, Icon::Window);
                ui.pic(p, pos2(r.min.x + 22.0, cy), 24.0, ui.pal.text_muted);
                let (x, tw) = (r.min.x + 44.0, right.x - r.min.x - 52.0);
                ui.text(pos2(x, cy - 9.0), &win.title, font(13.0), ui.pal.text, tw);
                ui.text(
                    pos2(x, cy + 9.0),
                    &win.exe_path,
                    font(11.0),
                    ui.pal.text_hint,
                    tw,
                );
            }
            n as f32 * H
        });
        if let Some(e) = add {
            self.add(e, zh);
            ui.redo();
        }
        h
    }
}

// ---------------------------------------------------------------- 导入导出

pub struct TransferState {
    export: bool,
    mode: ImportMode,
    pub path: String,
    settings: bool,
    clipboard: bool,
    status: Option<(Note, String)>,
    rx: Option<Receiver<IoDone>>,
}

impl TransferState {
    #[cfg(test)]
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    #[cfg(test)]
    pub fn said(&self) -> Option<&str> {
        self.status.as_ref().map(|s| s.1.as_str())
    }

    fn new(export: bool, clipboard: bool) -> Self {
        Self {
            export,
            mode: ImportMode::AppBackup,
            path: String::new(),
            settings: true,
            clipboard,
            status: None,
            rx: None,
        }
    }
}

fn note_of(k: StatusKind) -> (Note, Tone) {
    match k {
        StatusKind::Success => (Note::Success, Tone::Success),
        StatusKind::Warning => (Note::Warning, Tone::Warning),
        StatusKind::Info => (Note::Info, Tone::Info),
        StatusKind::Error => (Note::Error, Tone::Error),
    }
}

impl App {
    pub(super) fn open_transfer(&mut self, export: bool) {
        let clip = export && self.config.options.export_clipboard;
        self.dialog = Some(Dialog::Transfer(TransferState::new(export, clip)));
    }

    /// 导入 AI 写的流程文件。
    pub(super) fn open_flow_import(&mut self) {
        let mut st = TransferState::new(false, false);
        st.mode = ImportMode::Flows;
        self.dialog = Some(Dialog::Transfer(st));
    }

    /// 收取后台导入导出的结果。对话框开着时每帧调用，窗口隐藏时也由 `pump` 调用。
    pub(super) fn poll_transfer(&mut self) {
        let zh = self.zh();
        let Some(Dialog::Transfer(st)) = &mut self.dialog else {
            return;
        };
        let done = match st.rx.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return,
            Some(Ok(done)) => done,
            Some(Err(TryRecvError::Disconnected)) => {
                st.rx = None;
                let t = tr(
                    zh,
                    "后台任务异常结束，未完成。",
                    "Background task ended unexpectedly.",
                );
                st.status = Some((Note::Error, t.into()));
                return;
            }
        };
        st.rx = None;
        let msg = match done.result {
            Ok(m) => m,
            Err(e) => {
                let t = if zh {
                    format!("失败：{e}")
                } else {
                    format!("Failed: {e}")
                };
                st.status = Some((Note::Error, t));
                return;
            }
        };
        let (note, tone) = note_of(done.status_kind);
        let summary = done.toast_summary.unwrap_or_else(|| msg.clone());
        st.status = Some((note, msg));
        let Some(mut cfg) = done.imported_cfg else {
            return;
        };
        let changed = done.status_kind != StatusKind::Info;
        if changed {
            self.push_undo(tr(zh, "导入配置", "Import config").into());
        }
        cfg.validate_and_clamp();
        self.config = cfg;
        let items = &self.config.active_profile().items;
        let keep = self
            .actions
            .selected
            .filter(|i| find_node(items, *i).is_some());
        self.actions.selected = keep.or(items.first().map(|n| n.id));
        self.reset_pages();
        if let Some(i) = done.select {
            self.reveal_new(i);
        }
        if self.persist_and_sync() {
            if matches!(done.status_kind, StatusKind::Success | StatusKind::Warning) {
                self.push_toast(tone, summary, true);
            } else {
                self.toast(tone, summary);
            }
        }
    }

    fn start_transfer(&mut self, st: &mut TransferState) {
        let job = Job {
            is_export: st.export,
            mode: st.mode,
            path: PathBuf::from(st.path.trim()),
            include_settings: st.settings,
            include_clipboard: st.clipboard,
        };
        st.status = None;
        let wake = self.wake.clone();
        st.rx = Some(job.start(&self.config, move || wake()));
    }

    pub(super) fn picked_transfer(&mut self, path: String, start: bool) {
        let Some(Dialog::Transfer(mut st)) = self.dialog.take() else {
            return;
        };
        st.path = path;
        if start {
            self.start_transfer(&mut st);
        }
        self.dialog = Some(Dialog::Transfer(st));
    }

    // ------------------------------------------------------------ 绘制

    pub(super) fn show_dialog(&mut self, ui: &mut Ui) {
        self.poll_transfer();
        let Some(mut d) = self.dialog.take() else {
            return;
        };
        let close = match &mut d {
            Dialog::Profile(st) => self.profile_dialog(ui, st),
            Dialog::Rule(st) => self.rule_dialog(ui, st),
            Dialog::Transfer(st) => self.transfer_dialog(ui, st),
            Dialog::Kinds(st) => {
                let (close, choice) = st.show(ui, self.zh());
                match (choice, st.step) {
                    (Some(c), Some(k)) => self.retype(k, c),
                    (Some(c), None) => self.act(Act::AddStep(c.into_kind())),
                    _ => {}
                }
                close
            }
            Dialog::Apps(p, slot) => self.apps_dialog(ui, p, *slot),
            Dialog::Replace(st) => self.replace_dialog(ui, st),
            Dialog::Versions(st) => self.versions_dialog(ui, st),
            Dialog::Glass(st) => self.glass_dialog(ui, st),
            Dialog::About => self.about_dialog(ui),
        };
        if close {
            ui.redo();
        } else {
            self.dialog = Some(d);
        }
    }

    /// 给动作选一个软件，点了就填上。
    fn apps_dialog(&mut self, ui: &mut Ui, p: &mut AppPicker, slot: AppSlot) -> bool {
        let zh = self.zh();
        let launch = slot == AppSlot::Launch;
        let usable = |a: &AppInfo| launch || a.file().is_some();
        let out = p.show(ui, zh, tr(zh, "选择软件", "Choose an app"), usable, None);
        if out.browse {
            self.pick(if launch { Pick::LaunchFile } else { Pick::AppFile(slot) });
        }
        if let Some(a) = &out.app {
            let value = if launch { Some(a.launch.as_str()) } else { a.file() };
            self.fill_app(slot, value.unwrap_or_default());
        }
        out.close || out.browse || out.app.is_some()
    }

    /// 把选好的软件填进正在编辑的动作。
    pub(super) fn fill_app(&mut self, slot: AppSlot, value: &str) {
        let Some(kind) = self.front_editor().map(|e| &mut e.node.kind) else {
            return;
        };
        let to = match (slot, kind) {
            (AppSlot::Launch, ActionKind::LaunchProgram { path, .. }) => path,
            (AppSlot::Value, ActionKind::If { test } | ActionKind::Check { test, .. }) => &mut test.value,
            (AppSlot::Target, kind) => match kind.target_mut() {
                Some(t) => &mut t.app,
                None => return,
            },
            _ => return,
        };
        *to = value.to_owned();
    }

    fn profile_dialog(&mut self, ui: &mut Ui, st: &mut ProfileState) -> bool {
        let zh = self.zh();
        let (title, ok) = if st.rename {
            (
                tr(zh, "重命名配置", "Rename profile"),
                tr(zh, "重命名", "Rename"),
            )
        } else {
            (
                tr(zh, "新建配置", "New profile"),
                tr(zh, "创建配置", "Create profile"),
            )
        };
        let mut go = None;
        let close = ui.dialog(
            "profile",
            416.0,
            (title, ""),
            tr(zh, "关闭", "Close"),
            |ui, at, w| {
                let mut y = at.y;
                y += ui.label(pos2(at.x, y), tr(zh, "名称", "Name"));
                if std::mem::take(&mut st.fresh) {
                    ui.focus_text("name");
                }
                let opt = TextOpt {
                    hint: tr(zh, "例如：办公、游戏", "e.g. Work, Gaming"),
                    ..Default::default()
                };
                let r = Rect::from_min_size(pos2(at.x, y), vec2(w, CTRL_H));
                let out = ui.text_box("name", r, &mut st.name, opt);
                if out.changed {
                    st.error = None;
                }
                y += CTRL_H + 8.0;
                if let Some(e) = &st.error {
                    y += ui.paragraph(pos2(at.x, y), e, font(12.0), ui.pal.danger, w) + 8.0;
                }
                if !st.rename {
                    let t = tr(zh, "复制当前配置的动作", "Copy actions from this profile");
                    ui.checkbox(pos2(at.x, y + CTRL_H / 2.0), &mut st.copy, t);
                    y += CTRL_H;
                }
                y += 16.0;
                go = ui.footer(pos2(at.x, y), w, ok, Look::Primary);
                if out.submitted {
                    go = Some(true);
                }
                y + CTRL_H - at.y
            },
        );
        match go {
            Some(true) => self.apply_profile(ui, st),
            Some(false) => true,
            None => close,
        }
    }

    fn apply_profile(&mut self, ui: &mut Ui, st: &mut ProfileState) -> bool {
        let zh = self.zh();
        let name = st.name.trim().to_owned();
        let cur = self.config.active_profile_idx;
        let taken =
            self.config.profiles.iter().enumerate().any(|(i, p)| {
                !(st.rename && i == cur) && p.name.trim().eq_ignore_ascii_case(&name)
            });
        if name.is_empty() || taken {
            st.error = Some(match (name.is_empty(), zh) {
                (true, _) => tr(zh, "请输入名称", "Enter a name").into(),
                (_, true) => format!("已有名为“{name}”的配置，请换一个名称"),
                _ => format!("A profile named \"{name}\" already exists"),
            });
            st.fresh = true;
            ui.redo();
            return false;
        }
        if st.rename {
            self.config.active_profile_mut().name = name;
        } else {
            let id = self.config.alloc_id();
            let mut items = if st.copy {
                self.config.active_profile().items.clone()
            } else {
                Vec::new()
            };
            reassign_ids(&mut items, &mut self.config);
            self.config.profiles.push(Profile { id, name, items });
            self.config.active_profile_idx = self.config.profiles.len() - 1;
            self.select_first();
        }
        self.persist_and_sync();
        true
    }

    fn rule_dialog(&mut self, ui: &mut Ui, st: &mut RuleState) -> bool {
        let zh = self.zh();
        let title = if st.is_new {
            tr(zh, "新建例外规则", "New exception")
        } else {
            tr(zh, "编辑例外规则", "Edit exception")
        };
        let room = (ui.size.y - 32.0 - 180.0).max(180.0);
        let (mut go, mut pick) = (None, None);
        let close = ui.dialog(
            "rule",
            640.0,
            (title, ""),
            tr(zh, "关闭", "Close"),
            |ui, at, w| {
                let h = ui.fit_scroll("rule", at, w, room, |ui, top, w| {
                    st.show(ui, top, w, zh, &mut pick)
                });
                let ok = tr(zh, "保存规则", "Save exception");
                go = ui.footer(at + vec2(0.0, h + 16.0), w, ok, Look::Primary);
                h + 16.0 + CTRL_H
            },
        );
        st.picker(ui, zh, &mut pick);
        if let Some(p) = pick {
            self.pick(p);
        }
        match go {
            Some(true) => match validate_exception(&st.rule, &self.config, zh) {
                Ok(()) => {
                    let i = st.rule.id;
                    self.put_rule(st.rule.clone());
                    // 编辑器里新建或编辑的规则直接用作这个动作的范围
                    let scope = ExceptionScope::Exception(i);
                    if let Some(ed) = &mut self.editor {
                        ed.node.condition.scope = scope;
                    } else if self.rule_for_trigger {
                        if let Some(ins) = &mut self.inspect {
                            ins.ed.node.condition.scope = scope;
                        }
                    } else {
                        self.actions.app = Some(i);
                    }
                    self.persist_and_sync();
                    true
                }
                Err(e) => {
                    st.status = Some((Note::Error, e));
                    ui.redo();
                    false
                }
            },
            Some(false) => true,
            None => close,
        }
    }

    pub(super) fn put_rule(&mut self, rule: ExceptionRule) {
        match self.config.exceptions.iter_mut().find(|e| e.id == rule.id) {
            Some(e) => *e = rule,
            None => self.config.exceptions.push(rule),
        }
    }

    fn transfer_dialog(&mut self, ui: &mut Ui, st: &mut TransferState) -> bool {
        let zh = self.zh();
        let title = if st.export {
            tr(zh, "导出配置", "Export configuration")
        } else {
            tr(zh, "导入配置", "Import configuration")
        };
        let busy = st.rx.is_some();
        let legacy = !st.export && st.mode == ImportMode::LegacyMigration;
        let flows = !st.export && st.mode == ImportMode::Flows;
        let room = (ui.size.y - 440.0).clamp(96.0, 240.0);
        let (mut go, mut done, mut pick, mut guide) = (false, false, None, false);
        let close = ui.dialog("transfer", 560.0, (title, ""), tr(zh, "关闭", "Close"), |ui, at, w| {
            let mut y = at.y;
            if !st.export {
                let mut mode = st.mode;
                let modes = [
                    (ImportMode::AppBackup, tr(zh, "Dction 备份", "Dction backup")),
                    (ImportMode::Flows, tr(zh, "流程文件", "Flow file")),
                    (
                        ImportMode::LegacyMigration,
                        tr(zh, "从 Key Manager 迁移", "Migrate from Key Manager"),
                    ),
                ];
                if ui.segmented_left("mode", pos2(at.x, y + CTRL_H / 2.0), &mut mode, &modes, &[]) && !busy {
                    st.mode = mode;
                    st.status = None;
                    ui.redo();
                }
                y += CTRL_H + 16.0;
            }
            let t = if st.export {
                tr(zh, "保存到文件夹", "Save to folder")
            } else if legacy {
                tr(
                    zh,
                    "profiles.kps、settings.dat 或它们所在的文件夹",
                    "profiles.kps, settings.dat, or their folder",
                )
            } else if flows {
                tr(zh, "AI 写的 .dction 文件", ".dction file written by an AI")
            } else {
                tr(zh, "备份所在文件夹", "Backup folder")
            };
            y += ui.label(pos2(at.x, y), t);
            let look = if busy { Look::Disabled } else { Look::Secondary };
            let mut right = pos2(at.x + w, y + CTRL_H / 2.0);
            if !flows && ui.button(&mut right, tr(zh, "选择文件夹", "Choose folder"), look, None) {
                pick = Some(Pick::TransferFolder);
            }
            if flows && ui.button(&mut right, tr(zh, "选择文件", "Choose file"), look, None) {
                pick = Some(Pick::FlowFile);
            }
            if legacy && ui.button(&mut right, tr(zh, "选择文件", "Choose file"), look, None) {
                pick = Some(Pick::TransferFile);
            }
            let r = Rect::from_min_max(pos2(at.x, y), pos2(right.x, y + CTRL_H));
            let opt = TextOpt {
                hint: tr(zh, "输入路径或点击选择", "Type a path or choose one"),
                enabled: !busy,
                ..Default::default()
            };
            if ui.text_box("path", r, &mut st.path, opt).submitted {
                go = true;
            }
            y += CTRL_H + 8.0;

            if legacy {
                let t = tr(
                    zh,
                    "profiles.kps 会追加为新的配置，不覆盖现有内容；settings.dat 只更新全局选项、暂停状态和录制热键。完成后显示迁移报告。",
                    "profiles.kps is added as new profiles without overwriting yours; settings.dat only updates options, pause state and recording hotkeys. A report follows.",
                );
                y += ui.hint(pos2(at.x, y + 4.0), w, t) + 8.0;
            } else if flows {
                let t = tr(
                    zh,
                    "流程会加到当前配置里，不覆盖现有内容；导入后先停用，看过后再启用。可用 Ctrl+Z 撤销。",
                    "Flows are added to the current profile without overwriting anything, and stay off until you turn them on. Ctrl+Z undoes it.",
                );
                y += ui.hint(pos2(at.x, y + 4.0), w, t) + 12.0;
                let t = tr(
                    zh,
                    "还没有文件？把写法说明发给任何 AI，再说你要做什么，让它写成 .dction 文件。",
                    "No file yet? Send the guide to any AI, say what you want done, and ask for a .dction file.",
                );
                y += ui.hint(pos2(at.x, y), w, t) + 8.0;
                let mut left = pos2(at.x, y + CTRL_H / 2.0);
                let t = tr(zh, "复制写法说明", "Copy the guide");
                guide = ui.button_left(&mut left, t, look, Some(Icon::Copy));
                if guide {
                    guide = (ui.clipboard.1)(&crate::ai::file_guide());
                }
                y += CTRL_H;
            } else {
                let t = tr(zh, "包含全局选项", "Include options");
                ui.checkbox(pos2(at.x, y + CTRL_H / 2.0), &mut st.settings, t);
                y += CTRL_H;
                let warn = if st.export {
                    let t = tr(zh, "包含扩展剪贴板内容", "Include extended clipboard contents");
                    if ui.checkbox(pos2(at.x, y + CTRL_H / 2.0), &mut st.clipboard, t).0 {
                        ui.redo();
                    }
                    y += CTRL_H;
                    st.clipboard.then(|| {
                        tr(
                            zh,
                            "剪贴板内容会以明文写入备份文件，其中可能有密码等敏感信息。",
                            "Clipboard contents are saved as plain text and may include passwords.",
                        )
                    })
                } else {
                    Some(tr(
                        zh,
                        "导入会替换现有的全部配置；备份含扩展剪贴板时，剪贴板也会被替换。可用 Ctrl+Z 撤销。",
                        "Importing replaces all current profiles, and the extended clipboard if the backup has one. Ctrl+Z undoes it.",
                    ))
                };
                if let Some(t) = warn {
                    y += 4.0 + ui.banner(pos2(at.x, y + 4.0), w, Note::Warning, t);
                }
            }
            if let Some((note, s)) = &st.status {
                y += 12.0;
                y += ui.fit_scroll("report", pos2(at.x, y), w, room, |ui, top, w| ui.banner(top, w, *note, s));
            }

            y += 20.0;
            let mut right = pos2(at.x + w, y + CTRL_H / 2.0);
            let ok = if st.export {
                tr(zh, "导出", "Export")
            } else {
                tr(zh, "导入", "Import")
            };
            let look = if busy { Look::Disabled } else { Look::Primary };
            go |= ui.button(&mut right, ok, look, None);
            let look = if busy { Look::Disabled } else { Look::Secondary };
            done = ui.button(&mut right, tr(zh, "关闭", "Close"), look, None);
            if busy {
                let t = tr(zh, "处理中…", "Working…");
                ui.text_right(right - vec2(8.0, 0.0), t, font(14.0), ui.pal.text_muted);
            }
            y + CTRL_H - at.y
        });
        if st.export && self.config.options.export_clipboard != st.clipboard {
            self.config.options.export_clipboard = st.clipboard;
            // 选项页可能正有未保存的更改，只跟着改这一项
            self.options.opts.export_clipboard = st.clipboard;
            self.persist_and_sync();
        }
        if let Some(p) = pick {
            self.pick(p);
        }
        if guide {
            // 通知要等对话框关了才出现，所以写在这里
            let t = tr(zh, "已复制，发给 AI 并说明你要做什么。", "Copied. Send it to an AI and say what you want done.");
            st.status = Some((Note::Success, t.into()));
            ui.redo();
        }
        if go && !busy {
            if st.path.trim().is_empty() {
                let t = match flows {
                    true => tr(zh, "请先选择文件", "Choose a file first"),
                    false => tr(zh, "请先选择文件夹", "Choose a folder first"),
                };
                st.status = Some((Note::Error, t.into()));
            } else {
                self.start_transfer(st);
            }
            ui.redo();
        }
        (close || done) && !busy
    }

    pub(super) fn open_glass(&mut self, dark: bool) {
        let old = *self.prefs.material.look(dark);
        self.dialog = Some(Dialog::Glass(GlassEdit { dark, old }));
    }

    /// 亚克力的三个参数，边调边看；取消时恢复原样。
    fn glass_dialog(&mut self, ui: &mut Ui, st: &mut GlassEdit) -> bool {
        let zh = self.zh();
        let title = glass_title(self.prefs.material.kind, st.dark, zh);
        let hint = tr(
            zh,
            "0 超薄，33 薄，67 标准，100 厚，实时预览",
            "0 ultra thin, 33 thin, 67 regular, 100 thick; live preview",
        );
        let look = self.prefs.material.look_mut(st.dark);
        let mut go = None;
        let close = ui.dialog("glass", 440.0, (&title, hint), tr(zh, "关闭", "Close"), |ui, at, w| {
            let mut y = at.y;
            for (name, v) in [
                (tr(zh, "材质厚度", "Material thickness"), &mut look.thickness),
                (tr(zh, "强调色浓度", "Accent color strength"), &mut look.accent),
                (tr(zh, "底色浓度", "Surface color strength"), &mut look.fill),
            ] {
                let mid = y + CTRL_H / 2.0;
                ui.text(pos2(at.x, mid), name, font(14.0), ui.pal.text, w - 120.0);
                let mut n = *v as u32;
                ui.number(name, &mut pos2(at.x + w, mid), &mut n, 100, " %");
                let r = Rect::from_min_size(pos2(at.x - 8.0, y + CTRL_H + 2.0), vec2(w + 16.0, 24.0));
                let mut f = n as f32;
                if ui.slider(name, r, &mut f, 0.0, 100.0, 1.0) {
                    n = f.round() as u32;
                }
                *v = n.min(100) as u8;
                y += CTRL_H + 40.0;
            }
            y += 4.0;
            let mut left = pos2(at.x, y + CTRL_H / 2.0);
            if ui.button_left(&mut left, tr(zh, "恢复默认", "Reset"), Look::Ghost, None) {
                let d = GlassLook::default();
                (look.thickness, look.accent, look.fill) = (d.thickness, d.accent, d.fill);
                ui.redo();
            }
            go = ui.footer(pos2(at.x, y), w, tr(zh, "应用", "Apply"), Look::Primary);
            y + CTRL_H - at.y
        });
        match go {
            Some(true) => {
                self.mark_state_dirty();
                true
            }
            None if !close => false,
            _ => {
                *look = st.old;
                true
            }
        }
    }

    fn about_dialog(&mut self, ui: &mut Ui) -> bool {
        let zh = self.zh();
        let (mut check, mut install, mut notes) = (false, false, false);
        let u = &self.updates;
        let found = u.available.is_some();
        let progress = u.progress.as_ref().and_then(|p| {
            let t = p.total.filter(|t| *t > 0)?;
            Some(p.downloaded as f32 / t as f32)
        });
        let close = ui.dialog("about", 416.0, (tr(zh, "关于", "About"), ""), tr(zh, "关闭", "Close"), |ui, at, w| {
            let pal = ui.pal;
            app_mark(ui, at + Vec2::splat(24.0), 48.0);
            ui.text(at + vec2(64.0, 14.0), "Dction", strong(16.0), pal.text, 200.0);
            let v = format!(
                "{} · DKMaterial {}",
                updater::CURRENT_VERSION,
                super::material::DKMATERIAL_VERSION
            );
            ui.text(at + vec2(64.0, 36.0), &v, font(12.0), pal.text_hint, w - 64.0);
            let mut y = at.y + 64.0;
            let t = tr(
                zh,
                "键盘和鼠标重映射、按键宏、文本模板、弹出菜单与扩展剪贴板。",
                "Key and mouse remapping, macros, text templates, popup menus and an extended clipboard.",
            );
            y += ui.paragraph(pos2(at.x, y), t, font(13.0), pal.text_muted, w) + 12.0;
            let c = if found { pal.accent } else { pal.text_hint };
            y += ui.paragraph(pos2(at.x, y), &u.status, font(12.0), c, w) + 8.0;
            if u.downloading {
                ui.progress(Rect::from_min_size(pos2(at.x, y), vec2(w, 4.0)), progress.unwrap_or(0.0));
                y += 12.0;
            }
            y += 12.0;
            let mut right = pos2(at.x + w, y + CTRL_H / 2.0);
            if !u.downloading {
                if found {
                    let t = tr(zh, "下载并安装", "Download and install");
                    install = ui.button(&mut right, t, Look::Primary, None);
                } else if u.checking {
                    ui.button(&mut right, tr(zh, "正在检查…", "Checking…"), Look::Disabled, None);
                } else {
                    let t = tr(zh, "检查更新", "Check for updates");
                    check = ui.button(&mut right, t, Look::Secondary, None);
                }
            }
            if found {
                notes = ui.button(&mut right, tr(zh, "查看发布说明", "Release notes"), Look::Ghost, None);
            }
            y + CTRL_H - at.y
        });
        if check {
            self.start_update_check(false);
        }
        if install {
            self.start_update_download();
        }
        if let (true, Some(i)) = (notes, &self.updates.available) {
            updater::open_release_page(&i.release_url);
        }
        close
    }

    // ------------------------------------------------------------ 确认

    fn rule_name(&self, i: u64) -> String {
        let rule = self.config.exceptions.iter().find(|e| e.id == i);
        rule.map(|e| e.label(self.zh())).unwrap_or_default()
    }

    fn confirm_text(&self, c: &Confirm) -> (&'static str, String, &'static str) {
        let zh = self.zh();
        let profile = &self.config.active_profile().name;
        let delete = tr(zh, "删除", "Delete");
        match c {
            Confirm::DeleteNode(i) => {
                let node = find_node(&self.config.active_profile().items, *i);
                let name = node.map(|n| n.name.as_str()).unwrap_or_default();
                let n = node.map(count_descendants).unwrap_or_default();
                let t = if zh {
                    format!(
                        "确定删除文件夹“{name}”及其全部 {n} 个子项吗？删除后可通过 Ctrl+Z 撤销。"
                    )
                } else {
                    format!(
                        "Delete folder \"{name}\" and all {n} item(s) inside? Ctrl+Z undoes this."
                    )
                };
                (tr(zh, "删除文件夹", "Delete folder"), t, delete)
            }
            Confirm::DeleteAll => {
                let t = if zh {
                    format!("确定删除配置文件“{profile}”中的全部动作与文件夹吗？删除后可通过 Ctrl+Z 撤销。")
                } else {
                    format!("Delete all actions in profile \"{profile}\"? Ctrl+Z undoes this.")
                };
                (
                    tr(zh, "清空当前配置", "Delete all"),
                    t,
                    tr(zh, "全部删除", "Delete all"),
                )
            }
            Confirm::DeleteProfile => {
                let t = if zh {
                    format!("确定删除配置文件“{profile}”及其全部动作吗？删除后可通过 Ctrl+Z 撤销。")
                } else {
                    format!("Delete profile \"{profile}\" and all its actions? Ctrl+Z undoes this.")
                };
                (tr(zh, "删除配置文件", "Delete profile"), t, delete)
            }
            Confirm::DeleteRule(i) => {
                let name = self.rule_name(*i);
                let n = count_exception_refs(&self.config, *i);
                let t = if zh {
                    format!("确定删除例外规则“{name}”吗？有 {n} 个动作引用它，删除后这些动作将改为在所有程序中生效。可通过 Ctrl+Z 撤销。")
                } else {
                    format!("Delete exception \"{name}\"? {n} action(s) reference it and will apply everywhere afterwards. Ctrl+Z undoes this.")
                };
                (tr(zh, "删除例外规则", "Delete exception"), t, delete)
            }
            Confirm::DeleteParam(name) => {
                let n = self.param_uses(name);
                let t = if zh {
                    format!("参数“{name}”用在 {n} 处，删除后那些地方会变成空的。删除后可通过 Ctrl+Z 撤销。")
                } else {
                    format!("\"{name}\" is used in {n} place(s), which will become empty. Ctrl+Z undoes this.")
                };
                (tr(zh, "删除参数", "Delete parameter"), t, delete)
            }
            Confirm::DeleteSecret(name) => {
                let t = if zh {
                    format!("确定删除“{name}”吗？用到它的动作会停在那一步之前。删除后不能撤销，要用就得重新填写。")
                } else {
                    format!("Delete \"{name}\"? Actions that use it will not run. This cannot be undone; you would have to enter it again.")
                };
                (tr(zh, "删除保密内容", "Delete secret"), t, delete)
            }
        }
    }

    pub(super) fn show_confirm(&mut self, ui: &mut Ui) {
        let Some(c) = self.confirm.take() else { return };
        let zh = self.zh();
        let (title, body, ok) = self.confirm_text(&c);
        let mut go = None;
        let close = ui.dialog(
            "confirm",
            432.0,
            (title, ""),
            tr(zh, "关闭", "Close"),
            |ui, at, w| {
                let h = ui.paragraph(at, &body, font(14.0), ui.pal.text_muted, w) + 20.0;
                go = ui.footer(at + vec2(0.0, h), w, ok, Look::Danger);
                h + CTRL_H
            },
        );
        match (go, close) {
            (Some(true), _) => {
                self.confirmed(c);
                ui.redo();
            }
            (None, false) => self.confirm = Some(c),
            _ => ui.redo(),
        }
    }

    pub(super) fn confirmed(&mut self, c: Confirm) {
        let zh = self.zh();
        match c {
            Confirm::DeleteNode(i) => self.delete_node(i),
            Confirm::DeleteAll => {
                self.push_undo(tr(zh, "清空当前配置", "Delete all").into());
                self.config.active_profile_mut().items.clear();
                self.actions.selected = None;
                self.persist_and_sync();
                self.toast_undo(tr(zh, "已清空当前配置", "Profile cleared").into());
            }
            Confirm::DeleteProfile if self.config.profiles.len() > 1 => {
                let name = self.config.active_profile().name.clone();
                self.push_undo(if zh {
                    format!("删除配置文件“{name}”")
                } else {
                    format!("Delete profile \"{name}\"")
                });
                let i = self.config.active_profile_idx;
                self.config.profiles.remove(i);
                self.config.active_profile_idx = i.min(self.config.profiles.len() - 1);
                self.select_first();
                self.persist_and_sync();
                self.toast_undo(if zh {
                    format!("已删除配置文件“{name}”")
                } else {
                    format!("Deleted profile \"{name}\"")
                });
            }
            Confirm::DeleteProfile => {}
            Confirm::DeleteParam(name) => self.delete_param(&name),
            Confirm::DeleteSecret(name) => match crate::vault::remove(&name) {
                Ok(()) => self.toast(Tone::Info, match zh {
                    true => format!("已删除“{name}”"),
                    false => format!("Deleted \"{name}\""),
                }),
                Err(e) => self.toast(Tone::Error, e),
            },
            Confirm::DeleteRule(i) => {
                let name = self.rule_name(i);
                self.push_undo(if zh {
                    format!("删除例外规则“{name}”")
                } else {
                    format!("Delete exception \"{name}\"")
                });
                self.config.exceptions.retain(|e| e.id != i);
                reset_exception_refs(&mut self.config, i);
                if let Some(ed) = &mut self.editor {
                    let scope = &mut ed.node.condition.scope;
                    if *scope == ExceptionScope::Exception(i) {
                        *scope = ExceptionScope::Everywhere;
                    }
                }
                if self.rule.as_ref().is_some_and(|r| r.rule.id == i) {
                    self.rule = None;
                }
                self.persist_and_sync();
                self.toast_undo(if zh {
                    format!("已删除例外规则“{name}”")
                } else {
                    format!("Deleted exception \"{name}\"")
                });
            }
        }
    }

    /// 配置被整个换掉后，各页的草稿不再对得上。
    pub(super) fn reset_pages(&mut self) {
        self.rule = None;
        self.mods = None;
        self.options = OptionsState::new(&self.config);
        self.actions.cache = None;
    }
}
