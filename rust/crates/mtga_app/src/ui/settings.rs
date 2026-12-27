//! File > Preferences. Every change applies and is saved at once.

use std::path::Path;

use eframe::egui::{self, ComboBox, TextEdit, Ui};
use mtga_core::configuration::Settings;
use mtga_core::constants::{DECK_FILTER_FORMAT_LIST, RESULT_FORMAT_LIST, UI_SIZE_DICT};

use super::core::{Action, Core};
use super::widgets::section_title;
use crate::live::Command;

#[derive(Default)]
pub(super) struct SettingsWindow {
    open: bool,
    /// Paths being typed; applied on Enter or when the field loses focus.
    log: String,
    database: String,
    confirm_reset: bool,
}

fn choice(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    options: impl Iterator<Item = &'static str>,
) {
    ui.label(label);
    ComboBox::from_id_salt(label)
        .selected_text(value.as_str())
        .show_ui(ui, |ui| {
            for option in options {
                ui.selectable_value(value, option.to_owned(), option);
            }
        });
    ui.end_row();
}

/// What the app must do after the settings changed from `old` to `new`.
fn consequences(old: &Settings, new: &Settings) -> Vec<Action> {
    let mut actions = Vec::new();
    if (&old.ui_size, old.always_on_top) != (&new.ui_size, new.always_on_top)
        || old.theme != new.theme
    {
        actions.push(Action::ApplyTheme);
    }
    if old.advisor_enabled != new.advisor_enabled || old.deck_filter != new.deck_filter {
        actions.push(Action::Reanalyze);
    }
    if old.draft_log_enabled != new.draft_log_enabled {
        actions.push(Action::Log(Command::DraftLog(new.draft_log_enabled)));
    }
    if old.arena_log_location != new.arena_log_location && !new.arena_log_location.is_empty() {
        let path = new.arena_log_location.clone().into();
        actions.push(Action::Log(Command::LiveLog(path)));
    }
    if old.database_location != new.database_location {
        actions.push(Action::DatabaseChanged);
    }
    actions
}

impl SettingsWindow {
    pub fn open(&mut self, core: &Core) {
        self.open = true;
        self.confirm_reset = false;
        self.read_paths(&core.config.settings);
    }

    fn read_paths(&mut self, settings: &Settings) {
        self.log.clone_from(&settings.arena_log_location);
        self.database.clone_from(&settings.database_location);
    }

    pub fn show(&mut self, ctx: &egui::Context, core: &mut Core) {
        if !self.open {
            return;
        }
        let mut open = true;
        let mut settings = core.config.settings.clone();
        egui::Window::new("Preferences")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| self.contents(ui, &mut settings));
        self.open &= open;
        if settings != core.config.settings {
            let actions = consequences(&core.config.settings, &settings);
            core.config.settings = settings;
            core.save_config();
            core.actions.extend(actions);
        }
    }

    fn contents(&mut self, ui: &mut Ui, settings: &mut Settings) {
        section_title(ui, "DATA EVALUATION");
        egui::Grid::new("formats").num_columns(2).show(ui, |ui| {
            let results = RESULT_FORMAT_LIST.iter().copied();
            choice(ui, "Win rate format", &mut settings.result_format, results);
            let filters = DECK_FILTER_FORMAT_LIST.iter().copied();
            choice(
                ui,
                "Deck filter format",
                &mut settings.filter_format,
                filters,
            );
            let sizes = UI_SIZE_DICT.iter().map(|(name, _)| *name);
            choice(ui, "UI scale", &mut settings.ui_size, sizes);
        });

        ui.add_space(8.0);
        section_title(ui, "FEATURES");
        for (value, label) in [
            (&mut settings.advisor_enabled, "Show the draft advisor"),
            (
                &mut settings.card_colors_enabled,
                "Highlight rows by mana cost",
            ),
            (
                &mut settings.auto_sync_datasets,
                "Sync official datasets at startup",
            ),
            (
                &mut settings.missing_notifications_enabled,
                "Alert when an event has no dataset",
            ),
            (
                &mut settings.draft_log_enabled,
                "Record drafts in the Logs folder",
            ),
        ] {
            ui.checkbox(value, label);
        }
        ui.checkbox(&mut settings.always_on_top, "Always on top")
            .on_hover_text("Wayland compositors ignore this; use a window rule there.");

        ui.add_space(8.0);
        section_title(ui, "SYSTEM PATHS");
        egui::Grid::new("paths").num_columns(2).show(ui, |ui| {
            ui.label("Player.log");
            if path_field(ui, &mut self.log) && self.log.trim() != settings.arena_log_location {
                // A typed path is pinned: discovery never replaces it. Clearing
                // the field goes back to discovery at the next start.
                self.log = self.log.trim().to_owned();
                settings.arena_log_location.clone_from(&self.log);
                settings.arena_log_pinned = !self.log.is_empty();
            }
            ui.end_row();
            ui.label("MTGA_Data");
            if path_field(ui, &mut self.database) {
                self.database = self.database.trim().to_owned();
                settings.database_location.clone_from(&self.database);
            }
            ui.end_row();
        });
        for path in [&settings.arena_log_location, &settings.database_location] {
            if !path.is_empty() && !Path::new(path).exists() {
                ui.colored_label(crate::theme::WARNING, format!("{path} does not exist"));
            }
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if self.confirm_reset {
                ui.label("Restore all settings to default?");
                if ui.button("Restore").clicked() {
                    *settings = Settings {
                        // Not a preference: it records a finished migration.
                        last_run_version: settings.last_run_version.clone(),
                        ..Settings::default()
                    };
                    self.read_paths(settings);
                    self.confirm_reset = false;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm_reset = false;
                }
            } else if ui.button("Restore defaults…").clicked() {
                self.confirm_reset = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Done").clicked() {
                    self.open = false;
                }
            });
        });
    }
}

fn path_field(ui: &mut Ui, text: &mut String) -> bool {
    ui.add(TextEdit::singleline(text).desired_width(360.0))
        .lost_focus()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_affected_parts_react() {
        let old = Settings::default();
        assert!(consequences(&old, &old).is_empty());
        let new = Settings {
            ui_size: "150%".into(),
            draft_log_enabled: false,
            ..old.clone()
        };
        let actions = consequences(&old, &new);
        assert!(matches!(
            actions.as_slice(),
            [Action::ApplyTheme, Action::Log(Command::DraftLog(false))]
        ));
        let moved = Settings {
            arena_log_location: "/x/Player.log".into(),
            ..old.clone()
        };
        assert!(matches!(
            consequences(&old, &moved).as_slice(),
            [Action::Log(Command::LiveLog(path))] if path == Path::new("/x/Player.log")
        ));
        // Clearing the path keeps the running log.
        assert!(consequences(&moved, &old).is_empty());
    }
}
