//! Mini Mode: the compact view to keep beside Arena.
//!
//! It is the main window with another layout, not a second one. Sway or macOS
//! owns placement and stacking; started with `--overlay` the window has its
//! own Wayland app ID for a floating rule.

use eframe::egui::{Align, Layout, RichText, ScrollArea, Ui};

use super::MtgaApp;
use super::card_table::{Table, TableRow};
use super::core::Action;
use super::top_bar::filter_selector;
use super::widgets::placeholder;
use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayTab {
    #[default]
    Pack,
    Advisor,
    Stats,
    Pool,
}

impl MtgaApp {
    pub(super) fn overlay(&mut self, ui: &mut Ui) {
        let (color, status) = self.status_text();
        ui.horizontal(|ui| {
            ui.label(RichText::new(status).strong().color(color));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let expand = ui.button("Expand").on_hover_text("Back to the full window");
                if expand.clicked() {
                    self.core.act(Action::MiniMode(false));
                }
                ui.menu_button("⚙", |ui| {
                    filter_selector(ui, &mut self.core);
                    if ui.button("Preferences…").clicked() {
                        self.core.act(Action::OpenSettings);
                    }
                });
            });
        });
        let dataset = self
            .core
            .current_file()
            .map_or_else(|| "No dataset".to_owned(), |file| file.label());
        let info = format!("{dataset} | {}", self.core.analysis.filter);
        ui.label(RichText::new(info).small().color(theme::text_muted()));

        let advisor = self.core.config.settings.advisor_enabled;
        ui.horizontal(|ui| {
            for (tab, title) in [
                (OverlayTab::Pack, "Pack"),
                (OverlayTab::Advisor, "Advisor"),
                (OverlayTab::Stats, "Stats"),
                (OverlayTab::Pool, "Pool"),
            ] {
                if tab != OverlayTab::Advisor || advisor {
                    ui.selectable_value(&mut self.ui.overlay_tab, tab, title);
                }
            }
        });
        ui.separator();
        let scroll = ScrollArea::vertical().auto_shrink([false, false]);
        match self.ui.overlay_tab {
            OverlayTab::Advisor if advisor => {
                scroll.show(ui, |ui| self.advisor(ui, 5));
            }
            OverlayTab::Pack | OverlayTab::Advisor => self.overlay_pack(ui),
            OverlayTab::Stats => {
                scroll.show(ui, |ui| self.stats(ui));
            }
            OverlayTab::Pool => {
                let pool = &self.core.analysis.pool;
                let rows: Vec<TableRow> = pool.iter().map(TableRow::from).collect();
                if rows.is_empty() {
                    placeholder(ui, "Nothing picked yet.");
                } else {
                    Table::new("overlay_pool_table").show(ui, &rows, &mut self.core);
                }
            }
        }
    }

    fn overlay_pack(&mut self, ui: &mut Ui) {
        let (pack, missing) = (
            self.core.analysis.rows.len(),
            self.core.analysis.missing.len(),
        );
        if missing == 0 {
            self.pack(ui, "overlay_table");
            return;
        }
        // Share the height by card count, but keep both parts usable.
        let share = (pack as f32 / (pack + missing) as f32).clamp(0.3, 0.7);
        let size = [ui.available_width(), ui.available_height() * share].into();
        ui.allocate_ui(size, |ui| self.pack(ui, "overlay_table"));
        self.seen_cards(ui, "missing_table");
    }
}
