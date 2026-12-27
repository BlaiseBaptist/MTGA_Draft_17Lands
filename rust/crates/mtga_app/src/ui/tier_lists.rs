//! The Tier Lists tab.

use eframe::egui::Ui;

use super::core::Core;
use super::widgets::placeholder;

#[derive(Default)]
pub(super) struct TierListsPanel {}

impl TierListsPanel {
    pub fn show(&mut self, ui: &mut Ui, _core: &mut Core) {
        placeholder(ui, "Not built yet.");
    }
}
