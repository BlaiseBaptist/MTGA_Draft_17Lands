//! The card table every view shares. Columns, their order and the sorting are
//! the user's and live in the settings under the view's id, as in Python:
//! `column_configs`, `column_display_orders` and `table_sort_states`.

use std::cmp::Ordering;
use std::sync::Arc;

use eframe::egui::{self, Align, Label, Layout, RichText, Sense, Ui};
use egui_extras::{Column, TableBuilder};
use mtga_core::card::Card;
use mtga_core::card_logic::{
    FieldValue, ResultValue, SortKey, field_process_sort, format_types_for_ui, format_win_rate,
};
use mtga_core::constants::{COLUMN_FIELD_LABELS, lookup};
use mtga_core::dataset::stat;
use mtga_core::set_metrics::SetMetrics;
use serde_json::{Map, Value, json};

use super::core::{Action, Core};
use super::widgets::{card_preview, mana_cost};
use crate::session::{PackRow, PoolEntry};
use crate::theme;

const DEFAULT_COLUMNS: [&str; 3] = ["name", "value", "gihwr"];
/// Sealed Studio's tables show what deck building needs, as in Python.
const SEALED_COLUMNS: [&str; 6] = ["name", "count", "cmc", "types", "colors", "gihwr"];
const MAX_COLUMNS: usize = 15;

fn default_columns(view: &str) -> &'static [&'static str] {
    match view {
        "sealed_pool_table" | "sealed_deck_table" => &SEALED_COLUMNS,
        _ => &DEFAULT_COLUMNS,
    }
}

/// One card. Only `card` is required; the rest feeds its columns.
#[derive(Debug, Clone)]
pub struct TableRow {
    pub card: Arc<Card>,
    pub count: Option<i64>,
    /// Advisor score.
    pub value: Option<f64>,
    pub wheel: Option<f64>,
    pub elite: bool,
    pub picked: bool,
    pub returns_at: Vec<i64>,
}

impl TableRow {
    pub fn new(card: Arc<Card>) -> Self {
        Self {
            count: card.count,
            card,
            value: None,
            wheel: None,
            elite: false,
            picked: false,
            returns_at: Vec::new(),
        }
    }
}

impl From<&PackRow> for TableRow {
    fn from(row: &PackRow) -> Self {
        Self {
            value: row.rec.as_ref().map(|rec| rec.contextual_score),
            wheel: row.rec.as_ref().map(|rec| rec.wheel_chance),
            elite: row.rec.as_ref().is_some_and(|rec| rec.is_elite),
            picked: row.picked,
            returns_at: row.returns_at.clone(),
            ..Self::new(Arc::clone(&row.card))
        }
    }
}

impl From<&PoolEntry> for TableRow {
    fn from(entry: &PoolEntry) -> Self {
        Self {
            count: Some(entry.count as i64),
            ..Self::new(Arc::clone(&entry.card))
        }
    }
}

/// What a drag from a table carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraggedCard {
    /// The source table's view id.
    pub from: String,
    pub name: String,
}

/// Row indices (into the caller's slice) the user acted on this frame.
#[derive(Debug, Default)]
pub struct TableResponse {
    pub clicked: Option<usize>,
    pub double_clicked: Option<usize>,
}

/// Extra right-click entries for a row index, above the usual card menu.
type RowMenu<'a> = &'a mut dyn FnMut(&mut Ui, usize);

pub struct Table<'a> {
    view: &'a str,
    columns: Option<&'a [&'a str]>,
    filter: Option<&'a str>,
    selected: Option<&'a str>,
    draggable: bool,
    metrics: Option<&'a SetMetrics>,
    menu: Option<RowMenu<'a>>,
}

impl<'a> Table<'a> {
    pub fn new(view: &'a str) -> Self {
        Self {
            view,
            columns: None,
            filter: None,
            selected: None,
            draggable: false,
            metrics: None,
            menu: None,
        }
    }

    /// Fixed columns instead of the user's. Besides the configurable fields:
    /// `cost`, `cmc` and `type`.
    pub fn columns(mut self, columns: &'a [&'a str]) -> Self {
        self.columns = Some(columns);
        self
    }

    /// Archetype for the win rates (default: the app-wide deck filter).
    pub fn filter(mut self, filter: &'a str) -> Self {
        self.filter = Some(filter);
        self
    }

    /// Highlight the card with this name.
    pub fn selected(mut self, name: Option<&'a str>) -> Self {
        self.selected = name;
        self
    }

    /// Rows can be dragged; the payload is a [`DraggedCard`].
    pub fn draggable(mut self) -> Self {
        self.draggable = true;
        self
    }

    /// Grade win rates against these cards instead of the loaded dataset's.
    pub fn metrics(mut self, metrics: &'a SetMetrics) -> Self {
        self.metrics = Some(metrics);
        self
    }

    pub fn menu(mut self, menu: RowMenu<'a>) -> Self {
        self.menu = Some(menu);
        self
    }

    /// Draw the table in the space left in `ui`.
    pub fn show(mut self, ui: &mut Ui, rows: &[TableRow], core: &mut Core) -> TableResponse {
        let filter = self
            .filter
            .unwrap_or(core.analysis.filter.as_str())
            .to_owned();
        let configurable = self.columns.is_none();
        let columns = self.visible_columns(core);
        let metrics = self.metrics.unwrap_or(core.session.metrics());
        let cells: Vec<Vec<String>> = rows
            .iter()
            .map(|row| {
                columns
                    .iter()
                    .map(|field| cell_text(row, field, &filter, metrics, core))
                    .collect()
            })
            .collect();
        let sort = sort_state(core, self.view).filter(|(field, _)| columns.contains(field));
        let order = sorted_order(rows, &cells, &columns, sort.as_ref(), &filter);

        let mut response = TableResponse::default();
        let mut sort_by: Option<String> = None;
        let mut edit: Option<ColumnEdit> = None;
        let tint_rows = core.config.settings.card_colors_enabled;
        let sense = if self.draggable {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };

        // Selectable text would take clicks and drags away from the rows.
        ui.style_mut().interaction.selectable_labels = false;
        let mut table = TableBuilder::new(ui)
            .id_salt(self.view)
            .striped(true)
            .sense(sense)
            .auto_shrink([false, false])
            // The default of 200 pushes small panels open.
            .min_scrolled_height(0.0)
            .cell_layout(Layout::left_to_right(Align::Center));
        for field in &columns {
            table = table.column(match field.as_str() {
                "name" => Column::remainder().at_least(120.0).clip(true),
                "type" | "types" => Column::initial(110.0)
                    .at_least(40.0)
                    .clip(true)
                    .resizable(true),
                "cost" => Column::initial(84.0)
                    .at_least(40.0)
                    .clip(true)
                    .resizable(true),
                "tags" => Column::initial(80.0)
                    .at_least(40.0)
                    .clip(true)
                    .resizable(true),
                "count" | "cmc" => Column::exact(44.0),
                _ => Column::exact(66.0),
            });
        }
        if configurable {
            table = table.column(Column::exact(24.0));
        }
        table
            .header(24.0, |mut header| {
                for field in &columns {
                    header.col(|ui| {
                        let mut text = header_label(field);
                        if let Some((_, reverse)) = sort.as_ref().filter(|(f, _)| f == field) {
                            text.push_str(if *reverse { " ⏷" } else { " ⏶" });
                        }
                        let label = Label::new(RichText::new(text).strong())
                            .sense(Sense::click())
                            .truncate();
                        let title = ui
                            .add(label)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(column_help(field, core));
                        if title.clicked() {
                            sort_by = Some(field.clone());
                        }
                        if configurable {
                            title.context_menu(|ui| {
                                column_menu(ui, self.view, field, &columns, core, &mut edit);
                            });
                        }
                    });
                }
                if configurable {
                    header.col(|ui| {
                        ui.menu_button("+", |ui| {
                            add_menu(ui, self.view, &columns, core, &mut edit)
                        })
                        .response
                        .on_hover_text("Add a column");
                    });
                }
            })
            .body(|body| {
                body.rows(24.0, order.len(), |mut row| {
                    let index = order[row.index()];
                    let data = &rows[index];
                    let name = data.card.name_or_empty();
                    row.set_selected(self.selected == Some(name));
                    for (field, text) in columns.iter().zip(&cells[index]) {
                        row.col(|ui| {
                            // Selectable text would take the row's clicks.
                            ui.style_mut().interaction.selectable_labels = false;
                            if tint_rows {
                                let tint = theme::row_tint(&data.card.mana_cost);
                                // Cover the gap between columns too.
                                let gap = ui.spacing().item_spacing / 2.0;
                                let cell = ui.max_rect().expand2(gap);
                                ui.painter()
                                    .with_clip_rect(cell)
                                    .rect_filled(cell, 0.0, tint);
                            }
                            draw_cell(ui, field, text, data);
                        });
                    }
                    if configurable {
                        row.col(|_| {});
                    }
                    let line = row.response();
                    if line.clicked() {
                        response.clicked = Some(index);
                    }
                    if line.double_clicked() {
                        response.double_clicked = Some(index);
                    }
                    if self.draggable {
                        line.dnd_set_drag_payload(DraggedCard {
                            from: self.view.to_owned(),
                            name: name.to_owned(),
                        });
                    }
                    line.context_menu(|ui| {
                        if let Some(menu) = &mut self.menu {
                            menu(ui, index);
                            ui.separator();
                        }
                        core.card_menu(ui, &data.card);
                    });
                    let quiet = line.context_menu_opened() || line.dragged();
                    if !quiet && core.config.features.images_enabled {
                        line.on_hover_ui_at_pointer(|ui| {
                            card_preview(ui, &mut core.images, &data.card);
                        });
                    }
                });
            });

        if let Some(field) = sort_by {
            // Python: the first click on a column sorts high to low.
            let reverse = sort.is_none_or(|(f, reverse)| f != field || !reverse);
            set_sort(core, self.view, &field, reverse);
        }
        if let Some(edit) = edit {
            apply_edit(core, self.view, columns, edit);
        }
        response
    }

    fn visible_columns(&self, core: &Core) -> Vec<String> {
        if let Some(columns) = self.columns {
            return columns.iter().map(|c| (*c).to_owned()).collect();
        }
        let settings = &core.config.settings;
        let active = settings
            .column_configs
            .get(self.view)
            .filter(|columns| !columns.is_empty())
            .cloned()
            .unwrap_or_else(|| strings(default_columns(self.view)));
        display_order(&active, settings.column_display_orders.get(self.view))
    }
}

/// The saved order first, then columns added since.
fn display_order(active: &[String], saved: Option<&Vec<String>>) -> Vec<String> {
    let mut order: Vec<String> = Vec::with_capacity(active.len());
    for field in saved.into_iter().flatten().chain(active) {
        if active.contains(field) && !order.contains(field) {
            order.push(field.clone());
        }
    }
    order
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

fn header_label(field: &str) -> String {
    lookup(COLUMN_FIELD_LABELS, field)
        .and_then(|label| label.split(':').next())
        .map_or_else(|| field.to_uppercase(), str::to_owned)
}

fn column_help(field: &str, core: &Core) -> String {
    lookup(COLUMN_FIELD_LABELS, field)
        .map(str::to_owned)
        .or_else(|| {
            let (label, _) = core.tiers.options.iter().find(|(_, id)| *id == field)?;
            Some(label.clone())
        })
        .unwrap_or_else(|| header_label(field))
}

fn cell_text(
    row: &TableRow,
    field: &str,
    filter: &str,
    metrics: &SetMetrics,
    core: &Core,
) -> String {
    let card = &row.card;
    let dash = || "-".to_owned();
    match field {
        "name" => {
            let mut text = card.name.clone().unwrap_or_else(|| "Unknown".into());
            if row.elite {
                text.insert_str(0, "★ ");
            }
            if !row.returns_at.is_empty() {
                let picks: Vec<String> = row.returns_at.iter().map(i64::to_string).collect();
                text.push_str(&format!(" ⟳{}", picks.join(",")));
            }
            text
        }
        "value" => row.value.map_or_else(dash, |v| format!("{v:.0}")),
        "wheel" => row
            .wheel
            .filter(|v| *v > 0.0)
            .map_or_else(dash, |v| format!("{v:.0}%")),
        "count" => row.count.map_or_else(dash, |n| n.to_string()),
        "colors" => card.colors.concat(),
        "cost" => card.mana_cost.clone(),
        "cmc" => card.cmc.to_string(),
        "type" | "types" => format_types_for_ui(&card.types),
        "tags" if card.tags.is_empty() => dash(),
        "tags" => {
            let icon = |tag: &String| {
                let label = theme::tag_label(tag);
                label.split(' ').next().unwrap_or("").to_owned()
            };
            card.tags.iter().map(icon).collect::<Vec<_>>().join(" ")
        }
        tier if tier.contains("TIER") => core
            .tiers
            .grades
            .get(tier)
            .and_then(|grades| grades.get(card.name_or_empty()))
            .cloned()
            .unwrap_or_else(|| "NA".into()),
        _ => {
            let value = card
                .deck_colors
                .get(filter)
                .and_then(|stats| stat(stats, field))
                .unwrap_or(0.0);
            format_win_rate(
                &ResultValue::Float(value),
                filter,
                field,
                Some(metrics),
                &core.config.settings.result_format,
            )
        }
    }
}

fn draw_cell(ui: &mut Ui, field: &str, text: &str, row: &TableRow) {
    match field {
        "name" => {
            let mut text = RichText::new(text)
                .strong()
                .color(theme::rarity_color(&row.card.rarity));
            if row.picked {
                text = text.color(theme::SUCCESS).underline();
            } else if row.elite {
                text = text.color(theme::GOLD);
            }
            ui.add(Label::new(text).truncate());
        }
        "cost" => mana_cost(ui, text),
        "value" => {
            let color = row.value.map_or(theme::text_muted(), theme::score_color);
            ui.label(RichText::new(text).strong().color(color));
        }
        _ => {
            ui.add(Label::new(text).truncate());
        }
    }
}

/// Tables that share their sorting (Python's `_get_sort_group`).
fn sort_group(view: &str) -> &str {
    match view {
        "pack_table" | "overlay_table" => "pack",
        "taken_table" | "overlay_pool_table" => "pool",
        other => other,
    }
}

fn sort_state(core: &Core, view: &str) -> Option<(String, bool)> {
    let state = core
        .config
        .settings
        .table_sort_states
        .get(sort_group(view))?;
    let field = state.get("column")?.as_str()?.to_owned();
    let reverse = state
        .get("reverse")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some((field, reverse))
}

fn set_sort(core: &mut Core, view: &str, field: &str, reverse: bool) {
    let state = Map::from_iter([
        ("column".to_owned(), json!(field)),
        ("reverse".to_owned(), json!(reverse)),
    ]);
    core.config
        .settings
        .table_sort_states
        .insert(sort_group(view).to_owned(), state);
    core.save_config();
}

/// Row indices in display order: by the chosen column with the card name as
/// the tie-breaker, or by advisor score, then win rate, until one is chosen.
fn sorted_order(
    rows: &[TableRow],
    cells: &[Vec<String>],
    columns: &[String],
    sort: Option<&(String, bool)>,
    filter: &str,
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    let chosen =
        sort.and_then(|(field, rev)| Some((columns.iter().position(|c| c == field)?, *rev)));
    let Some((column, reverse)) = chosen else {
        let key = |row: &TableRow| {
            row.value.unwrap_or_else(|| {
                let stats = row.card.deck_colors.get(filter);
                stats.and_then(|s| s.gihwr).unwrap_or(0.0)
            })
        };
        order.sort_by(|&a, &b| key(&rows[b]).total_cmp(&key(&rows[a])));
        return order;
    };
    let keys: Vec<(SortKey, String)> = rows
        .iter()
        .zip(cells)
        .map(|(row, cells)| {
            (
                field_process_sort(&FieldValue::Text(cells[column].clone())),
                row.card.name_or_empty().to_lowercase(),
            )
        })
        .collect();
    order.sort_by(|&a, &b| {
        let ordering = keys[a].partial_cmp(&keys[b]).unwrap_or(Ordering::Equal);
        if reverse {
            ordering.reverse()
        } else {
            ordering
        }
    });
    order
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ColumnEdit {
    Add(String),
    Remove(String),
    /// Move by this many places.
    Move(String, isize),
    Reset,
}

fn column_menu(
    ui: &mut Ui,
    view: &str,
    field: &str,
    columns: &[String],
    core: &Core,
    edit: &mut Option<ColumnEdit>,
) {
    let mut choose = |ui: &mut Ui, enabled: bool, label: String, choice: ColumnEdit| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            *edit = Some(choice);
            ui.close();
        }
    };
    let at = columns.iter().position(|c| c == field).unwrap_or(0);
    choose(
        ui,
        at > 0,
        "Move left".into(),
        ColumnEdit::Move(field.into(), -1),
    );
    choose(
        ui,
        at + 1 < columns.len(),
        "Move right".into(),
        ColumnEdit::Move(field.into(), 1),
    );
    if field != "name" {
        choose(
            ui,
            true,
            format!("Remove {}", header_label(field)),
            ColumnEdit::Remove(field.into()),
        );
    }
    choose(ui, true, "Reset to defaults".into(), ColumnEdit::Reset);
    ui.menu_button("Add column", |ui| add_menu(ui, view, columns, core, edit));
}

fn add_menu(
    ui: &mut Ui,
    view: &str,
    columns: &[String],
    core: &Core,
    edit: &mut Option<ColumnEdit>,
) {
    if columns.len() >= MAX_COLUMNS {
        ui.label("The table is full.");
        return;
    }
    let fields = COLUMN_FIELD_LABELS.iter().map(|(id, label)| (*id, *label));
    let tiers = core
        .tiers
        .options
        .iter()
        .map(|(label, id)| (id.as_str(), label.as_str()));
    // Defaults outside the general list (types, mana value) stay restorable.
    let own = default_columns(view)
        .iter()
        .filter(|id| **id != "name" && lookup(COLUMN_FIELD_LABELS, **id).is_none())
        .map(|id| (*id, *id));
    for (id, label) in own.chain(fields).chain(tiers) {
        let label = if id == label {
            header_label(id)
        } else {
            label.to_owned()
        };
        if !columns.iter().any(|c| c == id) && ui.button(label).clicked() {
            *edit = Some(ColumnEdit::Add(id.to_owned()));
            ui.close();
        }
    }
}

/// The columns after `edit`; `None` when the edit is not possible.
fn edited(view: &str, mut columns: Vec<String>, edit: &ColumnEdit) -> Option<Vec<String>> {
    match edit {
        ColumnEdit::Add(field) => {
            if columns.len() >= MAX_COLUMNS || columns.contains(field) {
                return None;
            }
            columns.push(field.clone());
        }
        ColumnEdit::Remove(field) => {
            if columns.len() < 2 {
                return None;
            }
            columns.retain(|c| c != field);
        }
        ColumnEdit::Move(field, by) => {
            let from = columns.iter().position(|c| c == field)?;
            let to = from
                .checked_add_signed(*by)
                .filter(|to| *to < columns.len())?;
            columns.swap(from, to);
        }
        ColumnEdit::Reset => columns = strings(default_columns(view)),
    }
    Some(columns)
}

fn apply_edit(core: &mut Core, view: &str, columns: Vec<String>, edit: ColumnEdit) {
    let Some(columns) = edited(view, columns, &edit) else {
        return;
    };
    let settings = &mut core.config.settings;
    settings
        .column_display_orders
        .insert(view.to_owned(), columns.clone());
    settings.column_configs.insert(view.to_owned(), columns);
    core.save_config();
    core.act(Action::Reanalyze);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, value: Option<f64>) -> TableRow {
        TableRow {
            value,
            ..TableRow::new(Arc::new(Card::named(name)))
        }
    }

    fn order(rows: &[TableRow], column: &[&str], reverse: bool) -> Vec<usize> {
        let cells: Vec<Vec<String>> = column.iter().map(|c| strings(&[c])).collect();
        let sort = ("x".to_owned(), reverse);
        sorted_order(rows, &cells, &strings(&["x"]), Some(&sort), "All Decks")
    }

    #[test]
    fn unsorted_tables_show_the_best_score_first() {
        let rows = [row("b", Some(40.0)), row("a", Some(70.0)), row("c", None)];
        let cells = vec![vec![]; 3];
        assert_eq!(
            sorted_order(&rows, &cells, &[], None, "All Decks"),
            [1, 0, 2]
        );
    }

    #[test]
    fn sorts_numbers_grades_and_missing_values_like_python() {
        let rows = [row("a", None), row("b", None), row("c", None)];
        assert_eq!(order(&rows, &["9.5", "-", "10.1"], true), [2, 0, 1]);
        assert_eq!(order(&rows, &["B", "A+", "NA"], true), [1, 0, 2]);
        assert_eq!(order(&rows, &["B", "A+", "NA"], false), [2, 0, 1]);
        // Equal cells fall back to the name.
        assert_eq!(order(&rows, &["1", "1", "1"], true), [2, 1, 0]);
    }

    #[test]
    fn saved_order_keeps_new_columns_and_drops_removed_ones() {
        let active = strings(&["name", "value", "gihwr", "ata"]);
        let saved = strings(&["gihwr", "alsa", "name"]);
        assert_eq!(
            display_order(&active, Some(&saved)),
            ["gihwr", "name", "value", "ata"]
        );
        assert_eq!(display_order(&active, None), active);
    }

    #[test]
    fn column_edits() {
        let base = strings(&["name", "value"]);
        let run = |edit| edited("pack_table", base.clone(), &edit);
        assert_eq!(
            run(ColumnEdit::Add("ata".into())).unwrap(),
            ["name", "value", "ata"]
        );
        assert_eq!(run(ColumnEdit::Add("value".into())), None);
        assert_eq!(run(ColumnEdit::Remove("value".into())).unwrap(), ["name"]);
        assert_eq!(
            edited(
                "pack_table",
                strings(&["name"]),
                &ColumnEdit::Remove("name".into())
            ),
            None
        );
        assert_eq!(
            run(ColumnEdit::Move("value".into(), -1)).unwrap(),
            ["value", "name"]
        );
        assert_eq!(run(ColumnEdit::Move("name".into(), -1)), None);
        assert_eq!(run(ColumnEdit::Reset).unwrap(), DEFAULT_COLUMNS);
        let sealed = edited("sealed_deck_table", base.clone(), &ColumnEdit::Reset);
        assert_eq!(sealed.unwrap(), SEALED_COLUMNS);
    }
}
