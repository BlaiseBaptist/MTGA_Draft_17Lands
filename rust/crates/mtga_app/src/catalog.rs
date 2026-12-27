//! The dataset files in a `Sets` folder, as the top bar's selectors list them.
//!
//! File names look like `BLB_PremierDraft_All_Data.json`: set code, event
//! (which may itself contain `_`, as in `EOE_ArenaDirect_Sealed_All_Data.json`),
//! then the user group (`All`, `Top`, `Middle` or `Bottom`, plus a suffix for
//! custom files).

use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use mtga_core::constants::LIMITED_GROUPS_LIST;
use mtga_core::dataset_selection::{EventSource, select_event_dataset};

use crate::draft::DraftSnapshot;

/// One dataset file with the parts of its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetFile {
    pub path: PathBuf,
    pub set: String,
    pub event: String,
    pub users: String,
}

impl DatasetFile {
    /// `BLB PremierDraft All`, for lists and the window title.
    pub fn label(&self) -> String {
        format!("{} {} {}", self.set, self.event, self.users)
    }
}

/// Split a dataset file name into `(set, event, users)`; `None` when it does
/// not end in `_Data.json` or has no event.
pub fn parse_dataset_filename(file_name: &str) -> Option<(String, String, String)> {
    let stem = file_name.strip_suffix("_Data.json")?;
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() < 2 || parts[0].is_empty() {
        return None;
    }
    let users_at = parts
        .iter()
        .skip(2)
        .position(|p| LIMITED_GROUPS_LIST.contains(p))
        .map(|i| i + 2);
    let (event, users) = match users_at {
        Some(i) => (parts[1..i].join("_"), parts[i..].join("_")),
        None => (parts[1..].join("_"), String::new()),
    };
    Some((parts[0].to_string(), event, users))
}

/// The catalog entry for one file. A file outside the naming scheme (a demo
/// file, say) is listed under its own name.
pub fn describe(path: &Path) -> Option<DatasetFile> {
    let name = path.file_name()?.to_string_lossy();
    let (set, event, users) = parse_dataset_filename(&name)
        .unwrap_or_else(|| (name.to_string(), "Demo".to_owned(), String::new()));
    Some(DatasetFile {
        path: path.to_path_buf(),
        set,
        event,
        users,
    })
}

/// All dataset files directly inside `dir`, sorted by set, event, users.
/// A missing folder gives an empty list.
pub fn scan_dir(dir: &Path) -> Vec<DatasetFile> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<DatasetFile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (set, event, users) = parse_dataset_filename(&name)?;
            Some(DatasetFile {
                path: entry.path(),
                set,
                event,
                users,
            })
        })
        .collect();
    files.sort_by(|a, b| (&a.set, &a.event, &a.users).cmp(&(&b.set, &b.event, &b.users)));
    files
}

/// The file for a `(set, event, users)` choice. When the exact combination is
/// missing, fall back to the same set and event, then to the same set, so a
/// selector change always lands on a real file.
pub fn choose<'a>(
    files: &'a [DatasetFile],
    set: &str,
    event: &str,
    users: &str,
) -> Option<&'a DatasetFile> {
    let in_set = |f: &&DatasetFile| f.set == set;
    files
        .iter()
        .find(|f| f.set == set && f.event == event && f.users == users)
        .or_else(|| files.iter().find(|f| in_set(f) && f.event == event))
        .or_else(|| files.iter().find(in_set))
}

/// The dataset for the snapshot's event, `None` when there is none on disk.
/// Statistics of another format are never substituted. `preferred` is the file
/// name to favor among equals (the one used last).
pub fn for_event(
    files: &[DatasetFile],
    snapshot: &DraftSnapshot,
    preferred: &str,
) -> Option<PathBuf> {
    select_event_dataset(&Available(files, snapshot), None, None, None, preferred)
        .map(PathBuf::from)
}

struct Available<'a>(&'a [DatasetFile], &'a DraftSnapshot);

impl EventSource for Available<'_> {
    fn current_limited_event(&self) -> (String, String) {
        (self.1.set.clone(), self.1.event.clone())
    }

    fn data_sources(&self) -> IndexMap<String, String> {
        self.0
            .iter()
            .map(|file| {
                let users = if file.users.is_empty() {
                    "All"
                } else {
                    &file.users
                };
                (
                    format!("[{}] {} ({users})", file.set, file.event),
                    file.path.to_string_lossy().into_owned(),
                )
            })
            .collect()
    }

    fn draft_type(&self) -> i32 {
        self.1.draft_type
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(name: &str) -> (String, String, String) {
        parse_dataset_filename(name).unwrap()
    }

    #[test]
    fn plain_name() {
        assert_eq!(
            parsed("BLB_PremierDraft_All_Data.json"),
            ("BLB".into(), "PremierDraft".into(), "All".into())
        );
    }

    #[test]
    fn event_with_underscore() {
        assert_eq!(
            parsed("EOE_ArenaDirect_Sealed_Top_Data.json"),
            ("EOE".into(), "ArenaDirect_Sealed".into(), "Top".into())
        );
    }

    #[test]
    fn custom_user_group_keeps_its_suffix() {
        assert_eq!(
            parsed("CUBE-POWERED_PremierDraft_All_Custom-AllTime-20261105_Data.json"),
            (
                "CUBE-POWERED".into(),
                "PremierDraft".into(),
                "All_Custom-AllTime-20261105".into()
            )
        );
    }

    #[test]
    fn every_user_group_is_recognized_and_matches_its_event() {
        for group in LIMITED_GROUPS_LIST {
            for users in [(*group).to_owned(), format!("{group}_Custom-1")] {
                let name = format!("OTJ_PremierDraft_{users}_Data.json");
                assert_eq!(
                    parsed(&name),
                    ("OTJ".into(), "PremierDraft".into(), users.clone())
                );
                let snapshot = DraftSnapshot {
                    set: "OTJ".into(),
                    event: "PremierDraft".into(),
                    ..DraftSnapshot::default()
                };
                let files = [describe(Path::new(&name)).unwrap()];
                assert_eq!(for_event(&files, &snapshot, ""), Some(name.into()));
            }
        }
    }

    fn file(set: &str, event: &str, users: &str) -> DatasetFile {
        DatasetFile {
            path: format!("{set}_{event}_{users}_Data.json").into(),
            set: set.into(),
            event: event.into(),
            users: users.into(),
        }
    }

    #[test]
    fn choose_falls_back_to_the_nearest_file() {
        let files = [
            file("BLB", "PremierDraft", "All"),
            file("BLB", "QuickDraft", "Top"),
            file("EOE", "PremierDraft", "All"),
        ];
        let pick = |s, e, u| choose(&files, s, e, u).map(|f| f.label());
        assert_eq!(
            pick("BLB", "QuickDraft", "Top"),
            Some("BLB QuickDraft Top".into())
        );
        assert_eq!(
            pick("BLB", "QuickDraft", "All"),
            Some("BLB QuickDraft Top".into())
        );
        assert_eq!(
            pick("BLB", "Sealed", "All"),
            Some("BLB PremierDraft All".into())
        );
        assert_eq!(pick("XXX", "PremierDraft", "All"), None);
    }

    #[test]
    fn event_dataset_matches_the_format_and_prefers_the_last_used() {
        let files: Vec<DatasetFile> = [
            ("BLB", "PremierDraft", "All"),
            ("BLB", "PremierDraft", "Top"),
            ("EOE", "QuickDraft", "All"),
        ]
        .map(|(set, event, users)| file(set, event, users))
        .into();
        let pick = |set: &str, event: &str, preferred: &str| {
            let snapshot = DraftSnapshot {
                set: set.into(),
                event: event.into(),
                ..DraftSnapshot::default()
            };
            for_event(&files, &snapshot, preferred).map(|p| p.to_string_lossy().into_owned())
        };
        let all = "BLB_PremierDraft_All_Data.json";
        let top = "BLB_PremierDraft_Top_Data.json";
        assert_eq!(pick("BLB", "PremierDraft", "").as_deref(), Some(all));
        assert_eq!(pick("BLB", "PremierDraft", top).as_deref(), Some(top));
        assert_eq!(pick("BLB", "QuickDraft", ""), None);
        assert!(pick("EOE", "BotDraft", "").is_some(), "BotDraft uses Quick");
        assert_eq!(pick("", "", ""), None);
    }

    #[test]
    fn rejects_other_files() {
        assert!(parse_dataset_filename("local_manifest.json").is_none());
        assert!(parse_dataset_filename("BLB_Data.json").is_none());
    }

    #[test]
    fn scan_dir_lists_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "ZNR_QuickDraft_Top_Data.json",
            "BLB_QuickDraft_All_Data.json",
            "BLB_PremierDraft_All_Data.json",
            "notes.txt",
        ] {
            fs::write(dir.path().join(name), "{}").unwrap();
        }
        let labels: Vec<String> = scan_dir(dir.path())
            .iter()
            .map(DatasetFile::label)
            .collect();
        assert_eq!(
            labels,
            [
                "BLB PremierDraft All",
                "BLB QuickDraft All",
                "ZNR QuickDraft Top"
            ]
        );
        assert!(scan_dir(&dir.path().join("missing")).is_empty());
    }
}
