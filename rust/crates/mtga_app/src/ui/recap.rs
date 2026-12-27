//! The recap shown when a draft is complete.

use eframe::egui::Ui;

use super::core::Core;
use super::widgets::placeholder;

#[derive(Default)]
pub(super) struct RecapPanel {}

impl RecapPanel {
    pub fn show(&mut self, ui: &mut Ui, _core: &mut Core) {
        placeholder(ui, "Not built yet.");
    }
}
