//! The bottom tabs. Only the visible one is drawn, so hidden tabs cost nothing.

use eframe::egui::{self, Ui};

use super::MtgaApp;
use super::core::Action;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    Datasets,
    #[default]
    CardPool,
    DeckBuilder,
    CustomDeck,
    Comparisons,
    TierLists,
}

impl Tab {
    const ALL: [(Tab, &'static str); 6] = [
        (Tab::Datasets, "Datasets"),
        (Tab::CardPool, "Card Pool"),
        (Tab::DeckBuilder, "Deck Builder"),
        (Tab::CustomDeck, "Custom Deck"),
        (Tab::Comparisons, "Comparisons"),
        (Tab::TierLists, "Tier Lists"),
    ];
}

impl MtgaApp {
    pub(super) fn tabs(&mut self, ui: &mut Ui) {
        // The panel would shrink to a short message and stay that small.
        ui.set_min_height(ui.available_height());
        ui.horizontal(|ui| {
            for (tab, title) in Tab::ALL {
                ui.selectable_value(&mut self.ui.tab, tab, title);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.show_sidebar_button(ui);
                if ui.small_button("⏷ Hide tabs").clicked() {
                    self.ui.tabs_visible = false;
                }
            });
        });
        ui.separator();
        let (panels, core) = (&mut self.panels, &mut self.core);
        match self.ui.tab {
            Tab::Datasets => {
                let syncing = self.syncing.is_some();
                panels.datasets.show(ui, core, syncing, &self.sync_status);
            }
            Tab::CardPool => panels.pool.show(ui, core),
            Tab::DeckBuilder => panels.deck.show(ui, core),
            Tab::CustomDeck => panels.custom.show(ui, core),
            Tab::Comparisons => panels.compare.show(ui, core),
            Tab::TierLists => panels.tiers.show(ui, core),
        }
        // Keeps the panel's height when a tab has little to show.
        ui.take_available_space();
    }

    pub(super) fn tab_strip_collapsed(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.small_button("⏶ Show tabs").clicked() {
                self.ui.tabs_visible = true;
            }
            self.show_sidebar_button(ui);
        });
    }

    fn show_sidebar_button(&mut self, ui: &mut Ui) {
        if !self.ui.sidebar_visible && ui.small_button("⏴ Sidebar").clicked() {
            self.core.act(Action::ToggleSidebar);
        }
    }
}
