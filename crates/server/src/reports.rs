//! Finding the reports of earlier runs in a project.
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The newest `file` under `<project>/reports/`, by the timestamp in the directory name and then by file time.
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
        .max_by_key(|path| {
            let run = path.parent().and_then(Path::file_name);
            (run.map(ToOwned::to_owned), modified(path), path.clone())
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No {file} found under '{}'. Run `rguard scan` or `rguard fix` there first.",
                reports.display()
            )
        })
}

#[cfg(test)]
mod tests {
    use super::latest_report;

    /// A copied tree has the times of the copy, so the older scan can be the file written last.
    #[test]
    fn the_newest_run_wins_also_in_a_copied_tree() {
        let dir = tempfile::tempdir().unwrap();
        for run in ["zz/20260301T000000Z", "demo/20260101T000000Z"] {
            let run = dir.path().join("reports").join(run);
            std::fs::create_dir_all(&run).unwrap();
            std::fs::write(run.join("issues.json"), "[]").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let found = latest_report(dir.path(), "issues.json").unwrap();
        assert!(
            found.ends_with("zz/20260301T000000Z/issues.json"),
            "{found:?}"
        );
    }
}
