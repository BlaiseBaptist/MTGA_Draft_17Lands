//! Right sidebar: advisor verdict, open lanes, pool summary.

use eframe::egui::{self, RichText, Ui};
use mtga_core::advisor::schema::Recommendation;

use super::MtgaApp;
use super::charts;
use super::core::Action;
use super::widgets::{card_preview, mana_cost, placeholder, section_title};
use crate::theme;

/// The advisor's reasons in one text, as in Python's panel.
fn reasons(rec: &Recommendation) -> String {
    let mut parts = Vec::new();
    if rec.is_elite {
        parts.push(format!("ELITE PICK ({:+}σ)", rec.z_score));
    }
    parts.extend(rec.reasoning.iter().cloned());
    if parts.is_empty() {
        parts.push("Tactically superior for your pool".to_owned());
    }
    parts.join(" | ")
}

impl MtgaApp {
    pub(super) fn sidebar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            section_title(ui, "DRAFT ASSISTANT");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("⏵").on_hover_text("Hide sidebar").clicked() {
                    self.core.act(Action::ToggleSidebar);
                }
            });
        });
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.core.config.settings.advisor_enabled {
                    self.advisor(ui, 3);
                    ui.add_space(10.0);
                }
                self.stats(ui);
            });
    }

    /// The selected card, then the advisor's other top picks.
    pub(super) fn advisor(&mut self, ui: &mut Ui, limit: usize) {
        let Some(selected) = self.selected_row().cloned() else {
            placeholder(ui, "Recommendations appear once a pack is on screen.");
            return;
        };
        let mut shown = vec![selected];
        for row in &self.core.analysis.rows {
            if shown.len() < limit && row.card.name != shown[0].card.name {
                shown.push(row.clone());
            }
        }
        for (index, row) in shown.iter().enumerate() {
            let Some(rec) = &row.rec else { continue };
            let color = theme::score_color(rec.contextual_score);
            let size = if index == 0 { 17.0 } else { 13.0 };
            let title = ui
                .horizontal_wrapped(|ui| {
                    let star = if rec.is_elite { "★ " } else { "" };
                    let score = format!("{star}{:.0}", rec.contextual_score);
                    ui.label(RichText::new(score).size(size).strong().color(color));
                    ui.selectable_label(
                        false,
                        RichText::new(row.card.name_or_empty())
                            .size(size)
                            .strong()
                            .color(theme::rarity_color(&row.card.rarity)),
                    )
                })
                .inner;
            if title.clicked() {
                self.ui.selected = row.card.name.clone();
            }
            title.on_hover_ui_at_pointer(|ui| {
                card_preview(ui, &mut self.core.images, &row.card);
            });
            if index == 0 {
                ui.horizontal(|ui| {
                    mana_cost(ui, &row.card.mana_cost);
                    let types = row.card.types.join(" ");
                    ui.label(RichText::new(types).color(theme::text_muted()));
                });
            }
            ui.label(reasons(rec));
            if !rec.tags.is_empty() {
                let tags: Vec<String> = rec.tags.iter().map(|t| theme::tag_label(t)).collect();
                let text = RichText::new(tags.join(", ")).small();
                ui.label(text.color(theme::text_muted()));
            }
            ui.add_space(6.0);
        }
    }

    pub(super) fn stats(&mut self, ui: &mut Ui) {
        let analysis = &self.core.analysis;
        section_title(ui, "OPEN LANES");
        charts::signals(ui, &analysis.signals);
        ui.add_space(10.0);

        let taken = analysis.taken.len();
        section_title(ui, &format!("POOL ({taken} cards)"));
        if taken == 0 {
            placeholder(ui, "Nothing picked yet.");
            return;
        }
        let lane = if analysis.main_colors.is_empty() {
            "undecided".to_string()
        } else {
            analysis.main_colors.join("")
        };
        ui.label(format!("Lane: {lane}  ({})", analysis.main_archetype));
        let m = &analysis.pool_metrics;
        ui.label(format!(
            "Early plays {}/7   Removal {}/3   Fixing {}   Creatures {}",
            m.early_plays, m.hard_removal_count, m.fixing_count, m.creature_count
        ));
        ui.add_space(10.0);
        section_title(ui, "MANA CURVE");
        charts::curve(ui, &analysis.curve);
        ui.add_space(10.0);
        section_title(ui, "POOL BALANCE");
        charts::types(ui, &analysis.type_counts);
    }
}
