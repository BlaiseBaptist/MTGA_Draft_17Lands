//! The egui app: window layout, background work and the actions panels ask
//! for. Data work lives in `session`, `live` and `sync`.
//!
//! Layout follows the Python dashboard: menu and top bar, the current pack
//! with the seen cards below it, a collapsible sidebar, and bottom tabs.

mod card_table;
mod charts;
mod compare;
mod core;
mod custom_deck;
mod datasets;
mod deck_panel;
mod deck_view;
mod dialogs;
mod menu;
mod overlay;
mod pool;
mod recap;
mod sealed;
mod settings;
mod sidebar;
mod tabs;
#[cfg(test)]
mod tests;
mod tier_lists;
mod top_bar;
mod widgets;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use eframe::egui::{self, Frame, Margin, Panel, RichText, ViewportCommand, WindowLevel};
use mtga_core::configuration::Configuration;
use mtga_core::constants::{self, UI_SIZE_DICT, lookup};
use mtga_core::limited_sets::SetDictionary;
use mtga_core::notifications::update_latest_dataset;
use mtga_core::paths::Paths;

use crate::catalog;
use crate::draft::{DemoDraft, DraftKey, DraftSnapshot};
use crate::images::ImageCache;
use crate::live::{self, Command, LiveDraft};
use crate::resolver::Resolver;
use crate::session::{Analysis, Session};
use crate::sync;
use crate::theme;
use crate::tiers::Tiers;

use self::card_table::{Table, TableRow};
use self::core::{Action, Core};
use self::tabs::Tab;

/// Sidebar visibility in `collapsible_states`, as the Python app stores it.
const SIDEBAR_KEY: &str = "sidebar_panel";

/// How to run the demo draft.
#[derive(Debug, Clone)]
pub struct DemoOptions {
    pub dataset: PathBuf,
    pub pool: usize,
    pub seed: u64,
}

/// Everything the app needs from `main`.
pub struct Config {
    pub paths: Paths,
    pub settings: Configuration,
    pub config_file: PathBuf,
    /// `Some` runs the demo draft instead of reading Arena's log.
    pub demo: Option<DemoOptions>,
    pub live: Option<live::Config>,
    /// Allow network access nobody asked for (set list, card names, sync).
    pub online: bool,
    /// Refresh the official datasets now.
    pub sync: bool,
    pub overlay: bool,
    /// Shown once in the status line.
    pub notice: Option<String>,
}

/// Interface state that is not data.
struct UiState {
    /// Name of the card picked in the pack table.
    selected: Option<String>,
    tab: Tab,
    tabs_visible: bool,
    sidebar_visible: bool,
    overlay: bool,
    overlay_tab: overlay::OverlayTab,
}

struct Loading {
    path: PathBuf,
    done: Receiver<Result<Session, String>>,
}

#[derive(Default)]
struct Panels {
    datasets: datasets::DatasetsPanel,
    pool: pool::PoolPanel,
    deck: deck_panel::DeckPanel,
    custom: custom_deck::CustomDeckPanel,
    compare: compare::ComparePanel,
    tiers: tier_lists::TierListsPanel,
    recap: recap::RecapPanel,
    sealed: sealed::SealedStudio,
    settings: settings::SettingsWindow,
    menu: menu::MenuState,
}

pub struct MtgaApp {
    core: Core,
    panels: Panels,
    ui: UiState,
    live: Option<LiveDraft>,
    /// The latest report of the log worker.
    update: live::Update,
    /// What the log worker is busy with.
    activity: String,
    demo: Option<DemoDraft>,
    demo_options: Option<DemoOptions>,
    resolver: Resolver,
    loading: Option<Loading>,
    /// The dataset that did not load, and its modification time. Tried again
    /// when it changes.
    failed: Option<(PathBuf, Option<SystemTime>)>,
    /// The user's dataset choice, and the event it was made for.
    chosen: Option<((String, String), PathBuf)>,
    /// Modification time of the loaded dataset, to notice a sync.
    loaded_at: Option<SystemTime>,
    syncing: Option<Receiver<sync::Event>>,
    sync_status: String,
    notice: Option<String>,
    error: Option<String>,
}

impl MtgaApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config: Config) -> Self {
        let ctx = cc.egui_ctx.clone();
        let repaint = |ctx: &egui::Context| {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let database = database_path(&config.settings);
        let sidebar = config.settings.settings.collapsible_states.get(SIDEBAR_KEY);
        let ui = UiState {
            selected: None,
            tab: Tab::default(),
            tabs_visible: true,
            sidebar_visible: sidebar.copied().unwrap_or(true),
            overlay: config.overlay,
            overlay_tab: overlay::OverlayTab::default(),
        };
        let excluded = config.settings.card_data.excluded_datasets.clone();
        let mut app = Self {
            core: Core {
                files: catalog::scan_dir(&config.paths.sets_folder()),
                excluded: Arc::new(Mutex::new(excluded)),
                sets: SetDictionary::default(),
                tiers: Tiers::load(&config.paths, ""),
                current: None,
                session: Session::empty(&config.paths, database),
                snapshot: DraftSnapshot::default(),
                draft: DraftKey::default(),
                analysis: Analysis::default(),
                images: ImageCache::new(&ctx, config.paths.temp_folder().join("CardImages")),
                actions: Vec::new(),
                online: config.online,
                paths: config.paths,
                config: config.settings,
                config_file: config.config_file,
            },
            panels: Panels::default(),
            ui,
            live: config.live.map(|c| LiveDraft::spawn(c, repaint(&ctx))),
            update: live::Update::default(),
            activity: String::new(),
            demo: None,
            demo_options: config.demo,
            resolver: Resolver::spawn(config.online, repaint(&ctx)),
            loading: None,
            failed: None,
            chosen: None,
            loaded_at: None,
            syncing: None,
            sync_status: String::new(),
            notice: config.notice,
            error: None,
        };
        app.apply_theme(&ctx);
        app.reanalyze();
        if let Some(demo) = &app.demo_options {
            let path = demo.dataset.clone();
            if let Some(file) = catalog::describe(&path)
                && !app.core.files.iter().any(|f| f.path == path)
            {
                app.core.files.insert(0, file);
            }
            app.load_dataset(&ctx, &path);
        }
        if app.core.files.is_empty() {
            app.ui.tab = Tab::Datasets;
        }
        if config.sync {
            app.start_sync(&ctx);
        }
        app
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        let settings = &self.core.config.settings;
        let scale = lookup(UI_SIZE_DICT, settings.ui_size.as_str()).unwrap_or(1.0);
        theme::apply(ctx, &settings.theme, scale as f32);
        let level = if settings.always_on_top {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        };
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
    }

    /// Load a dataset on a worker thread; the window keeps running meanwhile.
    fn load_dataset(&mut self, ctx: &egui::Context, path: &Path) {
        let (tx, done) = mpsc::channel();
        let (path, ctx) = (path.to_path_buf(), ctx.clone());
        let (worker_path, paths) = (path.clone(), self.core.paths.clone());
        let database = database_path(&self.core.config);
        std::thread::spawn(move || {
            let _ = tx.send(Session::load(&worker_path, &paths, database));
            ctx.request_repaint();
        });
        self.error = None;
        self.failed = None;
        self.loading = Some(Loading { path, done });
    }

    fn poll_loading(&mut self) {
        let Some(loading) = &self.loading else { return };
        let result = match loading.done.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the dataset loader stopped".into()),
        };
        let path = std::mem::take(&mut self.loading)
            .expect("checked above")
            .path;
        match result {
            Ok(session) => {
                if let Some(options) = &self.demo_options {
                    let event = catalog::describe(&path).map(|f| f.event);
                    self.demo = Some(DemoDraft::new(
                        session.draftable_ids(),
                        &event.unwrap_or_default(),
                        options.pool,
                        options.seed,
                    ));
                }
                self.loaded_at = modified(&path);
                self.core.session = session;
                if update_latest_dataset(&mut self.core.config, &path) {
                    self.core.save_config();
                }
                self.core.current = Some(path);
                self.dataset_replaced();
            }
            Err(err) => {
                log::error!("loading {}: {err}", path.display());
                self.error = Some(err);
                self.failed = Some((path.clone(), modified(&path)));
                // After a choice that fails, the event's own dataset stays.
                if self.chosen.take_if(|(_, chosen)| *chosen == path).is_none() {
                    self.unload_dataset();
                } else if self.core.current.is_none() {
                    // The choice replaced the event's own load; start it again.
                    self.notice = self.error.take();
                    self.core.act(Action::DatasetsChanged);
                }
            }
        }
    }

    /// Show cards without statistics rather than another event's.
    fn unload_dataset(&mut self) {
        self.loading = None;
        self.loaded_at = None;
        if self.core.current.take().is_some() {
            let database = database_path(&self.core.config);
            self.core.session = Session::empty(&self.core.paths, database);
            self.dataset_replaced();
        }
    }

    fn dataset_replaced(&mut self) {
        self.panels.deck.dataset_changed();
        self.panels.custom.dataset_changed();
        self.panels.compare.dataset_changed();
        self.panels.sealed.dataset_changed();
        self.load_tiers();
        self.reanalyze();
    }

    /// Tier lists for the event's set, or the loaded dataset's.
    fn load_tiers(&mut self) {
        let set = if self.core.snapshot.set.is_empty() {
            self.core.current_file().map(|f| f.set.clone())
        } else {
            Some(self.core.snapshot.set.clone())
        };
        self.core.tiers = Tiers::load(&self.core.paths, &set.unwrap_or_default());
    }

    fn event(&self) -> (String, String) {
        let snapshot = &self.core.snapshot;
        (snapshot.set.clone(), snapshot.event.clone())
    }

    /// Load the dataset that belongs to the event on screen: the user's choice
    /// for this event, else the matching file, else (outside a draft) the one
    /// used last.
    fn match_dataset(&mut self, ctx: &egui::Context) {
        if self.demo_options.is_some() {
            return;
        }
        let event = self.event();
        if self
            .chosen
            .as_ref()
            .is_some_and(|(for_event, path)| *for_event != event || !path.is_file())
        {
            self.chosen = None;
        }
        let latest = &self.core.config.card_data.latest_dataset;
        let wanted = match &self.chosen {
            Some((_, path)) => Some(path.clone()),
            None if event.0.is_empty() => {
                let last = self.core.files.iter().find(|file| {
                    file.path
                        .file_name()
                        .is_some_and(|name| name == latest.as_str())
                });
                last.map(|file| file.path.clone())
            }
            None => catalog::for_event(&self.core.files, &self.core.snapshot, latest),
        };
        let Some(wanted) = wanted else {
            self.error = None;
            self.unload_dataset();
            return;
        };
        if self.failed.as_ref() == Some(&(wanted.clone(), modified(&wanted))) {
            self.unload_dataset();
            return;
        }
        let target = self
            .loading
            .as_ref()
            .map(|l| &l.path)
            .or(self.core.current.as_ref());
        let stale = self.loading.is_none() && self.loaded_at != modified(&wanted);
        if target != Some(&wanted) || stale {
            if self.core.current.as_ref() != Some(&wanted) {
                // Another event's numbers must not show meanwhile.
                self.unload_dataset();
            }
            self.load_dataset(ctx, &wanted);
        }
    }

    fn poll_draft(&mut self, ctx: &egui::Context) {
        if let Some(demo) = &mut self.demo {
            if let Some(snapshot) = demo.poll() {
                self.core.show_snapshot(snapshot);
                self.reanalyze();
            }
            return;
        }
        let Some(live) = &self.live else { return };
        let news = live.poll();
        if let Some(status) = news.status {
            self.activity = status;
        }
        if let Some(sets) = news.sets {
            self.core.sets = sets;
        }
        if let Some(update) = news.update {
            let before = self.event();
            self.core.show_snapshot(update.snapshot.clone());
            self.update = update;
            if self.event() != before {
                self.load_tiers();
            }
            self.match_dataset(ctx);
            self.reanalyze();
        }
    }

    fn poll_names(&mut self, ctx: &egui::Context) {
        if self.core.session.resolve(&mut self.resolver) {
            self.reanalyze();
        }
        if self.core.session.resolving() {
            // Failed lookups are retried after a pause.
            ctx.request_repaint_after(Duration::from_secs(5));
        }
    }

    fn start_sync(&mut self, ctx: &egui::Context) {
        if self.syncing.is_none() {
            self.sync_status = "Checking for dataset updates…".into();
            let ctx = ctx.clone();
            self.syncing = Some(sync::spawn(
                &self.core.paths.sets_folder(),
                Arc::clone(&self.core.excluded),
                move || ctx.request_repaint(),
            ));
        }
    }

    fn poll_sync(&mut self) {
        let Some(events) = &self.syncing else { return };
        loop {
            match events.try_recv() {
                Ok(sync::Event::Progress(message)) => self.sync_status = message,
                Ok(sync::Event::Finished(result)) => {
                    match result {
                        Ok(()) => self.sync_status = "Datasets are up to date.".into(),
                        Err(error) => {
                            log::error!("dataset sync: {error}");
                            self.sync_status =
                                format!("Dataset sync failed, using local data: {error}");
                        }
                    }
                    self.core.act(Action::DatasetsChanged);
                    break;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        self.syncing = None;
    }

    fn reanalyze(&mut self) {
        let (players, cards_per_pick) = if self.live.is_some() && self.update.players > 0 {
            (self.update.players, self.update.cards_per_pick)
        } else {
            (8, 1)
        };
        let core = &mut self.core;
        core.analysis = core.session.analyze(
            &core.snapshot,
            cards_per_pick,
            players,
            &core.config.settings,
        );
        self.ui.selected = None;
    }

    fn run_actions(&mut self, ctx: &egui::Context) {
        // Actions may queue follow-ups; those run too.
        while !self.core.actions.is_empty() {
            for action in std::mem::take(&mut self.core.actions) {
                self.run_action(ctx, action);
            }
        }
    }

    fn run_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::LoadDataset(path) => {
                self.chosen = Some((self.event(), path.clone()));
                self.load_dataset(ctx, &path);
            }
            Action::DatasetsChanged => {
                self.core.files = catalog::scan_dir(&self.core.paths.sets_folder());
                if let Some(live) = &self.live {
                    let codes = self.core.files.iter().map(|f| f.set.clone()).collect();
                    live.send(Command::KnownSets(codes));
                }
                self.match_dataset(ctx);
            }
            Action::SyncDatasets => self.start_sync(ctx),
            Action::TiersChanged => {
                self.load_tiers();
                self.reanalyze();
            }
            Action::Reanalyze => self.reanalyze(),
            Action::ApplyTheme => self.apply_theme(ctx),
            Action::DatabaseChanged => {
                let database = database_path(&self.core.config);
                self.core.session.set_database(database);
                self.reanalyze();
            }
            Action::Log(command) => {
                if let Some(live) = &self.live {
                    live.send(command);
                }
            }
            Action::ShowTab(tab) => {
                self.ui.tab = tab;
                self.ui.tabs_visible = true;
            }
            Action::Compare(card) => {
                self.panels.compare.add(card);
                self.core.act(Action::ShowTab(Tab::Comparisons));
            }
            Action::EditDeck { deck, sideboard } => {
                self.panels.custom.import(deck, sideboard);
                self.core.act(Action::ShowTab(Tab::CustomDeck));
            }
            Action::SealedStudio(pool) => self.panels.sealed.open(pool, &mut self.core),
            Action::PracticeSealed { import } => self.panels.sealed.practice(import),
            Action::OpenSettings => self.panels.settings.open(&self.core),
            Action::MiniMode(on) => {
                self.ui.overlay = on;
                let size = if on { [380.0, 560.0] } else { [1280.0, 800.0] };
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size.into()));
            }
            Action::ToggleSidebar => {
                self.ui.sidebar_visible = !self.ui.sidebar_visible;
                self.core
                    .config
                    .settings
                    .collapsible_states
                    .insert(SIDEBAR_KEY.into(), self.ui.sidebar_visible);
                self.core.save_config();
            }
            Action::Notice(text) => self.notice = Some(text),
        }
    }

    /// Whether the draft on screen is finished (Python's recap conditions).
    fn finished(&self) -> bool {
        let taken = self.core.analysis.taken.len();
        let event = self.core.snapshot.event.as_str();
        if event.contains("Sealed") {
            return taken >= 40;
        }
        let is_draft = lookup(constants::LIMITED_TYPES_DICT, event).is_some();
        is_draft && taken >= self.core.analysis.expected_picks.max(1)
    }
}

fn database_path(config: &Configuration) -> Option<PathBuf> {
    let folder = &config.settings.database_location;
    (!folder.is_empty()).then(|| PathBuf::from(folder))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

impl eframe::App for MtgaApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_loading();
        self.poll_draft(&ctx);
        self.poll_names(&ctx);
        self.poll_sync();
        self.run_actions(&ctx);

        if self.ui.overlay {
            egui::CentralPanel::default().show(ui, |ui| self.overlay(ui));
        } else {
            self.dashboard(ui);
        }
        self.panels.settings.show(&ctx, &mut self.core);
        self.panels.sealed.show(&ctx, &mut self.core);
        self.panels.menu.poll(&mut self.core);
        // Downloads finish even while their tab is hidden.
        self.panels.datasets.poll(&mut self.core);
        self.panels.tiers.poll(&mut self.core);
        self.run_actions(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.core.save_config();
    }
}

impl MtgaApp {
    fn dashboard(&mut self, ui: &mut egui::Ui) {
        let chrome = Frame::new()
            .fill(theme::bg_panel())
            .inner_margin(Margin::symmetric(10, 6));
        let plain = |margin| {
            Frame::new()
                .fill(theme::bg())
                .inner_margin(Margin::same(margin))
        };
        self.remember_size(ui.ctx());

        Panel::top("top_bar").frame(chrome).show(ui, |ui| {
            self.menu_bar(ui);
            self.top_bar(ui);
        });
        if self.ui.tabs_visible {
            Panel::bottom("tabs")
                .resizable(true)
                .default_size(280.0)
                .min_size(120.0)
                .frame(plain(6))
                .show(ui, |ui| self.tabs(ui));
        } else {
            Panel::bottom("tabs_collapsed")
                .frame(chrome)
                .show(ui, |ui| self.tab_strip_collapsed(ui));
        }
        if self.finished() {
            egui::CentralPanel::default()
                .frame(plain(8))
                .show(ui, |ui| self.panels.recap.show(ui, &mut self.core));
            return;
        }
        if self.ui.sidebar_visible {
            Panel::right("sidebar")
                .resizable(true)
                .default_size(300.0)
                .min_size(220.0)
                .frame(plain(8))
                .show(ui, |ui| self.sidebar(ui));
        }
        if !self.core.analysis.missing.is_empty() {
            Panel::bottom("seen_cards")
                .resizable(true)
                .default_size(150.0)
                .min_size(80.0)
                .frame(plain(8))
                .show(ui, |ui| self.seen_cards(ui, "missing_table"));
        }
        egui::CentralPanel::default()
            .frame(plain(8))
            .show(ui, |ui| {
                widgets::section_title(ui, "LIVE PACK: TACTICAL EVALUATION");
                ui.add_space(4.0);
                self.pack(ui, "pack_table");
            });
    }

    /// Keep the window size in the settings; `on_exit` writes them.
    fn remember_size(&mut self, ctx: &egui::Context) {
        let size = ctx.input(|i| i.viewport().inner_rect).map(|r| r.size());
        if let Some(size) = size.filter(|s| s.x >= 100.0 && s.y >= 100.0) {
            let zoom = ctx.zoom_factor();
            self.core.config.settings.main_window_geometry =
                format!("{:.0}x{:.0}", size.x * zoom, size.y * zoom);
        }
    }

    fn seen_cards(&mut self, ui: &mut egui::Ui, view: &str) {
        widgets::section_title(ui, "SEEN CARDS (WHEEL TRACKER)");
        let missing = &self.core.analysis.missing;
        let rows: Vec<TableRow> = missing.iter().cloned().map(TableRow::new).collect();
        Table::new(view).show(ui, &rows, &mut self.core);
    }

    fn pack(&mut self, ui: &mut egui::Ui, view: &str) {
        if self.core.analysis.unknown_ids > 0 {
            let text = format!(
                "Looking up {} card(s) the dataset does not know…",
                self.core.analysis.unknown_ids
            );
            ui.label(RichText::new(text).color(theme::WARNING));
        }
        if self.core.analysis.rows.is_empty() {
            self.pack_placeholder(ui);
            return;
        }
        let rows: Vec<TableRow> = self.core.analysis.rows.iter().map(TableRow::from).collect();
        let selected = self
            .selected_row()
            .map(|row| row.card.name_or_empty().to_owned());
        let response =
            Table::new(view)
                .selected(selected.as_deref())
                .show(ui, &rows, &mut self.core);
        if let Some(index) = response.clicked {
            self.ui.selected = rows[index].card.name.clone();
        }
        if let (Some(index), Some(demo)) = (response.double_clicked, &mut self.demo) {
            demo.pick(&self.core.analysis.rows[index].id);
        }
    }

    /// The selected pack row, defaulting to the advisor's top pick.
    fn selected_row(&self) -> Option<&crate::session::PackRow> {
        let rows = &self.core.analysis.rows;
        rows.iter()
            .find(|row| self.ui.selected.is_some() && row.card.name == self.ui.selected)
            .or_else(|| rows.first())
    }

    fn pack_placeholder(&mut self, ui: &mut egui::Ui) {
        let snapshot = &self.core.snapshot;
        let (title, hint) = if self.loading.is_some() {
            (
                "Loading dataset…".to_owned(),
                "Reading the 17Lands file.".to_owned(),
            )
        } else if self.core.files.is_empty() {
            (
                "No datasets yet".to_owned(),
                "Download one in the Datasets tab, or sync the official ones.".to_owned(),
            )
        } else if snapshot.pack_number > 0 {
            (
                format!(
                    "Pack {} Pick {}",
                    snapshot.pack_number, snapshot.pick_number
                ),
                "Waiting for the next pack…".to_owned(),
            )
        } else if !snapshot.set.is_empty() {
            (
                format!("Draft started: {} {}", snapshot.set, snapshot.event),
                "Waiting for pack data to appear in the log…".to_owned(),
            )
        } else {
            (
                "Waiting for draft to begin…".to_owned(),
                "In Arena, turn on Options > Account > Detailed Logs (Plugin Support).".to_owned(),
            )
        };
        ui.vertical_centered(|ui| {
            ui.add_space(40.0);
            ui.label(RichText::new(title).size(18.0).strong());
            ui.add_space(4.0);
            ui.label(RichText::new(hint).color(theme::text_muted()));
            if self.loading.is_some() || !self.activity.is_empty() {
                ui.add_space(8.0);
                ui.spinner();
            }
        });
    }
}
