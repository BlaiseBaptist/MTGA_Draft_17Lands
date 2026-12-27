//! Sealed Studio, in its own window: build several decks from one pool, as
//! lists or as card images. The decks are saved after every change and come
//! back with the pool.

mod export;
mod hud;
mod model;
mod practice;
#[cfg(test)]
mod ui_tests;
mod visual;

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Button, Color32, ComboBox, DragAndDrop, Frame, Id, Key, LayerId, Margin, Modal, Order,
    Panel, Rect, RichText, Stroke, StrokeKind, TextEdit, Ui, ViewportBuilder, ViewportCommand,
    ViewportId, vec2,
};
use mtga_core::card::Card;
use mtga_core::card_logic::copy_deck;
use mtga_core::sealed_logic::SealedSession;
use mtga_core::set_metrics::SetMetrics;
use serde_json::{Map, json};

use self::model::{DECK_SIZE, Edit, Filters, MIN_SHELL_POOL, SortBy, View, Zone};
use self::practice::{Outcome, PracticeDialog};
use super::card_table::{DraggedCard, Table, TableRow};
use super::core::{Action, Core};
use super::widgets::placeholder;
use crate::draft::Rng;
use crate::session::ALL_DECKS;
use crate::theme;

/// Run `work` on a thread and wake the window when it is done.
fn spawn<T: Send + 'static>(
    ctx: &egui::Context,
    work: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        // Wake the window even if `work` panics, so it can say so.
        struct Wake(egui::Context);
        impl Drop for Wake {
            fn drop(&mut self) {
                self.0.request_repaint();
            }
        }
        let _wake = Wake(ctx);
        let tx = tx;
        let _ = tx.send(work());
    });
    rx
}

fn random_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
}

#[derive(Default)]
pub(super) struct SealedStudio {
    studio: Option<Studio>,
    practice: Option<PracticeDialog>,
    /// Outlives the window: the link opens even when it was closed meanwhile.
    export: Option<Export>,
}

/// An upload to sealeddeck.tech in progress.
struct Export {
    deck: String,
    link: Receiver<Result<String, String>>,
}

impl SealedStudio {
    /// Open the studio on this pool.
    pub fn open(&mut self, pool: Vec<Card>, core: &mut Core) {
        let id = model::session_id(&core.snapshot.draft_id, &core.snapshot.transaction_id);
        let metrics = core.session.metrics().clone();
        self.studio = Some(Studio::new(&id, pool, metrics, core));
    }

    /// Open the practice dialog.
    pub fn practice(&mut self, import: bool) {
        self.practice = Some(PracticeDialog::new(import));
    }

    pub fn dataset_changed(&mut self) {
        if let Some(studio) = &mut self.studio {
            studio.dataset_changed = true;
        }
    }

    /// Called every frame, open or not.
    pub fn show(&mut self, ctx: &egui::Context, core: &mut Core) {
        if let Some(dialog) = &mut self.practice {
            match dialog.show(ctx, core) {
                Outcome::Open => {}
                Outcome::Closed => self.practice = None,
                Outcome::Ready(practice) => {
                    self.practice = None;
                    // Every practice pool is a session of its own.
                    let id = Rng::new(random_seed()).next_u64() as u32;
                    let id = format!("practice_{id:08x}");
                    let mut studio = Studio::new(&id, practice.pool, practice.metrics, core);
                    if !practice.skipped.is_empty() {
                        studio.message = Some(Message::warning(format!(
                            "Not in this dataset, so not in the pool: {}",
                            name_list(&practice.skipped)
                        )));
                    }
                    self.studio = Some(studio);
                }
            }
        }

        let Some(studio) = &mut self.studio else {
            if let Some(message) = poll_export(&mut self.export, ctx, core) {
                core.act(Action::Notice(message.text));
            }
            return;
        };
        let window = ViewportBuilder::default()
            .with_title("Sealed Studio - MTGA Draft Tool")
            .with_app_id("mtga-draft-tool-sealed")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([1000.0, 700.0]);
        let export = &mut self.export;
        let open = ctx.show_viewport_immediate(
            ViewportId::from_hash_of("sealed_studio"),
            window,
            |ui, _| {
                if let Some(message) = poll_export(export, ui.ctx(), core) {
                    studio.message = Some(message);
                }
                studio.show(ui, core, export);
                !ui.input(|i| i.viewport().close_requested())
            },
        );
        if !open {
            // Every change was saved when it was made.
            self.studio = None;
        }
    }
}

/// Finish an upload: open its page, or say why there is none and leave the
/// deck on the clipboard for pasting it there by hand.
fn poll_export(
    export: &mut Option<Export>,
    ctx: &egui::Context,
    core: &mut Core,
) -> Option<Message> {
    let link = match export.as_ref()?.link.try_recv() {
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => Err("the upload stopped".to_owned()),
        Ok(link) => link,
    };
    let deck = export.take()?.deck;
    Some(match link {
        Ok(link) => {
            core.open_url(&link);
            Message::info(format!("Opened {link}"))
        }
        Err(error) => {
            log::warn!("sealeddeck.tech: {error}");
            ctx.copy_text(deck);
            Message::warning(format!(
                "Export to sealeddeck.tech failed ({error}). The deck is on the clipboard; \
                 you can paste it on the site."
            ))
        }
    })
}

/// The first ten names, and how many more there are.
fn name_list(names: &[String]) -> String {
    let mut text = names[..names.len().min(10)].join(", ");
    if names.len() > 10 {
        text.push_str(&format!(" and {} more", names.len() - 10));
    }
    text
}

struct Message {
    text: String,
    color: Color32,
}

impl Message {
    fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color: theme::SUCCESS,
        }
    }

    fn warning(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color: theme::WARNING,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Naming {
    New,
    Copy,
    Rename,
}

enum Dialog {
    Name { purpose: Naming, text: String },
    Delete,
    Generate,
    Import(String),
}

struct Studio {
    session: SealedSession,
    /// What the pool's win rates are graded against. Kept here because the
    /// main window may move on to another set.
    metrics: SetMetrics,
    view: View,
    filters: Filters,
    pool_sort: SortBy,
    deck_sort: SortBy,
    /// Card images instead of lists.
    visual: bool,
    dialog: Option<Dialog>,
    message: Option<Message>,
    generating: Option<Receiver<SealedSession>>,
    dataset_changed: bool,
    /// Bring the window to the front, once.
    focus: bool,
}

impl Studio {
    fn new(id: &str, pool: Vec<Card>, metrics: SetMetrics, core: &mut Core) -> Self {
        for zone in [Zone::Pool, Zone::Deck] {
            // Lists start by mana value, as in Python.
            let states = &mut core.config.settings.table_sort_states;
            states.entry(zone.view().to_owned()).or_insert_with(|| {
                Map::from_iter([
                    ("column".to_owned(), json!("cmc")),
                    ("reverse".to_owned(), json!(false)),
                ])
            });
        }
        let session = model::restore(id, pool, &core.paths.temp_folder());
        let filters = Filters::default();
        let incomplete = session
            .variants
            .values()
            .any(|deck| !deck.unavailable.is_empty());
        let message = incomplete.then(|| {
            Message::warning(
                "Some cards of the saved decks are not in the pool, perhaps because their names \
                 are still being looked up. They stay saved; open the studio again later.",
            )
        });
        Self {
            view: View::new(&session, &filters),
            session,
            metrics,
            filters,
            pool_sort: SortBy::Color,
            deck_sort: SortBy::ManaValue,
            visual: true,
            dialog: None,
            message,
            generating: None,
            dataset_changed: false,
            focus: true,
        }
    }

    /// The decks changed: redraw and save them.
    fn changed(&mut self, core: &Core) {
        self.view = View::new(&self.session, &self.filters);
        if !model::save(&self.session, &core.paths.temp_folder()) {
            self.message = Some(Message::warning(
                "Could not save the decks; see the debug log.",
            ));
        }
    }

    fn show(&mut self, ui: &mut Ui, core: &mut Core, export: &mut Option<Export>) {
        if std::mem::take(&mut self.focus) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
        }
        if std::mem::take(&mut self.dataset_changed)
            && model::refresh_stats(&mut self.session, core.session.dataset())
        {
            self.metrics = core.session.metrics().clone();
            self.view = View::new(&self.session, &self.filters);
        }
        self.poll_shells(core);

        let filters = self.filters.clone();
        let mut edits = Vec::new();
        let chrome = Frame::new()
            .fill(theme::bg_panel())
            .inner_margin(Margin::symmetric(10, 8));
        Panel::top("sealed_header")
            .frame(chrome)
            .show(ui, |ui| self.header(ui, core, export));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::bg()).inner_margin(Margin::same(8)))
            .show(ui, |ui| {
                // Generated decks replace these; edits made now would be lost.
                if self.generating.is_some() {
                    ui.disable();
                }
                self.body(ui, core, &mut edits);
            });
        drag_label(ui.ctx());
        self.dialogs(ui.ctx(), core);

        if filters != self.filters {
            self.view = View::new(&self.session, &self.filters);
        }
        if !edits.is_empty() {
            self.message = None;
            for edit in edits {
                if let Err(reason) = model::apply(&mut self.session, &edit) {
                    self.message = Some(Message::warning(reason));
                }
            }
            self.changed(core);
        }
    }

    fn header(&mut self, ui: &mut Ui, core: &mut Core, export: &mut Option<Export>) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("SEALED STUDIO")
                    .size(18.0)
                    .strong()
                    .color(theme::accent_bright()),
            );
            ui.add_space(12.0);
            let idle = self.generating.is_none();
            ui.add_enabled_ui(idle, |ui| {
                if ui
                    .button("Auto-generate decks")
                    .on_hover_text("Let the advisor build up to three decks from the pool")
                    .clicked()
                {
                    let mut decks = self.session.variants.values();
                    if decks.any(|deck| !deck.is_empty()) {
                        self.dialog = Some(Dialog::Generate);
                    } else {
                        self.generate(ui.ctx(), core);
                    }
                }
                if ui.button("Import deck…").clicked() {
                    self.dialog = Some(Dialog::Import(String::new()));
                }
            });
            if !idle {
                ui.spinner();
                ui.label("Building decks…");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(idle, |ui| self.output_buttons(ui, export));
            });
        });
        if let Some(message) = &self.message {
            ui.colored_label(message.color, &message.text);
        }
    }

    /// Right to left.
    fn output_buttons(&mut self, ui: &mut Ui, export: &mut Option<Export>) {
        let deck_text = |session: &SealedSession| {
            let (deck, sideboard) = session.get_active_deck_lists();
            copy_deck(&deck, &sideboard)
        };
        if ui.button("Copy to Arena").clicked() {
            ui.ctx().copy_text(deck_text(&self.session));
            self.message = Some(Message::info(
                "Deck copied. In Arena, choose Import on the Decks page.",
            ));
        }
        let upload = Button::new("Export to sealeddeck.tech");
        if ui
            .add_enabled(export.is_none(), upload)
            .on_hover_text("Uploads this deck and pool to the site and opens its page")
            .clicked()
        {
            let deck = deck_text(&self.session);
            let body = deck.clone();
            let link = spawn(ui.ctx(), move || export::upload(&body, export::post));
            *export = Some(Export { deck, link });
            self.message = None;
        }
        if export.is_some() {
            ui.label("Exporting…");
            ui.spinner();
        }
        ui.add_space(12.0);
        let view = if self.visual {
            "List view"
        } else {
            "Card view"
        };
        if ui.button(view).clicked() {
            self.visual = !self.visual;
        }
    }

    fn body(&mut self, ui: &mut Ui, core: &mut Core, edits: &mut Vec<Edit>) {
        let size = ui.available_size();
        let pool = if self.visual {
            Panel::bottom("sealed_pool_cards")
                .default_size(size.y * 0.42)
                .size_range(140.0..=(size.y - 180.0).max(140.0))
        } else {
            Panel::left("sealed_pool_list")
                .default_size(size.x * 0.48)
                .size_range(320.0..=(size.x - 620.0).max(320.0))
        };
        pool.resizable(true)
            .frame(Frame::new().inner_margin(Margin::same(6)))
            .show(ui, |ui| {
                self.pool_header(ui);
                self.cards(ui, Zone::Pool, core, edits);
            });
        egui::CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin::same(6)))
            .show(ui, |ui| {
                self.deck_tabs(ui, edits);
                self.deck_header(ui, edits);
                if !self.visual {
                    Panel::bottom("sealed_hud")
                        .resizable(false)
                        .frame(Frame::new().inner_margin(Margin::symmetric(4, 6)))
                        .show(ui, |ui| {
                            let target = &core.config.card_logic.deck_mid.distribution;
                            hud::show(ui, &self.view.stats, target);
                        });
                }
                self.cards(ui, Zone::Deck, core, edits);
            });
    }

    fn pool_header(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let title = format!("POOL ({})", self.view.pool_total);
            ui.label(RichText::new(title).size(14.0).strong());
            ui.add_space(8.0);
            if self.visual {
                sort_box(ui, "sealed_pool_sort", &mut self.pool_sort);
                ui.add_space(8.0);
            }
            ui.checkbox(&mut self.filters.creatures, "Creatures");
            ui.checkbox(&mut self.filters.spells, "Spells");
            ui.checkbox(&mut self.filters.lands, "Lands");
            ui.add_space(8.0);
            for ((symbol, name), on) in Filters::COLORS.iter().zip(&mut self.filters.colors) {
                let color = match *symbol {
                    "M" => theme::GOLD,
                    symbol => theme::mana_colors(symbol).0,
                };
                let hint = if *on { "Hide" } else { "Show" };
                if color_button(ui, symbol, color, *on)
                    .on_hover_text(format!("{hint} {}", name.to_lowercase()))
                    .clicked()
                {
                    *on = !*on;
                }
            }
        });
    }

    fn deck_tabs(&mut self, ui: &mut Ui, edits: &mut Vec<Edit>) {
        ui.horizontal_wrapped(|ui| {
            let active = &self.session.active_variant_name;
            for name in self.session.variants.keys() {
                let label = RichText::new(name).size(14.0);
                if ui.selectable_label(name == active, label).clicked() && name != active {
                    edits.push(Edit::Select(name.clone()));
                }
            }
            ui.add_space(8.0);
            let name_dialog = |purpose, text: String| Some(Dialog::Name { purpose, text });
            if ui.small_button("New").clicked() {
                self.dialog = name_dialog(Naming::New, String::new());
            }
            if ui.small_button("Copy").clicked() {
                self.dialog = name_dialog(Naming::Copy, format!("{active} copy"));
            }
            if ui.small_button("Rename").clicked() {
                self.dialog = name_dialog(Naming::Rename, active.clone());
            }
            let several = self.session.variants.len() > 1;
            if ui
                .add_enabled(several, Button::new("Delete").small())
                .on_disabled_hover_text("The last deck cannot be deleted")
                .clicked()
            {
                self.dialog = Some(Dialog::Delete);
            }
        });
    }

    fn deck_header(&mut self, ui: &mut Ui, edits: &mut Vec<Edit>) {
        ui.horizontal_wrapped(|ui| {
            let stats = &self.view.stats;
            let color = if stats.total == DECK_SIZE {
                theme::SUCCESS
            } else {
                theme::WARNING
            };
            let title = format!("DECK ({})", stats.total);
            ui.label(RichText::new(title).size(14.0).strong().color(color));
            ui.add_space(8.0);
            for (label, hint, edit) in [
                (
                    "Auto lands",
                    "Replace the basic lands to reach 40 cards",
                    Edit::AutoLands,
                ),
                ("Clear", "Move every card to the pool", Edit::Clear),
                ("Add all", "Move the whole pool to the deck", Edit::AddAll),
            ] {
                if ui.button(label).on_hover_text(hint).clicked() {
                    edits.push(edit);
                }
            }
            ui.add_space(8.0);
            if self.visual {
                sort_box(ui, "sealed_deck_sort", &mut self.deck_sort);
                ui.add_space(8.0);
            }
            for (symbol, name) in [
                ("W", "Plains"),
                ("U", "Island"),
                ("B", "Swamp"),
                ("R", "Mountain"),
                ("G", "Forest"),
            ] {
                let text = format!("{symbol} {}", self.view.basics(name));
                let button = color_button(ui, &text, theme::mana_colors(symbol).0, true)
                    .on_hover_text(format!("{name}: click to add, right-click to remove"));
                let from = if button.clicked() {
                    Zone::Pool
                } else if button.secondary_clicked() {
                    Zone::Deck
                } else {
                    continue;
                };
                edits.push(Edit::Move {
                    name: name.to_owned(),
                    from,
                    count: 1,
                });
            }
            if self.visual {
                ui.add_space(8.0);
                let summary = format!(
                    "{} creatures, {} spells, {} lands, average mana value {:.2}",
                    stats.creatures, stats.spells, stats.lands, stats.average_cmc
                );
                ui.label(RichText::new(summary).color(theme::text_muted()));
            }
        });
        ui.add_space(4.0);
    }

    /// The cards of one side, which also takes drops from the other.
    fn cards(&self, ui: &mut Ui, zone: Zone, core: &mut Core, edits: &mut Vec<Edit>) {
        let area = ui.available_rect_before_wrap();
        let cards = self.view.cards(zone);
        if cards.is_empty() {
            placeholder(
                ui,
                match zone {
                    Zone::Deck => "Drag or double-click cards to add them to the deck.",
                    Zone::Pool if self.view.pool_total > 0 => "The filters hide every card.",
                    Zone::Pool => "Every card is in the deck.",
                },
            );
        } else if self.visual {
            let sort = match zone {
                Zone::Pool => self.pool_sort,
                Zone::Deck => self.deck_sort,
            };
            visual::show(ui, zone, &self.view, sort, core, edits);
        } else {
            let rows: Vec<TableRow> = cards.iter().map(Arc::clone).map(TableRow::new).collect();
            let mut menu = |ui: &mut Ui, index: usize| move_menu(ui, zone, &cards[index], edits);
            let response = Table::new(zone.view())
                .filter(ALL_DECKS)
                .metrics(&self.metrics)
                .draggable()
                .menu(&mut menu)
                .show(ui, &rows, core);
            if let Some(index) = response.double_clicked {
                edits.push(move_one(&cards[index], zone));
            }
        }
        if ui.is_enabled() {
            drop_target(ui, zone, area, edits);
        }
    }

    fn generate(&mut self, ctx: &egui::Context, core: &Core) {
        if self.session.master_pool.len() < MIN_SHELL_POOL {
            self.message = Some(Message::warning(format!(
                "Automatic decks need a pool of at least {MIN_SHELL_POOL} cards."
            )));
            return;
        }
        self.message = None;
        let mut session = self.session.clone();
        let (metrics, tiers) = (self.metrics.clone(), core.tiers.grades.clone());
        self.generating = Some(spawn(ctx, move || {
            model::generate(&mut session, &metrics, &tiers);
            session
        }));
    }

    fn poll_shells(&mut self, core: &Core) {
        let Some(result) = self.generating.as_ref().map(Receiver::try_recv) else {
            return;
        };
        match result {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.message = Some(Message::warning("Building decks failed."));
            }
            Ok(built) => {
                self.session.variants = built.variants;
                self.session.active_variant_name = built.active_variant_name;
                self.changed(core);
            }
        }
        self.generating = None;
    }

    fn dialogs(&mut self, ctx: &egui::Context, core: &mut Core) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let active = self.session.active_variant_name.clone();
        let mut answer = None;
        Modal::new(Id::unique("sealed_dialog")).show(ctx, |ui| {
            ui.set_width(420.0);
            answer = match &mut dialog {
                Dialog::Name { purpose, text } => {
                    let title = match purpose {
                        Naming::New => "New deck".to_owned(),
                        Naming::Copy => format!("Copy '{active}'"),
                        Naming::Rename => format!("Rename '{active}'"),
                    };
                    ui.heading(title);
                    let field = ui.add(TextEdit::singleline(text).desired_width(f32::INFINITY));
                    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if ui.memory(|m| m.focused().is_none()) && !entered {
                        field.request_focus();
                    }
                    let name = text.trim();
                    let taken = *purpose == Naming::Rename
                        && name != active
                        && self.session.variants.contains_key(name);
                    if taken {
                        ui.colored_label(theme::WARNING, "Another deck has this name.");
                    }
                    let valid = !name.is_empty() && !taken;
                    confirm(ui, "OK", valid).or((entered && valid).then_some(true))
                }
                Dialog::Delete => {
                    ui.heading(format!("Delete '{active}'?"));
                    confirm(ui, "Delete", true)
                }
                Dialog::Generate => {
                    ui.heading("Replace all decks?");
                    ui.label("The generated decks take the place of every deck in this window.");
                    confirm(ui, "Replace", true)
                }
                Dialog::Import(text) => {
                    ui.heading("Import deck");
                    ui.label("Paste a deck in Arena's format. It becomes a new deck.");
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            let field = TextEdit::multiline(text)
                                .desired_width(f32::INFINITY)
                                .desired_rows(14);
                            let field = ui.add(field);
                            if ui.memory(|m| m.focused().is_none()) {
                                field.request_focus();
                            }
                        });
                    confirm(ui, "Import", !text.trim().is_empty())
                }
            };
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            answer = Some(false);
        }
        match answer {
            None => self.dialog = Some(dialog),
            Some(false) => {}
            Some(true) => self.confirmed(dialog, ctx, core),
        }
    }

    fn confirmed(&mut self, dialog: Dialog, ctx: &egui::Context, core: &Core) {
        let active = self.session.active_variant_name.clone();
        self.message = None;
        match dialog {
            Dialog::Generate => return self.generate(ctx, core),
            Dialog::Name { purpose, text } => {
                let name = text.trim();
                match purpose {
                    Naming::New => self.session.create_variant(name, None),
                    Naming::Copy => self.session.create_variant(name, Some(&active)),
                    Naming::Rename => {
                        self.session.rename_variant(&active, name);
                    }
                }
            }
            Dialog::Delete => self.session.delete_variant(&active),
            Dialog::Import(text) => {
                self.message = Some(match model::import_deck(&mut self.session, &text) {
                    Err(reason) => Message::warning(reason),
                    Ok(skipped) if skipped.is_empty() => Message::info("Deck imported."),
                    Ok(skipped) => Message::warning(format!(
                        "Deck imported without these cards, which the pool does not have in \
                         that number: {}",
                        name_list(&skipped)
                    )),
                });
            }
        }
        self.changed(core);
    }
}

/// OK and Cancel: `Some(true)`, `Some(false)`, or `None` while undecided.
fn confirm(ui: &mut Ui, label: &str, enabled: bool) -> Option<bool> {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let ok = ui.add_enabled(enabled, Button::new(label)).clicked();
        let cancel = ui.button("Cancel").clicked();
        (ok || cancel).then_some(ok)
    })
    .inner
}

fn sort_box(ui: &mut Ui, id: &str, sort: &mut SortBy) {
    ui.label("Group by");
    ComboBox::from_id_salt(id)
        .width(100.0)
        .selected_text(sort.label())
        .show_ui(ui, |ui| {
            for (value, label) in SortBy::ALL {
                ui.selectable_value(sort, value, label);
            }
        });
}

/// A button in a mana color, dimmed when `on` is false.
fn color_button(ui: &mut Ui, text: &str, color: Color32, on: bool) -> egui::Response {
    let (fill, ink) = if on {
        (color, Color32::BLACK)
    } else {
        (theme::bg_input(), theme::text_muted())
    };
    ui.add(
        Button::new(RichText::new(text).strong().color(ink))
            .fill(fill)
            .min_size(vec2(24.0, 0.0)),
    )
}

fn move_one(card: &Card, from: Zone) -> Edit {
    Edit::Move {
        name: card.name_or_empty().to_owned(),
        from,
        count: 1,
    }
}

/// The studio's part of a card's right-click menu.
fn move_menu(ui: &mut Ui, zone: Zone, card: &Card, edits: &mut Vec<Edit>) {
    let target = match zone {
        Zone::Pool => "deck",
        Zone::Deck => "pool",
    };
    let copies = card.count_or_one();
    let mut entry = |ui: &mut Ui, label: String, count: i64| {
        if ui.button(label).clicked() {
            edits.push(Edit::Move {
                name: card.name_or_empty().to_owned(),
                from: zone,
                count,
            });
            ui.close();
        }
    };
    entry(ui, format!("Move to {target}"), 1);
    if copies > 1 {
        entry(ui, format!("Move all {copies} to {target}"), copies);
    }
}

/// Accept a card dragged from the other side anywhere in `area`.
fn drop_target(ui: &Ui, zone: Zone, area: Rect, edits: &mut Vec<Edit>) {
    let ctx = ui.ctx();
    let from = zone.other();
    let Some(card) = DragAndDrop::payload::<DraggedCard>(ctx).filter(|c| c.from == from.view())
    else {
        return;
    };
    let over = ctx.pointer_interact_pos().is_some_and(|p| area.contains(p));
    if !over {
        return;
    }
    let stroke = Stroke::new(2.0, theme::accent_bright());
    ui.painter()
        .rect_stroke(area, 4.0, stroke, StrokeKind::Inside);
    if ctx.input(|i| i.pointer.any_released()) {
        DragAndDrop::clear_payload(ctx);
        edits.push(Edit::Move {
            name: card.name.clone(),
            from,
            count: 1,
        });
    }
}

/// The dragged card's name beside the pointer.
fn drag_label(ctx: &egui::Context) {
    // Tables of the main window drag cards too.
    let views = [Zone::Pool.view(), Zone::Deck.view()];
    let Some(card) =
        DragAndDrop::payload::<DraggedCard>(ctx).filter(|card| views.contains(&card.from.as_str()))
    else {
        return;
    };
    let Some(pointer) = ctx.pointer_interact_pos() else {
        return;
    };
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("sealed_drag")));
    let font = egui::FontId::proportional(13.0);
    let galley = painter.layout_no_wrap(card.name.clone(), font, theme::text());
    let rect = Rect::from_min_size(pointer + vec2(12.0, 8.0), galley.size() + vec2(12.0, 8.0));
    painter.rect_filled(rect, 4.0, theme::bg_panel());
    let stroke = Stroke::new(1.0, theme::accent_bright());
    painter.rect_stroke(rect, 4.0, stroke, StrokeKind::Inside);
    painter.galley(rect.min + vec2(6.0, 4.0), galley, theme::text());
}
