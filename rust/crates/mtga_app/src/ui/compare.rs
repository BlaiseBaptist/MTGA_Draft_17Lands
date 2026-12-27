//! The Comparisons tab.

use eframe::egui::Ui;

use super::core::Core;
use super::widgets::placeholder;

#[derive(Default)]
pub(super) struct ComparePanel {}

impl ComparePanel {
    pub fn add(&mut self, _card: std::sync::Arc<mtga_core::card::Card>) {}

    pub fn show(&mut self, ui: &mut Ui, _core: &mut Core) {
        placeholder(ui, "Not built yet.");
    }
}
