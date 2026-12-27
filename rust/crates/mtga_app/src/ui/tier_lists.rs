//! The Tier Lists tab: saved lists and import from 17Lands
//! (Python's `windows/tier_list_panel.py`).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use chrono::Local;
use eframe::egui::{self, Align, ComboBox, Layout, RichText, Sense, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};
use mtga_core::tier_list::{
    TIER_FILE_PREFIX, TIER_URL_17LANDS, TierFileSummary, TierList, TierListFetcher, UreqFetcher,
};

use super::core::{Action, Core};
use super::widgets::{placeholder, section_title};
use crate::theme;
use crate::tiers;

#[derive(Default)]
pub(super) struct TierListsPanel {
    /// Newest first; `None` until read.
    files: Option<Vec<TierFileSummary>>,
    /// Show only this set.
    set: Option<String>,
    /// File names.
    selected: BTreeSet<String>,
    confirming: bool,
    url: String,
    label: String,
    status: String,
    import: Option<Receiver<Result<(), String>>>,
}

impl TierListsPanel {
    pub fn show(&mut self, ui: &mut Ui, core: &mut Core) {
        let files = self
            .files
            .get_or_insert_with(|| saved(tiers::folder(&core.paths).path()));
        let sets: BTreeSet<String> = files.iter().map(|f| f.set.clone()).collect();
        if self.set.as_ref().is_some_and(|set| !sets.contains(set)) {
            self.set = None;
        }

        egui::Panel::right("tier_import")
            .resizable(true)
            .default_size(360.0)
            .min_size(260.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| self.import_form(ui, core));
            });

        ui.horizontal(|ui| {
            section_title(ui, "IMPORTED TIER LISTS");
            ComboBox::from_id_salt("tier_set")
                .selected_text(self.set.as_deref().unwrap_or("All sets"))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.set, None, "All sets");
                    for set in &sets {
                        ui.selectable_value(&mut self.set, Some(set.clone()), set);
                    }
                });
            let any = !self.selected.is_empty();
            if ui
                .add_enabled(any, egui::Button::new("Delete selected"))
                .clicked()
            {
                self.confirming = true;
            }
        });
        if self.confirming {
            ui.horizontal(|ui| {
                let question = format!("Delete {} tier list(s)?", self.selected.len());
                ui.label(RichText::new(question).color(theme::WARNING));
                if ui.button("Yes").clicked() {
                    self.delete(core);
                }
                if ui.button("Cancel").clicked() {
                    self.confirming = false;
                }
            });
        }
        self.table(ui);
    }

    fn table(&mut self, ui: &mut Ui) {
        let rows: Vec<&TierFileSummary> = self
            .files
            .iter()
            .flatten()
            .filter(|f| self.set.as_ref().is_none_or(|set| *set == f.set))
            .collect();
        if rows.is_empty() {
            placeholder(ui, "No tier lists yet. Import one by its 17Lands address.");
            return;
        }
        TableBuilder::new(ui)
            .id_salt("tier_list_history")
            .striped(true)
            .sense(Sense::click())
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial(90.0).at_least(40.0).clip(true))
            .column(Column::remainder().at_least(100.0).clip(true))
            .column(Column::initial(150.0).at_least(60.0).clip(true))
            .header(22.0, |mut header| {
                for title in ["Set", "Label", "Date"] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                body.rows(22.0, rows.len(), |mut row| {
                    let file = rows[row.index()];
                    row.set_selected(self.selected.contains(&file.filename));
                    for text in [&file.set, &file.label, &file.date] {
                        row.col(|ui| {
                            ui.add(egui::Label::new(text).truncate().selectable(false));
                        });
                    }
                    if row.response().clicked() && !self.selected.remove(&file.filename) {
                        self.selected.insert(file.filename.clone());
                    }
                });
            });
    }

    fn import_form(&mut self, ui: &mut Ui, core: &mut Core) {
        section_title(ui, "IMPORT A TIER LIST");
        ui.label("17Lands address");
        ui.add(
            TextEdit::singleline(&mut self.url)
                .hint_text(format!("{TIER_URL_17LANDS}…"))
                .desired_width(f32::INFINITY),
        );
        ui.label("Label (for example \"Pro review\")");
        ui.add(TextEdit::singleline(&mut self.label).desired_width(f32::INFINITY));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let idle = self.import.is_none();
            if ui
                .add_enabled(idle, egui::Button::new("Download tier list"))
                .clicked()
            {
                self.start(ui.ctx(), core);
            }
            if !idle {
                ui.spinner();
            }
        });
        ui.label(&self.status);
    }

    fn start(&mut self, ctx: &egui::Context, core: &Core) {
        let (url, label) = match validate(&self.url, &self.label) {
            Ok(input) => input,
            Err(error) => {
                self.status = error.into();
                return;
            }
        };
        let folder = tiers::folder(&core.paths).path().to_path_buf();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = import(&folder, &url, &label, &UreqFetcher::default());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.import = Some(rx);
        self.status = "Connecting…".into();
    }

    pub fn poll(&mut self, core: &mut Core) {
        let Some(import) = &self.import else { return };
        let result = match import.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The import stopped.".into()),
        };
        self.import = None;
        match result {
            Ok(()) => {
                self.url.clear();
                self.label.clear();
                self.status = "Import successful.".into();
                self.files = None;
                core.act(Action::TiersChanged);
            }
            Err(error) => self.status = format!("Import failed: {error}"),
        }
    }

    fn delete(&mut self, core: &mut Core) {
        let mut folder = tiers::folder(&core.paths);
        let listed = self.files.take().unwrap_or_default();
        // Only names the listing produced, so nothing else can be removed.
        for file in listed
            .iter()
            .filter(|f| self.selected.contains(&f.filename))
        {
            if let Err(error) = folder.delete_file(&file.filename) {
                self.status = format!("Could not delete {}: {error}", file.label);
            }
        }
        self.selected.clear();
        self.confirming = false;
        core.act(Action::TiersChanged);
    }
}

fn saved(folder: &Path) -> Vec<TierFileSummary> {
    let mut files = mtga_core::tier_list::TierFolder::new(folder).retrieve_files("");
    files.sort_by(|a, b| b.date.cmp(&a.date));
    files
}

/// The trimmed address and label, when both will do.
fn validate(url: &str, label: &str) -> Result<(String, String), &'static str> {
    let (url, label) = (url.trim(), label.trim());
    if !url.starts_with(TIER_URL_17LANDS) {
        return Err("Use a 17Lands tier list address.");
    }
    if label.is_empty() {
        return Err("Give the list a label.");
    }
    Ok((url.to_owned(), label.to_owned()))
}

/// Download a list and save it under its set.
fn import(
    folder: &Path,
    url: &str,
    label: &str,
    fetcher: &dyn TierListFetcher,
) -> Result<(), String> {
    let mut list = TierList::from_api_with(url, fetcher).ok_or("17Lands did not send a list.")?;
    list.meta.label = label.to_owned();
    // The set comes from the network and goes into a file name.
    let set: String = list
        .meta
        .set
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == ' ')
        .collect();
    let name = format!("{TIER_FILE_PREFIX}_{set}_{}.txt", Local::now().timestamp());
    std::fs::create_dir_all(folder)
        .and_then(|()| list.to_file(&folder.join(name)))
        .map_err(|error| format!("could not save the list: {error}"))
}

#[cfg(test)]
mod tests {
    use mtga_core::tier_list::FetchError;
    use serde_json::{Value, json};

    use super::*;

    struct Fake(Result<Value, FetchError>);

    impl TierListFetcher for Fake {
        fn fetch_json(&self, _url: &str) -> Result<Value, FetchError> {
            self.0.clone()
        }
    }

    const URL: &str = "https://www.17lands.com/tier_list/123";

    // test_invalid_url_blocking
    #[test]
    fn only_17lands_addresses_with_a_label_are_imported() {
        assert!(validate("https://not-17lands.com/tier_list/abc", "x").is_err());
        assert!(validate(URL, "  ").is_err());
        assert_eq!(
            validate(&format!(" {URL} "), " Pro "),
            Ok((URL.into(), "Pro".into()))
        );
    }

    // test_successful_import_lifecycle
    #[test]
    fn an_import_is_saved_with_its_label_inside_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Tier");
        let reply = json!({"name": "theirs", "expansion": "../E_CL",
            "ratings": [{"name": "Shock", "tier": "B"}]});
        import(&folder, URL, "Pro Review", &Fake(Ok(reply))).unwrap();
        let files = saved(&folder);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].label, "Pro Review");
        assert!(files[0].filename.starts_with("Tier_ECL_"));
    }

    // test_import_error_handling
    #[test]
    fn a_failed_import_saves_nothing() {
        let root = tempfile::tempdir().unwrap();
        let error = Fake(Err(FetchError("API Error".into())));
        assert!(import(root.path(), URL, "Faulty", &error).is_err());
        assert!(saved(root.path()).is_empty());
    }
}
