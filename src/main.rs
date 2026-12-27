#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("Dction 只支持 Windows");

mod ai;
mod ask;
mod diag;
mod element;
mod flow;
mod gesture;
mod history;
mod keys;
mod legacy_import;
mod logs;
mod mcp;
mod model;
mod ocr;
mod picker;
mod remote;
mod script;
mod sha256;
mod snap;
mod storage;
mod templates;
mod touchpad;
mod triggers;
mod ui;
mod updater;
mod vault;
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
    /// 交给正在运行的 Dction 去做，做完就退出。
    calls: Vec<remote::Request>,
}

const OPEN_DIALOGS: &[&str] = &[
    "editor",
    "action",
    "options",
    "options-actions",
    "options-ai",
    "options-updates",
    "options-search",
    "modifiers",
    "exception",
    "import",
    "import-flow",
    "export",
    "apps",
    "choose-app",
    "kinds",
    "history",
    "replace",
    "glass",
    "about",
];

const PAGES: &[&str] = &[
    "actions",
    "exceptions",
    "modifiers",
    "clipboard",
    "secrets",
    "params",
    "snap",
    "logs",
    "options",
];

fn print_usage() {
    eprintln!(
        "Dction\n\nUsage: dction [--screenshot <file.png>] [--open-dialog <name>] [--page <name>] [--theme <light|dark>] [--preview] [--updated]\n       dction --run <action> | --set <name>=<value> | --pause | --resume\n       dction --mcp\n\nOptions:\n  --run <action>            Run an enabled action by name or #id in the running Dction\n  --set <name>=<value>      Set a variable\n  --pause, --resume         Pause or resume triggers\n                            Exit codes: 0 ok, 1 failed, 3 not running, 4 not found,\n                            5 paused, 6 not allowed\n  --mcp                     Serve AI assistants over MCP on stdin/stdout\n                            (off until allowed in Options)\n  --screenshot <file.png>   Render the main window, save a PNG screenshot and exit\n                            (exit code 1 on failure)\n  --open-dialog <name>      Open a dialog at startup: {}\n  --page <name>             Open a sidebar page at startup: {}\n  --theme <light|dark>      Override the theme for this run\n  --preview                 Open the window without hooks, tray icon, updates\n                            or the single-instance lock (UI development)\n  --updated                 Show post-update confirmation toast\n  --help                    Show this help",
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
    let mut calls = Vec::new();
    let mut all: Vec<String> = std::env::args().skip(1).collect();
    // 网址来自外面，不许夹带别的参数
    if let Some(url) = all.iter().find(|a| is_link(a)) {
        let call = remote::parse_url(url).filter(|_| all.len() == 1);
        calls.push(call.ok_or("invalid dction:// link")?);
        all.clear();
    }
    let call = |call| remote::Request { call, web: false };
    let mut args = all.into_iter();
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
        } else if arg == "--run" {
            let name = args.next().filter(|n| !n.trim().is_empty());
            let name = name.ok_or("--run requires an action name")?;
            calls.push(call(remote::Call::Run(name)));
        } else if arg == "--set" {
            let v = args.next().unwrap_or_default();
            let (name, value) = v.split_once('=').ok_or("--set requires name=value")?;
            if !flow::valid_name(name) {
                return Err(format!("invalid variable name: {name}"));
            }
            calls.push(call(remote::Call::Set(name.trim().into(), value.into())));
        } else if arg == "--pause" || arg == "--resume" {
            calls.push(call(remote::Call::Pause(arg == "--pause")));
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
        calls,
    })
}

fn is_link(arg: &str) -> bool {
    let head = arg.trim().get(..remote::SCHEME.len() + 1);
    head.is_some_and(|h| h.eq_ignore_ascii_case(&format!("{}:", remote::SCHEME)))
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
    ui::first_frame::trace(format_args!("main"));
    if std::env::args().skip(1).eq(["--mcp"]) {
        return mcp::serve();
    }
    // 安装包覆盖安装后调用
    if std::env::args().skip(1).eq(["--refresh-icon"]) {
        return updater::reload_icons();
    }
    let cli = match parse_cli_args() {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("Dction: {e}\n");
            print_usage();
            std::process::exit(2);
        }
    };
    for c in &cli.calls {
        let reply = remote::send(c);
        if reply != remote::Reply::Done {
            eprintln!("Dction: {}", reply.message());
            std::process::exit(reply as i32);
        }
    }
    if !cli.calls.is_empty() {
        return;
    }
    let is_screenshot = cli.screenshot.is_some();
    let standalone = is_screenshot || cli.preview;

    // 单实例：第二实例唤醒已有窗口后退出（截图与预览模式允许并行，不抢占）。
    if !standalone && acquire_single_instance() == SingleInstance::AlreadyRunning {
        return;
    }

    if !standalone {
        updater::cleanup_stale_update_files();
        updater::refresh_icon(cli.updated);
        script::clean_up();
    }

    let last = match standalone {
        true => logs::Last::Clean,
        false => logs::start(),
    };
    let report = storage::load_config_detailed();
    let config = report.config;
    let ui_state = ui::load_ui_state();
    let result = {
        let launch = LaunchOptions {
            load_notice: report.notice,
            load_notice_level: report.notice_level,
            crashed: matches!(last, logs::Last::Crashed(_)),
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
        logs::error("界面", e);
        logs::stop();
        std::process::exit(1);
    }
    logs::stop();
}

#[cfg(test)]
mod tests {
    use super::is_link;

    #[test]
    fn only_our_own_links_count() {
        assert!(is_link("dction://run/a") && is_link("DCTION:run/a"));
        assert!(!is_link("--run") && !is_link("dctionx") && !is_link("网址"));
    }
}
