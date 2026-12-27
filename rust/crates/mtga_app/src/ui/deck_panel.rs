//! Suggested decks for the current pool. A worker builds them whenever the
//! tab is visible and its inputs changed. Each worker is bound to the inputs
//! that launched it; stale results never reach the tab.

use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

use eframe::egui::{self, Align, Layout, RichText, Ui};
use mtga_core::advisor::deck_builder::{DeckSuggestion, select_safe_deck_index, suggest_deck};
use mtga_core::card::Card;
use mtga_core::card_logic::TierData;
use mtga_core::utils::normalize_color_string;

use super::card_table::{Table, TableRow};
use super::core::{Action, Core};
use super::deck_view::{
    self, COLUMNS, CopyButton, DeckStats, Report, SampleHand, Section, side_by_side,
};
use super::widgets::placeholder;
use crate::session::ALL_DECKS;
use crate::theme;

/// Python's view id for both tables, so they share their sorting.
const VIEW: &str = "deck_builder";
/// Fewer spells than this cannot fill a deck.
const MIN_SPELLS: usize = 22;

#[derive(Clone)]
struct Input {
    pool: Vec<(Arc<Card>, usize)>,
    event: String,
    dataset: u64,
    tiers: Arc<TierData>,
}

impl PartialEq for Input {
    /// Runs every frame, so shared cards are not compared field by field.
    fn eq(&self, other: &Self) -> bool {
        self.dataset == other.dataset
            && self.event == other.event
            && (Arc::ptr_eq(&self.tiers, &other.tiers) || self.tiers == other.tiers)
            && self.pool.len() == other.pool.len()
            && self
                .pool
                .iter()
                .zip(&other.pool)
                .all(|(a, b)| a.1 == b.1 && (Arc::ptr_eq(&a.0, &b.0) || a.0 == b.0))
    }
}

impl Input {
    fn expanded_pool(&self) -> Vec<Card> {
        self.pool
            .iter()
            .flat_map(|(card, count)| {
                let mut copy = Card::clone(card);
                copy.count = Some(1);
                std::iter::repeat_n(copy, *count)
            })
            .collect()
    }

    fn spells(&self) -> usize {
        let spells = self
            .pool
            .iter()
            .filter(|(card, _)| !deck_view::is_land(card));
        spells.map(|(_, count)| count).sum()
    }
}

struct Pending {
    input: Input,
    result: Receiver<Vec<DeckSuggestion>>,
}

enum Outcome {
    Decks(Vec<DeckSuggestion>),
    /// The worker died. Not retried until the inputs change.
    Failed,
}

/// The selected suggestion, prepared for drawing.
#[derive(Default)]
struct View {
    selected: usize,
    archetype: String,
    rows: [Vec<TableRow>; 2],
    stats: DeckStats,
    report: Report,
    hand: SampleHand,
}

impl View {
    fn of(deck: &DeckSuggestion, selected: usize) -> Self {
        let archetype = match normalize_color_string(&deck.colors.concat()) {
            colors if colors.is_empty() => ALL_DECKS.to_owned(),
            colors => colors,
        };
        let (main, side) = (&deck.deck_cards, &deck.sideboard_cards);
        let mut hand = SampleHand::default();
        hand.draw(main);
        Self {
            selected,
            rows: [main, side].map(|cards| deck_view::table_rows(cards, &archetype)),
            archetype,
            stats: DeckStats::of(main),
            report: Report::new(deck.stats, main, side, None),
            hand,
        }
    }
}

#[derive(Default)]
pub(super) struct DeckPanel {
    /// What `outcome` was built from.
    input: Option<Input>,
    outcome: Option<Outcome>,
    pending: Option<Pending>,
    view: View,
    dataset: u64,
    tiers: Arc<TierData>,
    section: Section,
    copy: CopyButton,
}

impl DeckPanel {
    pub(super) fn dataset_changed(&mut self) {
        self.dataset = self.dataset.wrapping_add(1);
        self.outcome = None;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, core: &mut Core) {
        if *self.tiers != core.tiers.grades {
            self.tiers = Arc::new(core.tiers.grades.clone());
        }
        let pool = core.analysis.pool.iter();
        let input = Input {
            pool: pool.map(|e| (Arc::clone(&e.card), e.count)).collect(),
            event: core.snapshot.event.clone(),
            dataset: self.dataset,
            tiers: Arc::clone(&self.tiers),
        };
        self.poll(&input);

        if !core.session.has_data() {
            placeholder(ui, "Deck suggestions need a loaded dataset.");
            return;
        }
        let spells = input.spells();
        if spells < MIN_SPELLS {
            let text = format!("Not enough spells drafted yet (have {spells}, need {MIN_SPELLS}).");
            placeholder(ui, &text);
            return;
        }
        if self.outcome.is_none() && self.pending.is_none() {
            self.start(ui.ctx(), input, core);
        }
        match &self.outcome {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Building decks from your pool…");
                });
            }
            Some(Outcome::Failed) => {
                let text = "The deck builder failed. The next change to your pool tries again.";
                ui.label(RichText::new(text).color(theme::ERROR));
            }
            Some(Outcome::Decks(decks)) if decks.is_empty() => {
                placeholder(ui, "Not enough on-color playables for a 40-card deck.");
            }
            Some(Outcome::Decks(_)) => self.decks(ui, core),
        }
    }

    fn start(&mut self, ctx: &egui::Context, input: Input, core: &Core) {
        let (tx, result) = mpsc::channel();
        let (job, metrics, ctx) = (input.clone(), core.session.metrics().clone(), ctx.clone());
        std::thread::spawn(move || {
            let tiers = (!job.tiers.is_empty()).then_some(&*job.tiers);
            let mut decks = suggest_deck(&job.expanded_pool(), &metrics, &job.event, tiers);
            for deck in &mut decks {
                deck_view::sort_deck(&mut deck.deck_cards);
                deck_view::sort_deck(&mut deck.sideboard_cards);
            }
            let _ = tx.send(decks);
            ctx.request_repaint();
        });
        self.pending = Some(Pending { input, result });
    }

    fn poll(&mut self, input: &Input) {
        if self.input.as_ref() != Some(input) {
            self.outcome = None;
        }
        self.input = Some(input.clone());
        let Some(pending) = &self.pending else { return };
        let outcome = match pending.result.try_recv() {
            Ok(decks) => Outcome::Decks(decks),
            Err(TryRecvError::Disconnected) => Outcome::Failed,
            Err(TryRecvError::Empty) => return,
        };
        if &pending.input == input {
            // The builder puts the deck to start with first.
            if let Outcome::Decks(decks) = &outcome
                && let Some(best) = decks.first()
            {
                self.view = View::of(best, 0);
            }
            self.outcome = Some(outcome);
        }
        self.pending = None;
    }

    fn decks(&mut self, ui: &mut Ui, core: &mut Core) {
        let Some(Outcome::Decks(decks)) = &self.outcome else {
            return;
        };
        let safe = select_safe_deck_index(decks);
        let label = |index: usize| suggestion_label(&decks[index], safe == Some(index));
        let deck = &decks[self.view.selected];
        let mut selected = self.view.selected;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("deck_suggestion")
                .width(360.0)
                .selected_text(label(selected))
                .show_ui(ui, |ui| {
                    for index in 0..decks.len() {
                        ui.selectable_value(&mut selected, index, label(index));
                    }
                });
            if self.section.tabs(ui) {
                self.view.hand.draw(&deck.deck_cards);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.copy.show(ui, &deck.deck_cards, &deck.sideboard_cards);
                if ui.button("Edit in Custom Deck").clicked() {
                    core.act(Action::EditDeck {
                        deck: deck.deck_cards.clone(),
                        sideboard: deck.sideboard_cards.clone(),
                    });
                }
            });
        });
        if !deck.breakdown.is_empty() {
            ui.label(RichText::new(&deck.breakdown).color(theme::text_muted()));
        }

        let view = &mut self.view;
        match self.section {
            Section::Cards => {
                deck_view::sort_by_curve(core, VIEW);
                let titles = [
                    format!("MAIN DECK ({})", deck_view::total(&deck.deck_cards)),
                    format!("SIDEBOARD ({})", deck_view::total(&deck.sideboard_cards)),
                ];
                let titles = titles.map(|t| RichText::new(t).color(theme::text_muted()));
                side_by_side(ui, titles, |ui, side| {
                    Table::new(VIEW)
                        .columns(&COLUMNS)
                        .filter(&view.archetype)
                        .show(ui, &view.rows[side], core);
                });
            }
            Section::Stats => view.stats.show(ui),
            Section::Simulation => {
                let report = &view.report;
                deck_view::simulation(ui, core, &mut view.hand, &deck.deck_cards, |ui| {
                    report.show(ui);
                });
            }
        }
        if selected != self.view.selected {
            self.view = View::of(&decks[selected], selected);
        }
    }
}

/// Python's menu label. The safe deck is the best one with at most two colors.
fn suggestion_label(deck: &DeckSuggestion, safe: bool) -> String {
    let name = match deck.label_prefix.as_str() {
        "Safe Core" if safe => "🛡 Safe Core".to_owned(),
        prefix if safe => format!("🛡 Safe Core {prefix}"),
        prefix => prefix.to_owned(),
    };
    format!(
        "{} {name} [Est: {}] (Power: {:.0})",
        deck.archetype_key, deck.record, deck.rating
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mtga_core::card_logic::copy_deck;

    fn input(dataset: u64) -> Input {
        Input {
            pool: vec![(Arc::new(Card::named("Sample")), 3)],
            event: "TradDraft".into(),
            dataset,
            tiers: Arc::default(),
        }
    }

    fn suggestion(colors: &[&str], prefix: &str) -> DeckSuggestion {
        let colors: Vec<String> = colors.iter().map(|c| (*c).to_owned()).collect();
        DeckSuggestion {
            archetype_key: "BG".into(),
            label_prefix: prefix.into(),
            rating: 81.6,
            record: "4.2 wins".into(),
            deck_cards: vec![Card::named("Mosswood Dreadknight")],
            sideboard_cards: Vec::new(),
            identity_colors: colors.clone(),
            colors,
            breakdown: String::new(),
            stats: None,
        }
    }

    fn waiting(input: Input) -> (mpsc::Sender<Vec<DeckSuggestion>>, DeckPanel) {
        let (tx, result) = mpsc::channel();
        let panel = DeckPanel {
            pending: Some(Pending { input, result }),
            ..DeckPanel::default()
        };
        (tx, panel)
    }

    #[test]
    fn expands_stacked_pool_before_running_the_builder() {
        let cards = input(1).expanded_pool();
        assert_eq!(cards.len(), 3);
        assert!(cards.iter().all(|card| card.count == Some(1)));
    }

    #[test]
    fn stale_worker_result_is_dropped_after_any_input_changes() {
        let grades = [("Sample".to_owned(), "A".to_owned())].into();
        let tiers = Arc::new(TierData::from([("TIER0".to_owned(), grades)]));
        let mut picked = input(1);
        picked.pool[0].1 += 1;
        let event = "PremierDraft".to_owned();
        let changed = [
            input(2),
            picked,
            Input { tiers, ..input(1) },
            Input { event, ..input(1) },
        ];
        for now in changed {
            let (tx, mut panel) = waiting(input(1));
            tx.send(vec![suggestion(&["B"], "Consistent")]).unwrap();
            panel.poll(&now);
            assert!(panel.outcome.is_none());
            assert!(panel.pending.is_none());
        }
    }

    #[test]
    fn shown_decks_go_away_with_their_inputs() {
        let (tx, mut panel) = waiting(input(1));
        tx.send(vec![suggestion(&["B"], "Consistent")]).unwrap();
        // An equal pool from a new analysis is the same input.
        panel.poll(&input(1));
        panel.poll(&input(1));
        assert!(matches!(&panel.outcome, Some(Outcome::Decks(decks)) if decks.len() == 1));
        assert_eq!(panel.view.rows[0].len(), 1);
        panel.poll(&input(2));
        assert!(panel.outcome.is_none());
    }

    /// tests/test_suggest_deck.py `test_handle_builder_error`.
    #[test]
    fn a_crashed_builder_is_reported_not_restarted() {
        let (tx, mut panel) = waiting(input(1));
        drop(tx);
        panel.poll(&input(1));
        assert!(matches!(panel.outcome, Some(Outcome::Failed)));
    }

    /// tests/test_suggest_deck.py `test_render_deck_uses_wubrg_archetype_key`.
    #[test]
    fn archetype_keys_are_in_wubrg_order() {
        for (colors, key) in [
            (&["U", "W"][..], "WU"),
            (&["B", "U"], "UB"),
            (&["G", "R", "W"], "WRG"),
            (&[], ALL_DECKS),
        ] {
            assert_eq!(View::of(&suggestion(colors, ""), 0).archetype, key);
        }
    }

    #[test]
    fn labels_mark_the_safe_deck() {
        let label = |prefix, safe| suggestion_label(&suggestion(&["B"], prefix), safe);
        assert_eq!(
            label("Safe Core", true),
            "BG 🛡 Safe Core [Est: 4.2 wins] (Power: 82)"
        );
        assert_eq!(
            label("Splash R", true),
            "BG 🛡 Safe Core Splash R [Est: 4.2 wins] (Power: 82)"
        );
        assert_eq!(
            label("Splash R", false),
            "BG Splash R [Est: 4.2 wins] (Power: 82)"
        );
    }

    fn card(name: &str, count: i64) -> Card {
        let mut card = Card::named(name);
        card.count = Some(count);
        card
    }

    #[test]
    fn arena_export_keeps_stacked_cards_and_basic_lands_in_deck_order() {
        let deck = vec![
            card("Grizzly Bears", 2),
            card("Island", 9),
            card("Swamp", 8),
        ];

        assert_eq!(
            copy_deck(&deck, &[]),
            "Deck\n2 Grizzly Bears\n9 Island\n8 Swamp\n"
        );
    }

    #[test]
    fn arena_export_includes_a_nonempty_sideboard_after_a_blank_line() {
        let deck = vec![card("Opt", 1)];
        let sideboard = vec![card("Negate", 2), card("Island", 1)];

        assert_eq!(
            copy_deck(&deck, &sideboard),
            "Deck\n1 Opt\n\nSideboard\n2 Negate\n1 Island\n"
        );
    }

    #[test]
    fn arena_export_matches_python_defaults_and_empty_edge_cases() {
        let zero = Card {
            count: Some(0),
            ..Card::default()
        };

        assert_eq!(copy_deck(&[zero], &[]), "Deck\n0 Unknown\n");
        assert_eq!(copy_deck(&[], &[]), "Deck\n");
    }
}
