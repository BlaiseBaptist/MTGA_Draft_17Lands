//! Drives the studio's contents with simulated pointer input, in a window
//! that exists only in memory.

use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Shape, pos2};
use mtga_core::configuration::Configuration;
use mtga_core::limited_sets::SetDictionary;
use mtga_core::paths::Paths;

use super::*;
use crate::draft::DraftSnapshot;
use crate::images::ImageCache;
use crate::session::{Analysis, Session};
use crate::tiers::Tiers;

struct Harness {
    ctx: egui::Context,
    core: Core,
    studio: Studio,
    time: f64,
    /// Every text on screen and its center.
    texts: Vec<(String, Pos2)>,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new(visual: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let paths = Paths::new(dir.path(), dir.path());
        let mut config = Configuration::default();
        config.features.images_enabled = false;
        let mut core = Core {
            online: false,
            files: Vec::new(),
            excluded: Default::default(),
            sets: SetDictionary::default(),
            tiers: Tiers::default(),
            current: None,
            session: Session::empty(&paths, None),
            snapshot: DraftSnapshot::default(),
            draft: crate::draft::DraftKey::default(),
            analysis: Analysis::default(),
            images: ImageCache::new(&ctx, dir.path().join("images")),
            actions: Vec::new(),
            config_file: dir.path().join("config.json"),
            paths,
            config,
        };
        let creature = |name: &str, count| Card {
            types: vec!["Creature".into()],
            colors: vec!["G".into()],
            count: Some(count),
            ..Card::named(name)
        };
        let pool = vec![creature("Bears", 2), creature("Wurm", 1)];
        let metrics = core.session.metrics().clone();
        let mut studio = Studio::new("test", pool, metrics, &mut core);
        studio.visual = visual;
        let mut harness = Self {
            ctx,
            core,
            studio,
            time: 0.0,
            texts: Vec::new(),
            _dir: dir,
        };
        // Panels and tables settle on their sizes.
        for _ in 0..3 {
            harness.frame(vec![]);
        }
        harness
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.05;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        let (studio, core) = (&mut self.studio, &mut self.core);
        let mut output = self
            .ctx
            .run_ui(input, |ui| studio.show(ui, core, &mut None));
        output.textures_delta.clear();
        self.texts.clear();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut self.texts);
        }
    }

    fn at(&self, text: &str) -> Pos2 {
        let found = self.texts.iter().find(|(t, _)| t == text);
        found.unwrap_or_else(|| panic!("{text:?} is not shown")).1
    }

    fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }

    fn click(&mut self, text: &str, button: PointerButton) {
        let pos = self.at(text);
        self.button(pos, button, true);
        self.button(pos, button, false);
        self.settle();
    }

    fn double_click(&mut self, text: &str) {
        let pos = self.at(text);
        for pressed in [true, false, true, false] {
            self.button(pos, PointerButton::Primary, pressed);
        }
        self.settle();
    }

    fn drag(&mut self, text: &str, to: Pos2) {
        let from = self.at(text);
        self.button(from, PointerButton::Primary, true);
        for step in 1..=5 {
            let pos = from + (to - from) * (step as f32 / 5.0);
            self.frame(vec![Event::PointerMoved(pos)]);
        }
        self.button(to, PointerButton::Primary, false);
        self.settle();
    }

    /// Show the result, and wait so the next click is not a double click.
    fn settle(&mut self) {
        self.frame(vec![]);
        self.frame(vec![]);
        self.time += 1.0;
    }

    fn deck(&self, name: &str) -> i64 {
        let session = &self.studio.session;
        let deck = &session.variants[&session.active_variant_name];
        deck.main_deck_counts.get(name).copied().unwrap_or(0)
    }
}

fn collect(shape: &Shape, texts: &mut Vec<(String, Pos2)>) {
    match shape {
        Shape::Text(text) => {
            let center = text.pos + text.galley.size() / 2.0;
            texts.push((text.galley.text().to_owned(), center));
        }
        Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, texts)),
        _ => {}
    }
}

#[test]
fn double_clicks_and_drags_move_cards_in_both_views() {
    for visual in [true, false] {
        let mut window = Harness::new(visual);
        let (deck, pool) = if visual {
            (pos2(700.0, 300.0), pos2(700.0, 800.0))
        } else {
            (pos2(1000.0, 400.0), pos2(300.0, 400.0))
        };
        window.double_click("Wurm");
        assert_eq!(window.deck("Wurm"), 1, "visual: {visual}");
        window.drag("Bears", deck);
        assert_eq!(window.deck("Bears"), 1, "visual: {visual}");
        window.drag("Wurm", pool);
        assert_eq!(window.deck("Wurm"), 0, "visual: {visual}");
        // Dropping a card where it came from changes nothing.
        window.drag("Wurm", pool);
        assert_eq!((window.deck("Wurm"), window.deck("Bears")), (0, 1));
        // Every change is on disk.
        let temp = window.core.paths.temp_folder();
        let session = &window.studio.session;
        let saved = model::restore("test", session.master_pool.clone(), &temp);
        assert_eq!(saved.variants, session.variants);
    }
}

#[test]
fn basics_are_added_and_removed_with_the_two_buttons() {
    let mut window = Harness::new(true);
    window.click("G 0", PointerButton::Primary);
    window.click("G 1", PointerButton::Primary);
    assert_eq!(window.deck("Forest"), 2);
    window.click("G 2", PointerButton::Secondary);
    assert_eq!(window.deck("Forest"), 1);
}

#[test]
fn decks_are_created_copied_and_deleted_from_the_tabs() {
    let mut window = Harness::new(true);
    window.double_click("Wurm");
    window.click("Copy", PointerButton::Primary);
    window.click("OK", PointerButton::Primary);
    assert_eq!(window.studio.session.active_variant_name, "Build 1 copy");
    assert_eq!(window.deck("Wurm"), 1);

    window.click("New", PointerButton::Primary);
    window.frame(vec![Event::Text("Third".into())]);
    window.settle();
    window.click("OK", PointerButton::Primary);
    assert_eq!(window.studio.session.active_variant_name, "Third");
    assert_eq!(window.deck("Wurm"), 0);

    window.click("Build 1", PointerButton::Primary);
    assert_eq!(window.deck("Wurm"), 1);
    window.click("Delete", PointerButton::Primary);
    window.click("Cancel", PointerButton::Primary);
    assert_eq!(window.studio.session.variants.len(), 3);
}

#[test]
fn a_failed_upload_is_shown_and_leaves_the_deck_on_the_clipboard() {
    let mut window = Harness::new(true);
    let (tx, link) = mpsc::channel();
    let deck = "Deck\n1 Wurm\n".to_owned();
    let mut export = Some(Export { deck, link });
    assert!(poll_export(&mut export, &window.ctx, &mut window.core).is_none());
    tx.send(Err("offline".into())).unwrap();
    let message = poll_export(&mut export, &window.ctx, &mut window.core).unwrap();
    assert!(message.text.contains("offline") && export.is_none());
    let commands = window.ctx.output(|o| o.commands.clone());
    assert!(matches!(
        commands.as_slice(),
        [egui::OutputCommand::CopyText(text)] if text == "Deck\n1 Wurm\n"
    ));
}
