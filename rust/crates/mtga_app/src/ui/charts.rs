//! Small bar charts: open lanes, mana curve, pool balance.

use eframe::egui::{self, Align2, Color32, FontId, Sense, Ui, pos2, vec2};
use indexmap::IndexMap;
use mtga_core::constants::CARD_COLORS;

use crate::theme;

/// Open-lane bars never scale below this score, so a weak signal looks weak
/// (Python's `SCALE_FLOOR`).
const SIGNAL_FLOOR: f64 = 5.0;

struct Bar {
    label: String,
    value: f64,
    text: String,
    color: Color32,
}

fn bars(ui: &mut Ui, bars: &[Bar], floor: f64, height: f32) {
    let top = bars.iter().map(|bar| bar.value).fold(floor, f64::max);
    let width = ui.available_width().min(420.0);
    let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let slot = width / bars.len().max(1) as f32;
    let (above, below) = (12.0, 14.0);
    for (index, bar) in bars.iter().enumerate() {
        let center = area.left() + slot * (index as f32 + 0.5);
        let base = area.bottom() - below;
        let size = (height - above - below) * (bar.value.max(0.0) / top) as f32;
        let half = (slot * 0.36).min(16.0);
        let rect =
            egui::Rect::from_min_max(pos2(center - half, base - size), pos2(center + half, base));
        let painter = ui.painter();
        painter.rect_filled(rect, 2.0, bar.color);
        painter.text(
            pos2(center, base - size - 1.0),
            Align2::CENTER_BOTTOM,
            &bar.text,
            FontId::proportional(10.0),
            theme::text_muted(),
        );
        painter.text(
            pos2(center, area.bottom()),
            Align2::CENTER_BOTTOM,
            &bar.label,
            FontId::proportional(11.0),
            theme::text(),
        );
    }
}

/// Which colors come around later than they should.
pub fn signals(ui: &mut Ui, scores: &IndexMap<String, f64>) {
    let data: Vec<Bar> = CARD_COLORS
        .iter()
        .map(|color| {
            let value = scores.get(*color).copied().unwrap_or(0.0);
            Bar {
                label: (*color).to_owned(),
                value,
                text: format!("{value:.0}"),
                color: theme::mana_colors(color).0,
            }
        })
        .collect();
    bars(ui, &data, SIGNAL_FLOOR, 86.0);
}

/// Cards by mana value; the last bucket is 7 and up.
pub fn curve(ui: &mut Ui, counts: &[i64]) {
    let last = counts.len().saturating_sub(1);
    let data: Vec<Bar> = counts
        .iter()
        .enumerate()
        .map(|(cmc, count)| Bar {
            label: if cmc == last {
                format!("{cmc}+")
            } else {
                cmc.to_string()
            },
            value: *count as f64,
            text: count.to_string(),
            color: theme::accent_bright(),
        })
        .collect();
    bars(ui, &data, 1.0, 86.0);
}

/// One line per main type that occurs.
pub fn types(ui: &mut Ui, counts: &IndexMap<&'static str, usize>) {
    let top = counts.values().copied().max().unwrap_or(0).max(1) as f32;
    egui::Grid::new("type_counts")
        .num_columns(3)
        .show(ui, |ui| {
            for (name, count) in counts.iter().filter(|(_, count)| **count > 0) {
                ui.label(*name);
                let (area, _) = ui.allocate_exact_size(vec2(110.0, 9.0), Sense::hover());
                let mut filled = area;
                filled.set_width(area.width() * *count as f32 / top);
                ui.painter().rect_filled(area, 2.0, theme::bg_input());
                ui.painter()
                    .rect_filled(filled, 2.0, theme::accent_bright());
                ui.label(count.to_string());
                ui.end_row();
            }
        });
}
