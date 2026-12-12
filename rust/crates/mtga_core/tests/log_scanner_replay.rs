//! End-to-end incremental scanner fixture, mirroring the parity driver's poll loop.

use std::fs;

use indexmap::IndexMap;
use mtga_core::limited_sets::{SetDictionary, SetInfo};
use mtga_core::log_scanner::{ArenaScanner, ScannerOptions};
use mtga_core::paths::Paths;

fn fixture_sets() -> SetDictionary {
    let mut data = IndexMap::new();
    data.insert(
        "OTJ".to_owned(),
        SetInfo {
            seventeenlands: vec!["OTJ".to_owned()],
            set_code: "OTJ".to_owned(),
            ..SetInfo::default()
        },
    );
    SetDictionary {
        data,
        ..SetDictionary::default()
    }
}

#[test]
fn incremental_human_draft_replay_preserves_ids_pool_and_history() {
    let scratch = tempfile::tempdir().unwrap();
    let log = scratch.path().join("Player.log");
    fs::write(&log, []).unwrap();
    let paths = Paths::new(scratch.path().join("state"), scratch.path());
    let mut scanner = ArenaScanner::new(
        &log,
        fixture_sets(),
        &paths,
        ScannerOptions {
            sets_location: Some(scratch.path().to_owned()),
            ..ScannerOptions::default()
        },
    );

    let chunks = [
        r#"[UnityCrossThreadLogger]==> Event_Join {"request":"{\"EventName\":\"PremierDraft_OTJ_20240416\"}"}
"#,
        r#"[UnityCrossThreadLogger]Draft.Notify {"draftId":"draft-1","SelfPick":1,"SelfPack":1,"PackCards":"101,102,103"}
"#,
        r#"[UnityCrossThreadLogger]==> Event_PlayerDraftMakePick {"request":"{\"DraftId\":\"draft-1\",\"GrpId\":102,\"Pack\":1,\"Pick\":1}"}
"#,
    ];
    for chunk in chunks {
        use std::io::Write;
        fs::OpenOptions::new()
            .append(true)
            .open(&log)
            .unwrap()
            .write_all(chunk.as_bytes())
            .unwrap();
        scanner.draft_start_search();
        scanner.draft_data_search();
    }

    assert_eq!(
        scanner.retrieve_current_limited_event(),
        ("OTJ".to_owned(), "PremierDraft".to_owned())
    );
    assert_eq!(scanner.retrieve_current_pack_and_pick(), (1, 1));
    assert_eq!(scanner.current_draft_id, "draft-1");
    assert_eq!(scanner.pack_cards[0], ["101", "102", "103"]);
    assert_eq!(scanner.taken_cards, ["102"]);
    assert_eq!(scanner.picked_cards[0], ["102"]);
    assert_eq!(
        scanner.retrieve_draft_history()[0].cards,
        ["101", "102", "103"]
    );
}

fn scanner_for(log: &std::path::Path, paths: &Paths) -> ArenaScanner {
    ArenaScanner::new(
        log,
        fixture_sets(),
        paths,
        ScannerOptions {
            sets_location: log.parent().map(std::path::Path::to_owned),
            ..ScannerOptions::default()
        },
    )
}

fn append(log: &std::path::Path, entry: &str) {
    use std::io::Write;

    fs::OpenOptions::new()
        .append(true)
        .open(log)
        .unwrap()
        .write_all(entry.as_bytes())
        .unwrap();
}

fn scan(scanner: &mut ArenaScanner) {
    scanner.draft_start_search();
    scanner.draft_data_search();
}

const JOIN: &str = r#"[UnityCrossThreadLogger]==> Event_Join {"request":"{\"EventName\":\"PremierDraft_OTJ_20240416\"}"}
"#;
const PACK_ONE: &str = r#"[UnityCrossThreadLogger]Draft.Notify {"draftId":"restart-draft","SelfPick":1,"SelfPack":1,"PackCards":"101,102,103"}
"#;
const PICK_ONE: &str = r#"[UnityCrossThreadLogger]==> Event_PlayerDraftMakePick {"request":"{\"DraftId\":\"restart-draft\",\"GrpId\":102,\"Pack\":1,\"Pick\":1}"}
"#;
const PACK_TWO: &str = r#"[UnityCrossThreadLogger]Draft.Notify {"draftId":"restart-draft","SelfPick":2,"SelfPack":1,"PackCards":"201,202"}
"#;
const PICK_TWO: &str = r#"[UnityCrossThreadLogger]==> Event_PlayerDraftMakePick {"request":"{\"DraftId\":\"restart-draft\",\"GrpId\":201,\"Pack\":1,\"Pick\":2}"}
"#;

// Python parity: tests/test_log_scanner.py::test_draft_state_recovery.
#[test]
fn replay_after_restart_uses_persisted_state_without_repeating_prior_pick() {
    let scratch = tempfile::tempdir().unwrap();
    let log = scratch.path().join("Player.log");
    fs::write(&log, []).unwrap();
    let paths = Paths::new(scratch.path().join("state"), scratch.path());

    let mut first = scanner_for(&log, &paths);
    for entry in [JOIN, PACK_ONE, PICK_ONE] {
        append(&log, entry);
        scan(&mut first);
    }
    assert_eq!(first.taken_cards, ["102"]);
    assert!(first.state_file.is_file());
    drop(first);

    // A restarted scanner has no offsets, so it rereads the public fixture
    // prefix while relying on persisted state to suppress historical picks.
    let mut restarted = scanner_for(&log, &paths);
    assert_eq!(restarted.current_draft_id, "restart-draft");
    assert_eq!(restarted.taken_cards, ["102"]);
    for entry in [PACK_TWO, PICK_TWO] {
        append(&log, entry);
        scan(&mut restarted);
    }

    assert_eq!(restarted.retrieve_current_pack_and_pick(), (1, 2));
    assert_eq!(restarted.taken_cards, ["102", "201"]);
    assert_eq!(restarted.picked_cards[1], ["201"]);
    assert_eq!(restarted.retrieve_draft_history().len(), 2);
}

// Python parity: the scanner clears an active draft when Player.log shrinks.
#[test]
fn replay_clears_persisted_draft_when_log_is_truncated() {
    let scratch = tempfile::tempdir().unwrap();
    let log = scratch.path().join("Player.log");
    let paths = Paths::new(scratch.path().join("state"), scratch.path());
    fs::write(&log, format!("{JOIN}{PACK_ONE}{PICK_ONE}")).unwrap();
    let mut scanner = scanner_for(&log, &paths);
    scan(&mut scanner);
    assert_eq!(scanner.taken_cards, ["102"]);
    assert!(scanner.state_file.is_file());

    fs::write(&log, "short replacement\n").unwrap();
    assert!(!scanner.draft_start_search());

    assert!(scanner.taken_cards.is_empty());
    assert_eq!(scanner.retrieve_current_pack_and_pick(), (0, 0));
    assert!(scanner.current_draft_id.is_empty());
    assert!(!scanner.state_file.exists());
    assert_eq!(
        scanner.draft_type,
        mtga_core::constants::LIMITED_TYPE_UNKNOWN
    );
}

// Python parity: repeated human pick records are ignored after their first scan.
#[test]
fn replay_ignores_repeated_picks_across_polls() {
    let scratch = tempfile::tempdir().unwrap();
    let log = scratch.path().join("Player.log");
    let paths = Paths::new(scratch.path().join("state"), scratch.path());
    fs::write(&log, format!("{JOIN}{PACK_ONE}{PICK_ONE}{PICK_ONE}")).unwrap();
    let mut scanner = scanner_for(&log, &paths);

    scan(&mut scanner);
    scan(&mut scanner);

    assert_eq!(scanner.taken_cards, ["102"]);
    assert_eq!(scanner.picked_cards[0], ["102"]);
    assert_eq!(scanner.retrieve_current_pack_and_pick(), (1, 1));
}
