//! The menu bar and the file dialogs behind it.

use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Ui, ViewportCommand};

use super::MtgaApp;
use super::core::{Action, Core};
use super::dialogs::{Answer, Pending};
use crate::live::Command;
use crate::theme;

enum Purpose {
    ReadLog,
    ArenaData,
    /// Write this text to the chosen file.
    Export(String),
}

#[derive(Default)]
pub(super) struct MenuState {
    dialog: Option<Pending<Purpose>>,
}

/// The `MTGA_Data` folder in or at `folder`, if it holds Arena's card data.
fn arena_data(folder: &Path) -> Option<PathBuf> {
    [folder.join("MTGA_Data"), folder.to_path_buf()]
        .into_iter()
        .find(|path| path.join("Downloads").join("Raw").is_dir())
}

impl MenuState {
    /// Finish the open file dialog, if it was answered.
    pub fn poll(&mut self, core: &mut Core) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        match dialog.poll() {
            Answer::Waiting => self.dialog = Some(dialog),
            Answer::Cancelled => {}
            Answer::Chosen(path) => finish(dialog.purpose, path, core),
        }
    }
}

fn finish(purpose: Purpose, path: PathBuf, core: &mut Core) {
    let notice = match purpose {
        Purpose::ReadLog => {
            core.act(Action::Log(Command::Open(path)));
            return;
        }
        Purpose::ArenaData => match arena_data(&path) {
            Some(folder) => {
                let notice = format!("Arena data folder set to {}", folder.display());
                core.config.settings.database_location = folder.to_string_lossy().into_owned();
                core.save_config();
                core.act(Action::DatabaseChanged);
                notice
            }
            None => format!(
                "{} has no Downloads/Raw folder; choose Arena's MTGA_Data folder.",
                path.display()
            ),
        },
        Purpose::Export(text) => match fs::write(&path, text) {
            Ok(()) => format!("Exported the draft to {}", path.display()),
            Err(error) => format!("Could not write {}: {error}", path.display()),
        },
    };
    core.act(Action::Notice(notice));
}

impl MtgaApp {
    pub(super) fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| self.file_menu(ui));
            ui.menu_button("Tools", |ui| {
                for (label, import) in [
                    ("Practice: generate a random sealed pool", false),
                    ("Practice: import a sealed pool", true),
                ] {
                    if ui.button(label).clicked() {
                        self.core.act(Action::PracticeSealed { import });
                    }
                }
                let has_pool = !self.core.analysis.taken.is_empty();
                let studio = egui::Button::new("Open the pool in Sealed Studio");
                if ui.add_enabled(has_pool, studio).clicked() {
                    let pool = self.core.analysis.taken.clone();
                    self.core.act(Action::SealedStudio(pool));
                }
            });
            ui.menu_button("Theme", |ui| {
                let current = self.core.config.settings.theme.clone();
                for name in theme::names() {
                    if ui.selectable_label(current == name, name).clicked() {
                        self.core.config.settings.theme = name.to_owned();
                        self.core.save_config();
                        self.core.act(Action::ApplyTheme);
                    }
                }
            });
        });
    }

    fn file_menu(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let core = &mut self.core;
        let dialog = &mut self.panels.menu.dialog;
        if ui.button("Preferences…").clicked() {
            core.act(Action::OpenSettings);
        }
        ui.separator();
        let idle = dialog.is_none();
        let live = self.live.is_some();
        if ui
            .add_enabled(idle && live, egui::Button::new("Read a log file…"))
            .on_hover_text("A Player.log or a recorded DraftLog")
            .clicked()
        {
            *dialog = Some(Pending::open_file(&ctx, Purpose::ReadLog, "Log", "log"));
        }
        if ui
            .add_enabled(idle, egui::Button::new("Locate Arena's data folder…"))
            .clicked()
        {
            let title = "Select the MTGA_Data folder";
            *dialog = Some(Pending::folder(&ctx, Purpose::ArenaData, title));
        }
        ui.separator();
        let has_draft = !core.snapshot.history.is_empty();
        for (label, name) in [
            ("Export draft (CSV)…", "draft.csv"),
            ("Export draft (JSON)…", "draft.json"),
        ] {
            let button = egui::Button::new(label);
            if ui.add_enabled(idle && has_draft, button).clicked() {
                let text = if name.ends_with("csv") {
                    core.session.export_csv(&core.snapshot)
                } else {
                    core.session.export_json(&core.snapshot)
                };
                *dialog = Some(Pending::save_file(&ctx, Purpose::Export(text), name));
            }
        }
        ui.separator();
        if ui.button("Exit").clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_data_accepts_the_folder_or_its_parent() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(arena_data(root.path()), None);
        let data = root.path().join("MTGA_Data");
        fs::create_dir_all(data.join("Downloads/Raw")).unwrap();
        assert_eq!(arena_data(root.path()), Some(data.clone()));
        assert_eq!(arena_data(&data), Some(data));
    }
}
