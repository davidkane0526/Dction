#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("Dction 只支持 Windows");

mod gesture;
mod keys;
mod legacy_import;
mod model;
mod sha256;
mod snap;
mod storage;
mod templates;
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
    "action",
    "options",
    "modifiers",
    "exception",
    "import",
    "export",
    "apps",
    "about",
];

const PAGES: &[&str] = &[
    "actions",
    "exceptions",
    "modifiers",
    "clipboard",
    "snap",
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
    if let Err(e) = result {
        eprintln!("Dction: {e}");
        std::process::exit(1);
    }
}
