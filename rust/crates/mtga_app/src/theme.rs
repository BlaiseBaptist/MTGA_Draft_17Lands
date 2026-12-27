//! Colors. The palettes carry the Python app's theme names and stay close to
//! the ttkbootstrap themes behind them. Tk's `.tcl` theme files have no
//! meaning here and are not supported.

use std::sync::atomic::{AtomicUsize, Ordering};

use eframe::egui::{self, Color32, CornerRadius, Stroke, Theme, Visuals};

pub const SUCCESS: Color32 = Color32::from_rgb(0x00, 0xbc, 0x8c);
pub const WARNING: Color32 = Color32::from_rgb(0xf3, 0x9c, 0x12);
pub const ERROR: Color32 = Color32::from_rgb(0xe7, 0x4c, 0x3c);
pub const GOLD: Color32 = Color32::from_rgb(0xd4, 0xaf, 0x37);

struct Palette {
    name: &'static str,
    dark: bool,
    bg: Color32,
    panel: Color32,
    input: Color32,
    hover: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    accent_bright: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

#[rustfmt::skip]
const fn palette(name: &'static str, dark: bool, c: [u32; 9]) -> Palette {
    Palette {
        name, dark,
        bg: rgb(c[0]), panel: rgb(c[1]), input: rgb(c[2]), hover: rgb(c[3]), border: rgb(c[4]),
        text: rgb(c[5]), muted: rgb(c[6]), accent: rgb(c[7]), accent_bright: rgb(c[8]),
    }
}

#[rustfmt::skip]
static PALETTES: [Palette; 9] = [
    palette("Dark", true, [0x101010, 0x191919, 0x222222, 0x303030, 0x3a3a3a, 0xf0f0f0, 0xadafae, 0x1f6f94, 0x2a9fd6]),
    palette("Neutral", true, [0x2b3e50, 0x20374c, 0x32465a, 0x40566c, 0x4e6478, 0xf4f4f4, 0xb4c0cc, 0x3a78b5, 0x5fa9ee]),
    palette("Light", false, [0xffffff, 0xecf0f1, 0xf7f9fa, 0xdde4e6, 0xc3ccd0, 0x212529, 0x66727c, 0xa9c5e2, 0x2c5f94]),
    palette("Forest", true, [0x002b36, 0x073642, 0x0b4250, 0x145567, 0x24606f, 0xeef3f3, 0x9db0b2, 0x7a6215, 0xd5a91f]),
    palette("Island", false, [0xe6edf7, 0xd9e3f1, 0xf0f5fc, 0xc9d8ed, 0xb0c1dc, 0x2f3b5c, 0x62709a, 0xa3c6fb, 0x2262c4]),
    palette("Swamp", true, [0x222222, 0x2b2b2b, 0x303030, 0x3a3a3a, 0x444444, 0xf0f0f0, 0xadb5bd, 0x375a7f, 0x4a8ac4]),
    palette("Mountain", false, [0xffffff, 0xf7efec, 0xfbf6f4, 0xf1dfd8, 0xddc6bd, 0x333333, 0x7a6a64, 0xf6b9a2, 0xc2410f]),
    palette("Plains", false, [0xfffdf8, 0xf8f5f0, 0xfbf9f5, 0xeae4d8, 0xd5ccbb, 0x3e3f3a, 0x77766c, 0xc4d6e6, 0x325d88]),
    palette("Wastes", true, [0x190831, 0x240f42, 0x30115e, 0x3f1b78, 0x523090, 0xe6fffb, 0xa99bc9, 0x6e40c0, 0x32fbe2]),
];

/// Follows the desktop's light or dark preference.
pub const SYSTEM: &str = "System";

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

fn active() -> &'static Palette {
    &PALETTES[ACTIVE.load(Ordering::Relaxed)]
}

/// Theme names for the menu, as the Python app lists them.
pub fn names() -> impl Iterator<Item = &'static str> {
    std::iter::once(SYSTEM).chain(PALETTES.iter().map(|p| p.name))
}

pub fn bg() -> Color32 {
    active().bg
}
pub fn bg_panel() -> Color32 {
    active().panel
}
pub fn bg_input() -> Color32 {
    active().input
}
pub fn text() -> Color32 {
    active().text
}
pub fn text_muted() -> Color32 {
    active().muted
}
pub fn accent_bright() -> Color32 {
    active().accent_bright
}

/// Install the named theme and UI scale. Unknown names get the default.
pub fn apply(ctx: &egui::Context, name: &str, scale: f32) {
    let name = match (name, ctx.system_theme()) {
        (SYSTEM, Some(Theme::Light)) => "Light",
        (SYSTEM, _) => "Dark",
        (name, _) => name,
    };
    let index = PALETTES.iter().position(|p| p.name == name).unwrap_or(0);
    ACTIVE.store(index, Ordering::Relaxed);
    let colors = active();

    let mut visuals = if colors.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = colors.bg;
    visuals.window_fill = colors.panel;
    visuals.extreme_bg_color = colors.input;
    visuals.faint_bg_color = colors.bg.lerp_to_gamma(colors.panel, 0.7);
    visuals.override_text_color = Some(colors.text);
    visuals.hyperlink_color = colors.accent_bright;
    visuals.window_stroke = Stroke::new(1.0, colors.border);
    visuals.selection.bg_fill = colors.accent;
    visuals.selection.stroke = Stroke::new(1.0, colors.text);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = colors.panel;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors.border);
    widgets.inactive.bg_fill = colors.input;
    widgets.inactive.weak_bg_fill = colors.input;
    widgets.hovered.bg_fill = colors.hover;
    widgets.hovered.weak_bg_fill = colors.hover;
    widgets.active.bg_fill = colors.accent;
    widgets.active.weak_bg_fill = colors.accent;
    widgets.open.bg_fill = colors.hover;
    for w in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(3);
    }
    ctx.set_theme(if colors.dark {
        Theme::Dark
    } else {
        Theme::Light
    });
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style.interaction.tooltip_delay = 0.12;
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
    });
    ctx.set_zoom_factor(scale);
}

/// Row tint for "Highlight Row by Mana Cost", from `row_color_tag`.
pub fn row_tint(mana_cost: &str) -> Color32 {
    use mtga_core::card_logic as c;
    let (color, _) = match c::row_color_tag(mana_cost) {
        c::CARD_ROW_COLOR_WHITE_TAG => mana_colors("W"),
        c::CARD_ROW_COLOR_BLUE_TAG => mana_colors("U"),
        c::CARD_ROW_COLOR_BLACK_TAG => mana_colors("B"),
        c::CARD_ROW_COLOR_RED_TAG => mana_colors("R"),
        c::CARD_ROW_COLOR_GREEN_TAG => mana_colors("G"),
        c::CARD_ROW_COLOR_GOLD_TAG => (GOLD, GOLD),
        _ => mana_colors(""),
    };
    color.gamma_multiply(0.22)
}

/// Pip colors for the five Magic colors, as `(background, text)`.
pub fn mana_colors(symbol: &str) -> (Color32, Color32) {
    let dark = Color32::from_rgb(0x15, 0x15, 0x15);
    match symbol {
        "W" => (Color32::from_rgb(0xf8, 0xe7, 0xb9), dark),
        "U" => (Color32::from_rgb(0x7a, 0xc0, 0xe8), dark),
        "B" => (Color32::from_rgb(0x9a, 0x8f, 0x8a), dark),
        "R" => (Color32::from_rgb(0xf0, 0x8c, 0x6e), dark),
        "G" => (Color32::from_rgb(0x7f, 0xc4, 0x93), dark),
        _ => (Color32::from_rgb(0x5a, 0x5a, 0x5a), Color32::WHITE),
    }
}

/// Darken a signal color on light palettes, where the plain one is too pale.
fn legible(color: Color32) -> Color32 {
    if active().dark {
        color
    } else {
        color.lerp_to_gamma(Color32::BLACK, 0.35)
    }
}

/// Score color from red through amber to green, for 0..=100.
pub fn score_color(score: f64) -> Color32 {
    let t = (score / 100.0).clamp(0.0, 1.0) as f32;
    let (from, to, local) = if t < 0.5 {
        (ERROR, WARNING, t * 2.0)
    } else {
        (WARNING, SUCCESS, (t - 0.5) * 2.0)
    };
    legible(from.lerp_to_gamma(to, local))
}

/// Name color by rarity.
pub fn rarity_color(rarity: &str) -> Color32 {
    match rarity {
        "mythic" => legible(Color32::from_rgb(0xf3, 0x7b, 0x2c)),
        "rare" => legible(GOLD),
        "uncommon" => text().lerp_to_gamma(accent_bright(), 0.35),
        _ => text(),
    }
}

/// Icon and name of a card role, e.g. `🎯 Removal`.
pub fn tag_label(tag: &str) -> String {
    use mtga_core::constants::{TAG_VISUALS, lookup};
    // The bundled fonts have no eagle.
    lookup(TAG_VISUALS, tag).map_or_else(|| tag.to_owned(), |label| label.replace('🦅', "🐦"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every symbol the interface draws must exist in egui's built-in fonts.
    #[test]
    fn symbols_have_glyphs() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        let mut missing = String::new();
        let tags = mtga_core::constants::TAG_VISUALS;
        let tags: Vec<String> = tags.iter().map(|(tag, _)| tag_label(tag)).collect();
        let own = "⏷⏶⏵⏴⟳⚙★σ…⚠✔✖➡⬅";
        for text in std::iter::once(own).chain(tags.iter().map(String::as_str)) {
            for c in text.chars().filter(|c| *c != '\u{fe0f}') {
                let font = egui::FontId::proportional(14.0);
                if !ctx.fonts_mut(|f| f.has_glyph(&font, c)) {
                    missing.push(c);
                }
            }
        }
        assert_eq!(missing, "");
    }
}
