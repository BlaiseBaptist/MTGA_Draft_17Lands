//! Numbers and charts for the active deck.

use eframe::egui::{Align2, FontId, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::Value;

use super::super::charts;
use super::super::widgets::section_title;
use super::model::DeckStats;
use crate::theme;

pub fn show(ui: &mut Ui, stats: &DeckStats, target: &[Value]) {
    let target: Vec<f64> = target.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect();
    // The type bars need a fixed width; the curve takes what is left.
    let (left, right) = (150.0, 290.0);
    let middle = (ui.available_width() - left - right - 16.0).clamp(120.0, 300.0);
    ui.horizontal_top(|ui| {
        column(ui, left, "COMPOSITION", |ui| {
            for (label, value) in [
                ("Creatures", stats.creatures),
                ("Spells", stats.spells),
                ("Lands", stats.lands),
            ] {
                ui.label(format!("{label}: {value}"));
            }
            ui.label(format!("Average mana value: {:.2}", stats.average_cmc));
        });
        column(ui, middle, "MANA CURVE", |ui| {
            curve(ui, &stats.curve, &target);
        });
        column(ui, right, "BALANCE", |ui| charts::types(ui, &stats.types));
    });
}

fn column(ui: &mut Ui, width: f32, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.set_width(width);
        section_title(ui, title);
        add(ui);
    });
}

/// Bars over the outline of the curve set as ideal in the settings, colored
/// by how close they are to it.
fn curve(ui: &mut Ui, counts: &[i64; 7], target: &[f64]) {
    let width = ui.available_width();
    let (area, response) = ui.allocate_exact_size(vec2(width, 92.0), Sense::hover());
    let slot = width / counts.len() as f32;
    let base = area.bottom() - 14.0;
    let top = (counts.iter().map(|n| *n as f64))
        .chain(target.iter().copied())
        .fold(5.0, f64::max);
    let painter = ui.painter();
    for (index, count) in counts.iter().enumerate() {
        let (count, ideal) = (*count as f64, target.get(index).copied().unwrap_or(0.0));
        let center = area.left() + slot * (index as f32 + 0.5);
        let half = (slot * 0.38).min(14.0);
        let bar = |value: f64| {
            let height = (base - area.top() - 14.0) * (value / top) as f32;
            Rect::from_min_max(
                pos2(center - half, base - height),
                pos2(center + half, base),
            )
        };
        let color = if count > ideal + 1.0 {
            theme::ERROR
        } else if count < ideal {
            theme::WARNING
        } else {
            theme::SUCCESS
        };
        painter.rect_filled(bar(count), 2.0, color);
        if ideal > 0.0 {
            let outline = Stroke::new(1.0, theme::text_muted());
            painter.rect_stroke(bar(ideal), 2.0, outline, StrokeKind::Inside);
        }
        if count > 0.0 {
            painter.text(
                pos2(center, bar(count).top() - 1.0),
                Align2::CENTER_BOTTOM,
                count,
                FontId::proportional(11.0),
                theme::text(),
            );
        }
        painter.text(
            pos2(center, area.bottom()),
            Align2::CENTER_BOTTOM,
            if index == 6 {
                "6+".into()
            } else {
                index.to_string()
            },
            FontId::proportional(11.0),
            theme::text_muted(),
        );
    }
    response.on_hover_text(
        "Outline: the ideal curve. Green is on target, orange is short, red is two or more over.",
    );
}
