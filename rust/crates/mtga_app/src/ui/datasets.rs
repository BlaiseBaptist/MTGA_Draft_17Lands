//! The Datasets tab: the files in the Sets folder and a form to download more
//! (Python's `windows/download.py`).
//!
//! Every file this tab removes is also recorded as excluded, so the official
//! sync does not bring it back.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use chrono::{Local, NaiveDate};
use eframe::egui::{self, Align, ComboBox, Layout, ProgressBar, RichText, Sense, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};
use mtga_core::configuration::{CONFIG_LOCK, Configuration, write_configuration};
use mtga_core::constants::{
    LIMITED_GROUPS_LIST, LIMITED_TYPE_LIST, START_DATE_DEFAULT, TIME_PERIOD_DEFAULT_LABEL,
    TIME_PERIOD_LABELS, time_period_value,
};
use mtga_core::file_extractor::{FileExtractor, check_date};
use mtga_core::limited_sets::{SetDictionary, SetInfo};
use mtga_core::paths::Paths;
use mtga_core::ui_progress::{self, StatusVar, UIProgress};
use mtga_core::utils::{
    DatasetInfo, LocalSetCache, clear_set_history, purge_raw_cache, read_local_manifest,
    retrieve_local_set_list,
};
use serde_json::{Value, json};

use super::core::{Action, Core};
use super::widgets::{placeholder, section_title};
use crate::catalog::DatasetFile;
use crate::sync::Excluded;
use crate::theme;

const DATASET_SUFFIX: &str = "_Data.json";

/// A destructive step waiting for a yes.
enum Confirm {
    Delete(String),
    ClearInactive { names: Vec<String>, live: String },
    Restore,
    Reset,
}

struct Form {
    /// A key of the set list (the set's full name).
    set: String,
    search: String,
    event: String,
    group: String,
    start: String,
    end: String,
    period: String,
    min_games: String,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            set: String::new(),
            search: String::new(),
            event: "PremierDraft".into(),
            group: "All".into(),
            start: START_DATE_DEFAULT.into(),
            end: today(),
            period: TIME_PERIOD_DEFAULT_LABEL.into(),
            min_games: "500".into(),
        }
    }
}

/// A validated download.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    set: SetInfo,
    event: String,
    group: String,
    start: String,
    end: String,
    time_period: String,
    min_games: i32,
}

/// A saved dataset and what 17Lands said about it.
#[derive(Debug)]
struct Downloaded {
    filename: String,
    message: String,
}

enum Event {
    Status(String),
    Progress(f64),
    Finished(Result<Downloaded, String>),
}

struct Reporter(Sender<Event>, egui::Context);

impl Reporter {
    fn send(&self, event: Event) {
        let _ = self.0.send(event);
        self.1.request_repaint();
    }
}

impl StatusVar for Reporter {
    fn set(&self, message: &str) {
        self.send(Event::Status(message.to_owned()));
    }
}

impl ui_progress::ProgressBar for Reporter {
    fn winfo_exists(&self) -> bool {
        true
    }

    fn set_value(&self, value: f64) {
        self.send(Event::Progress(value));
    }
}

#[derive(Default)]
pub(super) struct DatasetsPanel {
    cache: LocalSetCache,
    rows: Vec<DatasetInfo>,
    /// The rows being read, with the cache lent to the worker.
    listing: Option<Receiver<(Vec<DatasetInfo>, LocalSetCache)>>,
    /// The catalog the rows were read for; a difference means files changed.
    listed: Option<Vec<DatasetFile>>,
    /// The synced manifest, and the catalog it was read for.
    manifest: (Option<Vec<DatasetFile>>, Value),
    was_syncing: bool,
    selected: Option<String>,
    confirm: Option<Confirm>,
    note: String,
    form: Form,
    /// Set code and event to prefill once the set list is known.
    proposal: Option<(String, String)>,
    download: Option<Receiver<Event>>,
    status: String,
    progress: f64,
}

impl DatasetsPanel {
    /// Prefill the download form for an event without a dataset.
    pub fn propose(&mut self, set: &str, event: &str) {
        self.proposal = Some((set.to_owned(), event.to_owned()));
    }

    /// `syncing` and `status` describe the background sync.
    pub fn show(&mut self, ui: &mut Ui, core: &mut Core, syncing: bool, status: &str) {
        self.refresh(ui.ctx(), core, syncing);
        self.prefill(core);

        egui::Panel::right("download_form")
            .resizable(true)
            .default_size(340.0)
            .min_size(280.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| self.download_form(ui, core));
            });

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!syncing, egui::Button::new("Sync official datasets"))
                .clicked()
            {
                core.act(Action::SyncDatasets);
            }
            let selected = self.selected.clone().filter(|name| !is_active(core, name));
            if ui
                .add_enabled(selected.is_some(), egui::Button::new("Delete selected"))
                .on_disabled_hover_text("Select a dataset other than the active one.")
                .clicked()
            {
                self.confirm = selected.map(Confirm::Delete);
            }
            let idle = self.download.is_none();
            if ui
                .add_enabled(idle, egui::Button::new("Clear inactive"))
                .on_hover_text("Delete the datasets of sets that are no longer live.")
                .clicked()
            {
                self.ask_clear_inactive(core);
            }
            let deleted = !core.config.card_data.excluded_datasets.is_empty();
            if ui
                .add_enabled(deleted, egui::Button::new("Restore deleted"))
                .clicked()
            {
                self.confirm = Some(Confirm::Restore);
            }
            if ui
                .add_enabled(idle, egui::Button::new("Clear 17Lands cache"))
                .on_hover_text("Forget the raw downloads, so the next one fetches fresh data.")
                .clicked()
            {
                let removed = purge_raw_cache(&core.paths);
                self.note = format!("Removed {removed} cached file(s).");
            }
            if ui
                .add_enabled(idle && !syncing, egui::Button::new("Reset datasets"))
                .on_hover_text("Delete every dataset and download the official ones again.")
                .clicked()
            {
                self.confirm = Some(Confirm::Reset);
            }
            if syncing || self.listing.is_some() {
                ui.spinner();
            }
            let text = if status.is_empty() {
                &self.note
            } else {
                status
            };
            ui.label(RichText::new(text).color(theme::text_muted()));
        });
        if !status.is_empty() && !self.note.is_empty() {
            ui.label(RichText::new(&self.note).color(theme::text_muted()));
        }
        self.confirm_bar(ui, core, syncing);
        self.table(ui, core);
    }

    /// Read the dataset list again when files changed. That can mean reading
    /// every file, so it runs on a worker and the old rows stay meanwhile.
    fn refresh(&mut self, ctx: &egui::Context, core: &Core, syncing: bool) {
        if self.was_syncing && !syncing {
            self.listed = None;
        }
        self.was_syncing = syncing;
        if let Some(listing) = &self.listing {
            match listing.try_recv() {
                Ok((rows, cache)) => (self.rows, self.cache) = (rows, cache),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => log::error!("the dataset list reader stopped"),
            }
            self.listing = None;
        }
        if self.listed.as_ref() != Some(&core.files) {
            self.listed = Some(core.files.clone());
            let (tx, rx) = mpsc::channel();
            let (ctx, paths) = (ctx.clone(), core.paths.clone());
            let mut cache = std::mem::take(&mut self.cache);
            std::thread::spawn(move || {
                let rows = list(&paths, &mut cache);
                let _ = tx.send((rows, cache));
                ctx.request_repaint();
            });
            self.listing = Some(rx);
        }
        if let Some(name) = &self.selected
            && !self.rows.iter().any(|row| &file_name(row) == name)
        {
            self.selected = None;
        }
    }

    /// Re-read the folder here and everywhere else.
    fn changed(&mut self, core: &mut Core) {
        self.listed = None;
        core.act(Action::DatasetsChanged);
    }

    fn prefill(&mut self, core: &Core) {
        if core.sets.data.is_empty() {
            return;
        }
        if let Some((code, event)) = self.proposal.take() {
            let found = core.sets.data.iter().find(|(_, info)| {
                info.seventeenlands
                    .iter()
                    .chain([&info.set_code])
                    .any(|c| crate::live::same_set(c, &code))
            });
            if let Some((name, _)) = found {
                let name = name.clone();
                self.choose_set(core, &name);
                if LIMITED_TYPE_LIST.contains(&event.as_str()) {
                    self.form.event = event;
                }
            }
        } else if !core.sets.data.contains_key(&self.form.set) {
            let manifest = read_local_manifest(&core.paths);
            if let Some(name) = set_options(&core.sets, &manifest).first() {
                let name = name.clone();
                self.choose_set(core, &name);
            }
        }
    }

    /// Selecting a set moves the dates and the event to ones it has.
    fn choose_set(&mut self, core: &Core, name: &str) {
        let Some(info) = core.sets.data.get(name) else {
            return;
        };
        self.form.set = name.to_owned();
        self.form.start = start_date(info, &read_local_manifest(&core.paths));
        self.form.end = today();
        if let Some(event) = formats(info).first() {
            self.form.event.clone_from(event);
        }
    }

    fn download_form(&mut self, ui: &mut Ui, core: &mut Core) {
        section_title(ui, "DOWNLOAD FROM 17LANDS");
        if core.sets.data.is_empty() {
            placeholder(
                ui,
                "The set list is not available yet. It is fetched when the app runs online.",
            );
            return;
        }
        if self.manifest.0 != self.listed {
            self.manifest = (self.listed.clone(), read_local_manifest(&core.paths));
        }
        let options = set_options(&core.sets, &self.manifest.1);
        let mut chosen = None;
        egui::Grid::new("download_grid")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Find set");
                let search = ui.add(
                    TextEdit::singleline(&mut self.form.search)
                        .hint_text("Type to filter")
                        .desired_width(190.0),
                );
                if search.changed()
                    && let Some(only) = match_set(&options, &self.form.search)
                {
                    chosen = Some(only.to_owned());
                }
                ui.end_row();

                ui.label("Set");
                ComboBox::from_id_salt("download_set")
                    .selected_text(&self.form.set)
                    .width(190.0)
                    .height(280.0)
                    .show_ui(ui, |ui| {
                        for name in matching(&options, &self.form.search) {
                            if ui.selectable_label(*name == self.form.set, name).clicked() {
                                chosen = Some(name.to_owned());
                            }
                        }
                    });
                ui.end_row();

                let events = core.sets.data.get(&self.form.set).map(formats);
                ui.label("Event");
                combo(
                    ui,
                    "download_event",
                    &mut self.form.event,
                    events.unwrap_or_default().iter().map(String::as_str),
                );
                ui.label("Users");
                combo(
                    ui,
                    "download_group",
                    &mut self.form.group,
                    LIMITED_GROUPS_LIST.iter().copied(),
                );
                ui.label("Time period");
                combo(
                    ui,
                    "download_period",
                    &mut self.form.period,
                    TIME_PERIOD_LABELS.iter().copied(),
                );
                for (label, value) in [
                    ("Start date", &mut self.form.start),
                    ("End date", &mut self.form.end),
                    ("Min games", &mut self.form.min_games),
                ] {
                    ui.label(label);
                    let field = ui.add(TextEdit::singleline(value).desired_width(190.0));
                    if label != "Min games" {
                        field.on_hover_text(
                            "Saved with the dataset. The time period picks the games.",
                        );
                    }
                    ui.end_row();
                }
            });
        if let Some(name) = chosen {
            self.choose_set(core, &name);
        }

        ui.add_space(4.0);
        let idle = self.download.is_none();
        if ui
            .add_enabled(idle, egui::Button::new("Download dataset"))
            .clicked()
        {
            match validate(&self.form, &core.sets) {
                Ok(request) => self.start(ui.ctx(), core, request),
                Err(error) => self.status = error,
            }
        }
        if !idle {
            ui.add(ProgressBar::new((self.progress / 100.0) as f32).show_percentage());
        }
        ui.label(&self.status);
    }

    fn start(&mut self, ctx: &egui::Context, core: &Core, request: Request) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let paths = core.paths.clone();
        let database = core.config.settings.database_location.clone();
        std::thread::spawn(move || {
            let reporter = Arc::new(Reporter(tx, ctx));
            let result = download(paths, database, &request, &reporter);
            reporter.send(Event::Finished(result));
        });
        self.download = Some(rx);
        self.progress = 0.0;
        self.status = "Starting…".into();
    }

    pub fn poll(&mut self, core: &mut Core) {
        let Some(events) = &self.download else { return };
        let result = loop {
            match events.try_recv() {
                Ok(Event::Status(status)) => self.status = status,
                Ok(Event::Progress(value)) => self.progress = value,
                Ok(Event::Finished(result)) => break result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break Err("The download stopped.".into()),
            }
        };
        self.download = None;
        match finish(&mut core.config, &core.config_file, result) {
            Ok(message) => {
                self.status = message;
                self.changed(core);
            }
            Err(error) => self.status = format!("Download failed: {error}"),
        }
    }

    fn ask_clear_inactive(&mut self, core: &Core) {
        let active = active_names(core);
        let live = live_set_codes(&read_local_manifest(&core.paths), &active);
        let names = inactive(&core.paths.sets_folder(), &active, &live);
        let live = if live.is_empty() {
            "none".to_owned()
        } else {
            live.join(", ")
        };
        if names.is_empty() {
            self.note = format!("There are no inactive datasets. Live sets: {live}.");
        } else {
            self.confirm = Some(Confirm::ClearInactive { names, live });
        }
    }

    fn confirm_bar(&mut self, ui: &mut Ui, core: &mut Core, syncing: bool) {
        let Some(confirm) = &self.confirm else { return };
        let question = match confirm {
            Confirm::Delete(name) => format!(
                "Delete {name}? Automatic downloads skip it until you choose Restore deleted."
            ),
            Confirm::ClearInactive { names, live } => format!(
                "Delete {} dataset(s) of sets that are no longer live? Live sets ({live}) and \
                 the active dataset stay. Automatic downloads skip the deleted ones.",
                names.len()
            ),
            Confirm::Restore => "Let all deleted datasets download automatically again?".into(),
            Confirm::Reset => "Delete every dataset, including ones you downloaded yourself, and \
                               download the official ones again? Datasets you deleted stay deleted."
                .into(),
        };
        let mut answer = None;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(RichText::new(question).color(theme::WARNING));
            ui.horizontal(|ui| {
                if ui.button("Yes").clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
        let Some(yes) = answer else { return };
        let confirm = self.confirm.take().filter(|_| yes);
        let sets = core.paths.sets_folder();
        let names = match confirm {
            None => return,
            Some(Confirm::Restore) => {
                self.note = match restore(&mut core.config, &core.config_file, &core.excluded) {
                    Ok(()) => "Deleted datasets can download again.".into(),
                    Err(error) => error,
                };
                return;
            }
            // One may have started while the question was open.
            Some(Confirm::Reset) if syncing || self.download.is_some() => {
                self.note = "Wait for the running download, then reset the datasets.".into();
                return;
            }
            Some(Confirm::Reset) => {
                let removed = clear_set_history(&core.paths, &mut self.cache);
                self.note = format!("Removed {removed} dataset(s).");
                core.config.card_data.latest_dataset.clear();
                core.save_config();
                self.changed(core);
                core.act(Action::SyncDatasets);
                return;
            }
            Some(Confirm::Delete(name)) => vec![name],
            Some(Confirm::ClearInactive { names, .. }) => names,
        };
        // The active dataset may have changed while the question was open.
        let names: Vec<String> = names
            .into_iter()
            .filter(|name| !is_active(core, name))
            .collect();
        let config_file = core.config_file.clone();
        self.note = match delete(
            &sets,
            &mut core.config,
            &config_file,
            &core.excluded,
            &names,
        ) {
            Ok(removed) => format!("Removed {removed} dataset(s)."),
            Err(error) => error,
        };
        self.changed(core);
    }

    fn table(&mut self, ui: &mut Ui, core: &mut Core) {
        if self.rows.is_empty() {
            let text = if self.listing.is_some() {
                "Reading the datasets…"
            } else {
                "No datasets yet. Sync the official ones or download one."
            };
            placeholder(ui, text);
            return;
        }
        const HEADERS: [&str; 7] = [
            "Set",
            "Event",
            "Group",
            "Start",
            "End",
            "Collected",
            "Games",
        ];
        let mut load: Option<PathBuf> = None;
        let mut delete = None;
        let mut table = TableBuilder::new(ui)
            .id_salt("dataset_manager")
            .striped(true)
            .sense(Sense::click())
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::remainder().at_least(90.0).clip(true));
        for width in [96.0, 80.0, 74.0, 74.0, 112.0, 60.0] {
            table = table.column(Column::initial(width).at_least(40.0).clip(true));
        }
        table
            .header(22.0, |mut header| {
                for title in HEADERS {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                body.rows(22.0, self.rows.len(), |mut row| {
                    let info = &self.rows[row.index()];
                    let name = file_name(info);
                    let active = is_loaded(core, &name);
                    row.set_selected(self.selected.as_ref() == Some(&name));
                    let games = info.game_count.to_string();
                    for text in [
                        core.set_name(&info.set_name),
                        &info.event_type,
                        &info.user_group,
                        &info.start_date,
                        &info.end_date,
                        &info.collection_date,
                        &games,
                    ] {
                        row.col(|ui| {
                            let mut text = RichText::new(text);
                            if active {
                                text = text.strong().color(theme::accent_bright());
                            }
                            ui.add(egui::Label::new(text).truncate().selectable(false));
                        });
                    }
                    let line = row.response();
                    if line.clicked() {
                        self.selected = Some(name.clone());
                    }
                    if line.double_clicked() {
                        load = Some(PathBuf::from(&info.file_location));
                    }
                    line.context_menu(|ui| {
                        if ui.button("Set as active dataset").clicked() {
                            load = Some(PathBuf::from(&info.file_location));
                            ui.close();
                        }
                        let inactive = !is_active(core, &name);
                        if ui
                            .add_enabled(inactive, egui::Button::new("Delete dataset"))
                            .clicked()
                        {
                            delete = Some(name.clone());
                            ui.close();
                        }
                    });
                });
            });
        if let Some(path) = load {
            core.act(Action::LoadDataset(path));
        }
        if let Some(name) = delete {
            self.confirm = Some(Confirm::Delete(name));
        }
    }
}

fn combo<'a>(ui: &mut Ui, id: &str, value: &mut String, options: impl Iterator<Item = &'a str>) {
    ComboBox::from_id_salt(id)
        .selected_text(value.as_str())
        .width(190.0)
        .show_ui(ui, |ui| {
            for option in options {
                ui.selectable_value(value, option.to_owned(), option);
            }
        });
    ui.end_row();
}

fn today() -> String {
    Local::now().date_naive().to_string()
}

fn file_name(info: &DatasetInfo) -> String {
    Path::new(&info.file_location)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Every readable dataset, newest collection first.
fn list(paths: &Paths, cache: &mut LocalSetCache) -> Vec<DatasetInfo> {
    match retrieve_local_set_list(paths, cache, None, None) {
        Ok((mut rows, errors)) => {
            for error in errors {
                log::warn!("dataset list: {error}");
            }
            rows.sort_by(|a, b| b.collection_date.cmp(&a.collection_date));
            rows
        }
        Err(error) => {
            log::error!("dataset list: {error}");
            Vec::new()
        }
    }
}

/// Whether `name` is on screen now.
fn is_loaded(core: &Core, name: &str) -> bool {
    match &core.current {
        Some(path) => path.file_name().is_some_and(|file| file == name),
        None => core.config.card_data.latest_dataset == name,
    }
}

/// The loaded dataset and the one saved for the next start; neither is deleted.
fn active_names(core: &Core) -> Vec<String> {
    let loaded = core.current.as_deref().and_then(Path::file_name);
    loaded
        .map(|name| name.to_string_lossy().into_owned())
        .into_iter()
        .chain([core.config.card_data.latest_dataset.clone()])
        .filter(|name| !name.is_empty())
        .collect()
}

fn is_active(core: &Core, name: &str) -> bool {
    active_names(core).iter().any(|active| active == name)
}

fn manifest_active_sets(manifest: &Value) -> Vec<String> {
    manifest
        .get("active_sets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|code| code.trim().to_owned())
        .filter(|code| !code.is_empty())
        .collect()
}

/// Set names: the live ones first in calendar order, then the rest.
fn set_options(sets: &SetDictionary, manifest: &Value) -> Vec<String> {
    let live = manifest_active_sets(manifest);
    let rank = |info: &SetInfo| {
        info.seventeenlands
            .iter()
            .chain([&info.set_code])
            .filter_map(|code| live.iter().position(|l| l == code))
            .min()
    };
    let mut active: Vec<(usize, &String)> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    for (name, info) in &sets.data {
        match rank(info) {
            Some(at) => active.push((at, name)),
            None => rest.push(name.clone()),
        }
    }
    active.sort_by_key(|(at, _)| *at);
    let mut options: Vec<String> = active.into_iter().map(|(_, name)| name.clone()).collect();
    if options.is_empty() {
        let latest = rest.iter().position(|name| {
            sets.data
                .get(name)
                .is_some_and(|info| info.set_code == sets.latest_set)
        });
        if let Some(at) = latest {
            let latest = rest.remove(at);
            options.push(latest);
        }
    }
    options.extend(rest);
    options
}

/// The names containing the typed text; all of them when none does.
fn matching<'a>(options: &'a [String], text: &str) -> Vec<&'a String> {
    let text = text.trim().to_lowercase();
    let found: Vec<&String> = options
        .iter()
        .filter(|name| name.to_lowercase().contains(&text))
        .collect();
    if found.is_empty() {
        options.iter().collect()
    } else {
        found
    }
}

/// The set the text names: an exact name, else the only name containing it.
fn match_set<'a>(options: &'a [String], text: &str) -> Option<&'a str> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    let exact = options.iter().find(|name| name.to_lowercase() == text);
    let mut partial = options
        .iter()
        .filter(|name| name.to_lowercase().contains(&text));
    exact
        .or_else(|| partial.next().filter(|_| partial.next().is_none()))
        .map(String::as_str)
}

fn formats(info: &SetInfo) -> Vec<String> {
    let mut formats = info.formats.clone();
    if formats.is_empty() {
        formats = LIMITED_TYPE_LIST.iter().map(|f| (*f).to_owned()).collect();
    }
    formats.sort();
    formats
}

/// The set list can be stuck on the placeholder date; the synced manifest
/// then knows when the set's data starts.
fn start_date(info: &SetInfo, manifest: &Value) -> String {
    if !info.start_date.is_empty() && info.start_date != START_DATE_DEFAULT {
        return info.start_date.clone();
    }
    manifest
        .get("datasets")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(key, _)| {
            let code = key.split('_').next().unwrap_or("");
            info.seventeenlands
                .iter()
                .any(|c| c.eq_ignore_ascii_case(code))
        })
        .filter_map(|(_, entry)| entry.get("start_date")?.as_str())
        .filter(|date| !date.is_empty())
        .min()
        .unwrap_or(START_DATE_DEFAULT)
        .to_owned()
}

fn date(label: &str, text: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .filter(|_| check_date(text))
        .ok_or_else(|| format!("{label} must be a past date like 2026-01-31."))
}

fn validate(form: &Form, sets: &SetDictionary) -> Result<Request, String> {
    let set = sets
        .data
        .get(&form.set)
        .filter(|info| !info.seventeenlands.is_empty())
        .ok_or("Choose a set from the list.")?;
    let games = match form.min_games.trim() {
        "" => "500",
        text => text,
    };
    let min_games = games
        .parse::<i32>()
        .ok()
        .filter(|_| games.bytes().all(|b| b.is_ascii_digit()))
        .ok_or("Min games must be a number.")?;
    let (start, end) = (form.start.trim(), form.end.trim());
    if date("Start date", start)? > date("End date", end)? {
        return Err("The start date is after the end date.".into());
    }
    Ok(Request {
        set: set.clone(),
        event: form.event.clone(),
        group: form.group.clone(),
        start: start.to_owned(),
        end: end.to_owned(),
        time_period: time_period_value(&form.period).to_owned(),
        min_games,
    })
}

/// The steps of Python's `_run_download_process`.
fn download(
    paths: Paths,
    database: String,
    request: &Request,
    reporter: &Arc<Reporter>,
) -> Result<Downloaded, String> {
    let directory = Some(PathBuf::from(database));
    let mut extractor = FileExtractor::new(directory, None, None, None, request.min_games, paths);
    // Reports go through a channel, so they need no hop to the UI thread.
    extractor.ui_progress =
        UIProgress::new(Some(reporter.clone()), Some(reporter.clone()), None, 0.0)
            .with_main_thread_check(|| true);
    extractor.clear_data();
    extractor.select_sets(request.set.clone());
    extractor.set_draft_type(&request.event);
    extractor.set_start_date(&request.start);
    extractor.set_end_date(&request.end);
    extractor.set_time_period(&request.time_period);
    extractor.set_user_group(&request.group);
    extractor.set_version(json!(3.0));
    if !extractor.retrieve_17lands_color_ratings().0 {
        return Err("Could not connect to 17Lands.".into());
    }
    let (success, message, _) = extractor.download_card_data(0);
    if !success {
        return Err(message);
    }
    let filename = extractor.export_card_data();
    Ok(Downloaded { filename, message })
}

/// Make a saved download the dataset to load; the status line to show.
fn finish(
    config: &mut Configuration,
    config_file: &Path,
    result: Result<Downloaded, String>,
) -> Result<String, String> {
    let Downloaded { filename, message } = result?;
    if filename.is_empty() {
        return Err("Could not save the dataset. Your previous one was kept.".into());
    }
    config.card_data.latest_dataset = filename;
    write_configuration(config, config_file);
    let status = if message.contains("Min Games") {
        "Downloaded (limited data)"
    } else {
        "Download successful"
    };
    Ok(format!("{status}. {message}"))
}

/// Set codes the manifest lists as live, plus those of the active datasets.
fn live_set_codes(manifest: &Value, active: &[String]) -> Vec<String> {
    let mut codes: Vec<String> = manifest_active_sets(manifest)
        .into_iter()
        .chain(
            active
                .iter()
                .filter_map(|name| name.split('_').next().map(str::to_owned)),
        )
        .map(|code| code.to_uppercase())
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

/// Dataset files of sets that are not live.
fn inactive(sets: &Path, active: &[String], live: &[String]) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(sets)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            let code = name.split('_').next().unwrap_or("").to_uppercase();
            name.ends_with(DATASET_SUFFIX) && !active.contains(name) && !live.contains(&code)
        })
        .collect();
    names.sort();
    names
}

/// Exclude, then delete. Nothing is removed unless the exclusion was saved,
/// and only dataset files directly inside `sets` are touched.
fn delete(
    sets: &Path,
    config: &mut Configuration,
    config_file: &Path,
    excluded: &Excluded,
    names: &[String],
) -> Result<usize, String> {
    let names: Vec<&String> = names
        .iter()
        .filter(|name| {
            name.ends_with(DATASET_SUFFIX)
                && Path::new(name)
                    .file_name()
                    .is_some_and(|f| f == name.as_str())
        })
        .collect();
    let previous = config.card_data.excluded_datasets.clone();
    for name in &names {
        if !config.card_data.excluded_datasets.contains(name) {
            config.card_data.excluded_datasets.push((*name).clone());
        }
    }
    if !write_configuration(config, config_file) {
        config.card_data.excluded_datasets = previous;
        return Err("Could not save the settings, so no file was removed.".into());
    }
    // The sync checks the exclusions and installs its file under this lock, so
    // it cannot put a file back after it was removed here.
    let _guard = CONFIG_LOCK.lock();
    set_excluded(excluded, &config.card_data.excluded_datasets);
    let mut removed = 0;
    let mut failures = Vec::new();
    for name in names {
        match fs::remove_file(sets.join(name)) {
            Ok(()) => removed += 1,
            Err(error) => failures.push(format!("{name}: {error}")),
        }
    }
    if failures.is_empty() {
        Ok(removed)
    } else {
        Err(format!(
            "Removed {removed} dataset(s). Could not remove {}. Their automatic downloads are off.",
            failures.join(", ")
        ))
    }
}

fn restore(
    config: &mut Configuration,
    config_file: &Path,
    excluded: &Excluded,
) -> Result<(), String> {
    let previous = std::mem::take(&mut config.card_data.excluded_datasets);
    if !write_configuration(config, config_file) {
        config.card_data.excluded_datasets = previous;
        return Err("Could not save the settings.".into());
    }
    set_excluded(excluded, &[]);
    Ok(())
}

fn set_excluded(excluded: &Excluded, names: &[String]) {
    *excluded.lock().unwrap_or_else(|e| e.into_inner()) = names.to_vec();
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct Folder {
        root: tempfile::TempDir,
        sets: PathBuf,
        config: Configuration,
        config_file: PathBuf,
        excluded: Excluded,
    }

    fn folder(files: &[&str]) -> Folder {
        let root = tempfile::tempdir().unwrap();
        let sets = root.path().join("Sets");
        fs::create_dir(&sets).unwrap();
        for name in files {
            fs::write(sets.join(name), "{}").unwrap();
        }
        Folder {
            config_file: root.path().join("config.json"),
            root,
            sets,
            config: Configuration::default(),
            excluded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    impl Folder {
        fn delete(&mut self, names: &[&str]) -> Result<usize, String> {
            let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
            delete(
                &self.sets,
                &mut self.config,
                &self.config_file,
                &self.excluded,
                &names,
            )
        }
    }

    const HOB: &str = "HOB_PremierDraft_All_Data.json";
    const MSH: &str = "MSH_QuickDraft_All_Data.json";

    // test_delete_dataset_success
    #[test]
    fn deleting_excludes_the_file_everywhere() {
        let mut f = folder(&[HOB, MSH]);
        assert_eq!(f.delete(&[HOB]), Ok(1));
        assert!(!f.sets.join(HOB).exists());
        assert!(f.sets.join(MSH).exists());
        assert_eq!(f.config.card_data.excluded_datasets, [HOB]);
        assert_eq!(*f.excluded.lock().unwrap(), [HOB]);
        let saved = fs::read_to_string(&f.config_file).unwrap();
        assert!(saved.contains(HOB));
    }

    #[test]
    fn an_install_that_already_passed_its_check_is_removed_too() {
        let mut f = folder(&[HOB]);
        let (locked, wait) = mpsc::channel();
        let (sets, excluded) = (f.sets.clone(), Arc::clone(&f.excluded));
        // What the sync does at the end of a download.
        let sync = std::thread::spawn(move || {
            let _guard = CONFIG_LOCK.lock();
            assert!(excluded.lock().unwrap().is_empty());
            locked.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
            fs::write(sets.join(HOB), "new").unwrap();
        });
        wait.recv().unwrap();
        assert_eq!(f.delete(&[HOB]), Ok(1));
        sync.join().unwrap();
        assert!(!f.sets.join(HOB).exists());
    }

    // test_delete_dataset_requires_saved_exclusion
    #[test]
    fn nothing_is_removed_when_the_exclusion_cannot_be_saved() {
        let mut f = folder(&[HOB]);
        f.config_file = f.sets.clone();
        assert!(f.delete(&[HOB]).is_err());
        assert!(f.sets.join(HOB).exists());
        assert!(f.config.card_data.excluded_datasets.is_empty());
        assert!(f.excluded.lock().unwrap().is_empty());
    }

    #[test]
    fn only_dataset_files_inside_the_sets_folder_are_deleted() {
        let mut f = folder(&["custom_cards.json", "local_manifest.json"]);
        let outside = f.root.path().join(HOB);
        fs::write(&outside, "{}").unwrap();
        let escape = format!("../{HOB}");
        let absolute = outside.to_string_lossy().into_owned();
        assert_eq!(
            f.delete(&[
                "custom_cards.json",
                "local_manifest.json",
                &escape,
                &absolute
            ]),
            Ok(0)
        );
        assert!(outside.exists());
        assert!(f.sets.join("custom_cards.json").exists());
        assert!(f.sets.join("local_manifest.json").exists());
        assert!(f.config.card_data.excluded_datasets.is_empty());
    }

    // test_clear_inactive_datasets_reports_partial_failure
    #[test]
    fn a_file_that_cannot_be_removed_is_reported_and_stays_excluded() {
        let mut f = folder(&[MSH]);
        fs::create_dir(f.sets.join(HOB)).unwrap();
        let error = f.delete(&[HOB, MSH]).unwrap_err();
        assert!(error.starts_with("Removed 1 dataset(s)"), "{error}");
        assert_eq!(f.config.card_data.excluded_datasets, [HOB, MSH]);
    }

    // test_clear_inactive_datasets_keeps_active_and_other_files
    #[test]
    fn clearing_keeps_live_sets_the_active_file_and_other_files() {
        let active = "OTJ_PremierDraft_All_Data.json";
        let f = folder(&[
            active,
            "OTJ_QuickDraft_All_Data.json",
            "FRA_TradDraft_Top_Data.json",
            HOB,
            MSH,
            "local_manifest.json",
            "custom_cards.json",
            "notes.txt",
        ]);
        fs::create_dir(f.sets.join("DIR_PremierDraft_All_Data.json")).unwrap();
        let active = [active.to_owned()];
        let live = live_set_codes(&json!({"active_sets": ["FRA", " "]}), &active);
        assert_eq!(live, ["FRA", "OTJ"]);
        assert_eq!(inactive(&f.sets, &active, &live), [HOB, MSH]);
    }

    // test_restore_deleted_datasets
    #[test]
    fn restoring_clears_both_exclusion_lists() {
        let mut f = folder(&[HOB]);
        f.delete(&[HOB]).unwrap();
        restore(&mut f.config, &f.config_file, &f.excluded).unwrap();
        assert!(f.config.card_data.excluded_datasets.is_empty());
        assert!(f.excluded.lock().unwrap().is_empty());
        assert!(!fs::read_to_string(&f.config_file).unwrap().contains(HOB));
    }

    // test_download_only_activates_saved_dataset
    #[test]
    fn only_a_saved_download_becomes_active() {
        let mut f = folder(&[]);
        f.config.card_data.latest_dataset = "previous".into();
        let result = |filename: &str| {
            Ok(Downloaded {
                filename: filename.into(),
                message: "Min Games not reached".into(),
            })
        };
        assert!(finish(&mut f.config, &f.config_file, result("")).is_err());
        assert!(finish(&mut f.config, &f.config_file, Err("offline".into())).is_err());
        assert_eq!(f.config.card_data.latest_dataset, "previous");
        assert!(!f.config_file.exists());
        let status = finish(&mut f.config, &f.config_file, result(HOB)).unwrap();
        assert!(status.starts_with("Downloaded (limited data)"));
        assert_eq!(f.config.card_data.latest_dataset, HOB);
    }

    fn set(code: &str, start: &str) -> SetInfo {
        SetInfo {
            seventeenlands: vec![code.into()],
            set_code: code.into(),
            start_date: start.into(),
            ..SetInfo::default()
        }
    }

    fn sets(list: &[(&str, &str)]) -> SetDictionary {
        SetDictionary {
            data: list
                .iter()
                .map(|(name, code)| ((*name).to_owned(), set(code, "2024-04-16")))
                .collect(),
            latest_set: list.last().map_or("", |(_, code)| code).to_owned(),
            ..SetDictionary::default()
        }
    }

    #[test]
    fn live_sets_come_first_else_the_latest() {
        let sets = sets(&[("A", "AAA"), ("B", "BBB"), ("C", "CCC")]);
        let manifest = json!({"active_sets": ["CCC", "BBB"]});
        assert_eq!(set_options(&sets, &manifest), ["C", "B", "A"]);
        assert_eq!(set_options(&sets, &json!({})), ["C", "A", "B"]);
    }

    // TestDownloadSetPicker
    #[test]
    fn typed_text_names_a_set_only_when_it_is_unambiguous() {
        let options: Vec<String> = ["Set 1", "Set 11", "Outlaws of Thunder Junction"]
            .map(str::to_owned)
            .into();
        assert_eq!(match_set(&options, "set 1"), Some("Set 1"));
        assert_eq!(match_set(&options, "thunder"), Some(options[2].as_str()));
        assert_eq!(match_set(&options, "set"), None);
        assert_eq!(match_set(&options, "nothing"), None);
        assert_eq!(match_set(&options, ""), None);
        assert_eq!(matching(&options, "thunder"), [&options[2]]);
        assert_eq!(matching(&options, "nothing").len(), 3);
    }

    // test_resolve_start_date_*
    #[test]
    fn a_placeholder_start_date_falls_back_to_the_manifest() {
        let manifest = json!({"datasets": {
            "MSH_PremierDraft_All": {"start_date": "2026-06-23"},
            "MSH_TradDraft_All": {"start_date": "2026-06-24"},
            "TMT_PremierDraft_All": {"start_date": "2026-03-03"},
        }});
        let stuck = set("MSH", START_DATE_DEFAULT);
        assert_eq!(start_date(&stuck, &manifest), "2026-06-23");
        assert_eq!(start_date(&stuck, &json!({})), START_DATE_DEFAULT);
        assert_eq!(
            start_date(&set("MSH", "2025-01-01"), &manifest),
            "2025-01-01"
        );
    }

    #[test]
    fn the_form_is_checked_before_anything_is_downloaded() {
        let sets = sets(&[("Outlaws", "OTJ")]);
        let form = || Form {
            set: "Outlaws".into(),
            start: "2024-04-16".into(),
            end: "2024-05-01".into(),
            min_games: String::new(),
            period: "Last Two Weeks".into(),
            ..Form::default()
        };
        let request = validate(&form(), &sets).unwrap();
        assert_eq!(request.min_games, 500);
        assert_eq!(request.time_period, "LAST_TWO_WEEKS");
        let fails = |change: fn(&mut Form)| {
            let mut form = form();
            change(&mut form);
            validate(&form, &sets).unwrap_err()
        };
        // test_threshold_sanitization
        assert!(fails(|f| f.min_games = "abc".into()).contains("number"));
        assert!(fails(|f| f.min_games = "-5".into()).contains("number"));
        assert!(fails(|f| f.set = "Nope".into()).contains("set"));
        assert!(fails(|f| f.start = "soon".into()).contains("Start date"));
        assert!(fails(|f| f.end = "2999-01-01".into()).contains("End date"));
        assert!(fails(|f| f.end = "2024-01-01".into()).contains("after"));
    }

    /// Needs the network: `cargo test -p mtga_app live_download -- --ignored`.
    #[test]
    #[ignore = "downloads from 17Lands"]
    fn live_download_saves_a_loadable_dataset() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::new(root.path(), root.path());
        for folder in [paths.sets_folder(), paths.temp_folder()] {
            fs::create_dir_all(folder).unwrap();
        }
        let request = Request {
            set: SetInfo {
                arena: vec!["TDM".into()],
                scryfall: vec!["TDM".into()],
                seventeenlands: vec!["TDM".into()],
                set_code: "TDM".into(),
                ..SetInfo::default()
            },
            event: "PremierDraft".into(),
            group: "All".into(),
            start: "2025-04-08".into(),
            end: today(),
            time_period: time_period_value(TIME_PERIOD_DEFAULT_LABEL).to_owned(),
            min_games: 500,
        };
        let database = std::env::var("MTGA_DATA").unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        let reporter = Arc::new(Reporter(tx, egui::Context::default()));
        let saved = download(paths.clone(), database, &request, &reporter).unwrap();
        assert!(
            rx.try_iter()
                .any(|e| matches!(e, Event::Progress(p) if p > 0.0))
        );
        let file = paths.sets_folder().join(&saved.filename);
        let session = crate::session::Session::load(&file, &paths, None).unwrap();
        println!("{}: {}", saved.filename, saved.message);
        assert!(session.draftable_ids().len() > 200);
    }
}
