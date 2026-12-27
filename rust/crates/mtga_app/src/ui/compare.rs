//! The Comparisons tab: cards side by side, added by name or from other views
//! (Python's `windows/compare.py`).

use std::sync::Arc;

use eframe::egui::{self, RichText, TextEdit, Ui};
use mtga_core::card::Card;
use mtga_core::dataset::Dataset;

use super::card_table::{Table, TableRow};
use super::core::Core;
use super::widgets::placeholder;
use crate::theme;

const SUGGESTIONS: usize = 8;

#[derive(Default)]
pub(super) struct ComparePanel {
    cards: Vec<Arc<Card>>,
    text: String,
    selected: Option<String>,
    /// The cards still carry the previous dataset's numbers.
    stale: bool,
}

impl ComparePanel {
    pub fn add(&mut self, card: Arc<Card>) {
        if !self.cards.iter().any(|c| c.name == card.name) {
            self.cards.push(card);
        }
    }

    pub fn dataset_changed(&mut self) {
        self.stale = true;
    }

    pub fn show(&mut self, ui: &mut Ui, core: &mut Core) {
        if std::mem::take(&mut self.stale) {
            refresh(&mut self.cards, core.session.dataset());
        }

        let mut add = None;
        ui.horizontal(|ui| {
            let entry = ui.add(
                TextEdit::singleline(&mut self.text)
                    .hint_text("Add a card by name")
                    .desired_width(260.0),
            );
            let entered = entry.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if entered || ui.button("Add").clicked() {
                add = find(core.session.dataset(), &self.text);
                if entered {
                    entry.request_focus();
                }
            }
            let selected = self
                .selected
                .as_deref()
                .filter(|name| self.cards.iter().any(|c| c.name_or_empty() == *name));
            if ui
                .add_enabled(selected.is_some(), egui::Button::new("Remove"))
                .clicked()
            {
                let selected = selected.map(str::to_owned);
                self.cards.retain(|c| c.name != selected);
            }
            if ui
                .add_enabled(!self.cards.is_empty(), egui::Button::new("Clear"))
                .clicked()
            {
                self.cards.clear();
            }
        });
        let names = suggestions(core.session.dataset(), &self.text);
        if !names.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for name in names {
                    if ui.small_button(&name).clicked() {
                        add = find(core.session.dataset(), &name);
                    }
                }
            });
        } else if !self.text.trim().is_empty() {
            let note = "No card of that name in this dataset.";
            ui.label(RichText::new(note).color(theme::text_muted()));
        }
        if let Some(card) = add {
            self.add(card);
            self.text.clear();
        }
        ui.add_space(4.0);

        if self.cards.is_empty() {
            placeholder(
                ui,
                "Add cards by name, or right click a card and choose Compare.",
            );
            return;
        }
        let rows: Vec<TableRow> = self.cards.iter().cloned().map(TableRow::new).collect();
        let mut remove = None;
        let mut menu = |ui: &mut Ui, index: usize| {
            if ui.button("Remove from comparison").clicked() {
                remove = Some(index);
                ui.close();
            }
        };
        let response = Table::new("compare_table")
            .selected(self.selected.as_deref())
            .menu(&mut menu)
            .show(ui, &rows, core);
        if let Some(index) = response.clicked {
            self.selected = self.cards[index].name.clone();
        }
        if let Some(index) = remove {
            self.cards.remove(index);
        }
    }
}

/// The dataset's card of exactly this name, ignoring case.
fn find(dataset: &Dataset, name: &str) -> Option<Arc<Card>> {
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return None;
    }
    dataset
        .get_card_ratings()
        .values()
        .find(|card| card.name_or_empty().to_lowercase() == name)
        .cloned()
}

/// Names containing the typed text, those starting with it first.
fn suggestions(dataset: &Dataset, text: &str) -> Vec<String> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return Vec::new();
    }
    let mut names: Vec<(bool, &str)> = dataset
        .get_card_ratings()
        .values()
        .filter_map(|card| {
            let name = card.name_or_empty();
            let lower = name.to_lowercase();
            lower
                .contains(&text)
                .then(|| (!lower.starts_with(&text), name))
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .take(SUGGESTIONS)
        .map(|(_, name)| name.to_owned())
        .collect()
}

/// Take each card's numbers from the current dataset. A card it does not know
/// stays listed without numbers rather than with another format's.
fn refresh(cards: &mut [Arc<Card>], dataset: &Dataset) {
    for card in cards {
        *card = find(dataset, card.name_or_empty()).unwrap_or_else(|| {
            let mut blank = Card::clone(card);
            blank.deck_colors.clear();
            Arc::new(blank)
        });
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use mtga_core::paths::Paths;
    use serde_json::json;

    use super::*;
    use crate::session::Session;

    /// A session over a dataset holding these cards at this win rate.
    fn session(names: &[&str], gihwr: f64) -> Session {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path(), dir.path());
        // A dataset needs ten cards to load.
        let fillers: Vec<String> = (0..10).map(|i| format!("Filler {i}")).collect();
        let cards: serde_json::Map<String, serde_json::Value> = names
            .iter()
            .copied()
            .chain(fillers.iter().map(String::as_str))
            .enumerate()
            .map(|(i, name)| {
                let card = json!({"name": name, "cmc": 1, "mana_cost": "{R}",
                    "types": ["Instant"], "colors": ["R"], "rarity": "common", "image": [],
                    "deck_colors": {"All Decks": {"gihwr": gihwr}}});
                (i.to_string(), card)
            })
            .collect();
        let file = dir.path().join("TST_PremierDraft_All_Data.json");
        let data = json!({
            "meta": {"version": 3, "start_date": "2026-01-01", "end_date": "2026-02-01"},
            "color_ratings": {},
            "card_ratings": cards,
        });
        fs::write(&file, data.to_string()).unwrap();
        Session::load(&file, &paths, None).unwrap()
    }

    fn gihwr(card: &Card) -> Option<f64> {
        card.deck_colors.get("All Decks").and_then(|s| s.gihwr)
    }

    // test_search_case_insensitivity, test_not_found_handling
    #[test]
    fn cards_are_found_by_name_ignoring_case() {
        let session = session(&["Lightning Bolt", "Counterspell", "Boltwave"], 55.0);
        let data = session.dataset();
        assert!(find(data, " lightning bolt ").is_some());
        assert!(find(data, "bolt").is_none());
        assert!(find(data, "Black Lotus").is_none());
        assert_eq!(suggestions(data, "bolt"), ["Boltwave", "Lightning Bolt"]);
        assert!(suggestions(data, "  ").is_empty());
    }

    // test_duplicate_prevention
    #[test]
    fn a_card_is_listed_once_and_follows_the_dataset() {
        let first = session(&["Counterspell", "Shock"], 55.0);
        let mut panel = ComparePanel::default();
        for name in ["Counterspell", "counterspell", "Shock"] {
            panel.add(find(first.dataset(), name).unwrap());
        }
        assert_eq!(panel.cards.len(), 2);

        let second = session(&["Counterspell"], 61.0);
        refresh(&mut panel.cards, second.dataset());
        assert_eq!(gihwr(&panel.cards[0]), Some(61.0));
        assert_eq!(panel.cards[1].name_or_empty(), "Shock");
        assert_eq!(gihwr(&panel.cards[1]), None);
    }
}
