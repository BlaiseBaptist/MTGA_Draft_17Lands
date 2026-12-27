//! The saved tier lists, in the shapes the tables and the deck builder read.

use std::collections::HashMap;

use indexmap::IndexMap;
use mtga_core::card_logic::TierData;
use mtga_core::paths::Paths;
use mtga_core::tier_list::TierFolder;

#[derive(Debug, Default, Clone)]
pub struct Tiers {
    /// Menu label to column id.
    pub options: IndexMap<String, String>,
    /// Column id to card name to grade.
    pub grades: TierData,
}

/// The folder the scanner and the Tier Lists tab share.
pub fn folder(paths: &Paths) -> TierFolder {
    TierFolder::new(paths.base_dir.join("Tier"))
}

impl Tiers {
    /// The lists for `set` (every list when it is empty).
    pub fn load(paths: &Paths, set: &str) -> Self {
        let (lists, options) = folder(paths).retrieve_data(set);
        let grades = lists
            .iter()
            .map(|(id, list)| {
                let grades: HashMap<String, String> = list
                    .ratings
                    .iter()
                    .map(|(name, rating)| (name.clone(), rating.rating.clone()))
                    .collect();
                (id.clone(), grades)
            })
            .collect();
        Self { options, grades }
    }
}
