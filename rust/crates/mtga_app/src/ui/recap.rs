//! The recap shown when a draft is complete (Python's `dashboard_recap.py`).

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Ui};
use indexmap::IndexMap;
use mtga_core::advisor::deck_scorer::identify_top_pairs;
use mtga_core::card::Card;
use mtga_core::card_logic::{SetMetricsSource, get_deck_metrics};
use mtga_core::constants::{BASIC_LANDS, COLOR_NAMES_DICT, lookup};
use mtga_core::seventeenlands::Seventeenlands;
use mtga_core::utils::normalize_color_string;
use serde_json::{Map, Value};

use super::charts;
use super::core::{Action, Core};
use super::widgets::{placeholder, section_title};
use crate::session::{ALL_DECKS, MAIN_TYPES};
use crate::theme;

/// Smaller pools get no numbers. Three packs of 13 make the smallest full draft.
const MIN_POOL: usize = 39;
/// Format mean and deviation when the dataset has none.
const DEFAULT_MEAN: f64 = 54.5;
const DEFAULT_STD: f64 = 3.5;
/// The record changes as games are played, but not by the second.
const RECORD_EVERY: Duration = Duration::from_secs(300);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Section {
    #[default]
    Recap,
    Synergy,
    Curve,
}

/// A card taken well after it usually goes (a steal) or before (a reach).
#[derive(Debug, Clone, PartialEq)]
struct Swing {
    name: String,
    pack: usize,
    pick: usize,
    /// ALSA for a steal, ATA for a reach.
    usual: f64,
    by: f64,
}

/// Everything the three sections show.
#[derive(Debug, Default, PartialEq)]
struct Summary {
    /// Out of 100.
    power: f64,
    average: f64,
    format_average: f64,
    /// Color pair names and their win rate, best first.
    archetypes: Vec<(String, f64)>,
    best: Vec<(String, f64)>,
    steals: Vec<Swing>,
    reaches: Vec<Swing>,
    creature_types: Vec<(String, usize)>,
    roles: Vec<(String, usize)>,
    staples: Vec<(String, f64)>,
    lands: Vec<(String, f64)>,
    rares: Vec<(String, f64)>,
    curve: [i64; 8],
    types: IndexMap<&'static str, usize>,
}

fn grade(power: f64) -> (&'static str, egui::Color32) {
    let good = egui::Color32::from_rgb(0x34, 0x98, 0xdb);
    [
        (90.0, "S (God Tier)", theme::SUCCESS),
        (85.0, "A (Amazing)", theme::SUCCESS),
        (80.0, "B+ (Great)", good),
        (75.0, "B (Good)", good),
        (70.0, "C (Average)", theme::WARNING),
        (60.0, "D (Below Average)", theme::ERROR),
    ]
    .into_iter()
    .find(|(floor, ..)| power >= *floor)
    .map_or(("F (Trainwreck)", theme::ERROR), |(_, name, color)| {
        (name, color)
    })
}

fn is_basic(card: &Card) -> bool {
    card.types.iter().any(|t| t == "Basic") || BASIC_LANDS.contains(&card.name_or_empty())
}

fn has_type(card: &Card, kind: &str) -> bool {
    card.types.iter().any(|t| t == kind)
}

/// `(GIH WR, ALSA, ATA)` over all decks; 0 where unknown.
fn stats(card: &Card) -> (f64, f64, f64) {
    let stats = card.deck_colors.get(ALL_DECKS);
    (
        stats.and_then(|s| s.gihwr).unwrap_or(0.0),
        stats.and_then(|s| s.alsa).unwrap_or(0.0),
        stats.and_then(|s| s.ata).unwrap_or(0.0),
    )
}

fn gihwr(card: &Card) -> f64 {
    stats(card).0
}

/// The best `count` of `cards` (already ordered) with their win rates.
fn rated(cards: &[&Card], keep: impl Fn(&Card) -> bool, count: usize) -> Vec<(String, f64)> {
    cards
        .iter()
        .filter(|card| keep(card))
        .take(count)
        .map(|card| (card.name_or_empty().to_owned(), gihwr(card)))
        .collect()
}

/// The most frequent keys, ties in first-seen order.
fn most<'a>(keys: impl Iterator<Item = &'a String>) -> Vec<(String, usize)> {
    let mut counts: IndexMap<&str, usize> = IndexMap::new();
    for key in keys {
        *counts.entry(key).or_default() += 1;
    }
    let mut counts: Vec<(String, usize)> = counts
        .into_iter()
        .map(|(key, count)| (key.to_owned(), count))
        .collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    counts
}

/// Cards per pack, guessed from the pool size.
fn pack_size(total: usize) -> usize {
    match total {
        45.. => 15,
        42..=44 => 14,
        3..=41 => total / 3,
        _ => 14,
    }
}

/// Picks that went `by` more than 1.5 against the usual, biggest first. The
/// pool is in pick order, which gives each card's pack and pick.
fn swings(taken: &[Card], keep: impl Fn(&Card, usize) -> Option<(f64, f64)>) -> Vec<Swing> {
    let size = pack_size(taken.len());
    let mut swings: Vec<Swing> = taken
        .iter()
        .enumerate()
        .filter(|(_, card)| !is_basic(card))
        .filter_map(|(i, card)| {
            let (pack, pick) = (i / size + 1, i % size + 1);
            let (usual, by) = keep(card, pick)?;
            Some(Swing {
                name: card.name_or_empty().to_owned(),
                pack,
                pick,
                usual,
                by,
            })
        })
        .collect();
    swings.sort_by(|a, b| b.by.total_cmp(&a.by));
    swings.truncate(6);
    swings
}

/// `taken` holds one entry per copy in pick order. `None` below a full pool.
fn summarize(taken: &[Card], metrics: &dyn SetMetricsSource) -> Option<Summary> {
    if taken.len() < MIN_POOL {
        return None;
    }
    let mut valid: Vec<&Card> = taken.iter().filter(|card| !is_basic(card)).collect();
    if valid.is_empty() {
        return None;
    }
    valid.sort_by(|a, b| gihwr(b).total_cmp(&gihwr(a)));
    let top = &valid[..valid.len().min(23)];
    let average = top.iter().map(|card| gihwr(card)).sum::<f64>() / top.len() as f64;

    let (mean, std) = metrics.get_metrics(ALL_DECKS, "gihwr");
    let mean = if mean > 0.0 { mean } else { DEFAULT_MEAN };
    let std = if std > 0.0 { std } else { DEFAULT_STD };
    let power = (75.0 + (average - mean) / std * 12.0).clamp(0.0, 100.0);

    let mut archetypes: Vec<(String, f64)> = identify_top_pairs(taken, Some(metrics), None)
        .iter()
        .map(|pair| {
            let lane = normalize_color_string(&pair.concat());
            let (rate, _) = metrics.get_metrics(&lane, "gihwr");
            let name = lookup(COLOR_NAMES_DICT, lane.as_str()).map(str::to_owned);
            (name.unwrap_or(lane), rate)
        })
        .collect();
    archetypes.sort_by(|a, b| b.1.total_cmp(&a.1));
    archetypes.truncate(3);

    let spells = || taken.iter().filter(|card| !is_basic(card));
    let mut creature_types = most(
        spells()
            .filter(|card| has_type(card, "Creature"))
            .flat_map(|card| &card.subtypes),
    );
    creature_types.truncate(6);
    creature_types.retain(|(_, count)| *count >= 3);
    let mut roles = most(spells().flat_map(|card| &card.tags));
    roles.truncate(6);
    for (tag, _) in &mut roles {
        *tag = theme::tag_label(tag);
    }

    let rarity = |card: &Card, wanted: [&str; 2]| {
        wanted.contains(&card.rarity.to_ascii_lowercase().as_str())
    };
    let types = MAIN_TYPES
        .iter()
        .map(|kind| (*kind, spells().filter(|card| has_type(card, kind)).count()))
        .collect();

    Some(Summary {
        power,
        average,
        format_average: mean,
        archetypes,
        best: rated(&valid, |_| true, 6),
        steals: swings(taken, |card, pick| {
            let (rate, alsa, _) = stats(card);
            let late = pick as f64 - alsa;
            (alsa > 0.0 && late > 1.5 && rate >= 55.0).then_some((alsa, late))
        }),
        reaches: swings(taken, |card, pick| {
            let (rate, _, ata) = stats(card);
            let early = ata - pick as f64;
            (ata > 0.0 && early > 1.5 && rate < 54.0).then_some((ata, early))
        }),
        creature_types,
        roles,
        staples: rated(
            &valid,
            |card| rarity(card, ["common", "uncommon"]) && gihwr(card) >= 57.0,
            6,
        ),
        lands: rated(&valid, |card| has_type(card, "Land"), 6),
        rares: rated(&valid, |card| rarity(card, ["rare", "mythic"]), 10),
        curve: get_deck_metrics(taken).distribution_all,
        types,
    })
}

/// What 17Lands tracked for a draft.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    wins: i64,
    losses: i64,
    url: String,
}

fn parse_record(record: &Map<String, Value>) -> Option<Record> {
    Some(Record {
        wins: record.get("wins")?.as_i64()?,
        losses: record.get("losses")?.as_i64()?,
        url: record.get("url")?.as_str()?.to_owned(),
    })
}

/// The last record request.
struct Lookup {
    draft: String,
    at: Instant,
    record: Option<Record>,
    pending: Option<Receiver<Option<Record>>>,
}

/// Whether to ask 17Lands about `draft` again.
fn due(last: Option<(&str, Instant)>, draft: &str, now: Instant) -> bool {
    !draft.is_empty()
        && last.is_none_or(|(id, at)| id != draft || now.duration_since(at) > RECORD_EVERY)
}

#[derive(Default)]
pub(super) struct RecapPanel {
    section: Section,
    lookup: Option<Lookup>,
}

impl RecapPanel {
    pub fn show(&mut self, ui: &mut Ui, core: &mut Core) {
        self.fetch(ui.ctx(), core);
        let summary = summarize(&core.analysis.taken, core.session.metrics());
        let record = self
            .lookup
            .as_ref()
            .filter(|l| l.draft == core.snapshot.draft_id)
            .and_then(|l| l.record.clone());

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Draft Completed")
                    .size(22.0)
                    .strong()
                    .color(theme::SUCCESS),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if core.snapshot.event.contains("Sealed")
                    && ui.button("Enter Sealed Studio").clicked()
                {
                    core.act(Action::SealedStudio(core.analysis.taken.clone()));
                }
                if let Some(record) = &record
                    && ui.button("View draft on 17Lands").clicked()
                {
                    core.open_url(&record.url);
                }
            });
        });
        ui.horizontal(|ui| {
            for (section, label) in [
                (Section::Recap, "Draft Recap"),
                (Section::Synergy, "Synergy & Roles"),
                (Section::Curve, "Mana & Curve"),
            ] {
                ui.selectable_value(&mut self.section, section, label);
            }
        });
        ui.separator();
        let Some(summary) = summary else {
            let note = format!("The recap needs a pool of at least {MIN_POOL} cards.");
            placeholder(ui, &note);
            return;
        };
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| match self.section {
                Section::Recap => recap(ui, &summary, record.as_ref()),
                Section::Synergy => synergy(ui, &summary),
                Section::Curve => curve(ui, &summary),
            });
    }

    /// Look the record up on a worker, only when the app may use the network.
    fn fetch(&mut self, ctx: &egui::Context, core: &Core) {
        if let Some(lookup) = &mut self.lookup
            && let Some(pending) = &lookup.pending
            && let Ok(record) = pending.try_recv()
        {
            // A failed refresh keeps what is on screen.
            lookup.record = record.or(lookup.record.take());
            lookup.pending = None;
        }
        let draft = &core.snapshot.draft_id;
        let last = self.lookup.as_ref().map(|l| (l.draft.as_str(), l.at));
        if !core.online || core.analysis.taken.len() < MIN_POOL || !due(last, draft, Instant::now())
        {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (cache, ctx, id) = (core.paths.raw_cache_folder(), ctx.clone(), draft.clone());
        std::thread::spawn(move || {
            let record = Seventeenlands::with_http(cache).get_draft_record(&id);
            let _ = tx.send(record.as_ref().and_then(parse_record));
            ctx.request_repaint();
        });
        let previous = self.lookup.take().filter(|l| l.draft == *draft);
        self.lookup = Some(Lookup {
            draft: draft.clone(),
            at: Instant::now(),
            record: previous.and_then(|l| l.record),
            pending: Some(rx),
        });
    }
}

/// A titled list of lines, or a note when there are none.
fn stat_box(ui: &mut Ui, title: &str, lines: Vec<String>, empty: &str) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        section_title(ui, title);
        if lines.is_empty() {
            placeholder(ui, empty);
        }
        for line in lines {
            ui.label(format!("• {line}"));
        }
    });
}

fn rates(cards: &[(String, f64)]) -> Vec<String> {
    cards
        .iter()
        .map(|(name, rate)| format!("{name} ({rate:.1}%)"))
        .collect()
}

fn counts(entries: &[(String, usize)]) -> Vec<String> {
    entries
        .iter()
        .map(|(name, count)| format!("{name} ({count})"))
        .collect()
}

fn swing_lines(swings: &[Swing], label: &str, sign: char) -> Vec<String> {
    swings
        .iter()
        .map(|s| {
            format!(
                "{} (P{}P{} | {label} {:.1} | {sign}{:.1})",
                s.name, s.pack, s.pick, s.usual, s.by
            )
        })
        .collect()
}

fn recap(ui: &mut Ui, summary: &Summary, record: Option<&Record>) {
    let (name, color) = grade(summary.power);
    ui.vertical_centered(|ui| {
        let title = format!("Pool Quality: {:.0}/100 [{name}]", summary.power);
        ui.label(RichText::new(title).size(20.0).strong().color(color));
        ui.label(format!(
            "Top 23 Avg Win Rate: {:.1}% (Format Avg: {:.1}%)",
            summary.average, summary.format_average
        ));
        if let Some(record) = record {
            let color = match record.wins {
                3.. => theme::SUCCESS,
                1..=2 => theme::WARNING,
                _ => theme::ERROR,
            };
            let text = format!(
                "Actual 17Lands Record: {} Wins - {} Losses",
                record.wins, record.losses
            );
            ui.label(RichText::new(text).strong().color(color));
        }
    });
    ui.columns(2, |columns| {
        let archetypes = summary
            .archetypes
            .iter()
            .map(|(name, rate)| {
                if *rate > 0.0 {
                    format!("{name} ({rate:.1}%)")
                } else {
                    name.clone()
                }
            })
            .collect();
        stat_box(
            &mut columns[0],
            "TOP ARCHETYPES",
            archetypes,
            "None identified.",
        );
        stat_box(
            &mut columns[1],
            "BEST CARDS DRAFTED",
            rates(&summary.best),
            "None.",
        );
    });
    ui.columns(2, |columns| {
        stat_box(
            &mut columns[0],
            "BIGGEST STEALS (LATE PICKS)",
            swing_lines(&summary.steals, "ALSA", '+'),
            "No major steals detected.",
        );
        stat_box(
            &mut columns[1],
            "BIGGEST REACHES (EARLY PICKS)",
            swing_lines(&summary.reaches, "ATA", '-'),
            "No major reaches detected.",
        );
    });
}

fn synergy(ui: &mut Ui, summary: &Summary) {
    ui.columns(2, |columns| {
        stat_box(
            &mut columns[0],
            "TOP CREATURE TYPES",
            counts(&summary.creature_types),
            "No creature types with 3+ cards.",
        );
        stat_box(
            &mut columns[1],
            "CARD ROLES",
            counts(&summary.roles),
            "No Scryfall tags matched.",
        );
    });
    ui.columns(2, |columns| {
        stat_box(
            &mut columns[0],
            "PREMIUM STAPLES",
            rates(&summary.staples),
            "No premium staples drafted.",
        );
        stat_box(
            &mut columns[1],
            "NON-BASIC LANDS",
            rates(&summary.lands),
            "No non-basic lands drafted.",
        );
    });
}

fn curve(ui: &mut Ui, summary: &Summary) {
    ui.columns(2, |columns| {
        section_title(&mut columns[0], "MANA CURVE");
        charts::curve(&mut columns[0], &summary.curve);
        columns[0].add_space(10.0);
        section_title(&mut columns[0], "POOL BALANCE");
        charts::types(&mut columns[0], &summary.types);
        stat_box(
            &mut columns[1],
            "RARES & MYTHICS",
            rates(&summary.rares),
            "No Rares or Mythics drafted.",
        );
    });
}

#[cfg(test)]
mod tests {
    use mtga_core::card::DeckColorStats;
    use serde_json::json;

    use super::*;

    struct Metrics(f64, f64);

    impl SetMetricsSource for Metrics {
        fn get_metrics(&self, _color: &str, _field: &str) -> (f64, f64) {
            (self.0, self.1)
        }

        fn get_sample_count(&self, _color: &str, _field: &str) -> i64 {
            100
        }
    }

    fn card(name: &str, types: &[&str], rate: f64, alsa: f64, ata: f64) -> Card {
        let mut card = Card::named(name);
        card.types = types.iter().map(|t| (*t).to_owned()).collect();
        card.deck_colors.insert(
            ALL_DECKS.into(),
            DeckColorStats {
                gihwr: Some(rate),
                alsa: Some(alsa),
                ata: Some(ata),
                ..DeckColorStats::default()
            },
        );
        card
    }

    fn pool_of(count: usize, rate: f64) -> Vec<Card> {
        (0..count)
            .map(|i| card(&format!("Filler {i}"), &["Creature"], rate, 0.0, 0.0))
            .collect()
    }

    // test_recap_calculates_grades_and_synergy
    #[test]
    fn grades_the_best_23_and_counts_synergies() {
        let mut pool: Vec<Card> = (0..23)
            .map(|i| {
                let mut card = card(&format!("Great {i}"), &["Creature"], 60.0, 1.0, 2.0);
                card.subtypes = vec!["Ninja".into(), "Human".into()];
                card.tags = vec!["removal".into()];
                card.rarity = if i < 2 { "rare" } else { "common" }.into();
                card
            })
            .collect();
        pool.extend((0..17).map(|_| card("Plains", &["Land", "Basic"], 0.0, 0.0, 0.0)));
        let summary = summarize(&pool, &Metrics(55.0, 4.0)).unwrap();
        assert_eq!(summary.power, 90.0);
        assert_eq!(grade(summary.power).0, "S (God Tier)");
        assert_eq!(summary.average, 60.0);
        assert_eq!(
            summary.creature_types,
            [("Ninja".into(), 23), ("Human".into(), 23)]
        );
        assert_eq!(summary.roles, [(theme::tag_label("removal"), 23)]);
        assert_eq!(summary.rares.len(), 2);
        assert_eq!(summary.staples.len(), 6);
        assert!(summary.lands.is_empty(), "basics are not listed");
        assert_eq!(summary.types["Creature"], 23);
        assert_eq!(summary.types["Land"], 0);
    }

    // test_recap_detects_steals_and_reaches
    #[test]
    fn finds_steals_and_reaches_by_pick_order() {
        let mut pool = pool_of(41, 50.0);
        pool.insert(12, card("Steal", &["Creature"], 60.0, 3.0, 0.0));
        pool[14] = card("Reach", &["Creature"], 50.0, 0.0, 9.0);
        let summary = summarize(&pool, &Metrics(55.0, 4.0)).unwrap();
        let steal = &summary.steals[0];
        assert_eq!(
            (steal.name.as_str(), steal.pack, steal.pick),
            ("Steal", 1, 13)
        );
        assert_eq!(steal.by, 10.0);
        let reach = &summary.reaches[0];
        assert_eq!(
            (reach.name.as_str(), reach.pack, reach.pick),
            ("Reach", 2, 1)
        );
        assert_eq!(reach.by, 8.0);
    }

    // test_recap_handles_empty_or_small_pools
    #[test]
    fn small_and_basic_only_pools_have_no_recap() {
        assert!(summarize(&pool_of(MIN_POOL - 1, 55.0), &Metrics(55.0, 4.0)).is_none());
        let basics = vec![card("Island", &["Land"], 0.0, 0.0, 0.0); 45];
        assert!(summarize(&basics, &Metrics(55.0, 4.0)).is_none());
    }

    #[test]
    fn missing_format_numbers_use_defaults_and_the_score_stays_in_range() {
        let summary = summarize(&pool_of(42, 58.0), &Metrics(0.0, 0.0)).unwrap();
        assert_eq!(summary.format_average, DEFAULT_MEAN);
        assert_eq!(summary.power, 75.0 + 3.5 / DEFAULT_STD * 12.0);
        let summary = summarize(&pool_of(42, 0.0), &Metrics(55.0, 1.0)).unwrap();
        assert_eq!(summary.power, 0.0);
        assert_eq!(grade(summary.power).0, "F (Trainwreck)");
        assert_eq!([pack_size(45), pack_size(42), pack_size(40)], [15, 14, 13]);
    }

    #[test]
    fn the_record_is_asked_for_once_per_draft_every_five_minutes() {
        let now = Instant::now();
        let later = now + RECORD_EVERY + Duration::from_secs(1);
        assert!(due(None, "a", now));
        assert!(!due(None, "", now));
        assert!(!due(Some(("a", now)), "a", now + RECORD_EVERY));
        assert!(due(Some(("a", now)), "a", later));
        assert!(due(Some(("a", now)), "b", now));
    }

    #[test]
    fn reads_the_17lands_record() {
        let reply = json!({"wins": 3, "losses": 2, "url": "https://www.17lands.com/draft/x"});
        let record = parse_record(reply.as_object().unwrap()).unwrap();
        assert_eq!((record.wins, record.losses), (3, 2));
        let empty = json!({"url": "x"});
        assert_eq!(parse_record(empty.as_object().unwrap()), None);
    }
}
