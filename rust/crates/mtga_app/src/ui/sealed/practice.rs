//! The practice dialog: a random sealed pool, or one pasted from Arena.
//!
//! Python switches the whole app to the chosen dataset. Here a dataset that is
//! not loaded is read on a worker for this pool only, so practicing during a
//! draft does not take that draft's statistics away.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, ComboBox, RichText, TextEdit};
use mtga_core::card::Card;
use mtga_core::constants::BASIC_LANDS;
use mtga_core::dataset::Dataset;
use mtga_core::set_metrics::SetMetrics;
use mtga_core::utils::{read_local_manifest, sanitize_card_name};

use super::super::core::{Action, Core};
use super::super::tabs::Tab;
use super::model::parse_list;
use super::spawn;
use crate::catalog::DatasetFile;
use crate::draft::Rng;
use crate::live::same_set;
use crate::session::Session;
use crate::theme;

const PACKS: usize = 6;

/// A pool ready for the studio, with the statistics it was built from.
pub struct Practice {
    pub pool: Vec<Card>,
    /// Pasted cards the dataset does not know.
    pub skipped: Vec<String>,
    pub metrics: SetMetrics,
}

/// Where the cards come from.
enum Source {
    Random(u64),
    Text(String),
}

/// One set in the menu, with its best dataset for sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    label: String,
    file: DatasetFile,
}

pub struct PracticeDialog {
    import: bool,
    text: String,
    /// The files `choices` was made from.
    files: Option<Vec<DatasetFile>>,
    choices: Vec<Choice>,
    /// Set code of the chosen entry.
    set: String,
    loading: Option<Receiver<Result<Practice, String>>>,
    error: Option<String>,
}

pub enum Outcome {
    Open,
    Closed,
    Ready(Box<Practice>),
}

/// Sealed data describes sealed best; Premier has the most games otherwise.
fn priority(event: &str) -> usize {
    ["Sealed", "PremierDraft", "TradDraft"]
        .iter()
        .position(|name| event.contains(name))
        .unwrap_or(3)
}

/// One entry per set: the sets in `active` first, in that order, then the
/// others by name.
fn choices(files: &[DatasetFile], active: &[String], name: impl Fn(&str) -> String) -> Vec<Choice> {
    let mut best: Vec<&DatasetFile> = Vec::new();
    for file in files {
        match best.iter_mut().find(|b| same_set(&b.set, &file.set)) {
            Some(known) if priority(&file.event) < priority(&known.event) => *known = file,
            Some(_) => {}
            None => best.push(file),
        }
    }
    let mut choices: Vec<(usize, Choice)> = best
        .into_iter()
        .map(|file| {
            let name = name(&file.set);
            let label = if name == file.set {
                name
            } else {
                format!("{name} ({})", file.set)
            };
            let rank = active.iter().position(|code| same_set(code, &file.set));
            let file = file.clone();
            (rank.unwrap_or(usize::MAX), Choice { label, file })
        })
        .collect();
    choices.sort_by(|a, b| (a.0, &a.1.label).cmp(&(b.0, &b.1.label)));
    choices.into_iter().map(|(_, choice)| choice).collect()
}

/// Six packs of one rare or mythic, three uncommons and ten commons.
fn random_pool(dataset: &Dataset, rng: &mut Rng) -> Result<Vec<Card>, String> {
    let mut seen = HashSet::new();
    let [mut commons, mut uncommons, mut rares] = [const { Vec::<&Arc<Card>>::new() }; 3];
    for card in dataset.get_card_ratings().values() {
        let name = card.name_or_empty();
        if name.is_empty()
            || !seen.insert(name)
            || BASIC_LANDS.contains(&name)
            || card.types.iter().any(|t| t == "Basic")
        {
            continue;
        }
        match card.rarity.to_lowercase().as_str() {
            "" | "common" => commons.push(card),
            "uncommon" => uncommons.push(card),
            "rare" | "mythic" => rares.push(card),
            _ => {}
        }
    }
    if commons.is_empty() || uncommons.is_empty() || rares.is_empty() {
        return Err("This dataset is incomplete: it needs commons, uncommons and rares.".into());
    }
    let mut pool = Vec::with_capacity(PACKS * 14);
    for _ in 0..PACKS {
        for (cards, count) in [(&rares, 1), (&uncommons, 3), (&commons, 10)] {
            for _ in 0..count {
                pool.push(Card::clone(cards[rng.below(cards.len())]));
            }
        }
    }
    Ok(pool)
}

/// The card with this name. Arena writes only the front face of a
/// double-faced card, which datasets may list as `Front // Back`.
fn find_card(dataset: &Dataset, name: &str) -> Option<Arc<Card>> {
    dataset.get_data_by_name(&[name]).pop().or_else(|| {
        let prefix = format!("{name} //");
        let mut cards = dataset.get_card_ratings().values();
        cards
            .find(|card| card.name_or_empty().starts_with(&prefix))
            .cloned()
    })
}

/// Every card line counts, whatever its section. Also returns unknown names.
fn pasted_pool(dataset: &Dataset, text: &str) -> Result<(Vec<Card>, Vec<String>), String> {
    let lines = parse_list(text);
    if lines.is_empty() {
        return Err("No cards in Arena's format found in the text.".into());
    }
    let (mut pool, mut skipped) = (Vec::new(), Vec::new());
    for line in lines {
        match find_card(dataset, &sanitize_card_name(&line.name)) {
            Some(card) => pool.push(Card {
                count: Some(line.count),
                ..Card::clone(&card)
            }),
            None => skipped.push(line.name),
        }
    }
    if pool.is_empty() {
        return Err("The dataset knows none of these cards. Is it the right set?".into());
    }
    Ok((pool, skipped))
}

fn build(session: &Session, source: Source) -> Result<Practice, String> {
    let (pool, skipped) = match source {
        Source::Random(seed) => {
            let pool = random_pool(session.dataset(), &mut Rng::new(seed))?;
            (pool, Vec::new())
        }
        Source::Text(text) => pasted_pool(session.dataset(), &text)?,
    };
    Ok(Practice {
        pool,
        skipped,
        metrics: session.metrics().clone(),
    })
}

impl PracticeDialog {
    pub fn new(import: bool) -> Self {
        Self {
            import,
            text: String::new(),
            files: None,
            choices: Vec::new(),
            set: String::new(),
            loading: None,
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, core: &mut Core) -> Outcome {
        self.update_choices(core);
        let result = self.loading.as_ref().map(Receiver::try_recv);
        let result = match result {
            None | Some(Err(TryRecvError::Empty)) => None,
            Some(Ok(result)) => Some(result),
            Some(Err(TryRecvError::Disconnected)) => {
                Some(Err("Building the pool failed; see the debug log.".into()))
            }
        };
        if let Some(result) = result {
            self.loading = None;
            match result {
                Ok(practice) => return Outcome::Ready(Box::new(practice)),
                Err(error) => self.error = Some(error),
            }
        }

        let title = if self.import {
            "Import a sealed pool"
        } else {
            "Generate a random sealed pool"
        };
        let (mut open, mut confirmed) = (true, false);
        egui::Window::new(title)
            .id(egui::Id::unique("sealed_practice"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| confirmed = self.contents(ui, core));
        if confirmed {
            self.start(ctx, core);
        }
        if open { Outcome::Open } else { Outcome::Closed }
    }

    fn update_choices(&mut self, core: &Core) {
        if self.files.as_ref() == Some(&core.files) {
            return;
        }
        let manifest = read_local_manifest(&core.paths);
        let active = manifest["active_sets"].as_array();
        let active: Vec<String> = active
            .into_iter()
            .flatten()
            .filter_map(|code| code.as_str())
            .chain(Some(core.sets.latest_set.as_str()).filter(|code| !code.is_empty()))
            .map(str::to_owned)
            .collect();
        self.choices = choices(&core.files, &active, |code| core.set_name(code).to_owned());
        self.files = Some(core.files.clone());
        if self.chosen().is_none() {
            let first = self.choices.first();
            self.set = first.map(|c| c.file.set.clone()).unwrap_or_default();
        }
    }

    fn chosen(&self) -> Option<&Choice> {
        self.choices.iter().find(|c| c.file.set == self.set)
    }

    /// Returns whether to build the pool now.
    fn contents(&mut self, ui: &mut egui::Ui, core: &mut Core) -> bool {
        let Some(chosen) = self.chosen().cloned() else {
            ui.label("Practice pools need a dataset. Download one first.");
            if ui.button("Go to Datasets").clicked() {
                core.act(Action::ShowTab(Tab::Datasets));
            }
            return false;
        };
        let mut confirmed = false;
        ui.add_enabled_ui(self.loading.is_none(), |ui| {
            ui.horizontal(|ui| {
                ui.label("Set");
                ComboBox::from_id_salt("practice_set")
                    .width(300.0)
                    .selected_text(&chosen.label)
                    .show_ui(ui, |ui| {
                        for choice in &self.choices {
                            let set = choice.file.set.clone();
                            ui.selectable_value(&mut self.set, set, &choice.label);
                        }
                    });
            });
            let note = format!("Statistics: {}", chosen.file.label());
            ui.label(RichText::new(note).color(theme::text_muted()));
            if self.import {
                ui.add_space(4.0);
                ui.label("Paste the pool as Arena exports it:");
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        ui.add(
                            TextEdit::multiline(&mut self.text)
                                .desired_width(400.0)
                                .desired_rows(12)
                                .hint_text("Deck\n1 Shock (M21) 159\n…"),
                        );
                    });
            } else {
                ui.label("Six packs, each with a rare, 3 uncommons and 10 commons.");
            }
            ui.add_space(6.0);
            let label = if self.import {
                "Import pool"
            } else {
                "Generate pool"
            };
            let ready = !self.import || !self.text.trim().is_empty();
            confirmed = ui.add_enabled(ready, egui::Button::new(label)).clicked();
        });
        if self.loading.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading the dataset…");
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::ERROR, error);
        }
        confirmed
    }

    fn start(&mut self, ctx: &egui::Context, core: &Core) {
        let Some(path) = self.chosen().map(|c| c.file.path.clone()) else {
            return;
        };
        self.error = None;
        let source = if self.import {
            Source::Text(self.text.clone())
        } else {
            Source::Random(super::random_seed())
        };
        if core.current.as_ref() == Some(&path) {
            // Already in memory. Hand the result over like the worker does.
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = tx.send(build(&core.session, source));
            self.loading = Some(rx);
            ctx.request_repaint();
            return;
        }
        let paths = core.paths.clone();
        self.loading = Some(spawn(ctx, move || {
            build(&Session::load(&path, &paths, None)?, source)
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn dataset(cards: &[Value]) -> Dataset {
        let ratings: serde_json::Map<String, Value> = cards
            .iter()
            .enumerate()
            .map(|(id, card)| (id.to_string(), card.clone()))
            .collect();
        let file = json!({"meta": {}, "color_ratings": {}, "card_ratings": ratings});
        let mut dataset = Dataset::detached(false, None);
        dataset.load_set_file(serde_json::from_value(file).unwrap());
        dataset
    }

    #[test]
    fn random_pools_follow_the_pack_rules() {
        let dataset = dataset(&[
            json!({"name": "Common 1", "rarity": "common", "types": ["Creature"]}),
            json!({"name": "Common 2", "types": ["Land"]}),
            json!({"name": "Uncommon 1", "rarity": "uncommon", "types": ["Creature"]}),
            json!({"name": "Rare 1", "rarity": "rare", "types": ["Creature"]}),
            json!({"name": "Mythic 1", "rarity": "mythic", "types": ["Creature"]}),
            json!({"name": "Basic Land", "rarity": "common", "types": ["Basic", "Land"]}),
            json!({"name": "Forest", "rarity": "common", "types": ["Land"]}),
        ]);
        let pool = random_pool(&dataset, &mut Rng::new(5)).unwrap();
        let count = |part: &str| {
            let matching = pool.iter().filter(|c| c.name_or_empty().starts_with(part));
            matching.count()
        };
        assert_eq!(pool.len(), 84);
        assert_eq!((count("Common"), count("Uncommon")), (60, 18));
        assert_eq!(count("Rare") + count("Mythic"), 6);
    }

    #[test]
    fn a_dataset_without_rares_is_refused() {
        let dataset = dataset(&[json!({"name": "Common 1", "rarity": "common"})]);
        assert!(random_pool(&dataset, &mut Rng::new(5)).is_err());
    }

    #[test]
    fn pasted_pools_take_every_section_and_report_unknown_cards() {
        let dataset = dataset(&[
            json!({"name": "Lightning Bolt"}),
            json!({"name": "Grizzly Bears"}),
            json!({"name": "Shock"}),
            json!({"name": "Front // Back"}),
        ]);
        let text = "Deck\n1 Lightning Bolt (M10) 146\n2 Grizzly Bears\n1 Front\n\nSideboard\n1 Shock\n1 Nope";
        let (pool, skipped) = pasted_pool(&dataset, text).unwrap();
        let cards: Vec<(&str, i64)> = pool
            .iter()
            .map(|c| (c.name_or_empty(), c.count_or_one()))
            .collect();
        assert_eq!(
            cards,
            [
                ("Lightning Bolt", 1),
                ("Grizzly Bears", 2),
                ("Front // Back", 1),
                ("Shock", 1)
            ]
        );
        assert_eq!(skipped, ["Nope"]);
        assert!(pasted_pool(&dataset, "Some random text from the internet.").is_err());
        assert!(pasted_pool(&dataset, "1 Nope").is_err());
    }

    #[test]
    fn sets_are_listed_once_with_their_best_dataset() {
        let file = |set: &str, event: &str| DatasetFile {
            path: format!("{set}_{event}").into(),
            set: set.into(),
            event: event.into(),
            users: "All".into(),
        };
        let files = [
            file("BLB", "PremierDraft"),
            file("BLB", "Sealed"),
            file("BLB", "TradDraft"),
            file("CUBE-POWERED", "TradDraft"),
            file("Cube - Powered", "PremierDraft"),
            file("AAA", "QuickDraft"),
            file("TDM", "QuickDraft"),
        ];
        let active = ["TDM".to_owned(), "CUBE-POWERED".to_owned()];
        let list = choices(&files, &active, |code| match code {
            "BLB" => "Bloomburrow".into(),
            code => code.into(),
        });
        let list: Vec<(&str, &str)> = list
            .iter()
            .map(|c| (c.label.as_str(), c.file.event.as_str()))
            .collect();
        assert_eq!(
            list,
            [
                ("TDM", "QuickDraft"),
                ("Cube - Powered", "PremierDraft"),
                ("AAA", "QuickDraft"),
                ("Bloomburrow (BLB)", "Sealed"),
            ]
        );
    }
}
