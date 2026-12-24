//! 导入与导出：后台线程执行，界面不冻结。与界面实现无关，两套界面共用。

use crate::model::AppConfig;
use crate::storage;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    AppBackup,
    LegacyMigration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Success,
    Warning,
    Info,
    Error,
}

pub struct IoDone {
    pub result: Result<String, String>,
    pub status_kind: StatusKind,
    pub toast_summary: Option<String>,
    pub imported_cfg: Option<AppConfig>,
}

fn legacy_severity_to_status(sev: crate::legacy_import::LegacyImportSeverity) -> StatusKind {
    match sev {
        crate::legacy_import::LegacyImportSeverity::Success => StatusKind::Success,
        crate::legacy_import::LegacyImportSeverity::Partial => StatusKind::Warning,
        crate::legacy_import::LegacyImportSeverity::NoChange => StatusKind::Info,
    }
}

/// 一次导入或导出的内容。
#[derive(Debug, Clone)]
pub struct Job {
    pub is_export: bool,
    pub mode: ImportMode,
    pub path: PathBuf,
    pub include_settings: bool,
    pub include_clipboard: bool,
}

impl Job {
    /// 在后台线程执行；结束后调用 `wake`。
    pub fn start(self, cfg: &AppConfig, wake: impl Fn() + Send + 'static) -> Receiver<IoDone> {
        let mut work_cfg = cfg.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(self.run(&mut work_cfg));
            wake();
        });
        rx
    }

    fn run(self, work_cfg: &mut AppConfig) -> IoDone {
        let Self {
            is_export,
            mode,
            path,
            include_settings,
            include_clipboard,
        } = self;
        if is_export {
            match storage::export_to_folder(work_cfg, &path, include_settings, include_clipboard) {
                Ok(msg) => IoDone {
                    toast_summary: Some(msg.clone()),
                    result: Ok(msg),
                    status_kind: StatusKind::Success,
                    imported_cfg: None,
                },
                Err(e) => IoDone {
                    result: Err(e),
                    status_kind: StatusKind::Error,
                    toast_summary: None,
                    imported_cfg: None,
                },
            }
        } else if path.is_file() {
            match crate::legacy_import::import_legacy_file(work_cfg, &path) {
                Ok(outcome) => IoDone {
                    status_kind: legacy_severity_to_status(outcome.severity),
                    toast_summary: Some(outcome.summary),
                    result: Ok(outcome.report),
                    imported_cfg: Some(work_cfg.clone()),
                },
                Err(e) => IoDone {
                    result: Err(e),
                    status_kind: StatusKind::Error,
                    toast_summary: None,
                    imported_cfg: None,
                },
            }
        } else {
            let has_backup = path.join("profiles_backup.json").exists();
            let has_legacy = crate::legacy_import::find_legacy_file_in_dir(&path, "profiles.kps")
                .is_some()
                || crate::legacy_import::find_legacy_file_in_dir(&path, "settings.dat").is_some();
            if mode == ImportMode::LegacyMigration || (!has_backup && has_legacy) {
                match crate::legacy_import::import_legacy_folder(work_cfg, &path) {
                    Ok(outcome) => IoDone {
                        status_kind: legacy_severity_to_status(outcome.severity),
                        toast_summary: Some(outcome.summary),
                        result: Ok(outcome.report),
                        imported_cfg: Some(work_cfg.clone()),
                    },
                    Err(e) => IoDone {
                        result: Err(e),
                        status_kind: StatusKind::Error,
                        toast_summary: None,
                        imported_cfg: None,
                    },
                }
            } else {
                match storage::import_from_folder(work_cfg, &path, include_settings) {
                    Ok(msg) => IoDone {
                        status_kind: StatusKind::Success,
                        toast_summary: Some(msg.clone()),
                        result: Ok(msg),
                        imported_cfg: Some(work_cfg.clone()),
                    },
                    Err(e) => IoDone {
                        result: Err(e),
                        status_kind: StatusKind::Error,
                        toast_summary: None,
                        imported_cfg: None,
                    },
                }
            }
        }
    }
}
