//! Sealed Studio, in its own window.

use super::core::Core;

#[derive(Default)]
pub(super) struct SealedStudio {}

impl SealedStudio {
    /// Open the studio on this pool.
    pub fn open(&mut self, _pool: Vec<mtga_core::card::Card>, _core: &mut Core) {}

    /// Open the practice dialog.
    pub fn practice(&mut self, _import: bool) {}

    pub fn dataset_changed(&mut self) {}

    /// Called every frame, open or not.
    pub fn show(&mut self, _ctx: &eframe::egui::Context, _core: &mut Core) {}
}
