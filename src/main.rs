#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod keys;
mod legacy_import;
mod model;
mod sha256;
mod storage;
mod templates;
mod ui;
mod updater;
mod win_engine;

use std::path::PathBuf;
use ui::platform::{acquire_single_instance, SingleInstance, MAIN_WINDOW_TITLE};
use ui::theme::ThemeMode;
use ui::{KeyManagerApp, LaunchOptions};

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

fn main() -> eframe::Result<()> {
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
        return Ok(());
    }

    if !standalone {
        updater::cleanup_stale_update_files();
    }

    let report = storage::load_config_detailed();
    let config = report.config;
    let mut ui_state = ui::load_ui_state();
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
        load_notice: report.notice,
        load_notice_level: report.notice_level,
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
            Ok(Box::new(KeyManagerApp::new(cc, config, ui_state, launch)))
        }),
    )
}
