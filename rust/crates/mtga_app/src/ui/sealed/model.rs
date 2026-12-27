//! What Sealed Studio does to a pool, without any drawing: the edits, the
//! filters, how cards group into columns, and the deck numbers. The decks
//! themselves live in [`SealedSession`].

use std::fs;
use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;
use mtga_core::advisor::deck_builder;
use mtga_core::advisor::deck_scorer::{ShellScorer, VariantBuilders};
use mtga_core::advisor::mana_base::{calculate_dynamic_mana_base, get_strict_colors};
use mtga_core::card::Card;
use mtga_core::card_logic::{SetMetricsSource, TierData, get_deck_metrics};
use mtga_core::constants::BASIC_LANDS;
use mtga_core::dataset::Dataset;
use mtga_core::sealed_logic::{SealedSession, SealedVariant, generate_sealed_shells};
use mtga_core::utils::sanitize_card_name;

pub const DECK_SIZE: i64 = 40;
/// The deck a new session starts with.
const FIRST_DECK: &str = "Build 1";
/// The shell generator does nothing with fewer cards.
pub const MIN_SHELL_POOL: usize = 40;

/// The two places a card can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Pool,
    Deck,
}

impl Zone {
    /// The table id, which is also what a drag says it came from.
    pub fn view(self) -> &'static str {
        match self {
            Self::Pool => "sealed_pool_table",
            Self::Deck => "sealed_deck_table",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Pool => Self::Deck,
            Self::Deck => Self::Pool,
        }
    }
}

/// A change to the active deck, as the user asked for it.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Take copies out of `from` and put them on the other side.
    Move {
        name: String,
        from: Zone,
        count: i64,
    },
    Clear,
    AddAll,
    AutoLands,
    /// Show another deck.
    Select(String),
}

/// Python's choice: the draft, else the event entry, else a fixed name.
pub fn session_id(draft: &str, transaction: &str) -> String {
    [draft, transaction]
        .into_iter()
        .find(|id| !id.is_empty())
        .unwrap_or("local_sealed")
        .to_owned()
}

/// One entry per copy. The shell generator counts entries, so a stacked pool
/// would look too small to it.
fn unstack(pool: Vec<Card>) -> Vec<Card> {
    pool.into_iter()
        .flat_map(|mut card| {
            let copies = card.count_or_one().max(0) as usize;
            card.count = Some(1);
            std::iter::repeat_n(card, copies)
        })
        .collect()
}

/// The saved session for this id with its decks, or a new one.
///
/// Loading always adds an empty "Build 1" beside the saved decks, also when
/// the user deleted or renamed it, so an unused one is dropped again.
pub fn restore(id: &str, pool: Vec<Card>, temp: &Path) -> SealedSession {
    let pool = unstack(pool);
    let mut session = SealedSession::load_session(id, pool.clone(), temp).unwrap_or_else(|| {
        let mut session = SealedSession::new(id);
        session.load_pool(pool);
        session
    });
    ensure_active(&mut session);
    let unused = SealedVariant::is_empty;
    if session.active_variant_name != FIRST_DECK
        && session.variants.get(FIRST_DECK).is_some_and(unused)
    {
        session.delete_variant(FIRST_DECK);
    }
    session
}

pub fn save(session: &SealedSession, temp: &Path) -> bool {
    // The demo runs before anything else has made the folder.
    let _ = fs::create_dir_all(temp);
    session.save_session(temp)
}

/// A damaged file, or a generator run without its first shell, can leave the
/// active name pointing nowhere; every edit would then do nothing.
fn ensure_active(session: &mut SealedSession) {
    if !session.variants.contains_key(&session.active_variant_name)
        && let Some(first) = session.variants.keys().next()
    {
        session.active_variant_name = first.clone();
    }
}

/// Apply `edit`; `Err` says why nothing happened.
pub fn apply(session: &mut SealedSession, edit: &Edit) -> Result<(), String> {
    match edit {
        Edit::Move { name, from, count } => match from {
            Zone::Deck => session.move_to_sideboard(name, *count),
            Zone::Pool => {
                if !session.move_to_main(name, *count) {
                    return Err(format!("There are no more copies of {name} in the pool."));
                }
            }
        },
        Edit::Clear => {
            for card in session.get_active_deck_lists().0 {
                session.move_to_sideboard(card.name_or_empty(), card.count_or_one());
            }
            if let Some(deck) = session.variants.get_mut(&session.active_variant_name) {
                deck.unavailable.clear();
            }
        }
        Edit::AddAll => {
            for card in session.get_active_deck_lists().1 {
                session.move_to_main(card.name_or_empty(), card.count_or_one());
            }
        }
        Edit::AutoLands => return auto_lands(session),
        Edit::Select(name) => {
            if session.variants.contains_key(name) {
                session.active_variant_name.clone_from(name);
            }
        }
    }
    Ok(())
}

fn is_basic(card: &Card) -> bool {
    BASIC_LANDS.contains(&card.name_or_empty())
}

fn has_type(card: &Card, name: &str) -> bool {
    card.types.iter().any(|t| t == name)
}

pub fn copies<'a>(cards: impl IntoIterator<Item = &'a Card>) -> i64 {
    cards.into_iter().map(Card::count_or_one).sum()
}

/// Replace the basics so the deck has 40 cards and mana for its spells.
fn auto_lands(session: &mut SealedSession) -> Result<(), String> {
    let (deck, _) = session.get_active_deck_lists();
    let (basics, rest): (Vec<Card>, Vec<Card>) = deck.into_iter().partition(is_basic);
    let (lands, spells): (Vec<Card>, Vec<Card>) =
        rest.into_iter().partition(|card| has_type(card, "Land"));
    if spells.is_empty() {
        return Err("Add some spells first; the lands follow their colors.".into());
    }
    for card in &basics {
        session.move_to_sideboard(card.name_or_empty(), card.count_or_one());
    }
    let mut colors = get_strict_colors(&spells);
    if colors.is_empty() {
        colors = ["W", "U", "B", "R", "G"].map(String::from).to_vec();
    }
    let needed = (DECK_SIZE - copies(&spells) - copies(&lands)).max(0);
    for land in calculate_dynamic_mana_base(&spells, &lands, &colors, needed) {
        session.move_to_main(land.name_or_empty(), land.count_or_one());
    }
    Ok(())
}

/// A card line of an Arena list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub name: String,
    pub count: i64,
    /// Under `Deck`, or before any heading.
    pub main: bool,
}

/// The card lines of an Arena export: `2 Shock (M21) 159` or `2 Shock`.
/// Anything else is skipped, as in Python.
pub fn parse_list(text: &str) -> Vec<Line> {
    let mut main = true;
    let mut lines = Vec::new();
    for line in text.lines().map(str::trim) {
        match line.to_lowercase().as_str() {
            "deck" => main = true,
            "sideboard" | "commander" | "companion" => main = false,
            _ => {
                let Some((count, rest)) = line.split_once(char::is_whitespace) else {
                    continue;
                };
                // Three digits are plenty for one card, and keep a pasted
                // number from filling the memory with copies.
                let digits = count.len() <= 3 && count.bytes().all(|b| b.is_ascii_digit());
                let name = rest.split('(').next().unwrap_or("").trim();
                if let (true, Ok(count @ 1..)) = (digits, count.parse())
                    && !name.is_empty()
                {
                    lines.push(Line {
                        name: name.to_owned(),
                        count,
                        main,
                    });
                }
            }
        }
    }
    lines
}

/// Build a new deck from the main part of a pasted Arena list. Returns the
/// cards that are not in the pool in that number.
pub fn import_deck(session: &mut SealedSession, text: &str) -> Result<Vec<String>, String> {
    let lines: Vec<Line> = parse_list(text).into_iter().filter(|l| l.main).collect();
    if lines.is_empty() {
        return Err("No cards in Arena's format found in the text.".into());
    }
    session.create_variant("Imported Deck", None);
    Ok(lines
        .into_iter()
        .filter(|line| {
            !session.move_to_main(&sanitize_card_name(&line.name), line.count)
                && !session.move_to_main(&line.name, line.count)
        })
        .map(|line| line.name)
        .collect())
}

/// The advisor's deck builders for the shell generator.
struct Builders;

impl VariantBuilders for Builders {
    fn build_variant_consistency(
        &self,
        pool: &[Card],
        colors: &[String],
        metrics: &dyn SetMetricsSource,
        tiers: Option<&TierData>,
    ) -> Vec<Card> {
        deck_builder::build_variant_consistency(pool, colors, Some(metrics), tiers)
    }

    fn build_variant_greedy(
        &self,
        pool: &[Card],
        colors: &[String],
        metrics: &dyn SetMetricsSource,
        tiers: Option<&TierData>,
    ) -> (Vec<Card>, Option<String>) {
        deck_builder::build_variant_greedy(pool, colors, Some(metrics), tiers)
    }

    fn build_variant_curve(
        &self,
        pool: &[Card],
        colors: &[String],
        metrics: &dyn SetMetricsSource,
        tiers: Option<&TierData>,
    ) -> Vec<Card> {
        deck_builder::build_variant_curve(pool, colors, Some(metrics), tiers)
    }
}

/// Replace every deck with the advisor's best builds. Slow; run on a worker.
pub fn generate(session: &mut SealedSession, metrics: &dyn SetMetricsSource, tiers: &TierData) {
    let tiers = (!tiers.is_empty()).then_some(tiers);
    generate_sealed_shells(session, metrics, tiers, &ShellScorer(Builders));
    ensure_active(session);
}

/// Take the pool's statistics from another dataset. Returns `false` and
/// changes nothing when that dataset is for other cards: a pool keeps its own
/// numbers when the user moves on to another set. The decks only hold names,
/// so they are never affected.
pub fn refresh_stats(session: &mut SealedSession, dataset: &Dataset) -> bool {
    let find = |card: &Card| dataset.get_data_by_name(&[card.name_or_empty()]).pop();
    let nonbasic = || session.master_pool.iter().filter(|card| !is_basic(card));
    let known = nonbasic().filter(|card| find(card).is_some()).count();
    if known == 0 || known * 2 < nonbasic().count() {
        return false;
    }
    for card in &mut session.master_pool {
        if let Some(fresh) = find(card) {
            *card = Card {
                count: card.count,
                ..Card::clone(&fresh)
            };
        }
    }
    true
}

/// Which pool cards to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filters {
    pub creatures: bool,
    pub spells: bool,
    pub lands: bool,
    /// By [`Filters::COLORS`].
    pub colors: [bool; 7],
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            creatures: true,
            spells: true,
            lands: true,
            colors: [true; 7],
        }
    }
}

impl Filters {
    /// The five colors, multicolor and colorless.
    pub const COLORS: [(&str, &str); 7] = [
        ("W", "White"),
        ("U", "Blue"),
        ("B", "Black"),
        ("R", "Red"),
        ("G", "Green"),
        ("M", "Multicolor"),
        ("C", "Colorless"),
    ];

    pub fn allow(&self, card: &Card) -> bool {
        // An artifact land creature needs both switches, as in Python.
        let (creature, land) = (has_type(card, "Creature"), has_type(card, "Land"));
        if (creature && !self.creatures)
            || (land && !self.lands)
            || (!creature && !land && !self.spells)
        {
            return false;
        }
        let key = match card.colors.as_slice() {
            [] => "C",
            [color] => color,
            _ => "M",
        };
        Self::COLORS
            .iter()
            .position(|(symbol, _)| *symbol == key)
            .is_none_or(|index| self.colors[index])
    }
}

/// How the visual view groups cards into columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Color,
    ManaValue,
    Rarity,
    Type,
}

const TYPE_GROUPS: [&str; 6] = [
    "Creatures",
    "Instants/Sorceries",
    "Artifacts/Enchantments",
    "Planeswalkers/Battles",
    "Lands",
    "Other",
];

fn type_group(card: &Card) -> usize {
    let is = |name| has_type(card, name);
    if is("Creature") {
        0
    } else if is("Instant") || is("Sorcery") {
        1
    } else if is("Artifact") || is("Enchantment") {
        2
    } else if is("Planeswalker") || is("Battle") {
        3
    } else if is("Land") {
        4
    } else {
        5
    }
}

impl SortBy {
    pub const ALL: [(Self, &str); 4] = [
        (Self::Color, "Color"),
        (Self::ManaValue, "Mana value"),
        (Self::Rarity, "Rarity"),
        (Self::Type, "Type"),
    ];

    pub fn label(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(sort, _)| *sort == self)
            .map_or("", |(_, label)| label)
    }

    fn groups(self) -> &'static [&'static str] {
        match self {
            Self::Color => &[
                "White",
                "Blue",
                "Black",
                "Red",
                "Green",
                "Multicolor",
                "Colorless",
                "Lands",
            ],
            Self::ManaValue => &[
                "0 mana", "1 mana", "2 mana", "3 mana", "4 mana", "5 mana", "6+ mana", "Lands",
            ],
            Self::Rarity => &["Common", "Uncommon", "Rare/Mythic", "Basic Lands"],
            Self::Type => &TYPE_GROUPS,
        }
    }

    fn group(self, card: &Card) -> usize {
        let land = has_type(card, "Land");
        match self {
            Self::Color if land => 7,
            Self::Color => match card.colors.as_slice() {
                [] => 6,
                [color] => ["W", "U", "B", "R", "G"]
                    .iter()
                    .position(|c| c == color)
                    .unwrap_or(6),
                _ => 5,
            },
            Self::ManaValue if land => 7,
            Self::ManaValue => card.cmc.clamp(0.0, 6.0) as usize,
            Self::Rarity if land && has_type(card, "Basic") => 3,
            Self::Rarity => match card.rarity.to_lowercase().as_str() {
                "uncommon" => 1,
                "rare" | "mythic" => 2,
                _ => 0,
            },
            Self::Type => type_group(card),
        }
    }

    /// The nonempty columns in order, each by mana value, then name.
    pub fn columns(self, cards: &[Arc<Card>]) -> Vec<(&'static str, Vec<Arc<Card>>)> {
        let mut columns: Vec<(&str, Vec<Arc<Card>>)> = self
            .groups()
            .iter()
            .map(|label| (*label, Vec::new()))
            .collect();
        for card in cards {
            columns[self.group(card)].1.push(Arc::clone(card));
        }
        columns.retain(|(_, cards)| !cards.is_empty());
        for (_, cards) in &mut columns {
            cards.sort_by(|a, b| {
                (a.cmc.total_cmp(&b.cmc)).then_with(|| a.name_or_empty().cmp(b.name_or_empty()))
            });
        }
        columns
    }
}

/// The numbers under the deck.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeckStats {
    pub total: i64,
    pub creatures: i64,
    pub spells: i64,
    pub lands: i64,
    pub average_cmc: f64,
    /// Nonland cards at 0 to 5, then 6 and up.
    pub curve: [i64; 7],
    /// Copies per type group.
    pub types: IndexMap<&'static str, usize>,
}

impl DeckStats {
    fn new(deck: Vec<Card>) -> Self {
        let mut types = IndexMap::from(TYPE_GROUPS.map(|label| (label, 0)));
        for card in &deck {
            types[type_group(card)] += card.count_or_one().max(0) as usize;
        }
        // The metrics count entries, not copies.
        let metrics = get_deck_metrics(&unstack(deck));
        let all = metrics.distribution_all;
        let mut curve = [0; 7];
        curve[..6].copy_from_slice(&all[..6]);
        curve[6] = all[6] + all[7];
        Self {
            total: metrics.total_cards,
            creatures: metrics.creature_count,
            spells: metrics.noncreature_count,
            lands: metrics.total_cards - metrics.total_non_land_cards,
            average_cmc: metrics.cmc_average,
            curve,
            types,
        }
    }
}

/// The active deck as the window shows it. Building it copies every card, so
/// it is kept between frames and rebuilt after an edit.
#[derive(Debug, Default)]
pub struct View {
    pub deck: Vec<Arc<Card>>,
    /// Pool cards that pass the filters.
    pub pool: Vec<Arc<Card>>,
    /// Copies left in the pool, filtered or not.
    pub pool_total: i64,
    pub stats: DeckStats,
}

impl View {
    pub fn new(session: &SealedSession, filters: &Filters) -> Self {
        let (deck, pool) = session.get_active_deck_lists();
        Self {
            pool_total: copies(&pool),
            pool: pool
                .into_iter()
                .filter(|card| filters.allow(card))
                .map(Arc::new)
                .collect(),
            stats: DeckStats::new(deck.clone()),
            deck: deck.into_iter().map(Arc::new).collect(),
        }
    }

    pub fn cards(&self, zone: Zone) -> &[Arc<Card>] {
        match zone {
            Zone::Pool => &self.pool,
            Zone::Deck => &self.deck,
        }
    }

    pub fn basics(&self, name: &str) -> i64 {
        copies(
            self.deck
                .iter()
                .map(Arc::as_ref)
                .filter(|card| card.name_or_empty() == name),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mtga_core::card_logic::copy_deck;
    use serde_json::{Value, json};

    fn card(value: Value) -> Card {
        serde_json::from_value(value).unwrap()
    }

    /// Python: the `mock_pool` fixture.
    fn pool() -> Vec<Card> {
        vec![
            card(json!({"name": "Plains", "types": ["Land", "Basic"], "count": 5})),
            card(
                json!({"name": "Grizzly Bears", "types": ["Creature"], "cmc": 2,
                "colors": ["G"], "mana_cost": "{1}{G}", "count": 2}),
            ),
            card(json!({"name": "Shock", "types": ["Instant"], "cmc": 1,
                "colors": ["R"], "mana_cost": "{R}", "count": 1})),
        ]
    }

    fn session(pool: Vec<Card>) -> SealedSession {
        restore("test", pool, Path::new("/nonexistent"))
    }

    fn put(session: &mut SealedSession, name: &str, count: i64) -> Result<(), String> {
        let edit = Edit::Move {
            name: name.into(),
            from: Zone::Pool,
            count,
        };
        apply(session, &edit)
    }

    fn counts(cards: &[Card]) -> Vec<(&str, i64)> {
        cards
            .iter()
            .map(|c| (c.name_or_empty(), c.count_or_one()))
            .collect()
    }

    #[test]
    fn session_id_precedence() {
        assert_eq!(session_id("draft_123", "entry_123"), "draft_123");
        assert_eq!(session_id("", "entry_123"), "entry_123");
        assert_eq!(session_id("", ""), "local_sealed");
    }

    #[test]
    fn decks_come_back_after_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let temp = root.path().join("Temp");
        let mut first = restore("s1", pool(), &temp);
        put(&mut first, "Shock", 1).unwrap();
        first.create_variant("Second", None);
        put(&mut first, "Forest", 3).unwrap();
        assert!(save(&first, &temp));
        assert!(temp.join("sealed_s1.json").is_file());

        let mut again = restore("s1", pool(), &temp);
        assert_eq!(again.active_variant_name, "Second");
        assert_eq!(counts(&again.get_active_deck_lists().0), [("Forest", 3)]);
        apply(&mut again, &Edit::Select("Build 1".into())).unwrap();
        assert_eq!(counts(&again.get_active_deck_lists().0), [("Shock", 1)]);
        // A deleted first deck stays deleted.
        apply(&mut again, &Edit::Select("Second".into())).unwrap();
        again.delete_variant("Build 1");
        assert!(save(&again, &temp));
        assert_eq!(restore("s1", pool(), &temp).variants, again.variants);
        // Another draft does not see them.
        assert_eq!(restore("s2", pool(), &temp).variants.len(), 1);
    }

    #[test]
    fn an_active_deck_that_is_gone_falls_back_to_a_real_one() {
        let temp = tempfile::tempdir().unwrap();
        let mut broken = session(pool());
        broken.active_variant_name = "Gone".into();
        assert!(broken.save_session(temp.path()));
        let mut restored = restore("test", pool(), temp.path());
        assert!(put(&mut restored, "Shock", 1).is_ok());
    }

    #[test]
    fn a_pool_with_unknown_cards_keeps_the_saved_deck() {
        let temp = tempfile::tempdir().unwrap();
        let mut full = session(pool());
        put(&mut full, "Shock", 1).unwrap();
        put(&mut full, "Grizzly Bears", 2).unwrap();
        assert!(save(&full, temp.path()));

        // One bear and Shock have no names yet.
        let mut partial = pool();
        partial.retain(|card| card.name_or_empty() != "Shock");
        for card in &mut partial {
            if card.name_or_empty() == "Grizzly Bears" {
                card.count = Some(1);
            }
        }
        let mut early = restore("test", partial, temp.path());
        assert_eq!(copies(&early.get_active_deck_lists().0), 1);
        put(&mut early, "Island", 1).unwrap();
        assert!(save(&early, temp.path()));

        let later = restore("test", pool(), temp.path());
        let (deck, _) = later.get_active_deck_lists();
        assert_eq!(copies(&deck), 4);

        // Taking the known bear out takes both out.
        let back = Edit::Move {
            name: "Grizzly Bears".into(),
            from: Zone::Deck,
            count: 1,
        };
        apply(&mut early, &back).unwrap();
        assert!(save(&early, temp.path()));
        let later = restore("test", pool(), temp.path());
        assert_eq!(copies(&later.get_active_deck_lists().0), 2);
    }

    #[test]
    fn moves_stop_at_the_copies_owned() {
        let mut session = session(pool());
        put(&mut session, "Grizzly Bears", 2).unwrap();
        assert!(put(&mut session, "Grizzly Bears", 1).is_err());
        let back = Edit::Move {
            name: "Grizzly Bears".into(),
            from: Zone::Deck,
            count: 1,
        };
        apply(&mut session, &back).unwrap();
        let view = View::new(&session, &Filters::default());
        assert_eq!((view.stats.total, view.pool_total), (1, 7));
        // Basics are free.
        put(&mut session, "Mountain", 9).unwrap();
        assert_eq!(
            View::new(&session, &Filters::default()).basics("Mountain"),
            9
        );
    }

    #[test]
    fn clear_and_add_all() {
        let mut session = session(pool());
        apply(&mut session, &Edit::AddAll).unwrap();
        let (deck, side) = session.get_active_deck_lists();
        assert_eq!((copies(&deck), side.len()), (8, 0));
        apply(&mut session, &Edit::Clear).unwrap();
        let (deck, side) = session.get_active_deck_lists();
        assert_eq!((deck.len(), copies(&side)), (0, 8));
    }

    #[test]
    fn auto_lands_counts_stacked_spell_copies() {
        let pool: Vec<Card> = (0..20)
            .map(|i| {
                card(
                    json!({"name": format!("Spell {i}"), "count": if i < 3 { 2 } else { 1 },
                    "types": ["Creature"], "colors": ["G"], "mana_cost": "{1}{G}", "cmc": 2}),
                )
            })
            .collect();
        let mut session = session(pool);
        apply(&mut session, &Edit::AddAll).unwrap();
        // Lands from an earlier run are replaced, not added to.
        put(&mut session, "Island", 4).unwrap();
        for _ in 0..2 {
            apply(&mut session, &Edit::AutoLands).unwrap();
            let view = View::new(&session, &Filters::default());
            assert_eq!((view.stats.total, view.basics("Forest")), (40, 17));
        }
    }

    #[test]
    fn auto_lands_without_spells_leaves_the_deck_alone() {
        let mut session = session(pool());
        put(&mut session, "Island", 4).unwrap();
        assert!(apply(&mut session, &Edit::AutoLands).is_err());
        assert_eq!(copies(&session.get_active_deck_lists().0), 4);
    }

    #[test]
    fn arena_round_trip_keeps_the_sideboard_out_of_the_deck() {
        let main = [
            card(json!({"name": "Shared", "count": 23})),
            card(json!({"name": "Forest", "count": 17})),
        ];
        let side = [card(json!({"name": "Sideboard Only", "count": 1}))];
        let mut session = session([&main[..], &side[..]].concat());
        let skipped = import_deck(&mut session, &copy_deck(&main, &side)).unwrap();
        assert!(skipped.is_empty());
        assert_eq!(session.active_variant_name, "Imported Deck");
        let (deck, rest) = session.get_active_deck_lists();
        assert_eq!(copies(&deck), 40);
        assert_eq!(counts(&rest), [("Sideboard Only", 1)]);
    }

    #[test]
    fn import_reports_only_missing_main_deck_cards() {
        for heading in ["Sideboard", "Commander", "Companion"] {
            let pool = ["Shared", "Other"].map(Card::named).to_vec();
            let mut session = session(pool);
            let text = format!(
                "1 Shared (M10) 12\n1 Missing Main\n{heading}\n1 Other\n1 Missing Side\nDeck\n1 Forest"
            );
            assert_eq!(import_deck(&mut session, &text).unwrap(), ["Missing Main"]);
            let (deck, _) = session.get_active_deck_lists();
            assert_eq!(counts(&deck), [("Shared", 1), ("Forest", 1)]);
        }
    }

    #[test]
    fn text_without_cards_creates_no_deck() {
        let mut session = session(pool());
        assert!(import_deck(&mut session, "This is just garbage text.").is_err());
        assert!(import_deck(&mut session, "Sideboard\n1 Shock").is_err());
        assert_eq!(session.variants.len(), 1);
        assert!(parse_list("99999999999 Shock\n0 Shock\n1\n2 (M10)").is_empty());
    }

    #[test]
    fn filters_need_both_type_and_color() {
        let names = |filters: &Filters| -> Vec<String> {
            let view = View::new(&session(pool()), filters);
            view.pool.iter().map(|c| c.name_or_empty().into()).collect()
        };
        let mut filters = Filters {
            spells: false,
            ..Filters::default()
        };
        assert_eq!(names(&filters), ["Plains", "Grizzly Bears"]);
        filters.colors[4] = false; // green
        assert_eq!(names(&filters), ["Plains"]);
        filters.colors[6] = false; // colorless
        assert!(names(&filters).is_empty());
        let gold = card(json!({"name": "Gold", "types": ["Instant"], "colors": ["R", "G"]}));
        filters = Filters::default();
        filters.colors[4] = false;
        assert!(filters.allow(&gold), "gold cards have their own switch");
        filters.colors[5] = false;
        assert!(!filters.allow(&gold));
    }

    #[test]
    fn columns_follow_the_chosen_order() {
        let cards: Vec<Arc<Card>> = [
            json!({"name": "Dragon", "types": ["Creature"], "cmc": 8, "colors": ["R"], "rarity": "mythic"}),
            json!({"name": "Bolt", "types": ["Instant"], "cmc": 1, "colors": ["R"], "rarity": "common"}),
            json!({"name": "Gold", "types": ["Enchantment"], "cmc": 2, "colors": ["W", "U"], "rarity": "uncommon"}),
            json!({"name": "Golem", "types": ["Artifact", "Creature"], "cmc": 6, "rarity": "rare"}),
            json!({"name": "Forest", "types": ["Land", "Basic"]}),
            json!({"name": "Gate", "types": ["Land"], "colors": ["G"], "rarity": "common"}),
        ]
        .map(|value| Arc::new(card(value)))
        .to_vec();
        let show = |sort: SortBy| -> Vec<String> {
            let columns = sort.columns(&cards);
            let line = |(label, cards): &(&str, Vec<Arc<Card>>)| {
                let names: Vec<&str> = cards.iter().map(|c| c.name_or_empty()).collect();
                format!("{label}: {}", names.join(" "))
            };
            columns.iter().map(line).collect()
        };
        assert_eq!(
            show(SortBy::Color),
            [
                "Red: Bolt Dragon",
                "Multicolor: Gold",
                "Colorless: Golem",
                "Lands: Forest Gate"
            ]
        );
        assert_eq!(
            show(SortBy::ManaValue),
            [
                "1 mana: Bolt",
                "2 mana: Gold",
                "6+ mana: Golem Dragon",
                "Lands: Forest Gate"
            ]
        );
        assert_eq!(
            show(SortBy::Rarity),
            [
                "Common: Gate Bolt",
                "Uncommon: Gold",
                "Rare/Mythic: Golem Dragon",
                "Basic Lands: Forest"
            ]
        );
        assert_eq!(
            show(SortBy::Type),
            [
                "Creatures: Golem Dragon",
                "Instants/Sorceries: Bolt",
                "Artifacts/Enchantments: Gold",
                "Lands: Forest Gate"
            ]
        );
    }

    #[test]
    fn stats_count_copies() {
        let mut session = session(pool());
        apply(&mut session, &Edit::AddAll).unwrap();
        let stats = View::new(&session, &Filters::default()).stats;
        assert_eq!((stats.creatures, stats.spells, stats.lands), (2, 1, 5));
        assert_eq!(stats.curve, [0, 1, 2, 0, 0, 0, 0]);
        assert_eq!(
            stats.types.values().copied().collect::<Vec<_>>(),
            [2, 1, 0, 0, 5, 0]
        );
        assert!((stats.average_cmc - 5.0 / 3.0).abs() < 1e-9);
    }

    struct Metrics;

    impl SetMetricsSource for Metrics {
        fn get_metrics(&self, _: &str, _: &str) -> (f64, f64) {
            (55.0, 3.0)
        }
        fn get_sample_count(&self, _: &str, _: &str) -> i64 {
            0
        }
    }

    /// Python: test_initialization_and_auto_shell, with a stacked pool.
    #[test]
    fn shells_are_built_from_a_stacked_pool() {
        let pool: Vec<Card> = (0..24)
            .map(|i| {
                let color = if i % 2 == 0 { "R" } else { "G" };
                card(
                    json!({"name": format!("Card {i}"), "colors": [color], "cmc": 1 + i % 5,
                    "mana_cost": format!("{{1}}{{{color}}}"), "types": ["Creature"], "count": 2,
                    "deck_colors": {"All Decks": {"gihwr": 55.0 + f64::from(i % 7)}}}),
                )
            })
            .collect();
        let mut session = session(pool);
        generate(&mut session, &Metrics, &TierData::new());
        assert!(!session.variants.contains_key("Build 1"));
        assert_eq!(View::new(&session, &Filters::default()).stats.total, 40);
    }

    #[test]
    fn statistics_change_only_with_a_dataset_for_these_cards() {
        let dataset = |names: &[&str]| {
            let ratings: serde_json::Map<String, Value> = names
                .iter()
                .enumerate()
                .map(|(id, name)| {
                    let card = json!({"name": name, "types": ["Creature"],
                        "deck_colors": {"All Decks": {"gihwr": 61.0}}});
                    (id.to_string(), card)
                })
                .collect();
            let mut dataset = Dataset::detached(false, None);
            let file = json!({"meta": {}, "color_ratings": {}, "card_ratings": ratings});
            dataset.load_set_file(serde_json::from_value(file).unwrap());
            dataset
        };
        let mut session = session(pool());
        put(&mut session, "Shock", 1).unwrap();
        let decks = session.variants.clone();
        let gihwr = |session: &SealedSession, name: &str| {
            let card = session
                .master_pool
                .iter()
                .find(|c| c.name_or_empty() == name);
            card.unwrap().stats("All Decks").and_then(|s| s.gihwr)
        };

        assert!(!refresh_stats(&mut session, &dataset(&["Plains", "Opt"])));
        assert_eq!(gihwr(&session, "Plains"), None);
        assert!(refresh_stats(
            &mut session,
            &dataset(&["Shock", "Grizzly Bears"])
        ));
        assert_eq!(gihwr(&session, "Shock"), Some(61.0));
        assert_eq!(gihwr(&session, "Plains"), None);
        assert_eq!(session.variants, decks);
        assert_eq!(copies(&session.get_active_deck_lists().1), 7);
    }
}
