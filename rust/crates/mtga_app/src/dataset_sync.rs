//! Explicit desktop entry point for refreshing a Rust-managed dataset folder.
//!
//! `--sets-dir` remains an input-only catalog, potentially owned by the Python
//! app. This module only writes the separate directory named by
//! `--managed-sets-dir`, and only after the user presses the Datasets-tab button.

use std::path::{Path, PathBuf};
use std::{fs, io};

use mtga_core::dataset_updater::{DatasetFetcher, DatasetUpdater, HttpFetcher};

// Resolve existing symlinks but allow a new directory under an existing
// parent. Refuse dangling symlinks instead of treating them as new paths.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                return Err(error);
            };
            match path.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(resolve(parent)?.join(name)),
                Err(e) => Err(e),
                Ok(_) => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

pub fn managed_destination(
    path: &Path,
    protected: impl IntoIterator<Item = impl AsRef<Path>>,
) -> Result<PathBuf, String> {
    let resolve = |path: &Path| {
        std::path::absolute(path)
            .and_then(|path| resolve(&path))
            .map_err(|error| format!("Could not resolve {}: {error}", path.display()))
    };
    let destination = resolve(path)?;
    for input in protected {
        let input = resolve(input.as_ref())?;
        if destination.starts_with(&input) || input.starts_with(&destination) {
            return Err(format!(
                "Rust-managed dataset folder overlaps {}",
                input.display()
            ));
        }
    }
    Ok(destination)
}

/// Runs one user-requested sync. Callers provide a fake fetcher in tests and the
/// real [`HttpFetcher`] in the desktop worker.
pub fn sync_with(
    destination: &Path,
    fetcher: &dyn DatasetFetcher,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|error| format!("Could not create Rust dataset folder: {error}"))?;
    DatasetUpdater::new(destination)
        .try_sync_datasets(fetcher, &|_| false, progress)
        .map_err(|error| error.to_string())
}

/// Production desktop sync, deliberately called only from the background worker.
pub fn sync(destination: &Path, progress: &mut dyn FnMut(&str)) -> Result<(), String> {
    sync_with(destination, &HttpFetcher::new(), progress)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use mtga_core::dataset_updater::{DatasetFetcher, FetchError};
    use serde_json::{Value, json};

    use super::*;

    struct FakeFetcher {
        manifest: Value,
        payload: Vec<u8>,
    }

    impl DatasetFetcher for FakeFetcher {
        fn fetch_json(&self, url: &str, _: Duration) -> Result<Value, FetchError> {
            if url.ends_with("report.json") {
                Ok(json!({}))
            } else {
                Ok(self.manifest.clone())
            }
        }

        fn fetch_dataset_payload(&self, _: &str, _: &str) -> Result<Vec<u8>, FetchError> {
            Ok(self.payload.clone())
        }
    }

    fn dataset() -> Value {
        let ratings = (0..10)
            .map(|id| {
                (
                    id.to_string(),
                    json!({
                        "name": format!("Card {id}"), "color": "", "rarity": "common",
                        "type": "Creature", "cmc": 1, "deck_colors": {"All Decks": {"GIH WR": 0.5}}
                    }),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        json!({
            "meta": {"version": 2, "start_date": "2026-01-01", "end_date": "2026-02-01"},
            "card_ratings": ratings
        })
    }

    #[test]
    fn sync_writes_only_the_explicit_rust_managed_destination() {
        let managed = tempfile::tempdir().unwrap();
        let input = tempfile::tempdir().unwrap();
        let payload = serde_json::to_vec(&dataset()).unwrap();
        let fetcher = FakeFetcher {
            manifest: json!({
                "active_sets": ["TST"],
                "datasets": {"TST_PremierDraft_All": {
                    "filename": "TST_PremierDraft_All_Data.json.gz", "hash": "0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789ABCDEF"
                }}
            }),
            payload,
        };
        let mut progress = Vec::new();
        sync_with(managed.path(), &fetcher, &mut |message| {
            progress.push(message.to_owned())
        })
        .unwrap();

        assert!(
            managed
                .path()
                .join("TST_PremierDraft_All_Data.json")
                .is_file()
        );
        assert!(managed.path().join("local_manifest.json").is_file());
        assert!(input.path().read_dir().unwrap().next().is_none());
        assert!(
            progress
                .iter()
                .any(|message| message.contains("Downloading"))
        );
    }

    #[test]
    fn rejects_managed_destinations_aliasing_the_read_only_catalog() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("Sets");
        fs::create_dir(&input).unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&input, &alias).unwrap();
        assert!(managed_destination(&alias, [&input]).is_err());
        assert!(managed_destination(&alias.join("new"), [&input]).is_err());
        let managed = root.path().join("managed");
        assert!(managed_destination(&managed, [&input]).is_ok());
        assert!(!managed.exists());
    }
}
