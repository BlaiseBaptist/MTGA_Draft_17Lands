//! The Card Pool tab: the picked cards as a table or as stacks by mana value
//! (Python's `windows/taken_cards.py`).
//!
//! Unlike Python, Battles count as "Other"; there they match no checkbox and
//! never show.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, ComboBox, Label, RichText, Sense, Ui, vec2};
use mtga_core::advisor::deck_scorer::identify_top_pairs;
use mtga_core::card::Card;
use mtga_core::card_logic::{SetMetricsSource, copy_deck, filter_options};
use mtga_core::constants::{CARD_COLORS, FILTER_OPTION_AUTO, FILTER_OPTION_FOLLOW};

use super::card_table::{Table, TableRow};
use super::core::Core;
use super::widgets::{card_preview, mana_cost_job, placeholder};
use crate::session::{ALL_DECKS, PoolEntry};
use crate::theme;

const COPIED_FOR: Duration = Duration::from_secs(2);
const PILE_WIDTH: f32 = 230.0;
const PILES: [&str; 8] = ["Lands", "1", "2", "3", "4", "5", "6+", "Unknown"];

/// The type checkboxes.
#[derive(Debug, Clone, Copy)]
struct Types {
    creatures: bool,
    lands: bool,
    spells: bool,
    other: bool,
}

impl Default for Types {
    fn default() -> Self {
        Self {
            creatures: true,
            lands: true,
            spells: true,
            other: true,
        }
    }
}

impl Types {
    fn shows(self, card: &Card) -> bool {
        if card.types.is_empty() {
            return self.other;
        }
        card.types.iter().any(|t| match t.as_str() {
            "Creature" => self.creatures,
            "Land" => self.lands,
            "Instant" | "Sorcery" => self.spells,
            "Artifact" | "Enchantment" | "Planeswalker" | "Battle" => self.other,
            _ => false,
        })
    }
}

#[derive(Default)]
pub(super) struct PoolPanel {
    visual: bool,
    types: Types,
    /// This tab's own colors; `None` follows the deck filter. Not saved: it is
    /// a quick look, not a preference.
    colors: Option<String>,
    copied: Option<Instant>,
}

impl PoolPanel {
    pub fn show(&mut self, ui: &mut Ui, core: &mut Core) {
        let filters = core.session.filters(&core.config.settings.filter_format);
        // A new dataset may not have the chosen pair.
        if let Some(key) = &self.colors
            && !filters.values().any(|k| k == key)
        {
            self.colors = None;
        }
        let active = match &self.colors {
            None => core.analysis.filter.clone(),
            Some(key) => filter_options(
                &core.analysis.taken,
                key,
                core.session.metrics(),
                |deck: &[Card], metrics: &dyn SetMetricsSource| {
                    identify_top_pairs(deck, Some(metrics), None)
                },
            )
            .into_iter()
            .next()
            .unwrap_or_else(|| ALL_DECKS.to_owned()),
        };
        let shown: Vec<PoolEntry> = core
            .analysis
            .pool
            .iter()
            .filter(|entry| self.types.shows(&entry.card))
            .cloned()
            .collect();

        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.types.creatures, "Creatures");
            ui.checkbox(&mut self.types.lands, "Lands");
            ui.checkbox(&mut self.types.spells, "Spells");
            ui.checkbox(&mut self.types.other, "Other");
            ui.separator();
            self.color_picker(ui, core, &filters, &active);
            ui.separator();
            let toggle = if self.visual {
                "Switch to list view"
            } else {
                "Switch to visual view"
            };
            if ui.button(toggle).clicked() {
                self.visual = !self.visual;
            }
            let copied = self.copied.is_some_and(|at| at.elapsed() < COPIED_FOR);
            let label = if copied { "Copied ✔" } else { "Copy pool" };
            if ui.button(label).clicked() {
                ui.ctx().copy_text(export(&shown));
                self.copied = Some(Instant::now());
                ui.ctx().request_repaint_after(COPIED_FOR);
            }
            let count: usize = shown.iter().map(|entry| entry.count).sum();
            ui.label(RichText::new(format!("{count} cards")).color(theme::text_muted()));
        });
        ui.add_space(4.0);

        if core.analysis.pool.is_empty() {
            placeholder(ui, "No cards picked yet.");
        } else if self.visual {
            piles(ui, &shown, core);
        } else {
            let rows: Vec<TableRow> = shown.iter().map(TableRow::from).collect();
            Table::new("taken_table")
                .filter(&active)
                .show(ui, &rows, core);
        }
    }

    fn color_picker(
        &mut self,
        ui: &mut Ui,
        core: &Core,
        filters: &indexmap::IndexMap<String, String>,
        active: &str,
    ) {
        let label_of = |key: &str| {
            filters
                .iter()
                .find(|(_, k)| *k == key)
                .map_or_else(|| key.to_owned(), |(label, _)| label.clone())
        };
        ui.label("Colors");
        let selected = self
            .colors
            .as_deref()
            .map_or_else(|| FILTER_OPTION_FOLLOW.to_owned(), label_of);
        ComboBox::from_id_salt("pool_colors")
            .selected_text(selected)
            .width(150.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.colors, None, FILTER_OPTION_FOLLOW);
                for (label, key) in filters {
                    ui.selectable_value(&mut self.colors, Some(key.clone()), label);
                }
            });
        // With an override the menu already names the colors.
        if self.colors.is_none() && !core.analysis.taken.is_empty() {
            let auto = core.config.settings.deck_filter == FILTER_OPTION_AUTO;
            let status = follow_status(auto, active, &label_of(active));
            ui.label(RichText::new(status).color(theme::text_muted()));
        }
    }
}

/// What the followed deck filter resolved to.
fn follow_status(auto: bool, active: &str, label: &str) -> String {
    if auto && active == ALL_DECKS {
        "(Auto: detecting…)".into()
    } else {
        let source = if auto { "Auto" } else { "Deck filter" };
        format!("({source}: {label})")
    }
}

/// The shown cards in Arena's import format.
fn export(entries: &[PoolEntry]) -> String {
    let cards: Vec<Card> = entries
        .iter()
        .map(|entry| Card {
            count: Some(entry.count as i64),
            ..Card::clone(&entry.card)
        })
        .collect();
    copy_deck(&cards, &[])
}

fn pile_of(card: &Card) -> &'static str {
    if card.types.iter().any(|t| t == "Land") {
        return "Lands";
    }
    let cmc = card.cmc as i64;
    // Recovered cards with no data at all.
    if cmc == 0 && card.types.is_empty() {
        return "Unknown";
    }
    PILES[cmc.clamp(1, 6) as usize]
}

/// The non-empty stacks, each ordered by color then name.
fn stacks(entries: &[PoolEntry]) -> Vec<(&'static str, Vec<&PoolEntry>)> {
    PILES
        .iter()
        .filter_map(|title| {
            let mut cards: Vec<&PoolEntry> = entries
                .iter()
                .filter(|entry| pile_of(&entry.card) == *title)
                .collect();
            cards.sort_by(|a, b| {
                (&a.card.colors, a.card.name_or_empty())
                    .cmp(&(&b.card.colors, b.card.name_or_empty()))
            });
            (!cards.is_empty()).then_some((*title, cards))
        })
        .collect()
}

fn piles(ui: &mut Ui, entries: &[PoolEntry], core: &mut Core) {
    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            for (title, cards) in stacks(entries) {
                ui.vertical(|ui| {
                    ui.set_width(PILE_WIDTH);
                    let count: usize = cards.iter().map(|entry| entry.count).sum();
                    let heading = match title {
                        "Lands" | "Unknown" => format!("{title} ({count})"),
                        cmc => format!("CMC {cmc} ({count})"),
                    };
                    ui.vertical_centered(|ui| ui.strong(heading));
                    for entry in cards {
                        pile_card(ui, entry, core);
                    }
                });
            }
        });
    });
}

/// One card of a stack: a color strip, the name and the cost.
fn pile_card(ui: &mut Ui, entry: &PoolEntry, core: &mut Core) {
    let card: &Arc<Card> = &entry.card;
    let frame = egui::Frame::new()
        .fill(theme::bg_input())
        .corner_radius(3)
        .inner_margin(egui::Margin {
            left: 12,
            right: 4,
            top: 3,
            bottom: 3,
        });
    let inner = frame.show(ui, |ui| {
        ui.set_width(PILE_WIDTH - 16.0);
        ui.horizontal(|ui| {
            let mut name = card.name_or_empty().to_owned();
            if entry.count > 1 {
                name = format!("{}x {name}", entry.count);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(Label::new(mana_cost_job(&card.mana_cost, 9.0)).selectable(false));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(Label::new(name).truncate().selectable(false));
                });
            });
        });
    });

    let rect = inner.response.rect;
    let colors: Vec<&str> = CARD_COLORS
        .iter()
        .copied()
        .filter(|color| card.mana_cost.contains(color))
        .collect();
    let colors = if colors.is_empty() { vec!["C"] } else { colors };
    let height = rect.height() / colors.len() as f32;
    for (i, color) in colors.iter().enumerate() {
        let top = rect.left_top() + vec2(0.0, height * i as f32);
        ui.painter().rect_filled(
            egui::Rect::from_min_size(top, vec2(6.0, height)),
            0.0,
            theme::mana_colors(color).0,
        );
    }

    let line = inner.response.interact(Sense::click());
    line.context_menu(|ui| core.card_menu(ui, card));
    if !line.context_menu_opened() && core.config.features.images_enabled {
        line.on_hover_ui_at_pointer(|ui| card_preview(ui, &mut core.images, card));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, types: &[&str], cmc: f64) -> Card {
        Card {
            types: types.iter().map(|t| (*t).to_owned()).collect(),
            cmc,
            ..Card::named(name)
        }
    }

    fn entry(card: Card, count: usize) -> PoolEntry {
        PoolEntry {
            card: Arc::new(card),
            count,
        }
    }

    // test_filter_lands_removal, _spells_category, _other_category
    #[test]
    fn each_checkbox_hides_its_types() {
        let pool = [
            card("Plains", &["Land"], 0.0),
            card("Aven", &["Creature"], 2.0),
            card("Shock", &["Instant"], 1.0),
            card("Sol Ring", &["Artifact"], 1.0),
            card("Mystery", &[], 0.0),
            card("Golem", &["Artifact", "Creature"], 3.0),
        ];
        let shown = |types: Types| -> Vec<String> {
            pool.iter()
                .filter(|c| types.shows(c))
                .map(|c| c.name_or_empty().to_owned())
                .collect()
        };
        let all = Types::default();
        assert_eq!(shown(all).len(), 6);
        let without = |change: fn(&mut Types)| {
            let mut types = Types::default();
            change(&mut types);
            shown(types)
        };
        assert!(!without(|t| t.lands = false).contains(&"Plains".into()));
        assert!(!without(|t| t.spells = false).contains(&"Shock".into()));
        let other = without(|t| t.other = false);
        assert_eq!(other, ["Plains", "Aven", "Shock", "Golem"]);
        assert!(without(|t| t.creatures = false).contains(&"Golem".into()));
    }

    // test_render_visual_view
    #[test]
    fn cards_stack_by_mana_value() {
        let mut entries: Vec<PoolEntry> = (1..=7)
            .map(|cmc| entry(card(&format!("C{cmc}"), &["Creature"], f64::from(cmc)), 1))
            .collect();
        entries.push(entry(card("Gate", &["Land"], 0.0), 1));
        entries.push(entry(card("Mystery", &[], 0.0), 1));
        entries.push(entry(card("Ornithopter", &["Creature"], 0.0), 1));
        let stacks = stacks(&entries);
        let titles: Vec<&str> = stacks.iter().map(|(title, _)| *title).collect();
        assert_eq!(titles, PILES);
        let names = |title: &str| -> Vec<&str> {
            let (_, cards) = stacks.iter().find(|(t, _)| *t == title).unwrap();
            cards.iter().map(|e| e.card.name_or_empty()).collect()
        };
        assert_eq!(names("1"), ["C1", "Ornithopter"]);
        assert_eq!(names("6+"), ["C6", "C7"]);
    }

    #[test]
    fn the_copy_lists_every_copy_once() {
        let entries = [entry(card("Plains", &["Land"], 0.0), 2)];
        assert_eq!(export(&entries), "Deck\n2 Plains\n");
    }

    // test_color_filter_follow_auto_status
    #[test]
    fn the_status_names_what_is_followed() {
        assert_eq!(follow_status(true, ALL_DECKS, "x"), "(Auto: detecting…)");
        assert_eq!(follow_status(true, "UB", "Dimir"), "(Auto: Dimir)");
        assert_eq!(follow_status(false, "RG", "Gruul"), "(Deck filter: Gruul)");
    }
}
