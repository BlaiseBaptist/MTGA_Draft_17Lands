//! The data layer: a dataset, its set metrics, and the advisor run on a
//! [`DraftSnapshot`]. No UI types in here, so it is testable without a window.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use indexmap::IndexMap;
use mtga_core::advisor::deck_scorer::identify_top_pairs;
use mtga_core::advisor::engine::{DraftAdvisor, PoolMetrics};
use mtga_core::advisor::schema::Recommendation;
use mtga_core::card::Card;
use mtga_core::card_logic::{
    CardLookup, DraftHistoryEntry, SetMetricsSource, export_draft_to_csv, export_draft_to_json,
    filter_options, get_deck_metrics,
};
use mtga_core::configuration::Settings;
use mtga_core::constants;
use mtga_core::dataset::Dataset;
use mtga_core::log_scanner::color_win_rates;
use mtga_core::paths::Paths;
use mtga_core::set_metrics::SetMetrics;
use mtga_core::signals::SignalCalculator;
use mtga_core::utils::FileIntegrity;

use crate::draft::DraftSnapshot;
use crate::resolver::Resolver;

/// Archetype key of the all-players stats.
pub const ALL_DECKS: &str = constants::FILTER_OPTION_ALL_DECKS;

/// One line of the pack table.
#[derive(Debug, Clone)]
pub struct PackRow {
    pub id: String,
    pub card: Arc<Card>,
    /// `None` while the advisor is switched off.
    pub rec: Option<Recommendation>,
    /// Already taken from this pack.
    pub picked: bool,
    /// Picks at which another copy may come back.
    pub returns_at: Vec<i64>,
}

/// A distinct card in the pool and how many copies.
#[derive(Debug, Clone)]
pub struct PoolEntry {
    pub card: Arc<Card>,
    pub count: usize,
}

/// Everything the UI shows for one snapshot.
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    /// Best recommendation first.
    pub rows: Vec<PackRow>,
    /// Seen in this pack at its first pick, gone now.
    pub missing: Vec<Arc<Card>>,
    /// Distinct cards by mana value, then name.
    pub pool: Vec<PoolEntry>,
    /// One entry per copy, in pick order.
    pub taken: Vec<Card>,
    /// The archetype whose numbers the tables show, after resolving Auto.
    pub filter: String,
    pub main_colors: Vec<String>,
    pub main_archetype: String,
    pub pool_metrics: PoolMetrics,
    /// Non-land cards by mana value; the last bucket is 7 and up.
    pub curve: [i64; 8],
    /// Pool cards by main type, basics excluded.
    pub type_counts: IndexMap<&'static str, usize>,
    /// Open-lane score by color.
    pub signals: IndexMap<String, f64>,
    /// Pack ids nobody could name yet (absent from `rows`).
    pub unknown_ids: usize,
    /// Most cards the draft can hold; 0 when no pack was seen.
    pub expected_picks: usize,
}

/// Main types in the order Python assigns a card to one of them.
pub const MAIN_TYPES: [&str; 8] = [
    "Creature",
    "Planeswalker",
    "Battle",
    "Instant",
    "Sorcery",
    "Enchantment",
    "Artifact",
    "Land",
];

/// A dataset plus the metrics derived from it. Without a dataset file it still
/// names cards from the Arena database.
pub struct Session {
    dataset: Dataset,
    metrics: SetMetrics,
    has_data: bool,
}

struct Lookup<'a>(RefCell<&'a mut Dataset>);

impl CardLookup for Lookup<'_> {
    fn get_data_by_id(&self, id_list: &[String]) -> Vec<Card> {
        self.0
            .borrow_mut()
            .get_data_by_id(id_list)
            .iter()
            .map(|card| Card::clone(card))
            .collect()
    }
}

impl Session {
    /// No statistics; cards appear as their ids are resolved.
    pub fn empty(paths: &Paths, database: Option<PathBuf>) -> Self {
        let dataset = Dataset::new(true, database, paths);
        let metrics = SetMetrics::new(Some(&dataset), 2);
        Self {
            dataset,
            metrics,
            has_data: false,
        }
    }

    /// Load a dataset file and compute its set metrics.
    pub fn load(path: &Path, paths: &Paths, database: Option<PathBuf>) -> Result<Self, String> {
        let mut session = Self::empty(paths, database);
        match session.dataset.open_file(path) {
            Ok(FileIntegrity::Valid) => {}
            Ok(other) => return Err(format!("{}: {other:?}", path.display())),
            Err(err) => return Err(format!("{}: {err}", path.display())),
        }
        session.metrics = SetMetrics::new(Some(&session.dataset), 2);
        session.has_data = true;
        Ok(session)
    }

    pub fn metrics(&self) -> &SetMetrics {
        &self.metrics
    }

    pub fn dataset(&self) -> &Dataset {
        &self.dataset
    }

    /// Whether a 17Lands dataset is loaded.
    pub fn has_data(&self) -> bool {
        self.has_data
    }

    /// Use another Arena install for unknown ids.
    pub fn set_database(&mut self, database: Option<PathBuf>) {
        self.dataset.db_path = database;
        self.dataset.unknown_id_cache.clear();
    }

    /// See [`Resolver::pump`].
    pub fn resolve(&mut self, resolver: &mut Resolver) -> bool {
        resolver.pump(&mut self.dataset)
    }

    /// Whether ids still wait for a name.
    pub fn resolving(&self) -> bool {
        self.dataset.pending_ids().next().is_some()
    }

    /// The deck-filter menu: label to key.
    pub fn filters(&self, label_type: &str) -> IndexMap<String, String> {
        color_win_rates(
            self.dataset.get_color_ratings(),
            constants::DECK_FILTERS,
            label_type,
        )
    }

    /// Ids a demo draft may deal: named, primary-face, non-basic cards.
    pub fn draftable_ids(&self) -> Vec<String> {
        self.dataset
            .get_card_ratings()
            .iter()
            .filter(|(_, card)| {
                let name = card.name_or_empty();
                !name.is_empty()
                    && card.isprimarycard != Some(0)
                    && !constants::BASIC_LANDS.contains(&name)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn export_csv(&mut self, snapshot: &DraftSnapshot) -> String {
        let history = history(snapshot);
        let lookup = Lookup(RefCell::new(&mut self.dataset));
        export_draft_to_csv(&history, &lookup, &snapshot.picks_by_slot)
    }

    pub fn export_json(&mut self, snapshot: &DraftSnapshot) -> String {
        let history = history(snapshot);
        let lookup = Lookup(RefCell::new(&mut self.dataset));
        export_draft_to_json(&history, &lookup, &snapshot.picks_by_slot)
    }

    fn cards(&mut self, ids: &[String]) -> Vec<Card> {
        Lookup(RefCell::new(&mut self.dataset)).get_data_by_id(ids)
    }

    /// Resolve the snapshot's ids and run the advisor over the pack.
    pub fn analyze(
        &mut self,
        snapshot: &DraftSnapshot,
        cards_per_pick: i64,
        players: i64,
        settings: &Settings,
    ) -> Analysis {
        let taken = self.cards(&snapshot.pool);
        let picked = self.dataset.get_names_by_id(&snapshot.picked);
        let missing = self.dataset.get_data_by_id(&snapshot.missing);
        let mut returns: IndexMap<String, Vec<i64>> = IndexMap::new();
        for (pick, ids) in &snapshot.returning {
            for name in self.dataset.get_names_by_id(ids) {
                returns.entry(name).or_default().push(*pick);
            }
        }

        let mut pack: Vec<(String, Arc<Card>)> = Vec::with_capacity(snapshot.pack.len());
        for id in &snapshot.pack {
            if let Some(card) = self.dataset.get_data_by_id(std::slice::from_ref(id)).pop() {
                pack.push((id.clone(), card));
            }
        }
        let unknown_ids = snapshot.pack.len() - pack.len();
        let signals = self.signals(snapshot);

        let advisor = DraftAdvisor::new(&self.metrics, taken.clone());
        let mut recs: IndexMap<String, Recommendation> = IndexMap::new();
        if settings.advisor_enabled {
            let cards: Vec<Card> = pack.iter().map(|(_, card)| Card::clone(card)).collect();
            for rec in advisor.evaluate_pack(
                &cards,
                snapshot.pick_number,
                snapshot.pack_number,
                cards_per_pick,
                players,
            ) {
                recs.entry(rec.card_name.clone()).or_insert(rec);
            }
        }
        let mut rows: Vec<PackRow> = pack
            .into_iter()
            .map(|(id, card)| {
                let name = card.name_or_empty();
                let mut returns_at = returns.get(name).cloned().unwrap_or_default();
                returns_at.sort_unstable();
                PackRow {
                    id,
                    rec: recs.get(name).cloned(),
                    picked: picked.iter().any(|p| p == name),
                    returns_at,
                    card,
                }
            })
            .collect();
        // Stable: ties keep the advisor's order.
        rows.sort_by_key(|row| {
            recs.get_index_of(row.card.name_or_empty())
                .unwrap_or(usize::MAX)
        });

        let filter = filter_options(
            &taken,
            &settings.deck_filter,
            &self.metrics,
            |deck: &[Card], metrics: &dyn SetMetricsSource| {
                identify_top_pairs(deck, Some(metrics), None)
            },
        )
        .into_iter()
        .next()
        .unwrap_or_else(|| ALL_DECKS.to_owned());

        Analysis {
            rows,
            missing,
            pool: stack_pool(&taken),
            filter,
            main_colors: advisor.main_colors.clone(),
            main_archetype: advisor.main_archetype.clone(),
            pool_metrics: advisor.pool_metrics,
            curve: get_deck_metrics(&taken).distribution_all,
            type_counts: count_types(&taken),
            taken,
            signals,
            unknown_ids,
            expected_picks: expected_picks(snapshot),
        }
    }

    fn signals(&mut self, snapshot: &DraftSnapshot) -> IndexMap<String, f64> {
        let calculator = SignalCalculator::new(&self.metrics);
        let mut scores: IndexMap<String, f64> = constants::CARD_COLORS
            .iter()
            .map(|color| ((*color).to_owned(), 0.0))
            .collect();
        // Pack 2 passes the other way, so it says nothing about our neighbor.
        for entry in snapshot.history.iter().filter(|entry| entry.pack != 2) {
            let cards = self.cards(&entry.cards);
            for (color, value) in calculator.calculate_pack_signals(&cards, entry.pick as f64) {
                *scores.entry(color).or_default() += value;
            }
        }
        scores
    }
}

fn history(snapshot: &DraftSnapshot) -> Vec<DraftHistoryEntry> {
    snapshot
        .history
        .iter()
        .map(|entry| DraftHistoryEntry {
            pack: entry.pack,
            pick: entry.pick,
            cards: entry.cards.clone(),
        })
        .collect()
}

/// Picks in a full draft, from the largest pack seen (Python's
/// `_update_dashboard_state`).
fn expected_picks(snapshot: &DraftSnapshot) -> usize {
    let largest = snapshot
        .history
        .iter()
        .map(|entry| entry.pick.max(1) as usize + entry.cards.len() - 1)
        .max()
        .unwrap_or(0);
    match largest {
        13 => 39,
        n if n >= 15 => n * 3,
        _ => 42,
    }
}

fn is_basic(card: &Card) -> bool {
    card.types.iter().any(|t| t == "Basic")
        || constants::BASIC_LANDS.contains(&card.name_or_empty())
}

/// Cards per main type, basic lands excluded.
pub fn count_types(cards: &[Card]) -> IndexMap<&'static str, usize> {
    let mut counts: IndexMap<&'static str, usize> =
        MAIN_TYPES.iter().map(|main| (*main, 0)).collect();
    for card in cards.iter().filter(|card| !is_basic(card)) {
        if let Some(main) = MAIN_TYPES
            .iter()
            .find(|main| card.types.iter().any(|t| t == *main))
        {
            *counts.entry(*main).or_default() += card.count_or_one().max(0) as usize;
        }
    }
    counts
}

fn stack_pool(cards: &[Card]) -> Vec<PoolEntry> {
    let mut by_name: IndexMap<&str, PoolEntry> = IndexMap::new();
    for card in cards {
        by_name
            .entry(card.name_or_empty())
            .and_modify(|e| e.count += 1)
            .or_insert_with(|| PoolEntry {
                card: Arc::new(card.clone()),
                count: 1,
            });
    }
    let mut pool: Vec<PoolEntry> = by_name.into_values().collect();
    pool.sort_by(|a, b| {
        a.card
            .cmc
            .total_cmp(&b.card.cmc)
            .then_with(|| a.card.name_or_empty().cmp(b.card.name_or_empty()))
    });
    pool
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draft::{DemoDraft, DraftStatus};
    use mtga_core::log_scanner::HistoryEntry;
    use std::fs;
    use std::path::PathBuf;

    /// A tiny dataset in the shape of the 17Lands files.
    fn write_dataset(dir: &Path) -> PathBuf {
        let mut cards = serde_json::Map::new();
        for i in 0..20 {
            let color = ["W", "U", "B", "R", "G"][i % 5];
            let wr = 50.0 + i as f64;
            cards.insert(
                (1000 + i).to_string(),
                serde_json::json!({
                    "name": format!("Card {i}"),
                    "cmc": (i % 6) + 1,
                    "mana_cost": format!("{{1}}{{{color}}}"),
                    "types": ["Creature"],
                    "rarity": "common",
                    "image": [],
                    "colors": [color],
                    "set": "TST",
                    "deck_colors": {
                        "All Decks": {"gihwr": wr, "ohwr": wr - 1.0, "iwd": 2.0, "alsa": 4.0,
                                       "ata": 5.0, "samples": 1000},
                    },
                }),
            );
        }
        cards.insert(
            "9".into(),
            serde_json::json!({"name": "Plains", "types": ["Land", "Basic"], "colors": [],
                "deck_colors": {"All Decks": {"gihwr": 0.0}}}),
        );
        let doc =
            serde_json::json!({"meta": {"version": 3}, "color_ratings": {}, "card_ratings": cards});
        let path = dir.join("TST_PremierDraft_All_Data.json");
        fs::write(&path, doc.to_string()).unwrap();
        path
    }

    fn session() -> (tempfile::TempDir, Session) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path(), dir.path());
        let session = Session::load(&write_dataset(dir.path()), &paths, None).unwrap();
        (dir, session)
    }

    fn score(row: &PackRow) -> f64 {
        row.rec.as_ref().unwrap().contextual_score
    }

    #[test]
    fn wheel_signals_and_picked_cards_come_from_the_log() {
        let (_dir, mut session) = session();
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let snapshot = DraftSnapshot {
            status: DraftStatus::Drafting,
            pack_number: 1,
            pick_number: 9,
            pack: ids(&["1000", "1019"]),
            missing: ids(&["1003"]),
            picked: ids(&["1000"]),
            returning: vec![(10, ids(&["1019"])), (12, ids(&["1019", "1002"]))],
            history: vec![
                HistoryEntry {
                    pack: 1,
                    pick: 9,
                    cards: ids(&["1000", "1019"]),
                },
                HistoryEntry {
                    pack: 2,
                    pick: 9,
                    cards: ids(&["1018"]),
                },
            ],
            ..DraftSnapshot::default()
        };
        let settings = Settings {
            advisor_enabled: false,
            ..Settings::default()
        };
        let analysis = session.analyze(&snapshot, 1, 8, &settings);
        assert!(analysis.rows.iter().all(|row| row.rec.is_none()));
        let row = |id: &str| analysis.rows.iter().find(|r| r.id == id).unwrap();
        assert!(row("1000").picked && !row("1019").picked);
        assert_eq!(row("1019").returns_at, [10, 12]);
        assert_eq!(analysis.missing[0].name_or_empty(), "Card 3");
        // Card 19 is green and late; the red pack-two card does not count.
        assert!(analysis.signals["G"] > 0.0);
        assert_eq!(analysis.signals["R"], 0.0);
        assert!(session.export_csv(&snapshot).contains("Card 19"));
        assert!(session.export_json(&snapshot).contains("Card 19"));
    }

    #[test]
    fn full_draft_size_follows_the_largest_pack() {
        let with = |pick, left| DraftSnapshot {
            history: vec![HistoryEntry {
                pack: 1,
                pick,
                cards: vec!["1".into(); left],
            }],
            ..DraftSnapshot::default()
        };
        assert_eq!(expected_picks(&DraftSnapshot::default()), 42);
        assert_eq!(expected_picks(&with(1, 13)), 39);
        assert_eq!(expected_picks(&with(3, 12)), 42);
        assert_eq!(expected_picks(&with(2, 14)), 45);
    }

    #[test]
    fn load_reports_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path(), dir.path());
        assert!(Session::load(&dir.path().join("nope_Data.json"), &paths, None).is_err());
    }

    #[test]
    fn draftable_ids_skip_basic_lands() {
        let (_dir, session) = session();
        let ids = session.draftable_ids();
        assert_eq!(ids.len(), 20);
        assert!(!ids.contains(&"9".to_string()));
    }

    #[test]
    fn analyze_scores_the_pack_best_first() {
        let (_dir, mut session) = session();
        let snapshot = DraftSnapshot {
            status: DraftStatus::Drafting,
            pack_number: 1,
            pick_number: 1,
            pack: ["1000", "1010", "1019", "1005"].map(String::from).to_vec(),
            ..DraftSnapshot::default()
        };
        let analysis = session.analyze(&snapshot, 1, 8, &Settings::default());
        assert_eq!(analysis.rows.len(), 4);
        assert_eq!(analysis.rows[0].id, "1019", "highest win rate first");
        assert!(
            analysis
                .rows
                .windows(2)
                .all(|w| score(&w[0]) >= score(&w[1]))
        );
        assert_eq!(analysis.filter, ALL_DECKS);
        assert!(analysis.taken.is_empty());
    }

    #[test]
    fn unknown_ids_are_counted_not_shown() {
        let (_dir, mut session) = session();
        let snapshot = DraftSnapshot {
            status: DraftStatus::Drafting,
            pack_number: 1,
            pick_number: 1,
            pack: ["1000", "424242"].map(String::from).to_vec(),
            ..DraftSnapshot::default()
        };
        let analysis = session.analyze(&snapshot, 1, 8, &Settings::default());
        assert_eq!(analysis.rows.len(), 1);
        assert_eq!(analysis.unknown_ids, 1);
    }

    #[test]
    fn pool_is_grouped_and_feeds_the_advisor() {
        let (_dir, mut session) = session();
        let snapshot = DraftSnapshot {
            status: DraftStatus::Drafting,
            pack_number: 1,
            pick_number: 5,
            pack: vec!["1001".into()],
            pool: ["1000", "1000", "1005", "1010", "1015", "1002"]
                .map(String::from)
                .to_vec(),
            ..DraftSnapshot::default()
        };
        let analysis = session.analyze(&snapshot, 1, 8, &Settings::default());
        assert_eq!(analysis.taken.len(), 6);
        assert_eq!(analysis.pool.len(), 5);
        let doubled = analysis.pool.iter().find(|e| e.count == 2).unwrap();
        assert_eq!(doubled.card.name_or_empty(), "Card 0");
        assert_eq!(analysis.curve.iter().sum::<i64>(), 6);
        assert!(
            analysis
                .pool
                .windows(2)
                .all(|w| w[0].card.cmc <= w[1].card.cmc)
        );
    }

    #[test]
    fn demo_snapshots_analyze_end_to_end() {
        let (_dir, mut session) = session();
        let mut demo = DemoDraft::new(session.draftable_ids(), "PremierDraft", 3, 11);
        let snap = demo.poll().unwrap();
        let analysis = session.analyze(&snap, 1, 8, &Settings::default());
        assert_eq!(analysis.rows.len(), snap.pack.len());
        assert_eq!(analysis.taken.len(), 3);
    }
}
