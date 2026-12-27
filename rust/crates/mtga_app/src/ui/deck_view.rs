//! What the Deck Builder and Custom Deck tabs share: deck statistics, the
//! simulation report, the sample hand and the table layout.

use std::cmp::Ordering;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Rect, Response, RichText, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use indexmap::IndexMap;
use mtga_core::advisor::mana_base::{ManaSourceAnalyzer, get_strict_colors, is_castable};
use mtga_core::advisor::simulator::{Rng, SimulationResult};
use mtga_core::card::Card;
use mtga_core::card_logic::{copy_deck, get_card_colors};
use mtga_core::card_utils::get_functional_cmc;
use mtga_core::constants::{BASIC_LANDS, CARD_COLORS};
use serde_json::{Map, json};

use super::card_table::TableRow;
use super::charts;
use super::core::Core;
use super::widgets::{card_preview, placeholder, section_title};
use crate::images::ImageState;
use crate::session::{ALL_DECKS, count_types};
use crate::theme;

/// Both tables of a deck, in the order Python lists the columns.
pub const COLUMNS: [&str; 6] = ["name", "count", "cmc", "type", "colors", "gihwr"];

const HAND_SIZE: usize = 7;
const COPIED_SECONDS: f64 = 2.0;

pub fn has_type(card: &Card, kind: &str) -> bool {
    card.types.iter().any(|t| t == kind)
}

pub fn is_land(card: &Card) -> bool {
    has_type(card, "Land")
}

pub fn is_basic(card: &Card) -> bool {
    has_type(card, "Basic") || BASIC_LANDS.contains(&card.name_or_empty())
}

pub fn total(cards: &[Card]) -> i64 {
    cards.iter().map(Card::count_or_one).sum()
}

/// GIH win rate over all decks; 0 when unknown.
pub fn win_rate(card: &Card) -> f64 {
    card.stats(ALL_DECKS).and_then(|s| s.gihwr).unwrap_or(0.0)
}

/// By mana value, then name: the order decks are listed and exported in.
pub fn sort_deck(cards: &mut [Card]) {
    cards.sort_by(|a, b| {
        a.cmc
            .total_cmp(&b.cmc)
            .then_with(|| a.name_or_empty().cmp(b.name_or_empty()))
    });
}

/// Table rows for `cards`. Cards without data for the archetype `filter` show
/// their numbers over all decks instead of nothing.
pub fn table_rows(cards: &[Card], filter: &str) -> Vec<TableRow> {
    cards
        .iter()
        .map(|card| {
            let mut card = card.clone();
            let rate = card.stats(filter).and_then(|s| s.gihwr).unwrap_or(0.0);
            if rate == 0.0
                && let Some(overall) = card.stats(ALL_DECKS).cloned()
            {
                card.deck_colors.insert(filter.to_owned(), overall);
            }
            card.count = Some(card.count_or_one());
            TableRow::new(Arc::new(card))
        })
        .collect()
}

/// A deck reads best along its curve, so start there until the user sorts.
pub fn sort_by_curve(core: &mut Core, view: &str) {
    let states = &mut core.config.settings.table_sort_states;
    if !states.contains_key(view) {
        let curve = [("column", json!("cmc")), ("reverse", json!(false))];
        let state = Map::from_iter(curve.map(|(key, value)| (key.to_owned(), value)));
        states.insert(view.to_owned(), state);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Cards,
    Stats,
    Simulation,
}

impl Section {
    /// The section switch; `true` when the user just opened the simulation.
    pub fn tabs(&mut self, ui: &mut Ui) -> bool {
        let before = *self;
        ui.selectable_value(self, Section::Cards, "Cards");
        ui.selectable_value(self, Section::Stats, "Stats");
        ui.selectable_value(self, Section::Simulation, "Simulation & sample hand");
        *self == Section::Simulation && before != *self
    }
}

/// Two titled areas side by side. Returns their responses, so a caller can
/// treat them as drop targets.
pub fn side_by_side(
    ui: &mut Ui,
    titles: [RichText; 2],
    mut content: impl FnMut(&mut Ui, usize),
) -> [Response; 2] {
    let area = ui.available_rect_before_wrap();
    ui.allocate_rect(area, Sense::hover());
    let gap = 12.0;
    let width = (area.width() - gap) / 2.0;
    let mut index = 0;
    titles.map(|title| {
        let left = area.left() + index as f32 * (width + gap);
        let rect = Rect::from_min_size(pos2(left, area.top()), vec2(width, area.height()));
        let zone = ui.interact(rect, ui.scope_id().with(("side", index)), Sense::hover());
        let builder = UiBuilder::new().id_salt(("side", index)).max_rect(rect);
        ui.scope_builder(builder, |ui| {
            ui.label(title.strong().size(12.0));
            content(ui, index);
        });
        index += 1;
        zone
    })
}

/// "Copy to Arena", with a short confirmation.
#[derive(Default)]
pub struct CopyButton {
    until: f64,
}

impl CopyButton {
    pub fn show(&mut self, ui: &mut Ui, deck: &[Card], sideboard: &[Card]) {
        let now = ui.input(|i| i.time);
        let copied = now < self.until;
        let text = if copied {
            RichText::new("Copied ✔").color(theme::SUCCESS)
        } else {
            RichText::new("Copy to Arena")
        };
        let button = ui.add_enabled(!deck.is_empty(), egui::Button::new(text));
        if button
            .on_hover_text("Copy the deck, then use Import in Arena's Decks page")
            .clicked()
        {
            ui.ctx().copy_text(copy_deck(deck, sideboard));
            self.until = now + COPIED_SECONDS;
        }
        if now < self.until {
            let wait = std::time::Duration::from_secs_f64(self.until - now);
            ui.ctx().request_repaint_after(wait);
        }
    }
}

/// Numbers for the Stats section.
#[derive(Debug, Default)]
pub struct DeckStats {
    pub total: i64,
    pub creatures: i64,
    pub others: i64,
    pub lands: i64,
    /// Colored symbols in the costs, WUBRG.
    pub pips: [i64; 5],
    /// Cards that make each color, WUBRG.
    pub sources: [i64; 5],
    /// Cards that make any color, on top of `sources`.
    pub any_sources: i64,
    /// Nonland cards by practical mana value; the last bucket is 6 and up.
    pub curve: [i64; 7],
    pub average: f64,
    pub types: IndexMap<&'static str, usize>,
    /// Card roles and creature types, most common first.
    pub roles: Vec<(String, i64)>,
    pub tribes: Vec<(String, i64)>,
}

/// Entries of a type line that are not creature types.
const NOT_TRIBES: [&str; 14] = [
    "Creature",
    "Instant",
    "Sorcery",
    "Enchantment",
    "Artifact",
    "Planeswalker",
    "Land",
    "Legendary",
    "Basic",
    "Snow",
    "World",
    "Tribal",
    "Kindred",
    "Ongoing",
];

fn ranked(counts: IndexMap<String, i64>) -> Vec<(String, i64)> {
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    ranked
}

impl DeckStats {
    pub fn of(deck: &[Card]) -> Self {
        let analyzer = ManaSourceAnalyzer::new(deck);
        let mut stats = Self {
            total: total(deck),
            sources: std::array::from_fn(|i| analyzer.sources[CARD_COLORS[i]]),
            any_sources: analyzer.any_color_sources(),
            types: count_types(deck),
            ..Self::default()
        };
        let mut roles: IndexMap<String, i64> = IndexMap::new();
        let mut tribes: IndexMap<String, i64> = IndexMap::new();
        let mut mana = 0;
        for card in deck {
            let count = card.count_or_one();
            if has_type(card, "Creature") {
                stats.creatures += count;
                let kinds = card.types.iter().chain(&card.subtypes);
                for kind in kinds.filter(|kind| !NOT_TRIBES.contains(&kind.as_str())) {
                    *tribes.entry(kind.clone()).or_default() += count;
                }
            }
            if is_land(card) {
                stats.lands += count;
                // The analyzer looks for fixing and skips basics.
                if has_type(card, "Basic") {
                    for (index, color) in CARD_COLORS.iter().enumerate() {
                        if card.colors.iter().any(|c| c == color) {
                            stats.sources[index] += count;
                        }
                    }
                }
                continue;
            }
            let cmc = get_functional_cmc(card).max(0);
            mana += cmc * count;
            stats.curve[(cmc as usize).min(stats.curve.len() - 1)] += count;
            let costs = get_card_colors(&card.mana_cost);
            for (index, color) in CARD_COLORS.iter().enumerate() {
                stats.pips[index] += costs.get(*color).copied().unwrap_or(0) * count;
            }
            for tag in &card.tags {
                *roles.entry(theme::tag_label(tag)).or_default() += count;
            }
        }
        stats.others = stats.total - stats.creatures - stats.lands;
        let spells = stats.total - stats.lands;
        if spells > 0 {
            stats.average = mana as f64 / spells as f64;
        }
        stats.roles = ranked(roles);
        stats.tribes = ranked(tribes);
        stats.tribes.truncate(5);
        stats
    }

    pub fn show(&self, ui: &mut Ui) {
        if self.total == 0 {
            placeholder(ui, "Add cards to the deck to see its statistics.");
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("deck_stats")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.columns(3, |columns| {
                    self.composition(&mut columns[0]);
                    let ui = &mut columns[1];
                    let title = format!("MANA CURVE (average {:.2})", self.average);
                    section_title(ui, &title);
                    charts::curve(ui, &self.curve);
                    ui.add_space(8.0);
                    section_title(ui, "COLORS");
                    self.colors(ui);
                    let ui = &mut columns[2];
                    section_title(ui, "ROLES");
                    counts(ui, "roles", &self.roles, "No card roles in this dataset.");
                    if !self.tribes.is_empty() {
                        ui.add_space(8.0);
                        section_title(ui, "TOP CREATURE TYPES");
                        counts(ui, "tribes", &self.tribes, "");
                    }
                });
            });
    }

    fn composition(&self, ui: &mut Ui) {
        section_title(ui, "DECK");
        ui.label(format!(
            "{} cards: {} creatures, {} other spells, {} lands",
            self.total, self.creatures, self.others, self.lands
        ));
        ui.add_space(8.0);
        section_title(ui, "TYPES (WITHOUT BASIC LANDS)");
        charts::types(ui, &self.types);
    }

    fn colors(&self, ui: &mut Ui) {
        if self.pips.iter().chain(&self.sources).all(|n| *n == 0) {
            ui.label("Colorless");
            return;
        }
        egui::Grid::new("deck_colors")
            .num_columns(3)
            .striped(true)
            .show(ui, |ui| {
                ui.label("");
                for title in ["Symbols", "Sources"] {
                    ui.label(RichText::new(title).color(theme::text_muted()));
                }
                ui.end_row();
                for (index, color) in CARD_COLORS.iter().enumerate() {
                    if self.pips[index] == 0 && self.sources[index] == 0 {
                        continue;
                    }
                    let (fill, text) = theme::mana_colors(color);
                    let chip = RichText::new(format!(" {color} ")).monospace();
                    ui.label(chip.background_color(fill).color(text));
                    ui.label(self.pips[index].to_string());
                    ui.label(self.sources[index].to_string());
                    ui.end_row();
                }
            });
        if self.any_sources > 0 {
            ui.label(format!("Plus {} source(s) of any color", self.any_sources));
        }
    }
}

fn counts(ui: &mut Ui, id: &str, entries: &[(String, i64)], empty: &str) {
    if entries.is_empty() {
        ui.label(RichText::new(empty).color(theme::text_muted()));
        return;
    }
    egui::Grid::new(id).num_columns(4).show(ui, |ui| {
        for pair in entries.chunks(2) {
            for (name, count) in pair {
                ui.label(name);
                ui.label(RichText::new(count.to_string()).strong());
            }
            ui.end_row();
        }
    });
}

/// Simulation results with what to change about the deck.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Report {
    /// `None` when the deck is too small to simulate.
    stats: Option<SimulationResult>,
    /// What the optimizer did.
    note: Option<String>,
    advice: Vec<String>,
}

impl Report {
    pub fn new(
        stats: Option<SimulationResult>,
        deck: &[Card],
        sideboard: &[Card],
        note: Option<String>,
    ) -> Self {
        let advice = stats.as_ref().map_or_else(Vec::new, |stats| {
            // The optimizer just made the best swap; don't suggest another.
            advice(stats, deck, sideboard, note.is_none())
        });
        Self {
            stats,
            note,
            advice,
        }
    }

    pub fn show(&self, ui: &mut Ui) {
        let Some(s) = &self.stats else {
            let text = "The deck needs at least 40 cards to simulate.";
            ui.label(RichText::new(text).color(theme::WARNING));
            return;
        };
        ui.columns(2, |columns| {
            let ui = &mut columns[0];
            section_title(ui, "CONSISTENCY");
            grades(
                ui,
                "consistency",
                &[
                    ("Turn 2 play (2-drop)", s.cast_t2, 65.0, 50.0),
                    ("Turn 3 play (3-drop)", s.cast_t3, 65.0, 50.0),
                    ("Turn 4 play (4-drop)", s.cast_t4, 55.0, 40.0),
                    ("Perfect curve (turns 2-4)", s.curve_out, 25.0, 15.0),
                    ("Removal by turn 4", s.removal_t4, 60.0, 45.0),
                ],
            );
            let ui = &mut columns[1];
            section_title(ui, "RISKS");
            grades(
                ui,
                "risks",
                &[
                    ("Mulligans", s.mulligans, 15.0, 25.0),
                    (HAND_LABEL, s.avg_hand_size, 6.8, 6.5),
                    ("Missed 3rd land drop", s.screw_t3, 15.0, 25.0),
                    ("Missed 4th land drop", s.screw_t4, 25.0, 35.0),
                    ("Color screw (turn 3)", s.color_screw_t3, 6.0, 12.0),
                    ("Mana flood (turn 5)", s.flood_t5, 20.0, 30.0),
                ],
            );
        });
        ui.add_space(6.0);
        section_title(ui, "ADVICE");
        if let Some(note) = &self.note {
            ui.label(RichText::new(note).strong().color(theme::SUCCESS));
        }
        for tip in &self.advice {
            ui.label(format!("• {tip}"));
        }
        if self.note.is_none() && self.advice.is_empty() {
            ui.label("Nothing stands out; the deck runs well.");
        }
    }
}

/// The one result that is a card count, not a percentage.
const HAND_LABEL: &str = "Average hand size";

/// `great` above `fair` means high values are good, below it low ones.
fn grade(value: f64, great: f64, fair: f64) -> (&'static str, Color32) {
    let reaches = |limit: f64| {
        if great > fair {
            value >= limit
        } else {
            value <= limit
        }
    };
    if reaches(great) {
        ("Great", theme::SUCCESS)
    } else if reaches(fair) {
        ("Fair", theme::WARNING)
    } else {
        ("Poor", theme::ERROR)
    }
}

fn grades(ui: &mut Ui, id: &str, results: &[(&str, f64, f64, f64)]) {
    egui::Grid::new(id).num_columns(3).show(ui, |ui| {
        for (label, value, great, fair) in results {
            let (word, color) = grade(*value, *great, *fair);
            ui.label(*label);
            let value = if *label == HAND_LABEL {
                format!("{value:.2}")
            } else {
                format!("{value:.1}%")
            };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(value).strong());
            });
            ui.label(RichText::new(word).strong().color(color));
            ui.end_row();
        }
    });
}

/// Python's "Advisor summary".
fn advice(
    stats: &SimulationResult,
    deck: &[Card],
    sideboard: &[Card],
    suggest_swap: bool,
) -> Vec<String> {
    let mut tips: Vec<String> = Vec::new();
    if stats.cast_t2 < 50.0 {
        tips.push("Add more 2-drops to improve early board presence.".into());
    }
    if stats.color_screw_t3 > 10.0 {
        let colorless = deck
            .iter()
            .find(|card| is_land(card) && !is_basic(card) && card.colors.is_empty());
        tips.push(match colorless {
            Some(land) => format!(
                "Color screw risk is elevated. Consider cutting a colorless utility land \
                 (like {}) for a basic land.",
                land.name_or_empty()
            ),
            None => "High color screw risk. Consider cutting a splash card or adding more \
                     fixing."
                .into(),
        });
    }
    if stats.screw_t3 > 22.0 {
        tips.push("Frequently missing land drops. Consider running an extra land.".into());
    }
    if stats.flood_t5 > 28.0 {
        tips.push("High flood risk. Consider cutting a land or adding mana sinks.".into());
    }
    if stats.removal_t4 < 45.0 {
        tips.push("Low early interaction. Prioritize cheap removal.".into());
    }
    let colors = CARD_COLORS.iter().filter(|color| {
        deck.iter()
            .any(|card| !is_land(card) && card.colors.iter().any(|c| c == *color))
    });
    if colors.count() >= 3 {
        tips.push(
            "You are playing 3 or more colors, which raises the risk of color screw. Make \
             sure you have at least 3-4 strong fixing sources."
                .into(),
        );
    }
    if suggest_swap
        && (stats.cast_t2 < 50.0 || stats.flood_t5 > 25.0)
        && let Some((cut, add)) = curve_swap(deck, sideboard)
    {
        tips.push(format!(
            "Cut {} for {} to lower the curve.",
            cut.name_or_empty(),
            add.name_or_empty()
        ));
    }
    tips
}

/// The weakest expensive spell and the best cheap castable creature.
fn curve_swap<'a>(deck: &'a [Card], sideboard: &'a [Card]) -> Option<(&'a Card, &'a Card)> {
    let by_rate = |a: &&Card, b: &&Card| -> Ordering { win_rate(a).total_cmp(&win_rate(b)) };
    let spells: Vec<Card> = deck.iter().filter(|c| !is_land(c)).cloned().collect();
    let colors = get_strict_colors(&spells);
    let cut = deck
        .iter()
        .filter(|card| !is_land(card) && card.cmc >= 5.0)
        .min_by(by_rate)?;
    // Reversed: like Python's `max`, ties go to the first card.
    let add = sideboard
        .iter()
        .rev()
        .filter(|card| {
            card.cmc.trunc() <= 3.0
                && !is_land(card)
                && has_type(card, "Creature")
                && is_castable(card, &colors, true)
        })
        .max_by(by_rate)?;
    Some((cut, add))
}

/// Opening hand of random cards from the deck.
#[derive(Default)]
pub struct SampleHand {
    /// Lands first, then spells by mana value. Empty when nothing was drawn.
    cards: Vec<Card>,
}

impl SampleHand {
    pub fn draw(&mut self, deck: &[Card]) {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos() as u64);
        self.cards = draw_hand(deck, &mut Rng::seed_from_u64(seed));
    }

    pub fn clear(&mut self) {
        self.cards.clear();
    }

    /// Cards fanned out left to right; the one under the pointer comes forward.
    fn show(&self, ui: &mut Ui, core: &mut Core) {
        if self.cards.is_empty() {
            placeholder(ui, "A sample hand needs a deck of at least 7 cards.");
            return;
        }
        let room = ui.available_size();
        let height = room.y.clamp(130.0, 330.0);
        let card_size = vec2(height * 488.0 / 680.0, height);
        let gaps = (self.cards.len() - 1).max(1) as f32;
        let step = ((room.x - card_size.x) / gaps).clamp(18.0, card_size.x + 6.0);
        let size = vec2(card_size.x + gaps * step, height);
        let (area, response) = ui.allocate_exact_size(size, Sense::hover());
        let place = |index: usize| {
            Rect::from_min_size(area.min + vec2(index as f32 * step, 0.0), card_size)
        };
        let front = response.hover_pos().map(|pos| {
            let index = ((pos.x - area.left()) / step).max(0.0) as usize;
            index.min(self.cards.len() - 1)
        });
        let order = (0..self.cards.len()).filter(|index| Some(*index) != front);
        for index in order.chain(front) {
            draw_card(ui, core, &self.cards[index], place(index));
        }
        if let Some(index) = front
            && core.config.features.images_enabled
        {
            response.on_hover_ui_at_pointer(|ui| {
                card_preview(ui, &mut core.images, &self.cards[index]);
            });
        }
    }
}

fn draw_card(ui: &Ui, core: &mut Core, card: &Card, rect: Rect) {
    let url = card.image.first();
    if let Some(url) = url.filter(|_| core.config.features.images_enabled)
        && let ImageState::Ready(texture) = core.images.get(ui.ctx(), url)
    {
        egui::Image::new(texture)
            .corner_radius(8)
            .paint_at(ui, rect);
        return;
    }
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect(
        rect,
        8.0,
        theme::bg_input(),
        Stroke::new(1.0, theme::text_muted()),
        StrokeKind::Inside,
    );
    let name = painter.layout(
        card.name_or_empty().to_owned(),
        FontId::proportional(12.0),
        theme::rarity_color(&card.rarity),
        rect.width() - 12.0,
    );
    painter.galley(rect.min + vec2(6.0, 6.0), name, theme::text());
    painter.text(
        rect.left_bottom() + vec2(6.0, -6.0),
        Align2::LEFT_BOTTOM,
        &card.mana_cost,
        FontId::proportional(11.0),
        theme::text_muted(),
    );
}

fn draw_hand(deck: &[Card], rng: &mut Rng) -> Vec<Card> {
    let mut library: Vec<&Card> = deck
        .iter()
        .flat_map(|card| std::iter::repeat_n(card, card.count_or_one().max(0) as usize))
        .collect();
    if library.len() < HAND_SIZE {
        return Vec::new();
    }
    rng.shuffle(&mut library);
    library.truncate(HAND_SIZE);
    library.sort_by(|a, b| hand_order(a).partial_cmp(&hand_order(b)).unwrap());
    library
        .into_iter()
        .map(|card| Card {
            image: image_url(card).into_iter().collect(),
            ..card.clone()
        })
        .collect()
}

/// Basics in WUBRG order, other lands, then spells by mana value.
fn hand_order(card: &Card) -> (u8, i64, &str) {
    let name = card.name_or_empty();
    if !is_land(card) {
        return (2, card.cmc as i64, name);
    }
    if !is_basic(card) {
        return (1, 0, name);
    }
    let kinds = ["Plains", "Island", "Swamp", "Mountain", "Forest"];
    let color = kinds.iter().position(|kind| name.contains(kind));
    (0, color.unwrap_or(kinds.len()) as i64, name)
}

/// Basics added by the deck builder carry no image; Scryfall finds one by name.
/// Without a version it answers with WebP, which we cannot decode.
fn image_url(card: &Card) -> Option<String> {
    let name = card.name_or_empty();
    match card.image.first().filter(|url| !url.is_empty()) {
        Some(path) if path.starts_with("/static") => Some(format!("https://www.17lands.com{path}")),
        Some(url) => Some(url.clone()),
        None if BASIC_LANDS.contains(&name) => Some(format!(
            "https://api.scryfall.com/cards/named?exact={}&format=image&version=large",
            mtga_core::scryfall_tagger::quote(name)
        )),
        None => None,
    }
}

/// The Simulation section: the hand on the left, `report` on the right.
pub fn simulation(
    ui: &mut Ui,
    core: &mut Core,
    hand: &mut SampleHand,
    deck: &[Card],
    mut report: impl FnMut(&mut Ui),
) {
    let titles = ["SAMPLE HAND", "SIMULATION (10,000 GAMES)"];
    let titles = titles.map(|title| RichText::new(title).color(theme::text_muted()));
    side_by_side(ui, titles, |ui, side| {
        if side == 0 {
            let button = egui::Button::new("Draw new hand");
            if ui.add_enabled(!deck.is_empty(), button).clicked() {
                hand.draw(deck);
            }
            hand.show(ui, core);
        } else {
            egui::ScrollArea::vertical()
                .id_salt("simulation_report")
                .auto_shrink([false, false])
                .show(ui, |ui| report(ui));
        }
    });
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use mtga_core::card::DeckColorStats;

    pub fn card(name: &str, count: i64, types: &[&str], cost: &str, cmc: f64) -> Card {
        Card {
            count: Some(count),
            types: types.iter().map(|t| (*t).to_owned()).collect(),
            mana_cost: cost.into(),
            colors: get_card_colors(cost).into_keys().collect(),
            cmc,
            ..Card::named(name)
        }
    }

    pub fn rated(mut card: Card, rate: f64) -> Card {
        let stats = DeckColorStats {
            gihwr: Some(rate),
            ..Default::default()
        };
        card.deck_colors.insert(ALL_DECKS.into(), stats);
        card
    }

    pub fn basic(name: &str, color: &str, count: i64) -> Card {
        Card {
            colors: vec![color.into()],
            ..card(name, count, &["Basic", "Land"], "", 0.0)
        }
    }

    /// tests/test_custom_deck.py `test_render_deck_stats_logic`.
    #[test]
    fn stats_count_copies_symbols_and_sources() {
        let mut elf = card("Double Red", 2, &["Creature"], "{R}{R}", 4.0);
        elf.subtypes = vec!["Elf".into()];
        elf.tags = vec!["removal".into()];
        let deck = [
            elf,
            card("Blue Cantrip", 1, &["Instant"], "{U}", 1.0),
            basic("Mountain", "R", 10),
            Card {
                colors: vec!["U".into(), "R".into()],
                ..card("Dual", 1, &["Land"], "", 0.0)
            },
        ];
        let stats = DeckStats::of(&deck);
        assert_eq!(
            (stats.total, stats.creatures, stats.others, stats.lands),
            (14, 2, 1, 11)
        );
        assert_eq!(stats.pips, [0, 1, 0, 4, 0]);
        assert_eq!(stats.sources, [0, 1, 0, 11, 0]);
        assert_eq!(stats.average, 3.0);
        assert_eq!(stats.curve, [0, 1, 0, 0, 2, 0, 0]);
        assert_eq!(stats.tribes, [("Elf".to_owned(), 2)]);
        assert_eq!(stats.roles, [("🎯 Removal".to_owned(), 2)]);
    }

    #[test]
    fn rows_fall_back_to_overall_win_rates() {
        let mut known = rated(card("Known", 1, &["Creature"], "{U}", 1.0), 55.0);
        let pair = DeckColorStats {
            gihwr: Some(60.0),
            ..Default::default()
        };
        known.deck_colors.insert("UB".into(), pair);
        let rare = rated(card("Rare", 2, &["Creature"], "{U}", 1.0), 58.0);
        let rows = table_rows(&[known, rare], "UB");
        let rates = rows.iter().map(|r| r.card.stats("UB").unwrap().gihwr);
        assert_eq!(rates.collect::<Vec<_>>(), [Some(60.0), Some(58.0)]);
        assert_eq!(rows[1].count, Some(2));
    }

    #[test]
    fn grades_follow_the_direction_of_the_limits() {
        assert_eq!(grade(65.0, 65.0, 50.0).0, "Great");
        assert_eq!(grade(49.9, 65.0, 50.0).0, "Poor");
        assert_eq!(grade(15.0, 15.0, 25.0).0, "Great");
        assert_eq!(grade(25.0, 15.0, 25.0).0, "Fair");
        assert_eq!(grade(25.1, 15.0, 25.0).0, "Poor");
    }

    #[test]
    fn advice_names_the_land_to_cut_and_the_curve_swap() {
        let deck = [
            rated(card("Good Six", 1, &["Creature"], "{5}{G}", 6.0), 60.0),
            rated(card("Bad Six", 1, &["Creature"], "{5}{G}", 6.0), 50.0),
            card("Utility Land", 1, &["Land"], "", 0.0),
            basic("Forest", "G", 16),
        ];
        let sideboard = [
            rated(card("Off Color", 1, &["Creature"], "{R}", 1.0), 70.0),
            rated(card("Trick", 1, &["Instant"], "{G}", 1.0), 65.0),
            rated(card("Bear", 1, &["Creature"], "{1}{G}", 2.0), 55.0),
        ];
        let stats = SimulationResult {
            cast_t2: 40.0,
            color_screw_t3: 12.0,
            removal_t4: 60.0,
            ..Default::default()
        };
        let tips = advice(&stats, &deck, &sideboard, true);
        assert_eq!(tips.len(), 3);
        assert!(tips[1].contains("Utility Land"));
        assert_eq!(tips[2], "Cut Bad Six for Bear to lower the curve.");
        // After the optimizer ran there is no second swap.
        let report = Report::new(Some(stats), &deck, &sideboard, Some("Optimized".into()));
        assert_eq!(report.advice.len(), 2);
    }

    #[test]
    fn hands_have_seven_cards_no_extra_copies_and_lands_first() {
        let deck = [
            card("Six", 2, &["Creature"], "{6}", 6.0),
            card("One", 2, &["Creature"], "{1}", 1.0),
            card("Cave", 1, &["Land"], "", 0.0),
            basic("Forest", "G", 1),
            basic("Plains", "W", 1),
        ];
        for seed in 0..20 {
            let hand = draw_hand(&deck, &mut Rng::seed_from_u64(seed));
            let names: Vec<&str> = hand.iter().map(Card::name_or_empty).collect();
            assert_eq!(
                names,
                ["Plains", "Forest", "Cave", "One", "One", "Six", "Six"]
            );
        }
        assert!(draw_hand(&deck[1..], &mut Rng::seed_from_u64(1)).is_empty());
    }

    #[test]
    fn generated_basics_get_an_image() {
        let forest = image_url(&basic("Forest", "G", 1)).unwrap();
        assert!(forest.contains("exact=Forest&format=image&version=large"));
        assert_eq!(image_url(&Card::named("Unknown")), None);
    }
}
