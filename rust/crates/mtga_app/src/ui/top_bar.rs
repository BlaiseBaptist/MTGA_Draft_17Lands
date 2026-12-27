//! Top bar: draft status, draft history, dataset and deck-filter selectors.

use std::path::PathBuf;

use chrono::{DateTime, Local};
use eframe::egui::{self, ComboBox, RichText, Ui};
use mtga_core::constants::{
    COLOR_NAMES_DICT, DECK_FILTER_FORMAT_NAMES, FILTER_OPTION_AUTO, lookup,
};

use super::MtgaApp;
use super::core::{Action, Core};
use super::tabs::Tab;
use super::widgets::dot;
use crate::draft::DraftStatus;
use crate::live::Command;
use crate::session::ALL_DECKS;
use crate::{appdata, catalog, theme};

fn distinct<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in values {
        if !out.iter().any(|o| o == v) {
            out.push(v.to_string());
        }
    }
    out
}

/// `OTJ PremierDraft` from `DraftLog_OTJ_PremierDraft_<id>.log`.
fn draft_log_title(file_name: &str) -> String {
    let parts: Vec<&str> = file_name.trim_end_matches(".log").split('_').collect();
    match parts.as_slice() {
        [_, set, event, _, ..] => format!("{set} {event}"),
        _ => "Unknown draft".to_owned(),
    }
}

/// `UB 55.1%` or `Dimir 55.1%`, by the filter format setting.
fn describe_filter(core: &Core, key: &str) -> String {
    let names = core.config.settings.filter_format == DECK_FILTER_FORMAT_NAMES;
    let name = if names {
        lookup(COLOR_NAMES_DICT, key).unwrap_or(key)
    } else {
        key
    };
    match core.session.dataset().get_color_ratings().get(key) {
        Some(rate) => format!("{name} {rate}%"),
        None => name.to_owned(),
    }
}

impl MtgaApp {
    pub(super) fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            self.status(ui);
            if self.live.is_some() {
                self.history(ui);
                if ui
                    .button("Reload")
                    .on_hover_text("Read the whole log again")
                    .clicked()
                {
                    self.core.act(Action::Log(Command::Rescan));
                }
            }
            if ui.button("Mini Mode").clicked() {
                self.core.act(Action::MiniMode(true));
            }
            self.demo_controls(ui);
        });
        ui.horizontal_wrapped(|ui| {
            self.selectors(ui);
            filter_selector(ui, &mut self.core);
        });
        self.messages(ui);
    }

    pub(super) fn status_text(&self) -> (egui::Color32, String) {
        let snapshot = &self.core.snapshot;
        match snapshot.status {
            DraftStatus::Drafting if snapshot.pack_number == 0 => (
                theme::SUCCESS,
                format!("{} {}", snapshot.set, snapshot.event),
            ),
            DraftStatus::Drafting => (
                theme::SUCCESS,
                format!(
                    "Pack {} Pick {}",
                    snapshot.pack_number, snapshot.pick_number
                ),
            ),
            DraftStatus::Complete => (theme::accent_bright(), "Draft complete".to_owned()),
            DraftStatus::Waiting => (theme::text_muted(), "Waiting for draft…".to_owned()),
        }
    }

    fn status(&self, ui: &mut Ui) {
        let (color, text) = self.status_text();
        dot(ui, color);
        ui.label(RichText::new(text).strong().color(color));
        if self.loading.is_some() || !self.activity.is_empty() {
            ui.spinner();
            let text = if self.loading.is_some() {
                "Loading dataset…"
            } else {
                &self.activity
            };
            ui.label(RichText::new(text).color(theme::text_muted()));
        }
    }

    /// Problems and one-off notices, each on its own line.
    fn messages(&mut self, ui: &mut Ui) {
        let mut close = false;
        for (text, color) in [
            (&self.error, theme::ERROR),
            (&self.update.note, theme::WARNING),
        ] {
            if let Some(text) = text {
                ui.label(RichText::new(text).color(color));
            }
        }
        if let Some(notice) = &self.notice {
            ui.horizontal(|ui| {
                ui.label(notice);
                close = ui.small_button("Dismiss").clicked();
            });
        }
        if close {
            self.notice = None;
        }
        let missing = !self.core.snapshot.set.is_empty()
            && !self.core.session.has_data()
            && self.loading.is_none()
            && self.syncing.is_none();
        if missing && self.core.config.settings.missing_notifications_enabled {
            let (set, event) = self.event();
            let text = format!("No dataset for {} ({event}).", self.core.set_name(&set));
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).color(theme::WARNING));
                if ui.button("Download…").clicked() {
                    self.panels.datasets.propose(&set, &event);
                    self.core.act(Action::ShowTab(Tab::Datasets));
                }
            });
        }
    }

    /// Arena's log and the recorded drafts.
    fn history(&mut self, ui: &mut Ui) {
        let past = self.update.is_past_log;
        let name = self.update.log.file_name().map(|n| n.to_string_lossy());
        let current = if past {
            format!("Past: {}", draft_log_title(&name.unwrap_or_default()))
        } else {
            let set = self.core.set_name(&self.core.snapshot.set);
            format!("Live: {}", if set.is_empty() { "Arena" } else { set })
        };
        let mut open: Option<PathBuf> = None;
        ComboBox::from_id_salt("history")
            .selected_text(current)
            .width(230.0)
            .show_ui(ui, |ui| {
                let live = &self.core.config.settings.arena_log_location;
                if !live.is_empty() && ui.selectable_label(!past, "Live: Arena").clicked() {
                    open = Some(live.into());
                }
                for (path, modified) in appdata::draft_logs(&self.core.paths.draft_log_folder()) {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let time = DateTime::<Local>::from(modified).format("%m-%d %H:%M");
                    let label = format!("{} ({time})", draft_log_title(&name));
                    let selected = past && self.update.log == path;
                    if ui.selectable_label(selected, label).clicked() {
                        open = Some(path);
                    }
                }
            });
        if let Some(path) = open {
            self.core.act(Action::Log(Command::Open(path)));
        }
    }

    fn selectors(&mut self, ui: &mut Ui) {
        let core = &mut self.core;
        if core.files.is_empty() {
            return;
        }
        let (set, event, users) = core
            .current_file()
            .map(|f| (f.set.clone(), f.event.clone(), f.users.clone()))
            .unwrap_or_default();
        let sets = distinct(core.files.iter().map(|f| f.set.as_str()));
        let in_set = || core.files.iter().filter(|f| f.set == set);
        let events = distinct(in_set().map(|f| f.event.as_str()));
        let groups = distinct(
            in_set()
                .filter(|f| f.event == event)
                .map(|f| f.users.as_str()),
        );

        let mut choice = [set.clone(), event.clone(), users.clone()];
        let lists = [
            ("Set", sets, 110.0),
            ("Event", events, 130.0),
            ("Users", groups, 80.0),
        ];
        for ((label, options, width), chosen) in lists.into_iter().zip(&mut choice) {
            ui.label(label);
            ComboBox::from_id_salt(label)
                .selected_text(chosen.as_str())
                .width(width)
                .show_ui(ui, |ui| {
                    for option in options {
                        ui.selectable_value(chosen, option.clone(), option);
                    }
                });
        }
        if choice != [set, event, users] {
            let file = catalog::choose(&core.files, &choice[0], &choice[1], &choice[2]);
            if let Some(path) = file.map(|f| f.path.clone()) {
                core.act(Action::LoadDataset(path));
            }
        }
    }

    fn demo_controls(&mut self, ui: &mut Ui) {
        let id = self.selected_row().map(|row| row.id.clone());
        let Some(demo) = &mut self.demo else { return };
        ui.separator();
        if ui
            .add_enabled(id.is_some(), egui::Button::new("Take selected"))
            .on_hover_text("Double-clicking a row does the same")
            .clicked()
            && let Some(id) = id
        {
            demo.pick(&id);
        }
        if ui.button("New draft").clicked() {
            demo.restart();
        }
    }
}

/// The app-wide deck filter.
pub(super) fn filter_selector(ui: &mut Ui, core: &mut Core) {
    let filters = core.session.filters(&core.config.settings.filter_format);
    let key = core.config.settings.deck_filter.clone();
    let label = filters
        .iter()
        .find(|(_, k)| **k == key)
        .map_or(FILTER_OPTION_AUTO, |(label, _)| label.as_str());
    let mut chosen = key.clone();
    ui.label("Deck filter");
    ComboBox::from_id_salt("deck_filter")
        .selected_text(label)
        .width(130.0)
        .show_ui(ui, |ui| {
            for (label, key) in &filters {
                ui.selectable_value(&mut chosen, key.clone(), label);
            }
        });
    if key == FILTER_OPTION_AUTO && core.analysis.filter != ALL_DECKS {
        let text = format!("Auto: {}", describe_filter(core, &core.analysis.filter));
        ui.label(RichText::new(text).italics().color(theme::text_muted()));
    }
    if chosen != key {
        core.config.settings.deck_filter = chosen;
        core.save_config();
        core.act(Action::Reanalyze);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_titles() {
        let title = draft_log_title("DraftLog_OTJ_PremierDraft_a-b-c.log");
        assert_eq!(title, "OTJ PremierDraft");
        assert_eq!(draft_log_title("DraftLog_x.log"), "Unknown draft");
    }
}
