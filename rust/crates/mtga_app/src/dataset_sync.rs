//! Explicit desktop entry point for refreshing a Rust-managed dataset folder.
//!
//! `--sets-dir` remains an input-only catalog, potentially owned by the Python
//! app. This module only writes the separate directory named by
//! `--managed-sets-dir`, and only after the user presses the Datasets-tab button.

use std::fs;
use std::path::Path;

use mtga_core::dataset_updater::{DatasetFetcher, DatasetUpdater, HttpFetcher};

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
}
