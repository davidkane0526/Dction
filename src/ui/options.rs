//! 选项页。外观与窗口行为立即生效；`AppOptions` 的更改经底部保存栏提交。

use emath::{pos2, vec2, Pos2, Rect, Vec2};

use super::app::{App, Cmd, Tone};
use super::gfx::font;
use super::icons::Icon;
use super::material::MaterialKind;
use super::state::Page;
use super::theme::{canvas_rgb, ThemeMode};
use super::tr;
use super::text::TextOpt;
use super::ui::{vk, Look, Rows, Ui, CTRL_H};
use super::widgets::Note;
use crate::keys::vk_name;
use crate::model::{AppConfig, AppOptions, UiLanguage};
use crate::remote;
use crate::updater::{self, UpdateChannel};
use crate::win_engine::apply_startup_registry;

/// 每栏至少这么宽，窗口够宽时分几栏排。
const COL_W: f32 = 510.0;
const COL_GAP: f32 = 20.0;
/// 分类标签和搜索框占的高度。
const TABS_H: f32 = 48.0;
pub(super) const SAVE_BAR_H: f32 = 56.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Capture {
    Start,
    Stop,
}

/// 选项的分类。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OptTab {
    #[default]
    General,
    Actions,
    Outside,
    Upkeep,
}

/// 选项页正看着哪里；换页时只清掉搜索。
#[derive(Default)]
pub struct OptView {
    pub tab: OptTab,
    pub find: String,
}

pub struct OptionsState {
    pub opts: AppOptions,
    capture: Option<Capture>,
    error: Option<String>,
}

impl OptionsState {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            opts: cfg.options.clone(),
            capture: None,
            error: None,
        }
    }

    /// 正在等用户按下录制热键。
    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }

    pub fn capture_key(&mut self, vk: u16) {
        match self.capture.take() {
            Some(Capture::Start) => self.opts.record_start_vk = vk,
            Some(Capture::Stop) => self.opts.record_stop_vk = vk,
            None => {}
        }
    }

    pub fn cancel_capture(&mut self) {
        self.capture = None;
    }
}

/// 深浅色分开保存的参数，名称后注明是哪一份。
fn themed(name: &str, dark: bool, zh: bool) -> String {
    match (zh, dark) {
        (true, true) => format!("{name}（深色模式）"),
        (true, false) => format!("{name}（浅色模式）"),
        (false, true) => format!("{name} (dark mode)"),
        (false, false) => format!("{name} (light mode)"),
    }
}

pub(super) fn glass_title(kind: MaterialKind, dark: bool, zh: bool) -> String {
    let name = match kind {
        MaterialKind::PersistentAcrylic => tr(zh, "常驻亚克力参数", "Persistent acrylic parameters"),
        _ => tr(zh, "桌面亚克力参数", "Desktop acrylic parameters"),
    };
    themed(name, dark, zh)
}

fn slider_row(
    ui: &mut Ui,
    rows: &mut Rows,
    (title, desc): (&str, &str),
    value: &mut f32,
    (lo, hi, step): (f32, f32, f32),
    readout: impl Fn(f32) -> String,
) -> bool {
    let len = (rows.w * 0.3).clamp(176.0, 340.0);
    let right = ui.row(rows, title, desc, len + 56.0);
    let r = Rect::from_min_size(pos2(right.x - len - 56.0, right.y - 12.0), vec2(len, 24.0));
    let changed = ui.slider(title, r, value, lo, hi, step);
    ui.text_right(right, &readout(*value), font(12.0), ui.pal.text_muted);
    changed
}

fn delay_row(ui: &mut Ui, rows: &mut Rows, title: &str, desc: &str, value: &mut u32, max: u32) {
    let len = (rows.w * 0.28).clamp(160.0, 320.0);
    let mut right = ui.row(rows, title, desc, len + 136.0);
    ui.number(title, &mut right, value, max, " ms");
    let r = Rect::from_min_size(pos2(right.x - len, right.y - 12.0), vec2(len, 24.0));
    let mut f = *value as f32;
    if ui.slider(title, r, &mut f, 0.0, max as f32, 1.0) {
        *value = f.round() as u32;
    }
}

impl App {
    pub(super) fn options_page(&mut self, ui: &mut Ui, area: Rect) {
        let zh = self.zh();
        let desc = tr(
            zh,
            "外观立即生效，其余更改需要保存",
            "Appearance applies right away; other changes need saving",
        );
        let top = ui.header(area, Page::Options.title(zh), desc, 0.0) + TABS_H;

        let prefs = self.prefs;
        let bar = self.save_bar_height();
        let dirty = bar > 0.0;
        let view = Rect::from_min_max(
            pos2(area.min.x - 4.0, top),
            pos2(area.max.x + 4.0, area.max.y - bar),
        );
        let full = area.width();
        let cols = (((full + COL_GAP) / (COL_W + COL_GAP)) as usize).clamp(1, 2);
        let w = (full - COL_GAP * (cols - 1) as f32) / cols as f32;
        self.bar = bar;
        self.options_tabs(ui, Rect::from_min_size(pos2(area.min.x, top - TABS_H), vec2(full, CTRL_H)));
        ui.find = self.opt_view.find.split_whitespace().map(str::to_lowercase).collect();
        let finding = !ui.find.is_empty();
        ui.scroll("options", view, |ui, top| {
            let mut at = top + vec2(4.0, 0.0);
            if let Some(e) = self.options.error.clone() {
                at.y += ui.banner(at, full, Note::Error, &e) + 12.0;
            }
            type Group = fn(&mut App, &mut Ui, Pos2, f32, bool) -> f32;
            // 每一类分左右两栏；展开某一项时别的组不会跳到另一栏
            let tabs: [(OptTab, [&[Group]; 2]); 4] = [
                (OptTab::General, [&[Self::appearance], &[Self::language, Self::startup]]),
                (OptTab::Actions, [&[Self::remapping], &[Self::recording, Self::delays]]),
                (OptTab::Outside, [&[Self::assistants], &[Self::external]]),
                (OptTab::Upkeep, [&[Self::update_group], &[Self::backup]]),
            ];
            let mut ends = [at.y; 2];
            for (tab, sides) in tabs {
                if !finding && tab != self.opt_view.tab {
                    continue;
                }
                for (i, side) in sides.iter().enumerate() {
                    let i = i.min(cols - 1);
                    for g in *side {
                        let p = pos2(at.x + (w + COL_GAP) * i as f32, ends[i]);
                        ends[i] = g(self, ui, p, w, zh);
                    }
                }
            }
            let bottom = ends[0].max(ends[1]);
            if finding && bottom == at.y {
                let c = pos2(view.center().x, top.y + view.height() / 2.0 - 24.0);
                let t = tr(zh, "没有匹配的选项", "No matching options");
                ui.empty(c, Icon::Search, t, tr(zh, "换个词试试", "Try another word"), None);
            }
            bottom - top.y
        });
        ui.find.clear();
        if dirty {
            let r = Rect::from_min_max(pos2(area.min.x, area.max.y - bar), area.max);
            match ui.save_bar(r, tr(zh, "保存选项", "Save options")) {
                Some(true) => self.save_options(zh),
                Some(false) => self.options = OptionsState::new(&self.config),
                None => {}
            }
        }
        if (self.save_bar_height() > 0.0) != dirty {
            ui.redo();
        }
        if self.prefs != prefs {
            self.mark_state_dirty();
            // 主题与材质在绘制前解析，换一帧再画
            ui.redo();
        }
    }

    /// 左边是分类，右边是搜索；搜索时看的是全部分类。
    fn options_tabs(&mut self, ui: &mut Ui, r: Rect) {
        let zh = self.zh();
        let v = &mut self.opt_view;
        let tabs = [
            (Some(OptTab::General), tr(zh, "通用", "General")),
            (Some(OptTab::Actions), tr(zh, "按键与动作", "Keys and actions")),
            (Some(OptTab::Outside), tr(zh, "AI 与外部", "AI and links")),
            (Some(OptTab::Upkeep), tr(zh, "更新与备份", "Updates and backup")),
        ];
        let icons = [Icon::Sliders, Icon::Keyboard, Icon::Assistant, Icon::Refresh];
        let mut tab = v.find.trim().is_empty().then_some(v.tab);
        ui.name_next(tr(zh, "分类", "Section"));
        let left = pos2(r.min.x, r.center().y);
        if ui.segmented_left("tabs", left, &mut tab, &tabs, &icons) {
            v.tab = tab.unwrap_or_default();
            v.find.clear();
            ui.blur();
            ui.scroll_home("options");
            ui.redo();
        }
        let used = ui.segments_width(&tabs, &icons) + 16.0;
        let w = (r.width() - used).clamp(110.0, 260.0);
        let b = Rect::from_min_max(pos2(r.max.x - w, r.min.y), r.max);
        let filled = !v.find.is_empty();
        let clear = Rect::from_center_size(pos2(b.max.x - 16.0, b.center().y), Vec2::splat(24.0));
        if filled {
            let tip = tr(zh, "清除搜索", "Clear search");
            if ui.icon_button("clear", clear, Icon::Close, false, tip).clicked {
                v.find.clear();
                ui.redo();
            }
        }
        if ui.shortcut(b'F' as u16, true, false, false) {
            ui.focus_text("find");
            ui.redo();
        }
        let opt = TextOpt {
            hint: tr(zh, "搜索选项", "Search options"),
            icon: Some(Icon::Search),
            right: if filled { 20.0 } else { 40.0 },
            ..Default::default()
        };
        let out = ui.text_box("find", b, &mut v.find, opt);
        if !filled && !out.focused {
            let c = ui.pal.text_hint;
            ui.text_right(pos2(b.max.x - 12.0, b.center().y), "Ctrl F", font(11.0), c);
        }
        if out.changed {
            ui.scroll_home("options");
            ui.redo();
        }
        if out.focused && ui.input.take_if(|k| k.vk == vk::ESCAPE).is_some() {
            v.find.clear();
            ui.blur();
            ui.redo();
        }
    }

    fn appearance(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        let status = self.material_status.clone();
        let prefs = &mut self.prefs;
        let (mut tune, mut color) = (false, None);
        let dark = ui.pal.dark;
        let end = ui.group(tr(zh, "外观", "Appearance"), at, w, |ui, rows| {
            let words = tr(zh, "浅色 深色 跟随系统", "light dark system");
            let right = ui.row(rows.icon(Icon::Theme).words(words), tr(zh, "主题", "Theme"), "", 232.0);
            ui.segmented(
                "theme",
                right,
                &mut prefs.theme_mode,
                &[
                    (ThemeMode::Light, tr(zh, "浅色", "Light")),
                    (ThemeMode::Dark, tr(zh, "深色", "Dark")),
                    (ThemeMode::System, tr(zh, "跟随系统", "System")),
                ],
            );
            let kinds: Vec<_> = MaterialKind::ALL
                .iter()
                .map(|k| (*k, k.display_name(zh)))
                .collect();
            let title = tr(zh, "窗口材质", "Window material");
            let words = kinds.iter().map(|k| k.1).collect::<Vec<_>>().join(" ");
            let right = ui.row(rows.icon(Icon::Layers).words(&words), title, &status, 200.0);
            let m = &mut prefs.material;
            ui.dropdown("material", right, 192.0, &mut m.kind, &kinds);

            let glass = m.kind.supports_glass_style_and_tone();
            if glass {
                let title = glass_title(m.kind, dark, zh);
                let desc = tr(
                    zh,
                    "材质厚度、强调色浓度和底色浓度",
                    "Thickness, accent color and surface color",
                );
                let mut right = ui.row(rows.icon(Icon::Sliders), &title, desc, 120.0);
                tune = ui.button(&mut right, tr(zh, "调节…", "Adjust…"), Look::Secondary, None);
            }
            if glass || m.kind.is_translucent() {
                let look = m.look_mut(dark);
                let (name, v) = match glass {
                    true => (tr(zh, "底色浓度", "Surface color strength"), &mut look.fill),
                    false => (tr(zh, "背景不透明度", "Background opacity"), &mut look.opacity),
                };
                let mut f = *v as f32;
                let title = themed(name, dark, zh);
                slider_row(ui, rows.icon(Icon::Droplet), (&title, ""), &mut f, (0.0, 100.0, 1.0), |v| {
                    format!("{v:.0}%")
                });
                *v = f as u8;
            }
            if !glass {
                let look = m.look_mut(dark);
                let title = themed(tr(zh, "背景颜色", "Background color"), dark, zh);
                let desc = match look.color {
                    Some(c) => format!("#{c:06X}"),
                    None => tr(zh, "跟随主题", "Follows the theme").to_string(),
                };
                let mut right = ui.row(rows.icon(Icon::Theme), &title, &desc, 220.0);
                if ui.button(&mut right, tr(zh, "选择…", "Choose…"), Look::Secondary, None) {
                    color = Some(look.color.unwrap_or(canvas_rgb(dark)));
                }
                if look.color.is_some()
                    && ui.button(&mut right, tr(zh, "跟随主题", "Use theme"), Look::Ghost, None)
                {
                    look.color = None;
                }
            }
            if m.kind.is_translucent() {
                ui.switch_row(
                    rows.icon(Icon::Layers),
                    tr(zh, "浮起效果", "Raised menus"),
                    tr(
                        zh,
                        "菜单、对话框和提示像 Windows 菜单那样带细描边和阴影",
                        "Menus, dialogs and tips get the outline and shadow of Windows menus",
                    ),
                    &mut m.elevated,
                );
            }
        });
        if tune {
            self.open_glass(dark);
            ui.redo();
        }
        if let Some(now) = color {
            self.cmds.push(Cmd::PickColor { dark, now });
        }
        end
    }

    fn language(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        ui.group(tr(zh, "语言", "Language"), at, w, |ui, rows| {
            let right = ui.row(rows.icon(Icon::Language).words("中文 English"), tr(zh, "界面语言", "Display language"), "", 200.0);
            let mut lang = self.config.language;
            let langs = [
                (UiLanguage::Chinese, "简体中文"),
                (UiLanguage::English, "English"),
            ];
            if ui.segmented("language", right, &mut lang, &langs) {
                self.config.language = lang;
                self.persist_and_sync();
                ui.redo();
            }
        })
    }

    fn startup(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        let (o, prefs) = (&mut self.options.opts, &mut self.prefs);
        ui.group(tr(zh, "启动与窗口", "Startup and window"), at, w, |ui, rows| {
            ui.switch_row(
                rows.icon(Icon::Rocket),
                tr(zh, "随 Windows 启动", "Launch when Windows starts"),
                "",
                &mut o.launch_on_startup,
            );
            ui.switch_row(
                rows.icon(Icon::Taskbar),
                tr(zh, "在任务栏显示图标", "Show in the taskbar"),
                tr(
                    zh,
                    "重启 Dction 后生效；关闭后从托盘图标或再次运行 Dction 打开窗口",
                    "Applies after a restart; when off, use the tray icon or run Dction again",
                ),
                &mut o.show_in_taskbar,
            );
            ui.switch_row(
                rows.icon(Icon::Keep),
                tr(zh, "关闭窗口后继续在后台运行", "Keep running when closed"),
                tr(
                    zh,
                    "映射不会中断；关闭此项后，关窗即退出",
                    "Remapping stays on; when off, closing the window quits",
                ),
                &mut prefs.close_to_tray,
            );
            ui.switch_row(
                rows.icon(Icon::Tray),
                tr(zh, "显示托盘图标", "Show the tray icon"),
                tr(
                    zh,
                    "关闭后，再次运行 Dction 即可打开窗口",
                    "When off, run Dction again to open the window",
                ),
                &mut prefs.show_tray_icon,
            );
        })
    }

    fn recording(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        let st = &mut self.options;
        ui.group(tr(zh, "录制热键", "Recording hotkeys"), at, w, |ui, rows| {
            for (which, title, desc) in [
                (Capture::Start, tr(zh, "开始录制", "Start recording"), ""),
                (
                    Capture::Stop,
                    tr(zh, "停止录制", "Stop recording"),
                    tr(
                        zh,
                        "可与开始键相同，按一次开始、再按一次停止",
                        "May match the start key to toggle recording",
                    ),
                ),
            ] {
                let vk = match which {
                    Capture::Start => st.opts.record_start_vk,
                    Capture::Stop => st.opts.record_stop_vk,
                };
                let on = st.capture == Some(which);
                let icon = match which {
                    Capture::Start => Icon::Record,
                    Capture::Stop => Icon::Stop,
                };
                let right = ui.row(rows.icon(icon), title, desc, 176.0);
                let listening = on.then(|| tr(zh, "按下按键…", "Press a key…"));
                let r = Rect::from_min_size(pos2(right.x - 168.0, right.y - 16.0), vec2(168.0, CTRL_H));
                if ui.key_field(title, r, &vk_name(vk), "", listening).clicked {
                    st.capture = (!on).then_some(which);
                }
            }
        })
    }

    fn delays(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        let o = &mut self.options.opts;
        ui.group(tr(zh, "动作延时", "Action delays"), at, w, |ui, rows| {
            let t = tr(zh, "按键序列每步间隔", "Key sequence step");
            delay_row(ui, rows.icon(Icon::Sequence), t, "", &mut o.key_sequence_delay_ms, 3000);
            let t = tr(zh, "模拟输入每字间隔", "Typed character");
            delay_row(ui, rows.icon(Icon::TypeText), t, "", &mut o.type_text_delay_ms, 3000);
            let t = tr(zh, "粘贴与获取文本", "Paste and read text");
            let d = tr(
                zh,
                "粘贴出旧内容时，调到 100 至 1000 ms",
                "Raise to 100–1000 ms if old contents get pasted",
            );
            delay_row(ui, rows.icon(Icon::PasteText), t, d, &mut o.paste_delay_ms, 10_000);
        })
    }

    fn remapping(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        let o = &mut self.options.opts;
        ui.group(tr(zh, "重映射", "Remapping"), at, w, |ui, rows| {
            let t = tr(zh, "执行后恢复修饰键状态", "Restore modifiers after an action");
            ui.switch_row(rows.icon(Icon::ModifierKey), t, "Alt / Ctrl / Shift / Win", &mut o.restore_modifiers);
            let t = tr(
                zh,
                "处理其他程序模拟的键盘按键",
                "Remap keys sent by other programs",
            );
            ui.switch_row(rows.icon(Icon::Keyboard), t, "", &mut o.remap_programmatic_keys);
            let t = tr(
                zh,
                "处理其他程序模拟的鼠标按键",
                "Remap mouse buttons sent by other programs",
            );
            let d = tr(
                zh,
                "可能与部分自动文本替换工具互相触发",
                "May loop with some text-expansion tools",
            );
            ui.switch_row(rows.icon(Icon::Mouse), t, d, &mut o.remap_programmatic_mouse);
            let t = tr(zh, "粘贴后恢复原剪贴板", "Restore the clipboard after pasting");
            let d = tr(
                zh,
                "个别特殊格式可能无法完整恢复",
                "Some custom formats may not be fully restored",
            );
            ui.switch_row(rows.icon(Icon::Clipboard), t, d, &mut o.restore_clipboard);
            let t = tr(zh, "动作没做成时提示", "Tell me when an action stops");
            let d = tr(
                zh,
                "在屏幕右下角说明停在哪一步、为什么",
                "Shows which step stopped and why, at the bottom right",
            );
            ui.switch_row(rows.icon(Icon::Warning), t, d, &mut o.tell_failures);
        })
    }

    fn external(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        let o = &mut self.options.opts;
        ui.group(tr(zh, "外部调用", "External calls"), at, w, |ui, rows| {
            let t = tr(zh, "允许用 dction:// 网址触发", "Allow dction:// links");
            let d = tr(
                zh,
                "打开后，网页和其他程序都能用网址触发；只对触发方式选了“外部调用”的动作有效",
                "Web pages and other programs can then start actions whose trigger is \"External call\"",
            );
            ui.switch_row(rows.icon(Icon::Link), t, d, &mut o.allow_links);
        })
    }

    fn assistants(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        let saved = self.config.options.allow_ai;
        let o = &mut self.options.opts;
        let mut copied = false;
        let y = ui.group(tr(zh, "AI 助手", "AI assistants"), at, w, |ui, rows| {
            let t = tr(zh, "允许 AI 助手编排动作", "Let AI assistants build actions");
            let d = match o.ai_full {
                true => tr(
                    zh,
                    "AI 能看到动作内容和窗口里的文字，看不到保密内容",
                    "They can see your actions and text in windows, but not secrets",
                ),
                false => tr(
                    zh,
                    "AI 能看到动作内容和窗口里的文字，看不到保密内容。它写的动作要你启用才会执行",
                    "They can see your actions and text in windows, but not secrets. What they build stays off until you turn it on",
                ),
            };
            ui.switch_row(rows.icon(Icon::Assistant), t, d, &mut o.allow_ai);
            if o.allow_ai {
                let t = tr(zh, "完全权限", "Full access");
                let d = tr(
                    zh,
                    "AI 可以自己启用、执行和删除动作，包括运行脚本，也能查看其他程序的内存和系统崩溃记录",
                    "They can turn on, run and delete actions themselves, scripts included, and look at other programs' memory and system crash records",
                );
                ui.switch_row(rows.icon(Icon::Lock), t, d, &mut o.ai_full);
            }
            if !saved || !o.allow_ai {
                return;
            }
            let exe = std::env::current_exe().unwrap_or_default().display().to_string();
            for (title, desc, text) in [
                (
                    "Claude Code",
                    tr(zh, "在终端里运行一次", "Run once in a terminal"),
                    crate::mcp::setup_command(&exe),
                ),
                (
                    tr(zh, "其他 AI 软件", "Other AI apps"),
                    tr(zh, "支持 MCP 的都行，贴进它的 MCP 设置", "Any app with MCP; paste into its MCP settings"),
                    crate::mcp::setup_json(&exe),
                ),
            ] {
                let mut right = ui.row(rows.icon(Icon::Copy), title, desc, 96.0);
                ui.scoped(title, |ui| {
                    if ui.button(&mut right, tr(zh, "复制", "Copy"), Look::Secondary, None) {
                        copied = (ui.clipboard.1)(&text);
                    }
                });
            }
        });
        if copied {
            self.toast(Tone::Success, tr(zh, "已复制", "Copied").into());
        }
        y
    }

    fn backup(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        ui.group(tr(zh, "备份", "Backup"), at, w, |ui, rows| {
            let d = tr(
                zh,
                "也可以从 ATNSOFT Key Manager 迁移",
                "Also migrates from ATNSOFT Key Manager",
            );
            let mut right = ui.row(rows.icon(Icon::Archive), tr(zh, "导入与导出", "Import and export"), d, 208.0);
            for (t, icon, export) in [
                (tr(zh, "导出", "Export"), Icon::Export, true),
                (tr(zh, "导入", "Import"), Icon::Import, false),
            ] {
                if ui.button(&mut right, t, Look::Secondary, Some(icon)) {
                    self.open_transfer(export);
                }
            }
        })
    }

    fn update_group(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        ui.group(tr(zh, "更新", "Updates"), at, w, |ui, rows| {
            let source = if zh {
                format!("从 GitHub {} 获取", updater::GITHUB_REPO)
            } else {
                format!("From GitHub {}", updater::GITHUB_REPO)
            };
            let busy = self.updates.downloading;
            let mut channel = self.prefs.update_channel;
            let hint = match channel {
                UpdateChannel::Stable => tr(zh, "只收正式发布的版本", "Only finished releases"),
                UpdateChannel::Beta => tr(
                    zh,
                    "更早用到新功能，可能不稳定；也会收到更新的稳定版",
                    "New features earlier, possibly unstable; newer stable versions too",
                ),
            };
            let words = tr(zh, "稳定版 测试版", "stable beta");
            let right = ui.row(rows.icon(Icon::Beta).words(words), tr(zh, "更新通道", "Update channel"), hint, 176.0);
            let channels = [
                (UpdateChannel::Stable, tr(zh, "稳定版", "Stable")),
                (UpdateChannel::Beta, tr(zh, "测试版", "Beta")),
            ];
            if ui.segmented("update-channel", right, &mut channel, &channels) && !busy {
                self.set_update_channel(channel);
            }
            let status = self.updates.status.clone();
            let mut right = ui.row(rows.icon(Icon::Refresh), &status, &source, 224.0);
            let found = self
                .updates
                .available
                .as_ref()
                .map(|i| (i.release_url.clone(), i.notes.trim().to_owned()));
            match &found {
                Some((url, _)) if !self.updates.downloading => {
                    let t = tr(zh, "立即更新", "Update now");
                    if ui.button(&mut right, t, Look::Primary, None) {
                        self.start_update_download();
                    }
                    let t = tr(zh, "查看说明", "Release notes");
                    if ui.button(&mut right, t, Look::Ghost, None) {
                        updater::open_release_page(url);
                    }
                }
                Some(_) => {}
                None if self.updates.checking => {
                    let t = tr(zh, "正在检查…", "Checking…");
                    ui.button(&mut right, t, Look::Disabled, None);
                }
                None => {
                    let t = tr(zh, "检查更新", "Check for updates");
                    if ui.button(&mut right, t, Look::Secondary, None) {
                        self.start_update_check(false);
                    }
                }
            }
            if let Some(p) = self.updates.progress.as_ref().filter(|_| !ui.hidden()) {
                let f = match p.total {
                    Some(t) if t > 0 => p.downloaded as f32 / t as f32,
                    _ => 0.0,
                };
                ui.progress(
                    Rect::from_min_size(pos2(rows.x, rows.y), vec2(rows.w, 4.0)),
                    f,
                );
                rows.y += 16.0;
            }
            if let Some((_, notes)) = found.filter(|(_, n)| !n.is_empty() && !ui.hidden()) {
                let short: String = notes.chars().take(240).collect();
                let c = ui.pal.text_hint;
                rows.y += ui.paragraph(pos2(rows.x, rows.y), &short, font(12.0), c, rows.w) + 12.0;
            }
            ui.switch_row(
                rows.icon(Icon::Clock),
                tr(zh, "启动时检查更新", "Check for updates at startup"),
                tr(
                    zh,
                    "有新版本时提示，不会自动安装",
                    "Tells you about new versions; never installs on its own",
                ),
                &mut self.prefs.auto_check_updates,
            );
        })
    }

    /// 选项页底部保存条占用的高度，没有未保存的更改时为 0。
    pub(super) fn save_bar_height(&self) -> f32 {
        if self.options.opts != self.config.options || self.options.error.is_some() {
            SAVE_BAR_H
        } else {
            0.0
        }
    }

    fn save_options(&mut self, zh: bool) {
        let new = &self.options.opts;
        // 只在这一项真的改了才写注册表；路径变动由启动时修复
        if new.launch_on_startup != self.config.options.launch_on_startup {
            if let Err(e) = apply_startup_registry(new.launch_on_startup) {
                self.options.error = Some(if zh {
                    format!("自启动设置失败，选项未保存：{e}")
                } else {
                    format!("Failed to update startup entry; options not saved: {e}")
                });
                return;
            }
        }
        if new.allow_links != self.config.options.allow_links {
            if let Err(e) = remote::register(new.allow_links) {
                self.options.error = Some(if zh {
                    format!("登记 dction:// 网址失败，选项未保存：{e}")
                } else {
                    format!("Failed to register dction:// links; options not saved: {e}")
                });
                return;
            }
        }
        self.config.options = new.clone();
        self.options.error = None;
        if self.persist_and_sync() {
            self.toast(Tone::Success, tr(zh, "选项已保存", "Options saved").into());
        }
    }
}
