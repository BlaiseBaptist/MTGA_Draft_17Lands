//! The app's own data folder, and the one-time import from the Python app.
//!
//! The Rust app never writes the Python app's folder. On its first start it
//! copies the settings, datasets, tier lists, draft logs and saved sessions
//! into its own folder, so both apps stay usable and going back is always
//! possible.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{fs, io};

use mtga_core::paths::{BASE_DIR_ENV, base_dir_for};

/// Folder name inside `~/.config` or `~/Library/Application Support`. The
/// Python app uses `MTGA_Draft_Tool` beside it.
pub const DIR_NAME: &str = "mtga-draft-tool";

/// Draft logs older than this are removed at startup, as in Python's `main`.
const LOG_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The Python app's data folder for this user.
pub fn python_dir() -> PathBuf {
    let home = std::env::home_dir();
    base_dir_for(std::env::consts::OS, home.as_deref(), Path::new("."), None)
}

/// The data folder to use: `--data-dir`, then `MTGA_DRAFT_TOOL_DIR`, then the
/// platform default.
pub fn data_dir(argument: Option<&Path>, env: Option<&OsStr>) -> PathBuf {
    argument
        .map(Path::to_path_buf)
        .or_else(|| env.filter(|v| !v.is_empty()).map(PathBuf::from))
        .unwrap_or_else(|| python_dir().with_file_name(DIR_NAME))
}

/// [`data_dir`] for this process.
pub fn data_dir_from_env(argument: Option<&Path>) -> PathBuf {
    data_dir(argument, std::env::var_os(BASE_DIR_ENV).as_deref())
}

/// Resolve symlinks in the part of `path` that exists.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match (path.parent(), path.file_name()) {
                (Some(parent), Some(name)) if path.symlink_metadata().is_err() => {
                    Ok(resolve(parent)?.join(name))
                }
                _ => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

/// Create `dir`, importing `python` when `dir` is new. Refuses a folder that
/// is, contains, or sits inside the Python app's, or has links into it.
/// Returns whether data was imported.
pub fn prepare(dir: &Path, python: &Path) -> Result<bool, String> {
    let fail = |error: io::Error| format!("data folder {}: {error}", dir.display());
    let target = resolve(dir).map_err(fail)?;
    let python_root = resolve(python).ok();
    let overlaps = |path: &Path| {
        python_root
            .as_ref()
            .is_some_and(|python| path.starts_with(python) || python.starts_with(path))
    };
    if overlaps(&target) {
        return Err(format!(
            "{} overlaps the Python app's data folder; choose another --data-dir",
            dir.display()
        ));
    }
    if target.exists() {
        for link in links(&target).map_err(fail)? {
            let safe = resolve(&link).is_ok_and(|to| !overlaps(&to));
            if !safe {
                return Err(format!(
                    "{} is broken or leads into the Python app's data folder; remove that link",
                    link.display()
                ));
            }
        }
        return Ok(false);
    }
    let parent = target.parent().ok_or("data folder has no parent")?;
    fs::create_dir_all(parent).map_err(fail)?;
    if !python.is_dir() {
        fs::create_dir(&target).map_err(fail)?;
        return Ok(false);
    }
    // Build the copy beside the target, so an interrupted import never looks
    // like a finished one.
    let staging = tempfile::Builder::new()
        .prefix(".mtga-draft-tool-import-")
        .tempdir_in(parent)
        .map_err(fail)?;
    import(python, staging.path()).map_err(fail)?;
    fs::rename(staging.keep(), &target).map_err(fail)?;
    Ok(true)
}

/// The symbolic links in `dir` and its folders. The app writes no deeper,
/// except for cached card images.
fn links(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut links = Vec::new();
    let mut folders = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            links.push(entry.path());
        } else if kind.is_dir() {
            folders.push(entry.path());
        }
    }
    for folder in folders {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_symlink() {
                links.push(entry.path());
            }
        }
    }
    Ok(links)
}

fn import(python: &Path, into: &Path) -> io::Result<()> {
    let config = python.join("config.json");
    if config.is_file() {
        fs::copy(config, into.join("config.json"))?;
    }
    for folder in ["Sets", "Tier", "Logs", "Temp"] {
        let Ok(entries) = fs::read_dir(python.join(folder)) else {
            continue;
        };
        let destination = into.join(folder);
        fs::create_dir(&destination)?;
        for entry in entries {
            let entry = entry?;
            // Top-level files only: Temp/RawCache is a disposable cache. The
            // dataset index holds absolute paths into the old folder.
            if entry.file_type()?.is_file() && entry.file_name() != "dataset_index.json" {
                fs::copy(entry.path(), destination.join(entry.file_name()))?;
            }
        }
    }
    Ok(())
}

/// The `DraftLog_*.log` files in `folder`, newest first.
pub fn draft_logs(folder: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut logs: Vec<(PathBuf, SystemTime)> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("DraftLog_") && name.ends_with(".log")
        })
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?.modified().ok()?)))
        .collect();
    logs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    logs
}

/// Remove draft logs older than 30 days.
pub fn remove_old_draft_logs(folder: &Path, now: SystemTime) {
    for (path, modified) in draft_logs(folder) {
        if now
            .duration_since(modified)
            .is_ok_and(|age| age > LOG_LIFETIME)
            && let Err(error) = fs::remove_file(&path)
        {
            log::warn!("could not remove {}: {error}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_beats_environment_beats_default() {
        let arg = Path::new("/a");
        assert_eq!(data_dir(Some(arg), Some(OsStr::new("/b"))), arg);
        assert_eq!(data_dir(None, Some(OsStr::new("/b"))), Path::new("/b"));
        let default = data_dir(None, Some(OsStr::new("")));
        assert_eq!(default.file_name().unwrap(), DIR_NAME);
        assert_eq!(default.parent(), python_dir().parent());
        assert_ne!(default, python_dir());
    }

    fn python_app(root: &Path) -> PathBuf {
        let python = root.join("MTGA_Draft_Tool");
        fs::create_dir_all(python.join("Sets")).unwrap();
        fs::create_dir_all(python.join("Temp/RawCache")).unwrap();
        fs::write(python.join("config.json"), "{}").unwrap();
        fs::write(python.join("Sets/A_Data.json"), "a").unwrap();
        fs::write(python.join("Temp/active_draft_state.json"), "s").unwrap();
        fs::write(python.join("Temp/dataset_index.json"), "i").unwrap();
        fs::write(python.join("Temp/RawCache/x"), "x").unwrap();
        python
    }

    #[test]
    fn first_start_copies_the_python_data_once() {
        let root = tempfile::tempdir().unwrap();
        let python = python_app(root.path());
        let dir = root.path().join(DIR_NAME);
        assert_eq!(prepare(&dir, &python), Ok(true));
        assert_eq!(fs::read(dir.join("Sets/A_Data.json")).unwrap(), b"a");
        assert!(dir.join("Temp/active_draft_state.json").is_file());
        assert!(!dir.join("Temp/dataset_index.json").exists());
        assert!(!dir.join("Temp/RawCache").exists());

        fs::write(dir.join("config.json"), "changed").unwrap();
        assert_eq!(prepare(&dir, &python), Ok(false));
        assert_eq!(fs::read(dir.join("config.json")).unwrap(), b"changed");
        assert_eq!(fs::read(python.join("config.json")).unwrap(), b"{}");
        // Nothing is left of the staging folder.
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }

    #[test]
    fn starts_empty_without_a_python_app() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("nested/new");
        assert_eq!(prepare(&dir, &root.path().join("absent")), Ok(false));
        assert!(dir.is_dir());
    }

    #[test]
    fn refuses_the_python_folder_and_its_aliases() {
        let root = tempfile::tempdir().unwrap();
        let python = python_app(root.path());
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&python, &alias).unwrap();
        for dir in [&python, &alias, &alias.join("inner"), &root.path().into()] {
            assert!(prepare(dir, &python).is_err(), "{}", dir.display());
        }
    }

    #[test]
    fn refuses_links_into_the_python_folder() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let python = python_app(root.path());
        let dir = root.path().join("own");
        fs::create_dir_all(dir.join("Temp")).unwrap();
        for (link, to) in [
            ("Sets", python.join("Sets")),
            ("config.json", python.join("config.json")),
            ("Temp/state", python.join("Temp/active_draft_state.json")),
            ("Logs", root.path().join("gone")),
        ] {
            symlink(to, dir.join(link)).unwrap();
            assert!(prepare(&dir, &python).is_err(), "{link}");
            fs::remove_file(dir.join(link)).unwrap();
        }
        let elsewhere = root.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, dir.join("Sets")).unwrap();
        assert_eq!(prepare(&dir, &python), Ok(false));
    }

    #[test]
    fn old_draft_logs_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["DraftLog_A_B_1.log", "other.log"] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        let now = SystemTime::now();
        remove_old_draft_logs(dir.path(), now);
        assert_eq!(draft_logs(dir.path()).len(), 1);
        remove_old_draft_logs(dir.path(), now + LOG_LIFETIME * 2);
        assert!(draft_logs(dir.path()).is_empty());
        assert!(dir.path().join("other.log").exists());
    }
}
