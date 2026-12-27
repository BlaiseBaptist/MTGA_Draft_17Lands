//! The Custom Deck tab.

use eframe::egui::Ui;

use super::core::Core;
use super::widgets::placeholder;

#[derive(Default)]
pub(super) struct CustomDeckPanel {}

impl CustomDeckPanel {
    /// Start editing this deck.
    pub fn import(
        &mut self,
        _deck: Vec<mtga_core::card::Card>,
        _sideboard: Vec<mtga_core::card::Card>,
    ) {
    }

    /// Statistics changed; the user's deck stays.
    pub fn dataset_changed(&mut self) {}

    pub fn show(&mut self, ui: &mut Ui, _core: &mut Core) {
        placeholder(ui, "Not built yet.");
    }
}
