#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#![cfg_attr(feature = "native-ui", allow(dead_code))] // 与旧界面共用的模块里，有些函数只有旧界面在用

#[cfg(all(feature = "egui-ui", feature = "native-ui"))]
compile_error!("egui-ui 与 native-ui 只能启用一个：加上 --no-default-features");

mod keys;
mod legacy_import;
mod model;
mod sha256;
mod storage;
mod templates;
#[cfg(feature = "egui-ui")]
mod ui;
#[cfg(feature = "native-ui")]
#[path = "native/mod.rs"]
mod ui;
mod updater;
mod win_engine;

use std::path::PathBuf;
use ui::platform::{acquire_single_instance, SingleInstance};
use ui::theme::ThemeMode;
use ui::LaunchOptions;

struct Cli {
    screenshot: Option<PathBuf>,
    open_dialog: Option<String>,
    page: Option<String>,
    updated: bool,
    preview: bool,
    theme: Option<ThemeMode>,
}

const OPEN_DIALOGS: &[&str] = &[
    "editor",
    "options",
    "modifiers",
    "exception",
    "import",
    "export",
    "about",
];

const PAGES: &[&str] = &[
    "actions",
    "exceptions",
    "modifiers",
    "clipboard",
    "logs",
    "options",
];

fn print_usage() {
    eprintln!(
        "Dction\n\nUsage: dction [--screenshot <file.png>] [--open-dialog <name>] [--page <name>] [--theme <light|dark>] [--preview] [--updated]\n\nOptions:\n  --screenshot <file.png>   Render the main window, save a PNG screenshot and exit\n                            (exit code 1 on failure)\n  --open-dialog <name>      Open a dialog at startup: {}\n  --page <name>             Open a sidebar page at startup: {}\n  --theme <light|dark>      Override the theme for this run\n  --preview                 Open the window without hooks, tray icon, updates\n                            or the single-instance lock (UI development)\n  --updated                 Show post-update confirmation toast\n  --help                    Show this help",
        OPEN_DIALOGS.join(", "),
        PAGES.join(", ")
    );
}

/// 严格参数解析：未知参数、缺值、非法对话框/页面名一律报错退出（码 2）。
fn parse_cli_args() -> Result<Cli, String> {
    let mut screenshot = None;
    let mut open_dialog = None;
    let mut page = None;
    let mut updated = false;
    let mut preview = false;
    let mut theme = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--screenshot" {
            let value = args
                .next()
                .ok_or_else(|| "--screenshot requires a file path".to_string())?;
            if value.trim().is_empty() || value.starts_with("--") {
                return Err("--screenshot requires a file path".into());
            }
            screenshot = Some(PathBuf::from(value));
        } else if let Some(rest) = arg.strip_prefix("--screenshot=") {
            if rest.trim().is_empty() {
                return Err("--screenshot requires a file path".into());
            }
            screenshot = Some(PathBuf::from(rest));
        } else if arg == "--open-dialog" {
            let value = args
                .next()
                .ok_or_else(|| "--open-dialog requires a dialog name".to_string())?;
            open_dialog = Some(validate_dialog(value)?);
        } else if let Some(rest) = arg.strip_prefix("--open-dialog=") {
            open_dialog = Some(validate_dialog(rest.to_string())?);
        } else if arg == "--page" {
            let value = args
                .next()
                .ok_or_else(|| "--page requires a page name".to_string())?;
            page = Some(validate_page(value)?);
        } else if let Some(rest) = arg.strip_prefix("--page=") {
            page = Some(validate_page(rest.to_string())?);
        } else if arg == "--theme" {
            let value = args
                .next()
                .ok_or_else(|| "--theme requires light or dark".to_string())?;
            theme = Some(validate_theme(&value)?);
        } else if let Some(rest) = arg.strip_prefix("--theme=") {
            theme = Some(validate_theme(rest)?);
        } else if arg == "--preview" {
            preview = true;
        } else if arg == updater::AFTER_UPDATE_ARG {
            updated = true;
        } else if arg == "--help" || arg == "-h" {
            print_usage();
            std::process::exit(0);
        } else {
            return Err(format!("unknown argument: {arg}"));
        }
    }
    Ok(Cli {
        screenshot,
        open_dialog,
        page,
        updated,
        preview,
        theme,
    })
}

fn validate_theme(name: &str) -> Result<ThemeMode, String> {
    match name {
        "light" => Ok(ThemeMode::Light),
        "dark" => Ok(ThemeMode::Dark),
        _ => Err(format!("unknown theme: {name} (expected light or dark)")),
    }
}

fn validate_dialog(name: String) -> Result<String, String> {
    if OPEN_DIALOGS.contains(&name.as_str()) {
        Ok(name)
    } else {
        Err(format!(
            "unknown dialog: {name} (expected one of: {})",
            OPEN_DIALOGS.join(", ")
        ))
    }
}

fn validate_page(name: String) -> Result<String, String> {
    if PAGES.contains(&name.as_str()) {
        Ok(name)
    } else {
        Err(format!(
            "unknown page: {name} (expected one of: {})",
            PAGES.join(", ")
        ))
    }
}

fn main() {
    let cli = match parse_cli_args() {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("Dction: {e}\n");
            print_usage();
            std::process::exit(2);
        }
    };
    let is_screenshot = cli.screenshot.is_some();
    let standalone = is_screenshot || cli.preview;

    // 单实例：第二实例唤醒已有窗口后退出（截图与预览模式允许并行，不抢占）。
    if !standalone && acquire_single_instance() == SingleInstance::AlreadyRunning {
        return;
    }

    if !standalone {
        updater::cleanup_stale_update_files();
    }

    let report = storage::load_config_detailed();
    let config = report.config;
    let ui_state = ui::load_ui_state();
    #[cfg(feature = "native-ui")]
    let result = {
        let launch = LaunchOptions {
            load_notice: report.notice,
            load_notice_level: report.notice_level,
            screenshot_path: cli.screenshot,
            updated: cli.updated,
            preview: cli.preview,
            theme: cli.theme,
            page: cli.page,
            open_dialog: cli.open_dialog,
        };
        ui::run(config, ui_state, launch)
    };
    #[cfg(feature = "egui-ui")]
    let result = run_egui(cli, config, ui_state, report.notice, report.notice_level);
    if let Err(e) = result {
        eprintln!("Dction: {e}");
        std::process::exit(1);
    }
}

#[cfg(feature = "egui-ui")]
fn run_egui(
    cli: Cli,
    config: model::AppConfig,
    mut ui_state: ui::UiStateFile,
    load_notice: Option<String>,
    load_notice_level: storage::NoticeLevel,
) -> eframe::Result<()> {
    use ui::platform::MAIN_WINDOW_TITLE;
    let is_screenshot = cli.screenshot.is_some();
    let standalone = is_screenshot || cli.preview;
    if let Some(p) = cli.page {
        ui_state.page = p;
    }

    let default_size = [1060.0 * ui::UI_SCALE, 740.0 * ui::UI_SCALE];
    let min_size = [820.0 * ui::UI_SCALE, 580.0 * ui::UI_SCALE];
    let inner_size = ui_state
        .window_size
        .map(|s| [s[0].max(min_size[0]), s[1].max(min_size[1])])
        .unwrap_or(default_size);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(MAIN_WINDOW_TITLE)
        .with_inner_size(inner_size)
        .with_min_inner_size(min_size)
        // show_in_taskbar 在窗口创建时真生效（运行时切换需重启，选项页已注明）
        .with_taskbar(config.options.show_in_taskbar || standalone);

    // Windows 上标题栏由界面自绘，让 DKMaterial 材质铺满整个窗口。
    #[cfg(windows)]
    {
        viewport = viewport.with_decorations(false);
    }

    if !is_screenshot {
        if let Some(pos) = ui_state.window_pos {
            viewport = viewport.with_position(egui::pos2(pos[0], pos[1]));
        }
        // Windows 下始终启用透明表面，便于运行时免重启切换 DKMaterial/DWM 材质；
        // 纯色模式由 clear_color 输出不透明画布色。
        #[cfg(windows)]
        {
            viewport = viewport.with_transparent(true);
        }
    } else {
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }

    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport,
        persist_window: false,
        depth_buffer: 0,
        stencil_buffer: 0,
        multisampling: 0,
        ..Default::default()
    };

    #[cfg(target_os = "macos")]
    if is_screenshot {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        options.event_loop_builder = Some(Box::new(|builder| {
            builder.with_activate_ignoring_other_apps(false);
        }));
    }

    let launch = LaunchOptions {
        load_notice,
        load_notice_level,
        screenshot_path: cli.screenshot,
        open_dialog: cli.open_dialog,
        updated: cli.updated,
        preview: cli.preview,
        theme: cli.theme,
    };
    eframe::run_native(
        MAIN_WINDOW_TITLE,
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_zoom_factor(ui::UI_SCALE);
            Ok(Box::new(ui::KeyManagerApp::new(cc, config, ui_state, launch)))
        }),
    )
}
