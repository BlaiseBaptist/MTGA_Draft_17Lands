//! Read-only deck suggestions. Each worker is bound to the pool and the
//! dataset generation that launched it; stale results never reach the tab.

use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

use eframe::egui::{self, RichText, Ui};
use mtga_core::advisor::deck_builder::{DeckSuggestion, suggest_deck};
use mtga_core::card::Card;
use mtga_core::card_logic::copy_deck;

use super::core::Core;
use crate::theme;

#[derive(PartialEq)]
struct Input {
    pool: Vec<(Arc<Card>, usize)>,
    event: String,
    dataset: u64,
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
}

struct Pending {
    input: Input,
    result: Receiver<Vec<DeckSuggestion>>,
}

#[derive(Default)]
pub(super) struct DeckPanel {
    input: Option<Input>,
    suggestions: Option<Vec<DeckSuggestion>>,
    pending: Option<Pending>,
    selected: usize,
    dataset: u64,
}

impl DeckPanel {
    pub(super) fn dataset_changed(&mut self) {
        self.dataset = self.dataset.wrapping_add(1);
        self.suggestions = None;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, core: &mut Core) {
        let pool = &core.analysis.pool;
        let metrics = core.session.has_data().then(|| core.session.metrics());
        let event = core.snapshot.event.as_str();
        let input = Input {
            pool: pool
                .iter()
                .map(|entry| (Arc::clone(&entry.card), entry.count))
                .collect(),
            event: event.to_owned(),
            dataset: self.dataset,
        };
        self.poll(&input);

        let playable: usize = pool
            .iter()
            .filter(|entry| !entry.card.types.iter().any(|t| t == "Land"))
            .map(|entry| entry.count)
            .sum();
        let Some(metrics) = metrics.filter(|_| playable >= 15) else {
            ui.label("Deck suggestions need a loaded dataset and at least 15 nonland cards.");
            return;
        };

        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.pending.is_none(), egui::Button::new("Suggest decks"))
                .clicked()
            {
                let cards = input.expanded_pool();
                let event = input.event.clone();
                let metrics = metrics.clone();
                let ctx = ui.ctx().clone();
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(suggest_deck(&cards, &metrics, &event, None));
                    ctx.request_repaint();
                });
                self.pending = Some(Pending { input, result: rx });
            }
            if self.pending.is_some() {
                ui.spinner();
                ui.label("Calculating deck options…");
            }
        });
        let Some(suggestions) = &self.suggestions else {
            return;
        };
        if suggestions.is_empty() {
            ui.label("No deck could be built from the current pool.");
            return;
        }

        self.selected = self.selected.min(suggestions.len() - 1);
        egui::ComboBox::from_id_salt("deck_suggestion")
            .selected_text(suggestion_label(&suggestions[self.selected]))
            .show_ui(ui, |ui| {
                for (index, suggestion) in suggestions.iter().enumerate() {
                    ui.selectable_value(&mut self.selected, index, suggestion_label(suggestion));
                }
            });
        let suggestion = &suggestions[self.selected];
        if ui.button("Copy to Arena").clicked() {
            ui.ctx().copy_text(copy_deck(
                &suggestion.deck_cards,
                &suggestion.sideboard_cards,
            ));
        }
        egui::ScrollArea::vertical()
            .id_salt("deck_suggestion_cards")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(RichText::new(&suggestion.breakdown).color(theme::text_muted()));
                for card in &suggestion.deck_cards {
                    ui.horizontal(|ui| {
                        ui.monospace(format!("{:>2}", card.count_or_one()));
                        ui.label(card.name_or_empty());
                        ui.label(RichText::new(&card.mana_cost).color(theme::text_muted()));
                    });
                }
            });
    }

    fn poll(&mut self, input: &Input) {
        if self.input.as_ref() != Some(input) {
            self.input = Some(Input {
                pool: input.pool.clone(),
                event: input.event.clone(),
                dataset: input.dataset,
            });
            self.suggestions = None;
            self.selected = 0;
        }
        if let Some(pending) = &self.pending {
            match pending.result.try_recv() {
                Ok(result) => {
                    if &pending.input == input {
                        self.suggestions = Some(result);
                        self.selected = 0;
                    }
                    self.pending = None;
                }
                Err(TryRecvError::Disconnected) => self.pending = None,
                Err(TryRecvError::Empty) => {}
            }
        }
    }
}

fn suggestion_label(deck: &DeckSuggestion) -> String {
    format!(
        "{} {} — {:.1} ({})",
        deck.archetype_key, deck.label_prefix, deck.rating, deck.record
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(dataset: u64) -> Input {
        Input {
            pool: vec![(Arc::new(Card::named("Sample")), 3)],
            event: "TradDraft".into(),
            dataset,
        }
    }

    #[test]
    fn expands_stacked_pool_before_running_the_builder() {
        let cards = input(1).expanded_pool();
        assert_eq!(cards.len(), 3);
        assert!(cards.iter().all(|card| card.count == Some(1)));
    }

    #[test]
    fn stale_worker_result_is_dropped_after_dataset_changes() {
        let (tx, result) = mpsc::channel();
        let mut panel = DeckPanel {
            pending: Some(Pending {
                input: input(1),
                result,
            }),
            ..DeckPanel::default()
        };
        tx.send(Vec::new()).unwrap();
        panel.poll(&input(2));
        assert!(panel.suggestions.is_none());
        assert!(panel.pending.is_none());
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
