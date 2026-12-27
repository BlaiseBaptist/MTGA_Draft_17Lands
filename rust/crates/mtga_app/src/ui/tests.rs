//! The whole app, driven by clicks without a display.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mtga_core::log_scanner::HistoryEntry;
use serde_json::json;

use super::*;

const PACK: [&str; 5] = ["1000", "1007", "1013", "1021", "1042"];

/// 60 cards; the win rate rises with the id.
fn write_dataset(folder: &Path, name: &str) {
    let cards: serde_json::Map<String, serde_json::Value> = (0..60)
        .map(|i| {
            let color = ["W", "U", "B", "R", "G"][i % 5];
            let rate = 50.0 + i as f64 / 4.0;
            let stats = json!({"gihwr": rate, "ohwr": rate, "iwd": 1.0, "alsa": 4.0, "ata": 4.0,
                               "samples": 900});
            let card = json!({
                "name": format!("Card {i}"), "cmc": i % 6 + 1, "mana_cost": format!("{{1}}{{{color}}}"),
                "types": ["Creature"], "rarity": "common", "colors": [color], "image": [],
                "deck_colors": {"All Decks": stats},
            });
            ((1000 + i).to_string(), card)
        })
        .collect();
    let data = json!({
        "meta": {"version": 3, "start_date": "2026-01-01", "end_date": "2026-02-01",
                 "collection_date": "2026-02-01 10:00:00", "game_count": 900},
        "color_ratings": {"All Decks": 55.0, "WU": 56.0}, "card_ratings": cards,
    });
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join(name), data.to_string()).unwrap();
}

fn log_text() -> String {
    format!(
        "[UnityCrossThreadLogger]==> Event_Join {{\"id\":\"t1\",\"EventName\":\"PremierDraft_OTJ_20240416\"}}\n\
         [UnityCrossThreadLogger]Draft.Notify {{\"draftId\":\"d1\",\"SelfPack\":1,\"SelfPick\":1,\"PackCards\":\"{}\"}}\n",
        PACK.join(",")
    )
}

struct Fixture {
    // Dropped last: the app's workers use it.
    harness: Harness<'static, MtgaApp>,
    root: tempfile::TempDir,
}

impl Fixture {
    /// Offline, reading a log in a scratch folder.
    fn live(log: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::new(root.path().join("data"), root.path());
        write_dataset(&paths.sets_folder(), "OTJ_PremierDraft_All_Data.json");
        write_dataset(&paths.sets_folder(), "BLB_QuickDraft_All_Data.json");
        let file = root.path().join("Player.log");
        fs::write(&file, log).unwrap();
        let mut settings = Configuration::default();
        settings.settings.arena_log_location = file.to_string_lossy().into_owned();
        let live = live::Config {
            log: file,
            rediscover: false,
            paths: paths.clone(),
            known_sets: vec!["OTJ".into(), "BLB".into()],
            online: false,
            draft_log: true,
        };
        let config = Config {
            config_file: paths.base_dir.join("config.json"),
            paths,
            settings,
            demo: None,
            live: Some(live),
            online: false,
            sync: false,
            overlay: false,
            notice: None,
        };
        let harness = Harness::builder()
            .with_size([1300.0, 900.0])
            // The app is built without screen-reader support.
            .with_accessibility_check(false)
            .build_eframe(move |cc| MtgaApp::new(cc, config));
        Self { harness, root }
    }

    /// Run frames until `ready`, giving the workers time.
    fn wait(&mut self, what: &str, ready: impl Fn(&MtgaApp) -> bool) {
        let start = Instant::now();
        while !ready(self.harness.state()) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "waiting for {what}"
            );
            self.harness.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        self.harness.run_steps(3);
    }

    fn drafting() -> Self {
        let mut fixture = Self::live(&log_text());
        fixture.wait("the pack", |app| {
            app.core.analysis.rows.len() == PACK.len() && app.core.session.has_data()
        });
        fixture
    }

    /// Arena only ever adds to its log.
    fn append(&self, text: &str) {
        let path = self.root.path().join("Player.log");
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn click(&mut self, label: &str) {
        self.harness.get_by_label(label).click();
        self.harness.run_steps(4);
    }

    fn app(&self) -> &MtgaApp {
        self.harness.state()
    }

    fn saved(&self) -> Configuration {
        let file = self.root.path().join("data/config.json");
        mtga_core::configuration::read_configuration(&file).0
    }
}

#[test]
fn a_draft_in_the_log_is_scored_with_its_own_dataset() {
    let mut fixture = Fixture::drafting();
    let app = fixture.app();
    let current = app.core.current_file().unwrap();
    assert_eq!(
        (current.set.as_str(), current.event.as_str()),
        ("OTJ", "PremierDraft")
    );
    assert_eq!(app.core.analysis.rows[0].card.name_or_empty(), "Card 42");
    assert!(fixture.harness.query_by_label("Pack 1 Pick 1").is_some());

    fixture.append("[UnityCrossThreadLogger]==> Event_PlayerDraftMakePick {\"DraftId\":\"d1\",\"Pack\":1,\"Pick\":1,\"GrpId\":1042}\n");
    fixture.wait("the pick", |app| app.core.analysis.taken.len() == 1);
    let recorded = crate::appdata::draft_logs(&fixture.root.path().join("data/Logs"));
    assert_eq!(recorded.len(), 1);
}

#[test]
fn sorting_and_columns_are_saved() {
    let mut fixture = Fixture::drafting();
    fixture.click("NAME");
    let saved = fixture.saved().settings;
    assert_eq!(saved.table_sort_states["pack"]["column"], "name");
    assert!(fixture.harness.query_by_label("NAME ⏷").is_some());

    // The pool table is empty, so this is the pack table's button.
    fixture.click("+");
    fixture.click("ATA: Average Taken At");
    let columns = &fixture.saved().settings.column_configs["pack_table"];
    assert_eq!(columns.last().unwrap(), "ata");
    assert!(fixture.harness.query_by_label("ATA").is_some());
}

#[test]
fn a_chosen_dataset_stays_until_the_event_changes() {
    let mut fixture = Fixture::drafting();
    let other = fixture
        .root
        .path()
        .join("data/Sets/BLB_QuickDraft_All_Data.json");
    let chosen = other.clone();
    fixture
        .harness
        .state_mut()
        .core
        .act(Action::LoadDataset(other));
    fixture.wait("the other dataset", |app| {
        app.core.current.as_ref() == Some(&chosen)
    });
    assert_eq!(
        fixture.saved().card_data.latest_dataset,
        "BLB_QuickDraft_All_Data.json"
    );

    let next = log_text().replace("OTJ", "BLB").replace("Premier", "Quick");
    fixture.append(&next.replace("d1", "d2").replace("t1", "t2"));
    fixture.wait("the next event", |app| app.core.snapshot.set == "BLB");

    // Back to the first event: its own dataset, not the old choice.
    fixture.append(&log_text().replace("d1", "d3").replace("t1", "t3"));
    fixture.wait("the first event again", |app| {
        app.core.snapshot.set == "OTJ" && app.core.current_file().is_some_and(|f| f.set == "OTJ")
    });
}

#[test]
fn an_event_without_a_dataset_shows_no_foreign_numbers() {
    let log = log_text().replace("PremierDraft", "TradDraft");
    let mut fixture = Fixture::live(&log);
    fixture.wait("the event", |app| app.core.snapshot.event == "TradDraft");
    fixture.wait("an idle app", |app| {
        app.loading.is_none() && app.activity.is_empty()
    });
    assert!(!fixture.app().core.session.has_data());
    fixture.click("Download…");
    assert_eq!(fixture.app().ui.tab, Tab::Datasets);
}

#[test]
fn preferences_apply_and_persist() {
    let mut fixture = Fixture::drafting();
    fixture.click("File");
    fixture.click("Preferences…");
    fixture.click("Show the draft advisor");
    assert!(!fixture.saved().settings.advisor_enabled);
    assert!(
        fixture
            .app()
            .core
            .analysis
            .rows
            .iter()
            .all(|row| row.rec.is_none())
    );
    fixture.click("Restore defaults…");
    fixture.click("Restore");
    assert!(fixture.saved().settings.advisor_enabled);
    assert!(fixture.app().core.analysis.rows[0].rec.is_some());
    fixture.click("Done");
    assert!(fixture.harness.query_by_label("Done").is_none());
}

#[test]
fn every_tab_theme_and_mini_mode_view_draws() {
    let mut fixture = Fixture::drafting();
    for tab in [
        "Datasets",
        "Card Pool",
        "Deck Builder",
        "Custom Deck",
        "Comparisons",
        "Tier Lists",
    ] {
        fixture.click(tab);
    }
    for theme in theme::names() {
        fixture.harness.state_mut().core.config.settings.theme = theme.to_owned();
        fixture.harness.state_mut().core.act(Action::ApplyTheme);
        fixture.harness.run_steps(2);
    }
    fixture.click("Mini Mode");
    for tab in ["Advisor", "Stats", "Pool", "Pack"] {
        fixture.click(tab);
    }
    fixture.click("Expand");
    assert!(fixture.harness.query_by_label("Mini Mode").is_some());
}

#[test]
fn deleting_a_dataset_asks_first_and_keeps_the_active_one() {
    let mut fixture = Fixture::drafting();
    let sets = fixture.root.path().join("data/Sets");
    fixture.click("Datasets");
    fixture.click("Clear inactive");
    assert!(sets.join("BLB_QuickDraft_All_Data.json").exists());
    fixture.click("Yes");
    assert!(!sets.join("BLB_QuickDraft_All_Data.json").exists());
    assert!(sets.join("OTJ_PremierDraft_All_Data.json").exists());
    let excluded = fixture.saved().card_data.excluded_datasets;
    assert_eq!(excluded, ["BLB_QuickDraft_All_Data.json"]);
}

#[test]
fn a_finished_draft_shows_the_recap() {
    let mut fixture = Fixture::drafting();
    let app = fixture.harness.state_mut();
    app.live = None;
    app.core.snapshot.pool = (0..42).map(|i| (1000 + i).to_string()).collect();
    app.core.snapshot.history = vec![HistoryEntry {
        pack: 1,
        pick: 1,
        cards: vec!["1000".into(); 14],
    }];
    app.reanalyze();
    fixture.harness.run_steps(3);
    assert!(fixture.harness.query_by_label("Draft Completed").is_some());
}

#[test]
fn a_broken_dataset_shows_no_numbers_of_the_previous_event() {
    let mut fixture = Fixture::drafting();
    let broken = fixture
        .root
        .path()
        .join("data/Sets/BLB_QuickDraft_All_Data.json");
    fs::write(&broken, "not json").unwrap();

    // Chosen by hand, it changes nothing.
    let app = fixture.harness.state_mut();
    app.core.act(Action::LoadDataset(broken.clone()));
    fixture.wait("the error", |app| app.error.is_some());
    assert!(fixture.app().core.session.has_data());

    let next = log_text().replace("OTJ", "BLB").replace("Premier", "Quick");
    fixture.append(&next.replace("d1", "d2").replace("t1", "t2"));
    fixture.wait("the next event", |app| {
        app.core.snapshot.set == "BLB" && app.loading.is_none()
    });
    assert!(!fixture.app().core.session.has_data());
    assert!(fixture.app().error.is_some());

    // A repaired file loads by itself.
    write_dataset(broken.parent().unwrap(), "BLB_QuickDraft_All_Data.json");
    fixture
        .harness
        .state_mut()
        .core
        .act(Action::DatasetsChanged);
    fixture.wait("the repaired dataset", |app| app.core.session.has_data());
    assert!(fixture.app().error.is_none());
}

#[test]
fn a_reset_waits_for_a_download_started_after_the_question() {
    let mut fixture = Fixture::drafting();
    fixture.click("Datasets");
    fixture.click("Reset datasets");
    let (_running, events) = mpsc::channel();
    fixture.harness.state_mut().syncing = Some(events);
    fixture.click("Yes");
    let sets = fixture.root.path().join("data/Sets");
    assert!(sets.join("OTJ_PremierDraft_All_Data.json").exists());
    assert!(sets.join("BLB_QuickDraft_All_Data.json").exists());
}

#[test]
fn a_broken_choice_during_the_first_load_still_loads_the_events_dataset() {
    let mut fixture = Fixture::drafting();
    let broken = fixture.root.path().join("data/Sets/BLB_X_All_Data.json");
    fs::write(&broken, "not json").unwrap();
    let app = fixture.harness.state_mut();
    app.unload_dataset();
    app.core.act(Action::LoadDataset(broken));
    fixture.wait("the error", |app| app.notice.is_some());
    fixture.wait("the event's dataset", |app| app.core.session.has_data());
}
