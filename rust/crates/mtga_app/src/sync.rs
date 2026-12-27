//! Background refresh of the official datasets in the app's own `Sets` folder.

use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use mtga_core::dataset_updater::{DatasetFetcher, DatasetUpdater, HttpFetcher};

/// Filenames the user deleted, shared with a running sync so a deletion made
/// meanwhile holds.
pub type Excluded = Arc<Mutex<Vec<String>>>;

pub enum Event {
    Progress(String),
    Finished(Result<(), String>),
}

/// One sync with a caller-supplied fetcher.
pub fn sync_with(
    sets_folder: &Path,
    excluded: &Excluded,
    fetcher: &dyn DatasetFetcher,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    fs::create_dir_all(sets_folder)
        .map_err(|error| format!("could not create the Sets folder: {error}"))?;
    let is_excluded = |name: &str| {
        excluded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|excluded| excluded == name)
    };
    DatasetUpdater::new(sets_folder)
        .try_sync_datasets(fetcher, &is_excluded, progress)
        .map_err(|error| error.to_string())
}

/// Sync over HTTP on a worker thread.
pub fn spawn(
    sets_folder: &Path,
    excluded: Excluded,
    repaint: impl Fn() + Send + 'static,
) -> Receiver<Event> {
    let (tx, rx) = mpsc::channel();
    let sets_folder = sets_folder.to_path_buf();
    std::thread::spawn(move || {
        let result = sync_with(
            &sets_folder,
            &excluded,
            &HttpFetcher::new(),
            &mut |message| {
                let _ = tx.send(Event::Progress(message.to_owned()));
                repaint();
            },
        );
        let _ = tx.send(Event::Finished(result));
        repaint();
    });
    rx
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use mtga_core::dataset_updater::FetchError;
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

    fn fetcher() -> FakeFetcher {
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
        let dataset = json!({
            "meta": {"version": 2, "start_date": "2026-01-01", "end_date": "2026-02-01"},
            "card_ratings": ratings
        });
        FakeFetcher {
            manifest: json!({
                "active_sets": ["TST"],
                "datasets": {"TST_PremierDraft_All": {
                    "filename": "TST_PremierDraft_All_Data.json.gz",
                    "hash": "0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789ABCDEF"
                }}
            }),
            payload: serde_json::to_vec(&dataset).unwrap(),
        }
    }

    #[test]
    fn installs_new_datasets_and_reports_progress() {
        let sets = tempfile::tempdir().unwrap();
        let mut progress = Vec::new();
        sync_with(sets.path(), &Excluded::default(), &fetcher(), &mut |m| {
            progress.push(m.to_owned())
        })
        .unwrap();
        assert!(sets.path().join("TST_PremierDraft_All_Data.json").is_file());
        assert!(sets.path().join("local_manifest.json").is_file());
        assert!(progress.iter().any(|m| m.contains("Downloading")));
    }

    #[test]
    fn deleted_datasets_stay_deleted() {
        let sets = tempfile::tempdir().unwrap();
        let excluded: Excluded =
            Arc::new(Mutex::new(vec!["TST_PremierDraft_All_Data.json".into()]));
        sync_with(sets.path(), &excluded, &fetcher(), &mut |_| {}).unwrap();
        assert!(!sets.path().join("TST_PremierDraft_All_Data.json").exists());
    }
}
