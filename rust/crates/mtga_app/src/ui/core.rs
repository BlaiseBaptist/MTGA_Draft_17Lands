//! State every part of the window shares, and the requests panels send back.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use mtga_core::card::Card;
use mtga_core::configuration::{Configuration, write_configuration};
use mtga_core::limited_sets::SetDictionary;
use mtga_core::paths::Paths;

use super::tabs::Tab;
use crate::catalog::DatasetFile;
use crate::draft::{DraftKey, DraftSnapshot};
use crate::images::ImageCache;
use crate::live;
use crate::session::{Analysis, Session};
use crate::sync::Excluded;
use crate::tiers::Tiers;

/// Work a panel cannot do itself; the app runs it at the end of the frame.
pub enum Action {
    /// Load this dataset file now, for the event on screen.
    LoadDataset(PathBuf),
    /// Files in the Sets folder changed.
    DatasetsChanged,
    /// Refresh the official datasets in the background.
    SyncDatasets,
    TiersChanged,
    /// Settings that affect scores or tables changed.
    Reanalyze,
    ApplyTheme,
    /// Arena's data folder changed.
    DatabaseChanged,
    Log(live::Command),
    ShowTab(Tab),
    Compare(Arc<Card>),
    /// Open a deck in the Custom Deck tab.
    EditDeck {
        deck: Vec<Card>,
        sideboard: Vec<Card>,
    },
    /// Open Sealed Studio on this pool (one entry per copy or with counts).
    SealedStudio(Vec<Card>),
    OpenSettings,
    /// Practice pool dialog; `true` imports from pasted text.
    PracticeSealed {
        import: bool,
    },
    MiniMode(bool),
    ToggleSidebar,
    /// Show a message in the status line.
    Notice(String),
}

/// Everything a panel may read, plus the settings and the action queue.
pub struct Core {
    pub paths: Paths,
    pub config: Configuration,
    pub config_file: PathBuf,
    pub files: Vec<DatasetFile>,
    pub excluded: Excluded,
    pub sets: SetDictionary,
    pub tiers: Tiers,
    /// The loaded dataset file.
    pub current: Option<PathBuf>,
    pub session: Session,
    pub snapshot: DraftSnapshot,
    /// Which draft `snapshot` shows.
    pub draft: DraftKey,
    pub analysis: Analysis,
    pub images: ImageCache,
    pub actions: Vec<Action>,
    /// Whether the app may use the network without being asked.
    pub online: bool,
}

impl Core {
    pub fn show_snapshot(&mut self, snapshot: DraftSnapshot) {
        self.draft = self.draft.follow(&self.snapshot, &snapshot);
        self.snapshot = snapshot;
    }

    pub fn save_config(&self) {
        write_configuration(&self.config, &self.config_file);
    }

    pub fn act(&mut self, action: Action) {
        self.actions.push(action);
    }

    pub fn current_file(&self) -> Option<&DatasetFile> {
        let current = self.current.as_deref()?;
        self.files.iter().find(|f| f.path == current)
    }

    /// The set's full name, or the code when it is not in the set list.
    pub fn set_name<'a>(&'a self, code: &'a str) -> &'a str {
        self.sets
            .data
            .iter()
            .find(|(_, info)| live::same_set(&info.set_code, code))
            .map_or(code, |(name, _)| name)
    }

    /// Follow `Open in browser` links.
    pub fn open_url(&mut self, url: &str) {
        if let Err(error) = open::that_detached(url) {
            self.act(Action::Notice(format!("Could not open {url}: {error}")));
        }
    }

    /// The app-wide card menu (right click).
    pub fn card_menu(&mut self, ui: &mut egui::Ui, card: &Arc<Card>) {
        let name = card.name_or_empty().to_owned();
        if ui.button(format!("Compare '{name}'")).clicked() {
            self.act(Action::Compare(Arc::clone(card)));
            ui.close();
        }
        if ui.button("Copy name").clicked() {
            ui.ctx().copy_text(name.clone());
            ui.close();
        }
        ui.separator();
        if ui.button("View on Scryfall").clicked() {
            let query = mtga_core::scryfall_tagger::quote(&name);
            self.open_url(&format!("https://scryfall.com/search?q={query}"));
            ui.close();
        }
    }
}
