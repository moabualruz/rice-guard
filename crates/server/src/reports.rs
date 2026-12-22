//! Finding the reports of earlier runs in a project.
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The newest `file` under `<project>/reports/`.
///
/// A scan writes to `reports/<project name>/<timestamp>/`, a fix to a directory of its own that has no
/// `issues.json`, so the newest directory is not always the one that has the file.
pub fn latest_report(project: &Path, file: &str) -> anyhow::Result<PathBuf> {
    let reports = project.join("reports");
    let directories = |parent: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name() != "latest" && e.path().is_dir())
            .map(|e| e.path())
            .collect()
    };
    let modified = |path: &PathBuf| {
        path.metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH)
    };
    directories(&reports)
        .into_iter()
        .flat_map(|dir| directories(&dir).into_iter().chain([dir]))
        .map(|dir| dir.join(file))
        .filter(|path| path.is_file())
        .max_by_key(|path| (modified(path), path.clone()))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No {file} found under '{}'. Run `rguard scan` or `rguard fix` there first.",
                reports.display()
            )
        })
}
