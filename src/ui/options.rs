//! 选项页。外观与窗口行为立即生效；`AppOptions` 的更改经底部保存栏提交。

use emath::{pos2, vec2, Pos2, Rect};

use super::app::{App, Tone};
use super::gfx::font;
use super::icons::Icon;
use super::material::MaterialKind;
use super::state::Page;
use super::theme::ThemeMode;
use super::tr;
use super::ui::{Look, Rows, Ui, CTRL_H};
use super::widgets::Note;
use crate::keys::vk_name;
use crate::model::{AppConfig, AppOptions, UiLanguage};
use crate::remote;
use crate::updater::{self, UpdateChannel};
use crate::win_engine::apply_startup_registry;

/// 每栏至少这么宽，窗口够宽时分几栏排。
const COL_W: f32 = 510.0;
const COL_GAP: f32 = 20.0;
pub(super) const SAVE_BAR_H: f32 = 56.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Capture {
    Start,
    Stop,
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
        let top = ui.header(area, Page::Options.title(zh), desc, 0.0);

        let prefs = self.prefs;
        let bar = self.save_bar_height();
        let dirty = bar > 0.0;
        let view = Rect::from_min_max(
            pos2(area.min.x - 4.0, top),
            pos2(area.max.x + 4.0, area.max.y - bar),
        );
        let full = area.width();
        let cols = (((full + COL_GAP) / (COL_W + COL_GAP)) as usize).clamp(1, 3);
        let w = (full - COL_GAP * (cols - 1) as f32) / cols as f32;
        self.bar = bar;
        ui.scroll("options", view, |ui, top| {
            let mut at = top + vec2(4.0, 0.0);
            if let Some(e) = self.options.error.clone() {
                at.y += ui.banner(at, full, Note::Error, &e) + 12.0;
            }
            type Group = fn(&mut App, &mut Ui, Pos2, f32, bool) -> f32;
            let groups: [Group; 10] = [
                Self::appearance,
                Self::language,
                Self::startup,
                Self::recording,
                Self::delays,
                Self::remapping,
                Self::external,
                Self::assistants,
                Self::backup,
                Self::update_group,
            ];
            // 按顺序切成几段，每段一栏；分法固定，展开某一项时别的组不会跳到另一栏
            let cuts: &[usize] = match cols {
                1 => &[10],
                2 => &[4, 10],
                _ => &[3, 6, 10],
            };
            let (mut from, mut bottom) = (0, at.y);
            for (i, to) in cuts.iter().enumerate() {
                let mut p = at + vec2((w + COL_GAP) * i as f32, 0.0);
                for g in &groups[from..*to] {
                    p.y = g(self, ui, p, w, zh);
                }
                (from, bottom) = (*to, bottom.max(p.y));
            }
            bottom - top.y
        });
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

    fn appearance(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        let status = self.material_status.clone();
        let prefs = &mut self.prefs;
        ui.group(tr(zh, "外观", "Appearance"), at, w, |ui, rows| {
            let right = ui.row(rows.icon(Icon::Theme), tr(zh, "主题", "Theme"), "", 232.0);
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
            let right = ui.row(rows.icon(Icon::Layers), title, &status, 200.0);
            let m = &mut prefs.material;
            ui.dropdown("material", right, 192.0, &mut m.kind, &kinds);

            if m.kind.is_translucent() {
                let mut v = m.opacity as f32;
                let text = (
                    tr(zh, "表面不透明度", "Surface opacity"),
                    tr(
                        zh,
                        "数值越低，窗口透出的材质越多",
                        "Lower values let more of the material through",
                    ),
                );
                slider_row(ui, rows.icon(Icon::Droplet), text, &mut v, (30.0, 100.0, 1.0), |v| {
                    format!("{v:.0}%")
                });
                m.opacity = v as u8;
            }
            let pct = |v: f32| format!("{:.0}%", v * 100.0);
            if m.kind.supports_glass_style_and_tone() {
                let native = cfg!(has_dkmaterial_static);
                ui.switch_row(
                    rows.icon(Icon::Gem),
                    tr(zh, "折射玻璃着色", "Refractive glass shading"),
                    tr(
                        zh,
                        "关闭后改用模糊强度和防发灰参数",
                        "Turn off to tune blur and tone instead",
                    ),
                    &mut m.style_new,
                );
                if m.style_new && native {
                    let text = (tr(zh, "玻璃厚度", "Glass thickness"), "");
                    slider_row(ui, rows.icon(Icon::Ruler), text, &mut m.thickness, (0.0, 1.0, 0.01), pct);
                } else {
                    let text = (tr(zh, "模糊强度", "Blur"), "");
                    slider_row(ui, rows.icon(Icon::Blend), text, &mut m.blur, (0.0, 64.0, 1.0), |v| {
                        format!("{v:.0}")
                    });
                    let text = (
                        tr(zh, "防发灰", "Tone contrast"),
                        tr(
                            zh,
                            "压低浅色和深色背景下的灰蒙感",
                            "Reduces grey washout on light and dark backdrops",
                        ),
                    );
                    slider_row(ui, rows.icon(Icon::Contrast), text, &mut m.tone, (0.0, 1.0, 0.01), pct);
                }
            }
            if m.kind.supports_glass_edge() {
                let text = (
                    tr(zh, "边缘高光", "Edge highlight"),
                    tr(
                        zh,
                        "玻璃内缘的高光强度，0% 为关闭",
                        "Inner rim highlight, 0% turns it off",
                    ),
                );
                slider_row(ui, rows.icon(Icon::Edge), text, &mut m.edge, (0.0, 200.0, 1.0), |v| {
                    format!("{v:.0}%")
                });
            }
        })
    }

    fn language(&mut self, ui: &mut Ui, at: Pos2, w: f32, zh: bool) -> f32 {
        ui.group(tr(zh, "语言", "Language"), at, w, |ui, rows| {
            let right = ui.row(rows.icon(Icon::Language), tr(zh, "界面语言", "Display language"), "", 200.0);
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
            let d = tr(
                zh,
                "AI 能看到动作内容和窗口里的文字，看不到保密内容。它写的动作要你启用才会执行",
                "They can see your actions and text in windows, but not secrets. What they build stays off until you turn it on",
            );
            ui.switch_row(rows.icon(Icon::Assistant), t, d, &mut o.allow_ai);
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
            let right = ui.row(rows.icon(Icon::Beta), tr(zh, "更新通道", "Update channel"), hint, 176.0);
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
            if let Some(p) = &self.updates.progress {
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
            if let Some((_, notes)) = found.filter(|(_, n)| !n.is_empty()) {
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
