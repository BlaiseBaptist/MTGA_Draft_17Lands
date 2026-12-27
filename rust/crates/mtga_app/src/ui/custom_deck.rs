//! The Custom Deck tab: build a deck by hand from the pool. [`DeckEdit`] is the
//! model; the panel only draws it and simulates it on a worker.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{
    self, Align, Align2, DragAndDrop, FontId, Id, LayerId, Layout, Order, RichText, Stroke,
    StrokeKind, Ui, vec2,
};
use mtga_core::advisor::deck_builder::{active_deck_colors, optimize_deck};
use mtga_core::advisor::mana_base::{
    calculate_dynamic_mana_base, create_basic_lands, get_strict_colors,
};
use mtga_core::advisor::simulator::{
    DECK_SIZE, DEFAULT_ITERATIONS, SimulationResult, simulate_deck,
};
use mtga_core::card::Card;
use mtga_core::card_utils::stack_cards;
use mtga_core::constants::{BASIC_LANDS, CARD_COLORS, FILTER_OPTION_AUTO};
use mtga_core::mana_cost::mana_color_demand;
use mtga_core::utils::normalize_color_string;

use super::card_table::{DraggedCard, Table, TableRow};
use super::core::Core;
use super::deck_view::{
    self, COLUMNS, CopyButton, DeckStats, Report, SampleHand, Section, is_basic, is_land,
    side_by_side, total,
};
use super::widgets::placeholder;
use crate::draft::{DraftKey, includes};
use crate::session::ALL_DECKS;
use crate::theme;

const DECK_CARDS: i64 = DECK_SIZE as i64;
/// Python's view ids; the tables' columns and sorting are saved under them.
const VIEWS: [&str; 2] = ["custom_deck_main", "custom_deck_sb"];
/// Basic land per color, in WUBRG order.
const BASICS: [&str; 5] = ["Plains", "Island", "Swamp", "Mountain", "Forest"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Deck,
    Sideboard,
}

impl Side {
    const BOTH: [Side; 2] = [Side::Deck, Side::Sideboard];

    fn other(self) -> Self {
        match self {
            Side::Deck => Side::Sideboard,
            Side::Sideboard => Side::Deck,
        }
    }

    fn view(self) -> &'static str {
        VIEWS[self as usize]
    }
}

/// The deck being edited. Each name appears at most once per side.
#[derive(Debug, Default)]
struct DeckEdit {
    deck: Vec<Card>,
    sideboard: Vec<Card>,
    draft: DraftKey,
    /// Ids of the drafted cards already accounted for.
    known: Vec<String>,
    /// How many of those ids had a card; the rest get their names later.
    named: usize,
    /// The deck was just imported: take the current pool as accounted for.
    adopt: bool,
    /// Counts changes, so drawings and simulations of older decks are noticed.
    revision: u64,
}

fn count_of(cards: &[Card], name: &str) -> i64 {
    let found = cards.iter().find(|card| card.name_or_empty() == name);
    found.map_or(0, Card::count_or_one)
}

fn add(cards: &mut Vec<Card>, card: &Card, count: i64) {
    let same = |other: &&mut Card| other.name_or_empty() == card.name_or_empty();
    if let Some(present) = cards.iter_mut().find(same) {
        present.count = Some(present.count_or_one() + count);
    } else {
        cards.push(Card {
            count: Some(count),
            ..card.clone()
        });
    }
}

impl DeckEdit {
    fn cards(&mut self, side: Side) -> &mut Vec<Card> {
        match side {
            Side::Deck => &mut self.deck,
            Side::Sideboard => &mut self.sideboard,
        }
    }

    fn import(&mut self, deck: Vec<Card>, sideboard: Vec<Card>) {
        // The callers may send one entry per copy.
        let [deck, sideboard] = [deck, sideboard].map(|cards| {
            let mut stacked = Vec::new();
            for card in &cards {
                add(&mut stacked, card, card.count_or_one());
            }
            stacked
        });
        self.deck = deck;
        self.sideboard = sideboard;
        self.adopt = true;
        self.revision += 1;
    }

    /// Python's `refresh`: new picks go to the sideboard and the user's deck
    /// stays. Another draft starts over.
    fn follow_pool(&mut self, draft: &DraftKey, ids: &[String], taken: &[Card]) {
        let same_draft = self.draft.same(draft);
        self.draft.clone_from(draft);
        if !self.adopt && same_draft && self.known == ids && self.named == taken.len() {
            return;
        }
        let same_draft = same_draft && !self.known.is_empty() && includes(ids, &self.known);
        self.known = ids.to_vec();
        self.named = taken.len();
        if std::mem::take(&mut self.adopt) {
            return;
        }
        if !same_draft {
            self.deck.clear();
            self.sideboard.clear();
        }
        for card in stack_cards(taken) {
            let name = card.name_or_empty();
            let present = count_of(&self.deck, name) + count_of(&self.sideboard, name);
            let new = card.count_or_one() - present;
            if new > 0 {
                add(&mut self.sideboard, &card, new);
            }
        }
        self.revision += 1;
    }

    /// Replace every card's data, but not the deck. Basics have none.
    fn refresh_cards(&mut self, find: impl Fn(&str) -> Option<Card>) {
        for card in self.deck.iter_mut().chain(&mut self.sideboard) {
            if !is_basic(card)
                && let Some(fresh) = find(card.name_or_empty())
            {
                *card = Card {
                    count: card.count,
                    ..fresh
                };
            }
        }
        self.revision += 1;
    }

    /// Move up to `copies` copies to the other side.
    fn move_card(&mut self, from: Side, name: &str, copies: i64) {
        let source = self.cards(from);
        let Some(at) = source.iter().position(|c| c.name_or_empty() == name) else {
            return;
        };
        let card = source[at].clone();
        let moved = copies.min(card.count_or_one());
        if moved == card.count_or_one() {
            source.remove(at);
        } else {
            source[at].count = Some(card.count_or_one() - moved);
        }
        add(self.cards(from.other()), &card, moved);
        self.revision += 1;
    }

    /// Everything but basics goes back to the sideboard.
    fn clear(&mut self) {
        for card in std::mem::take(&mut self.deck) {
            if !BASIC_LANDS.contains(&card.name_or_empty()) {
                add(&mut self.sideboard, &card, card.count_or_one());
            }
        }
        self.revision += 1;
    }

    fn add_basic(&mut self, color: &str) {
        for land in create_basic_lands(color, 1) {
            add(&mut self.deck, &land, 1);
        }
        self.revision += 1;
    }

    fn remove_basic(&mut self, name: &str) {
        if let Some(at) = self.deck.iter().position(|c| c.name_or_empty() == name) {
            let left = self.deck[at].count_or_one() - 1;
            if left > 0 {
                self.deck[at].count = Some(left);
            } else {
                self.deck.remove(at);
            }
            self.revision += 1;
        }
    }

    /// Fill the deck to 40 cards with basics the mana base rule picks. When
    /// the nonbasic lands alone are too many, the weakest go to the sideboard.
    fn auto_lands(&mut self) -> Result<(), String> {
        let (lands, spells): (Vec<Card>, Vec<Card>) = self.deck.iter().cloned().partition(is_land);
        if spells.is_empty() {
            return Err("Add spells to the deck first.".into());
        }
        let mut colors = get_strict_colors(&spells);
        if colors.is_empty() {
            colors = CARD_COLORS.iter().map(|c| (*c).to_owned()).collect();
        }
        let mut room = (DECK_CARDS - total(&spells)).max(0);
        let mut nonbasics: Vec<Card> = lands.into_iter().filter(|c| !is_basic(c)).collect();
        if total(&nonbasics) > room {
            let rate = deck_view::win_rate;
            nonbasics.sort_by(|a, b| rate(b).total_cmp(&rate(a)));
        }
        let mut kept = Vec::new();
        for card in nonbasics {
            let count = card.count_or_one().min(room);
            let cut = card.count_or_one() - count;
            if count > 0 {
                add(&mut kept, &card, count);
            }
            if cut > 0 {
                add(&mut self.sideboard, &card, cut);
            }
            room -= count;
        }
        let basics = calculate_dynamic_mana_base(&spells, &kept, &colors, room);
        self.deck = spells;
        self.deck.extend(kept);
        for land in &basics {
            add(&mut self.deck, land, land.count_or_one());
        }
        self.revision += 1;
        Ok(())
    }

    /// Swap in the best sideboard spell; returns what was done.
    fn optimize(&mut self) -> Result<String, String> {
        let (key, colors) = archetype(&self.deck);
        let best = optimize_deck(&self.deck, &self.sideboard, &key, &colors)?;
        self.deck = best.deck;
        self.sideboard = best.sideboard;
        deck_view::sort_deck(&mut self.deck);
        deck_view::sort_deck(&mut self.sideboard);
        self.revision += 1;
        Ok(best.note)
    }
}

/// The deck's two main colors as a dataset key, and all its colors.
fn archetype(deck: &[Card]) -> (String, Vec<String>) {
    let spells: Vec<Card> = deck.iter().filter(|c| !is_land(c)).cloned().collect();
    let colors = active_deck_colors(&mana_color_demand::<&str>(&spells, &[]));
    let main = colors.iter().take(2).map(String::as_str);
    let key = match normalize_color_string(&main.collect::<String>()) {
        key if key.is_empty() => ALL_DECKS.to_owned(),
        key => key,
    };
    (key, colors)
}

#[derive(Default)]
enum Simulation {
    #[default]
    Idle,
    /// The deck changed since the last simulation.
    Outdated,
    Running {
        result: Receiver<Option<SimulationResult>>,
        /// What the optimizer did just before.
        note: Option<String>,
    },
    Done(Report),
    Failed(String),
}

/// What the tab draws, rebuilt when the deck or the shown archetype changes.
#[derive(Default)]
struct View {
    revision: u64,
    filter: String,
    rows: [Vec<TableRow>; 2],
    stats: DeckStats,
}

#[derive(Default)]
pub(super) struct CustomDeckPanel {
    edit: DeckEdit,
    view: View,
    section: Section,
    simulation: Simulation,
    /// The deck revision `simulation` is about.
    simulated: u64,
    hand: SampleHand,
    copy: CopyButton,
    /// Statistics changed; look the cards up again.
    stale_cards: bool,
}

impl CustomDeckPanel {
    /// Start editing this deck.
    pub fn import(&mut self, deck: Vec<Card>, sideboard: Vec<Card>) {
        self.edit.import(deck, sideboard);
        self.section = Section::Cards;
        self.simulation = Simulation::Idle;
        self.hand.clear();
    }

    /// Statistics changed; the user's deck stays.
    pub fn dataset_changed(&mut self) {
        self.stale_cards = true;
    }

    pub fn show(&mut self, ui: &mut Ui, core: &mut Core) {
        self.update(core);
        ui.horizontal(|ui| self.toolbar(ui));
        if self.section == Section::Cards {
            self.tables(ui, core);
            return;
        }
        // The buttons above may have changed the deck in this frame.
        self.update(core);
        if self.section == Section::Stats {
            self.view.stats.show(ui);
            return;
        }
        let simulation = &self.simulation;
        deck_view::simulation(ui, core, &mut self.hand, &self.edit.deck, |ui| {
            simulation.show(ui);
        });
    }

    /// Bring the deck, its drawing and the simulation up to date.
    fn update(&mut self, core: &Core) {
        let taken = &core.analysis.taken;
        self.edit
            .follow_pool(&core.draft, &core.snapshot.pool, taken);
        if std::mem::take(&mut self.stale_cards) {
            let dataset = core.session.dataset();
            self.edit.refresh_cards(|name| {
                let pick = taken.iter().find(|card| card.name_or_empty() == name);
                pick.cloned().or_else(|| {
                    let card = dataset.get_data_by_name(&[name]).pop()?;
                    Some(Card::clone(&card))
                })
            });
        }
        let filter = match core.config.settings.deck_filter.as_str() {
            FILTER_OPTION_AUTO => ALL_DECKS,
            filter => filter,
        };
        let old = self.simulated != self.edit.revision;
        if old && !matches!(self.simulation, Simulation::Idle) {
            // Drops the receiver too: a late result is for an older deck.
            self.simulation = Simulation::Outdated;
        }
        if self.view.revision != self.edit.revision || self.view.filter != filter {
            let sides = [&self.edit.deck, &self.edit.sideboard];
            self.view = View {
                revision: self.edit.revision,
                filter: filter.to_owned(),
                rows: sides.map(|cards| deck_view::table_rows(cards, filter)),
                stats: DeckStats::of(&self.edit.deck),
            };
        }
        self.poll();
    }

    fn poll(&mut self) {
        let Simulation::Running { result, note } = &mut self.simulation else {
            return;
        };
        self.simulation = match result.try_recv() {
            Ok(stats) => {
                let (deck, sideboard) = (&self.edit.deck, &self.edit.sideboard);
                Simulation::Done(Report::new(stats, deck, sideboard, note.take()))
            }
            Err(TryRecvError::Disconnected) => {
                Simulation::Failed("The simulation failed.".to_owned())
            }
            Err(TryRecvError::Empty) => return,
        };
    }

    /// Simulate the deck as it is now and show the Simulation section.
    fn simulate(&mut self, ctx: &egui::Context, note: Option<String>) {
        let (tx, result) = mpsc::channel();
        let (deck, ctx) = (self.edit.deck.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(simulate_deck(&deck, DEFAULT_ITERATIONS, 0));
            ctx.request_repaint();
        });
        self.show_simulation(Simulation::Running { result, note });
    }

    fn show_simulation(&mut self, simulation: Simulation) {
        self.simulation = simulation;
        self.simulated = self.edit.revision;
        self.section = Section::Simulation;
        self.hand.draw(&self.edit.deck);
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        if self.section.tabs(ui) {
            self.hand.draw(&self.edit.deck);
        }
        ui.separator();
        for (color, name) in CARD_COLORS.iter().zip(BASICS) {
            let (fill, text) = theme::mana_colors(color);
            let label = format!("{color}: {}", count_of(&self.edit.deck, name));
            let button = egui::Button::new(RichText::new(label).strong().color(text)).fill(fill);
            let button = ui
                .add(button)
                .on_hover_text(format!("Click to add a {name}, right-click to remove one"));
            // Control-click is the right click of one-button mice.
            let control = ui.input(|i| i.modifiers.ctrl);
            if button.secondary_clicked() || (button.clicked() && control) {
                self.edit.remove_basic(name);
            } else if button.clicked() {
                self.edit.add_basic(color);
            }
        }
        let lands = ui
            .button("Auto lands")
            .on_hover_text("Replace the basic lands with the best mix for a 40-card deck");
        if lands.clicked() {
            let result = self.edit.auto_lands().map(|()| None);
            self.finish(ui.ctx(), result);
        }
        let optimize = ui
            .button("Auto-optimize")
            .on_hover_text("Swap the weakest spell for the best one in the sideboard");
        if optimize.clicked() {
            let result = self.edit.optimize().map(Some);
            self.finish(ui.ctx(), result);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            self.copy.show(ui, &self.edit.deck, &self.edit.sideboard);
            let analyze = ui
                .button("Analyze")
                .on_hover_text("Simulate 10,000 games with this deck");
            if analyze.clicked() {
                self.simulate(ui.ctx(), None);
            }
            let clear = ui
                .add_enabled(!self.edit.deck.is_empty(), egui::Button::new("Clear"))
                .on_hover_text("Move the deck to the sideboard and drop its basic lands");
            if clear.clicked() {
                self.edit.clear();
            }
        });
    }

    /// Simulate after an automatic edit, or say why there was none.
    fn finish(&mut self, ctx: &egui::Context, result: Result<Option<String>, String>) {
        match result {
            Ok(note) => self.simulate(ctx, note),
            Err(message) => self.show_simulation(Simulation::Failed(message)),
        }
    }

    fn tables(&mut self, ui: &mut Ui, core: &mut Core) {
        if self.edit.deck.is_empty() && self.edit.sideboard.is_empty() {
            placeholder(
                ui,
                "Your picks appear here. The Deck Builder tab can send a suggested deck here too.",
            );
            return;
        }
        for view in VIEWS {
            seed_columns(core, view);
            deck_view::sort_by_curve(core, view);
        }
        let titles = [
            deck_title(total(&self.edit.deck)),
            RichText::new(format!("SIDEBOARD ({})", total(&self.edit.sideboard)))
                .color(theme::text_muted()),
        ];
        let mut moved: Option<(Side, String, i64)> = None;
        let view = &self.view;
        let zones = side_by_side(ui, titles, |ui, index| {
            let side = Side::BOTH[index];
            let rows = &view.rows[index];
            let name = |row: usize| rows[row].card.name_or_empty().to_owned();
            let mut menu = |ui: &mut Ui, row: usize| {
                let place = match side {
                    Side::Deck => "sideboard",
                    Side::Sideboard => "deck",
                };
                if ui.button(format!("Move to {place}")).clicked() {
                    moved = Some((side, name(row), 1));
                    ui.close();
                }
                let copies = rows[row].count.unwrap_or(1);
                if copies > 1 && ui.button(format!("Move all {copies} to {place}")).clicked() {
                    moved = Some((side, name(row), copies));
                    ui.close();
                }
            };
            let response = Table::new(side.view())
                .filter(&view.filter)
                .draggable()
                .menu(&mut menu)
                .show(ui, rows, core);
            if let Some(row) = response.double_clicked {
                moved = Some((side, name(row), 1));
            }
        });
        for (side, zone) in Side::BOTH.into_iter().zip(&zones) {
            let from = side.other();
            let payload = zone.dnd_hover_payload::<DraggedCard>();
            if payload.is_some_and(|card| card.from == from.view()) {
                let stroke = Stroke::new(2.0, theme::accent_bright());
                ui.painter()
                    .rect_stroke(zone.rect, 3.0, stroke, StrokeKind::Inside);
                if let Some(card) = zone.dnd_release_payload::<DraggedCard>() {
                    moved = Some((from, card.name.clone(), 1));
                }
            }
        }
        dragged_label(ui.ctx());
        if let Some((from, name, copies)) = moved {
            self.edit.move_card(from, &name, copies);
            ui.ctx().request_repaint();
        }
    }
}

impl Simulation {
    fn show(&self, ui: &mut Ui) {
        match self {
            Simulation::Idle => placeholder(ui, "Press Analyze to simulate the deck."),
            Simulation::Outdated => {
                placeholder(ui, "The deck changed. Press Analyze to simulate it again.");
            }
            Simulation::Running { .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Playing 10,000 games…");
                });
            }
            Simulation::Done(report) => report.show(ui),
            Simulation::Failed(message) => {
                ui.label(RichText::new(message).color(theme::WARNING));
            }
        }
    }
}

/// How far the deck is from 40 cards.
fn deck_title(cards: i64) -> RichText {
    let (note, color) = match cards - DECK_CARDS {
        0 => ("✔".to_owned(), theme::SUCCESS),
        over if over > 0 => (format!("⚠ cut {over}"), theme::WARNING),
        under => (format!("⚠ add {}", -under), theme::WARNING),
    };
    RichText::new(format!("MAIN DECK ({cards}) {note}")).color(color)
}

/// Start with the columns Python uses. It calls the type column `types`,
/// which the shared table does not know.
fn seed_columns(core: &mut Core, view: &str) {
    let configs = &mut core.config.settings.column_configs;
    let columns = configs
        .entry(view.to_owned())
        .or_insert_with(|| COLUMNS.map(str::to_owned).into());
    for column in columns.iter_mut().filter(|column| *column == "types") {
        *column = "type".to_owned();
    }
}

/// The name of the card being dragged, next to the pointer.
fn dragged_label(ctx: &egui::Context) {
    let Some(card) = DragAndDrop::payload::<DraggedCard>(ctx) else {
        return;
    };
    let Some(pointer) = ctx.pointer_latest_pos() else {
        return;
    };
    // Painted, not a widget, so it never covers the drop target.
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("dragged_card")));
    let font = FontId::proportional(13.0);
    let text = painter.layout_no_wrap(card.name.clone(), font, theme::text());
    let place = Align2::LEFT_TOP.anchor_size(pointer + vec2(14.0, 8.0), text.size());
    painter.rect_filled(place.expand(4.0), 3.0, theme::bg_input());
    painter.galley(place.min, text, theme::text());
}

#[cfg(test)]
mod tests {
    use super::super::deck_view::tests::{basic, card, rated};
    use super::*;
    use crate::draft::DraftSnapshot;
    use crate::images::ImageCache;
    use crate::session::{Analysis, Session};
    use crate::tiers::Tiers;
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2};
    use mtga_core::card::DeckColorStats;
    use mtga_core::configuration::Configuration;
    use mtga_core::limited_sets::SetDictionary;
    use mtga_core::paths::Paths;

    fn spell(name: &str, count: i64) -> Card {
        card(name, count, &["Creature"], "{1}{G}", 2.0)
    }

    fn edit(deck: Vec<Card>, sideboard: Vec<Card>) -> DeckEdit {
        DeckEdit {
            deck,
            sideboard,
            ..DeckEdit::default()
        }
    }

    fn names(cards: &[Card]) -> Vec<(&str, i64)> {
        let entry = |card| (Card::name_or_empty(card), Card::count_or_one(card));
        cards.iter().map(entry).collect()
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn moves_split_and_merge_stacks() {
        let mut edit = edit(vec![spell("Bear", 3)], vec![]);
        edit.move_card(Side::Deck, "Bear", 1);
        assert_eq!(names(&edit.deck), [("Bear", 2)]);
        assert_eq!(names(&edit.sideboard), [("Bear", 1)]);
        edit.move_card(Side::Deck, "Bear", 9);
        assert_eq!(names(&edit.deck), []);
        assert_eq!(names(&edit.sideboard), [("Bear", 3)]);
        edit.move_card(Side::Deck, "Bear", 1);
        assert_eq!(names(&edit.sideboard), [("Bear", 3)]);
    }

    /// `test_add_and_remove_specific_basic_lands`.
    #[test]
    fn basics_are_added_and_removed_one_by_one() {
        let mut edit = DeckEdit::default();
        for color in ["R", "R", "G"] {
            edit.add_basic(color);
        }
        assert_eq!(names(&edit.deck), [("Mountain", 2), ("Forest", 1)]);
        assert_eq!(edit.deck[0].colors, ["R"]);
        for name in ["Mountain", "Forest", "Forest"] {
            edit.remove_basic(name);
        }
        assert_eq!(names(&edit.deck), [("Mountain", 1)]);
    }

    /// `test_clear_deck_moves_to_sideboard`.
    #[test]
    fn clear_keeps_spells_and_drops_basics() {
        let deck = vec![spell("Bolt", 2), basic("Mountain", "R", 10)];
        let mut edit = edit(deck, vec![spell("Shock", 1), spell("Bolt", 1)]);
        edit.clear();
        assert!(edit.deck.is_empty());
        assert_eq!(names(&edit.sideboard), [("Shock", 1), ("Bolt", 3)]);
    }

    /// `test_refresh_appends_new_draft_picks_to_sideboard`.
    #[test]
    fn new_picks_go_to_the_sideboard() {
        let mut edit = DeckEdit::default();
        let pick = |name| spell(name, 1);
        edit.follow_pool(&DraftKey::default(), &ids(&["1"]), &[pick("A")]);
        edit.move_card(Side::Sideboard, "A", 1);
        edit.add_basic("G");
        edit.follow_pool(
            &DraftKey::default(),
            &ids(&["1", "1", "2"]),
            &[pick("A"), pick("A"), pick("B")],
        );
        assert_eq!(names(&edit.deck), [("A", 1), ("Forest", 1)]);
        assert_eq!(names(&edit.sideboard), [("A", 1), ("B", 1)]);
    }

    #[test]
    fn the_deck_survives_cards_without_a_name_for_a_while() {
        let mut edit = DeckEdit::default();
        let pool = ids(&["1", "2"]);
        let taken = [spell("A", 1), spell("B", 1)];
        edit.follow_pool(&DraftKey::default(), &pool, &taken);
        edit.move_card(Side::Sideboard, "B", 1);
        // The dataset is replaced and does not know card 2 yet.
        edit.follow_pool(&DraftKey::default(), &pool, &taken[..1]);
        assert_eq!(names(&edit.deck), [("B", 1)]);
        edit.follow_pool(&DraftKey::default(), &pool, &taken);
        assert_eq!(names(&edit.deck), [("B", 1)]);
        assert_eq!(names(&edit.sideboard), [("A", 1)]);
    }

    #[test]
    fn another_draft_starts_over() {
        let mut edit = DeckEdit::default();
        edit.follow_pool(
            &DraftKey::default(),
            &ids(&["1", "1"]),
            &[spell("A", 1), spell("A", 1)],
        );
        edit.move_card(Side::Sideboard, "A", 2);
        // The tab was hidden while the old draft ended; one copy is not two.
        edit.follow_pool(
            &DraftKey::default(),
            &ids(&["1", "3"]),
            &[spell("A", 1), spell("C", 1)],
        );
        assert!(edit.deck.is_empty());
        assert_eq!(names(&edit.sideboard), [("A", 1), ("C", 1)]);
        edit.follow_pool(&DraftKey::default(), &[], &[]);
        assert!(edit.sideboard.is_empty());
    }

    /// `test_import_deck_from_suggest_tab`, plus what happens afterwards.
    #[test]
    fn an_imported_deck_replaces_the_old_one_and_stays() {
        let mut edit = edit(vec![spell("Old", 1)], vec![]);
        let copies = vec![spell("New", 1), spell("New", 1)];
        edit.import(copies, vec![spell("Side", 1)]);
        let pool = ids(&["7"]);
        edit.follow_pool(&DraftKey::default(), &pool, &[spell("Elsewhere", 1)]);
        edit.follow_pool(&DraftKey::default(), &pool, &[spell("Elsewhere", 1)]);
        assert_eq!(names(&edit.deck), [("New", 2)]);
        assert_eq!(names(&edit.sideboard), [("Side", 1)]);
        // Without a draft the imported deck stays as well.
        edit.import(vec![spell("Practice", 1)], vec![]);
        edit.follow_pool(&DraftKey::default(), &[], &[]);
        edit.follow_pool(&DraftKey::default(), &[], &[]);
        assert_eq!(names(&edit.deck), [("Practice", 1)]);
    }

    #[test]
    fn new_statistics_keep_counts_and_places() {
        let deck = vec![spell("Bear", 2), basic("Forest", "G", 9)];
        let mut edit = edit(deck, vec![spell("Gone", 1)]);
        edit.refresh_cards(|name| (name != "Gone").then(|| rated(spell(name, 1), 61.0)));
        assert_eq!(names(&edit.deck), [("Bear", 2), ("Forest", 9)]);
        assert_eq!(names(&edit.sideboard), [("Gone", 1)]);
        assert_eq!(deck_view::win_rate(&edit.deck[0]), 61.0);
        assert_eq!(edit.deck[1].colors, ["G"]);
    }

    /// `test_auto_lands_counts_stacked_copies`.
    #[test]
    fn auto_lands_fill_up_to_forty_cards() {
        for (nonbasic, basics) in [(0, 17), (3, 14), (20, 0)] {
            let mut deck: Vec<Card> = (0..20)
                .map(|n| spell(&format!("Spell {n}"), if n < 3 { 2 } else { 1 }))
                .collect();
            deck.push(basic("Island", "U", 4));
            if nonbasic > 0 {
                deck.push(card("Nonbasic", nonbasic, &["Land"], "", 0.0));
            }
            let mut edit = edit(deck, vec![]);
            edit.auto_lands().unwrap();
            assert_eq!(total(&edit.deck), 40);
            assert_eq!(count_of(&edit.deck, "Forest"), basics);
            assert_eq!(count_of(&edit.deck, "Island"), 0);
            assert_eq!(total(&edit.sideboard), (nonbasic - 17).max(0));
        }
    }

    /// `test_auto_lands_moves_trimmed_nonbasics_to_sideboard`.
    #[test]
    fn auto_lands_cut_the_weakest_nonbasics() {
        let land = |name, rate, count| rated(card(name, count, &["Land"], "", 0.0), rate);
        let deck = vec![
            spell("Spell", 38),
            land("Dual B", 50.0, 2),
            land("Dual A", 60.0, 2),
        ];
        let mut edit = edit(deck, vec![land("Dual B", 50.0, 1)]);
        edit.auto_lands().unwrap();
        assert_eq!(names(&edit.deck), [("Spell", 38), ("Dual A", 2)]);
        assert_eq!(names(&edit.sideboard), [("Dual B", 3)]);
    }

    /// `test_auto_lands_empty_spells`.
    #[test]
    fn auto_lands_need_spells() {
        let mut edit = edit(vec![basic("Plains", "W", 1)], vec![]);
        assert!(edit.auto_lands().unwrap_err().contains("Add spells"));
        assert_eq!(names(&edit.deck), [("Plains", 1)]);
    }

    /// `test_auto_optimize_passes_wubrg_archetype_key`.
    #[test]
    fn archetype_keys_are_in_wubrg_order() {
        for (colors, key) in [("UW", "WU"), ("GU", "UG"), ("RGW", "RG")] {
            let deck: Vec<Card> = colors
                .chars()
                .zip([12, 10, 1])
                .map(|(c, count)| {
                    card(
                        &c.to_string(),
                        count,
                        &["Creature"],
                        &format!("{{{c}}}"),
                        1.0,
                    )
                })
                .collect();
            let (found, all) = archetype(&deck);
            assert_eq!((found.as_str(), all.len()), (key, colors.len()));
        }
        assert_eq!(archetype(&[]).0, ALL_DECKS);
    }

    #[test]
    fn optimize_swaps_one_copy_and_sorts() {
        let mut weak = rated(spell("Weak", 2), 50.0);
        weak.cmc = 5.0;
        let deck = vec![
            weak,
            rated(spell("Bear", 21), 55.0),
            basic("Forest", "G", 17),
        ];
        let mut edit = edit(deck, vec![rated(spell("Strong", 1), 60.0)]);
        let note = edit.optimize().unwrap();
        assert!(note.contains("-Weak, +Strong"));
        assert_eq!(
            names(&edit.deck),
            [("Forest", 17), ("Bear", 21), ("Strong", 1), ("Weak", 1)]
        );
        assert_eq!(names(&edit.sideboard), [("Weak", 1)]);
        edit.add_basic("G");
        assert!(edit.optimize().unwrap_err().contains("currently 41"));
    }

    /// The panel in a window without a screen.
    struct Bench {
        ctx: egui::Context,
        core: Core,
        panel: CustomDeckPanel,
        time: f64,
        _dir: tempfile::TempDir,
    }

    const WINDOW: Rect = Rect {
        min: Pos2::ZERO,
        max: pos2(1200.0, 400.0),
    };

    impl Bench {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let paths = Paths::new(dir.path(), dir.path());
            let ctx = egui::Context::default();
            let mut config = Configuration::default();
            config.features.images_enabled = false;
            let core = Core {
                online: false,
                config,
                config_file: dir.path().join("config.json"),
                files: Vec::new(),
                excluded: Default::default(),
                sets: SetDictionary::default(),
                tiers: Tiers::default(),
                current: None,
                session: Session::empty(&paths, None),
                snapshot: DraftSnapshot::default(),
                draft: DraftKey::default(),
                analysis: Analysis::default(),
                images: ImageCache::new(&ctx, dir.path().to_owned()),
                actions: Vec::new(),
                paths,
            };
            let mut bench = Self {
                ctx,
                core,
                panel: CustomDeckPanel::default(),
                time: 0.0,
                _dir: dir,
            };
            bench
                .panel
                .import(vec![spell("Bear", 2)], vec![spell("Wolf", 2)]);
            bench.frame(vec![]);
            bench.frame(vec![]);
            bench
        }

        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 0.05;
            let input = RawInput {
                screen_rect: Some(WINDOW),
                time: Some(self.time),
                events,
                ..RawInput::default()
            };
            let (panel, core) = (&mut self.panel, &mut self.core);
            let mut output = self.ctx.run_ui(input, |ui| panel.show(ui, core));
            output.textures_delta.clear();
            output
        }

        fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) {
            self.frame(vec![Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::default(),
            }]);
        }

        fn click(&mut self, pos: Pos2, button: PointerButton) {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.button(pos, button, true);
            self.button(pos, button, false);
        }

        /// Where this text is on screen.
        fn find(&mut self, text: &str) -> Pos2 {
            let output = self.frame(vec![]);
            let shapes = output.shapes.iter();
            let mut found = shapes.filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(shape) if shape.galley.text().contains(text) => {
                    Some(shape.visual_bounding_rect().center())
                }
                _ => None,
            });
            found
                .next()
                .unwrap_or_else(|| panic!("no {text:?} on screen"))
        }

        fn sides(&self) -> [Vec<(&str, i64)>; 2] {
            [
                names(&self.panel.edit.deck),
                names(&self.panel.edit.sideboard),
            ]
        }
    }

    #[test]
    fn double_click_moves_one_copy() {
        let mut bench = Bench::new();
        let bear = bench.find("Bear");
        bench.click(bear, PointerButton::Primary);
        bench.click(bear, PointerButton::Primary);
        assert_eq!(
            bench.sides(),
            [vec![("Bear", 1)], vec![("Wolf", 2), ("Bear", 1)]]
        );
    }

    #[test]
    fn right_click_offers_the_move() {
        let mut bench = Bench::new();
        let wolf = bench.find("Wolf");
        bench.click(wolf, PointerButton::Secondary);
        let entry = bench.find("Move all 2 to deck");
        bench.click(entry, PointerButton::Primary);
        assert_eq!(bench.sides(), [vec![("Bear", 2), ("Wolf", 2)], vec![]]);
    }

    #[test]
    fn dragging_moves_a_card_only_onto_the_other_table() {
        let mut bench = Bench::new();
        let bear = bench.find("Bear");
        for (target, left) in [(pos2(400.0, 300.0), 2), (pos2(900.0, 300.0), 1)] {
            bench.frame(vec![Event::PointerMoved(bear)]);
            bench.button(bear, PointerButton::Primary, true);
            for step in [0.3, 0.7, 1.0] {
                bench.frame(vec![Event::PointerMoved(bear.lerp(target, step))]);
            }
            bench.button(target, PointerButton::Primary, false);
            assert_eq!(count_of(&bench.panel.edit.deck, "Bear"), left);
        }
        assert_eq!(count_of(&bench.panel.edit.sideboard, "Bear"), 1);
    }

    #[test]
    fn basic_buttons_add_and_remove() {
        let mut bench = Bench::new();
        let forest = bench.find("G: 0");
        bench.click(forest, PointerButton::Primary);
        bench.time += 1.0;
        bench.click(forest, PointerButton::Primary);
        bench.click(forest, PointerButton::Secondary);
        assert_eq!(count_of(&bench.panel.edit.deck, "Forest"), 1);
    }

    #[test]
    fn an_edit_discards_the_running_simulation() {
        let mut bench = Bench::new();
        let (tx, result) = mpsc::channel();
        let running = Simulation::Running { result, note: None };
        bench.panel.show_simulation(running);
        bench.frame(vec![]);
        assert!(matches!(bench.panel.simulation, Simulation::Running { .. }));
        bench.panel.edit.add_basic("W");
        bench.frame(vec![]);
        assert!(matches!(bench.panel.simulation, Simulation::Outdated));
        assert!(tx.send(None).is_err());
    }

    /// `test_run_simulation_empty_deck`, through the worker.
    #[test]
    fn small_decks_are_told_so() {
        let mut bench = Bench::new();
        let analyze = bench.find("Analyze");
        bench.click(analyze, PointerButton::Primary);
        for _ in 0..200 {
            bench.frame(vec![]);
            if matches!(bench.panel.simulation, Simulation::Done(_)) {
                bench.find("at least 40 cards");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the simulation never finished");
    }

    #[test]
    fn tables_use_the_chosen_archetype() {
        let mut bench = Bench::new();
        bench.core.config.settings.deck_filter = "UB".into();
        let mut deck = rated(spell("Bear", 2), 55.0);
        let pair = DeckColorStats {
            gihwr: Some(62.5),
            ..Default::default()
        };
        deck.deck_colors.insert("UB".into(), pair);
        bench
            .panel
            .import(vec![deck], vec![rated(spell("Wolf", 1), 51.5)]);
        bench.find("62.5");
        bench.find("51.5");
    }
}
