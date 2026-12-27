//! The visual view: card images in overlapping columns.

use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align2, Color32, FontId, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use mtga_core::card::Card;
use mtga_core::constants::BASIC_LANDS;
use mtga_core::scryfall_tagger::quote;

use super::super::card_table::DraggedCard;
use super::super::core::Core;
use super::super::widgets::card_preview;
use super::model::{Edit, SortBy, View, Zone};
use super::move_menu;
use crate::images::ImageState;
use crate::theme;

const CARD: egui::Vec2 = vec2(130.0, 182.0);
/// How much of a covered card stays visible: its title bar.
const STEP: f32 = 32.0;
const COLUMN: f32 = 140.0;
const HEADER: f32 = 24.0;

/// The card with an image the cache can fetch. Basic lands added in the
/// studio have none of their own, and old datasets have site-relative paths.
fn with_image(card: &Card) -> Card {
    let mut card = card.clone();
    let basic = BASIC_LANDS.contains(&card.name_or_empty());
    match card.image.first_mut() {
        Some(url) if url.starts_with("/static") => url.insert_str(0, "https://www.17lands.com"),
        Some(url) if url.contains("scryfall") => {
            *url = url
                .replace("/small/", "/large/")
                .replace("/normal/", "/large/");
        }
        Some(_) => {}
        None if basic => {
            let name = quote(card.name_or_empty());
            card.image = vec![format!(
                "https://api.scryfall.com/cards/named?exact={name}&format=image"
            )];
        }
        None => {}
    }
    card
}

/// Draw one side; double clicks and the menu add to `edits`.
pub fn show(
    ui: &mut Ui,
    zone: Zone,
    view: &View,
    sort: SortBy,
    core: &mut Core,
    edits: &mut Vec<Edit>,
) {
    let columns = sort.columns(view.cards(zone));
    let copies = |cards: &[std::sync::Arc<Card>]| -> usize {
        let counts = cards.iter().map(|c| c.count_or_one().max(0) as usize);
        counts.sum()
    };
    let tallest = columns.iter().map(|(_, cards)| copies(cards)).max();
    let height = HEADER + STEP * tallest.unwrap_or(1).saturating_sub(1) as f32 + CARD.y;
    ScrollArea::both()
        .id_salt(zone.view())
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let size = vec2(COLUMN * columns.len() as f32, height + 8.0);
            let (area, _) = ui.allocate_exact_size(size, Sense::hover());
            for (index, (label, cards)) in columns.iter().enumerate() {
                let left = area.left() + COLUMN * index as f32;
                ui.painter().text(
                    pos2(left, area.top() + 2.0),
                    Align2::LEFT_TOP,
                    format!("{label} ({})", copies(cards)),
                    FontId::proportional(13.0),
                    theme::text(),
                );
                let mut top = area.top() + HEADER;
                for card in cards {
                    for copy in 0..card.count_or_one() {
                        let rect = Rect::from_min_size(pos2(left, top), CARD);
                        top += STEP;
                        // Hidden cards are not drawn, so their images are not
                        // fetched before someone scrolls to them.
                        if ui.is_rect_visible(rect) {
                            card_widget(ui, rect, zone, card, copy, core, edits);
                        }
                    }
                }
            }
        });
}

fn card_widget(
    ui: &mut Ui,
    rect: Rect,
    zone: Zone,
    card: &Card,
    copy: i64,
    core: &mut Core,
    edits: &mut Vec<Edit>,
) {
    let name = card.name_or_empty();
    // Later cards lie on top and take the pointer where they overlap.
    let id = ui.scope_id().with((zone.view(), name, copy));
    let response = ui.interact(rect, id, Sense::click_and_drag());
    response.dnd_set_drag_payload(DraggedCard {
        from: zone.view().to_owned(),
        name: name.to_owned(),
    });
    if response.double_clicked() {
        edits.push(Edit::Move {
            name: name.to_owned(),
            from: zone,
            count: 1,
        });
    }

    draw(ui, rect, card, core);
    let stroke = if response.dragged() || response.hovered() {
        Stroke::new(2.0, theme::accent_bright())
    } else {
        Stroke::new(1.0, theme::bg())
    };
    ui.painter()
        .rect_stroke(rect, 6.0, stroke, StrokeKind::Inside);

    response.context_menu(|ui| {
        move_menu(ui, zone, card, edits);
        ui.separator();
        if core.config.features.images_enabled {
            card_preview(ui, &mut core.images, &with_image(card));
            ui.separator();
        }
        core.card_menu(ui, &std::sync::Arc::new(card.clone()));
    });
}

fn draw(ui: &Ui, rect: Rect, card: &Card, core: &mut Core) {
    let painter = ui.painter();
    let card = with_image(card);
    let url = card.image.first().filter(|url| !url.is_empty());
    let state = match url {
        Some(url) if core.config.features.images_enabled => Some(core.images.get(ui.ctx(), url)),
        _ => None,
    };
    if let Some(ImageState::Ready(texture)) = state {
        egui::Image::new(texture)
            .corner_radius(6)
            .paint_at(ui, rect);
    } else {
        painter.rect_filled(rect, 6.0, theme::bg_input());
        painter.rect_filled(rect, 6.0, theme::row_tint(&card.mana_cost));
        let text = card.name_or_empty().to_owned();
        if matches!(state, Some(ImageState::Failed)) {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Image unavailable",
                FontId::proportional(11.0),
                theme::text_muted(),
            );
        }
        let font = FontId::proportional(11.0);
        let mut job = LayoutJob::simple(text, font, theme::text(), rect.width() - 10.0);
        // One line: the win rate and the next card are right below.
        job.wrap.max_rows = 1;
        let galley = painter.layout_job(job);
        painter.galley(rect.min + vec2(5.0, 4.0), galley, theme::text());
    }

    let gihwr = card.stats("All Decks").and_then(|s| s.gihwr);
    if let Some(gihwr) = gihwr.filter(|v| *v > 0.0) {
        let color = match gihwr {
            58.0.. => theme::SUCCESS,
            54.0.. => theme::WARNING,
            _ => theme::ERROR,
        };
        // Below the title, so covered cards still show their name and cost.
        let badge = Rect::from_min_size(rect.min + vec2(7.0, 18.0), vec2(30.0, 13.0));
        painter.rect_filled(badge, 3.0, color);
        painter.text(
            badge.center(),
            Align2::CENTER_CENTER,
            format!("{gihwr:.1}"),
            FontId::proportional(10.0),
            Color32::BLACK,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_links_are_completed() {
        let url = |name: &str, image: &[&str]| {
            let card = Card {
                image: image.iter().map(|url| (*url).to_owned()).collect(),
                ..Card::named(name)
            };
            with_image(&card).image.first().cloned()
        };
        assert_eq!(
            url("Shock", &["/static/images/shock.jpg"]).unwrap(),
            "https://www.17lands.com/static/images/shock.jpg"
        );
        assert_eq!(
            url("Shock", &["https://cards.scryfall.io/small/front/a.jpg"]).unwrap(),
            "https://cards.scryfall.io/large/front/a.jpg"
        );
        assert_eq!(
            url("Snow-Covered Island", &[]).unwrap(),
            "https://api.scryfall.com/cards/named?exact=Snow-Covered%20Island&format=image"
        );
        assert_eq!(url("Shock", &[]), None);
    }
}
