//! The Datasets tab.

use eframe::egui::Ui;

use super::core::Core;
use super::widgets::placeholder;

#[derive(Default)]
pub(super) struct DatasetsPanel {}

impl DatasetsPanel {
    /// Prefill the download form for an event without a dataset.
    pub fn propose(&mut self, _set: &str, _event: &str) {}

    /// `syncing` and `status` describe the background sync.
    pub fn show(&mut self, ui: &mut Ui, _core: &mut Core, _syncing: bool, _status: &str) {
        placeholder(ui, "Not built yet.");
    }
}
