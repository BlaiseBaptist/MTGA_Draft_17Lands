//! Prints suggested decks and Sealed shells for a pool, for comparison with
//! Python by `rust/tools/compare_decks.py`.
//!
//! Usage: `deck_parity <dataset.json> <pool.json>`; the pool is a list of
//! names, one per copy.

use mtga_core::advisor::deck_builder::{self as builder, suggest_deck};
use mtga_core::advisor::deck_scorer::{ShellScorer, VariantBuilders};
use mtga_core::card::Card;
use mtga_core::card_logic::{SetMetricsSource, TierData};
use mtga_core::dataset::Dataset;
use mtga_core::sealed_logic::{SealedSession, generate_sealed_shells};
use mtga_core::set_metrics::SetMetrics;
use serde_json::json;

struct Builders;

impl VariantBuilders for Builders {
    fn build_variant_consistency(
        &self,
        pool: &[Card],
        colors: &[String],
        metrics: &dyn SetMetricsSource,
        tiers: Option<&TierData>,
    ) -> Vec<Card> {
        builder::build_variant_consistency(pool, colors, Some(metrics), tiers)
    }

    fn build_variant_greedy(
        &self,
        pool: &[Card],
        colors: &[String],
        metrics: &dyn SetMetricsSource,
        tiers: Option<&TierData>,
    ) -> (Vec<Card>, Option<String>) {
        builder::build_variant_greedy(pool, colors, Some(metrics), tiers)
    }

    fn build_variant_curve(
        &self,
        pool: &[Card],
        colors: &[String],
        metrics: &dyn SetMetricsSource,
        tiers: Option<&TierData>,
    ) -> Vec<Card> {
        builder::build_variant_curve(pool, colors, Some(metrics), tiers)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (dataset_path, pool_path) = (args.next().ok_or("dataset?")?, args.next().ok_or("pool?")?);
    let mut dataset = Dataset::detached(false, None);
    dataset.open_file(dataset_path.as_ref())?;
    let metrics = SetMetrics::new(Some(&dataset), 2);
    let names: Vec<String> = serde_json::from_slice(&std::fs::read(pool_path)?)?;
    let pool: Vec<Card> = names
        .iter()
        .flat_map(|name| dataset.get_data_by_name(&[name]))
        .map(|card| Card::clone(&card))
        .collect();

    let list = |cards: &[Card]| -> std::collections::BTreeMap<String, i64> {
        let mut counts = std::collections::BTreeMap::new();
        for card in cards {
            *counts.entry(card.name_or_empty().to_owned()).or_default() += card.count_or_one();
        }
        counts
    };
    let decks: Vec<_> = suggest_deck(&pool, &metrics, "PremierDraft", None)
        .iter()
        .map(|deck| json!({"rating": deck.rating.round(), "deck": list(&deck.deck_cards)}))
        .collect();
    let mut session = SealedSession::new("parity");
    session.load_pool(pool);
    generate_sealed_shells(&mut session, &metrics, None, &ShellScorer(Builders));
    let shells: std::collections::BTreeMap<_, _> = session
        .variants
        .iter()
        .map(|(name, variant)| {
            let deck: std::collections::BTreeMap<_, _> = variant.main_deck_counts.iter().collect();
            (name, json!(deck))
        })
        .collect();
    println!("{}", json!({"decks": decks, "shells": shells}));
    Ok(())
}
