//! Where the draft comes from.
//!
//! The UI only sees a [`DraftSnapshot`] (arena or dataset ids, no card data).
//! The log worker in `live` produces them from Arena; [`DemoDraft`] deals
//! random packs from a dataset and lets the user take picks.

use std::collections::HashMap;

use mtga_core::log_scanner::HistoryEntry;

/// Where the draft stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DraftStatus {
    /// No draft seen yet (Python: "Waiting for draft...").
    #[default]
    Waiting,
    Drafting,
    Complete,
}

/// Everything the UI needs to show the current pick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftSnapshot {
    pub status: DraftStatus,
    /// Set code of the event, `""` when unknown.
    pub set: String,
    /// Event format as datasets name it, e.g. `PremierDraft`.
    pub event: String,
    /// One of the `LIMITED_TYPE_*` constants (0 when unknown).
    pub draft_type: i32,
    /// 1-based; 0 while waiting (Python's `pk`).
    pub pack_number: i64,
    /// 1-based pick inside the pack (Python's `pi`).
    pub pick_number: i64,
    /// Ids of the cards in the current pack, as the dataset keys them.
    pub pack: Vec<String>,
    /// Ids of the cards picked so far, one entry per copy.
    pub pool: Vec<String>,
    /// Ids seen in this pack at its first pick and gone now.
    pub missing: Vec<String>,
    /// Ids already picked from this pack.
    pub picked: Vec<String>,
    /// Packs still to come back: the pick they return at, and their cards.
    pub returning: Vec<(i64, Vec<String>)>,
    /// Every pack seen, for signals and exports.
    pub history: Vec<HistoryEntry>,
    /// Our picks by pack slot, for exports.
    pub picks_by_slot: Vec<Vec<String>>,
    pub draft_id: String,
    /// Arena's event entry; the only id a Sealed event has.
    pub transaction_id: String,
}

/// Which draft a snapshot belongs to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftKey {
    draft_id: String,
    transaction_id: String,
    /// Tells drafts without ids apart. Grows with another event or pool.
    serial: u64,
}

impl DraftKey {
    pub fn same(&self, other: &Self) -> bool {
        // An id can be unknown at first, so only two known ones can differ.
        let ids = [
            (&self.draft_id, &other.draft_id),
            (&self.transaction_id, &other.transaction_id),
        ];
        let known = || ids.iter().filter(|(a, b)| !a.is_empty() && !b.is_empty());
        known().all(|(a, b)| a == b) && (known().next().is_some() || self.serial == other.serial)
    }

    /// The key for `next`, which came after `previous` with this key.
    pub fn follow(&self, previous: &DraftSnapshot, next: &DraftSnapshot) -> Self {
        let goes_on = (&next.set, &next.event) == (&previous.set, &previous.event)
            && includes(&next.pool, &previous.pool);
        Self {
            draft_id: next.draft_id.clone(),
            transaction_id: next.transaction_id.clone(),
            serial: self.serial + u64::from(!goes_on),
        }
    }
}

/// Whether `ids` holds every id of `earlier`, copies counted.
pub fn includes(ids: &[String], earlier: &[String]) -> bool {
    let mut left: HashMap<&str, usize> = HashMap::new();
    for id in ids {
        *left.entry(id).or_default() += 1;
    }
    earlier.iter().all(|id| {
        left.get_mut(id.as_str())
            .and_then(|count| count.checked_sub(1).map(|rest| *count = rest))
            .is_some()
    })
}

/// SplitMix64: enough randomness for dealing demo packs, no dependency.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (`n > 0`); the modulo bias is irrelevant here.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// Cards in a pack at its first pick.
pub const PACK_SIZE: usize = 14;
/// Packs in a draft.
pub const PACKS: i64 = 3;

/// A random draft over a list of candidate ids.
#[derive(Debug)]
pub struct DemoDraft {
    candidates: Vec<String>,
    rng: Rng,
    event: String,
    start_pool: usize,
    snapshot: DraftSnapshot,
    dirty: bool,
}

impl DemoDraft {
    /// Deal a draft that starts with `start_pool` cards already picked
    /// (clamped to a full draft). `candidates` are the ids to draw from.
    pub fn new(candidates: Vec<String>, event: &str, start_pool: usize, seed: u64) -> Self {
        let mut demo = Self {
            candidates,
            rng: Rng::new(seed),
            event: event.to_string(),
            start_pool,
            snapshot: DraftSnapshot::default(),
            dirty: true,
        };
        demo.restart();
        demo
    }

    fn deal(&mut self, count: usize, avoid: &[String]) -> Vec<String> {
        let mut chosen: Vec<String> = Vec::with_capacity(count);
        let wanted = count.min(self.candidates.len().saturating_sub(avoid.len()));
        while chosen.len() < wanted {
            let id = &self.candidates[self.rng.below(self.candidates.len())];
            if !chosen.contains(id) && !avoid.contains(id) {
                chosen.push(id.clone());
            }
        }
        chosen
    }

    fn set_position(&mut self, picks_made: usize, pool: Vec<String>) {
        let per_pack = PACK_SIZE;
        let total = per_pack * PACKS as usize;
        if picks_made >= total {
            self.snapshot = DraftSnapshot {
                status: DraftStatus::Complete,
                event: self.event.clone(),
                pack_number: PACKS,
                pick_number: per_pack as i64,
                pool,
                ..DraftSnapshot::default()
            };
        } else {
            let pick_index = picks_made % per_pack;
            let pack = self.deal(per_pack - pick_index, &pool);
            self.snapshot = DraftSnapshot {
                status: DraftStatus::Drafting,
                event: self.event.clone(),
                pack_number: (picks_made / per_pack) as i64 + 1,
                pick_number: pick_index as i64 + 1,
                pack,
                pool,
                ..DraftSnapshot::default()
            };
        }
        self.dirty = true;
    }
}

impl DemoDraft {
    /// A new snapshot when something changed since the last call.
    pub fn poll(&mut self) -> Option<DraftSnapshot> {
        if std::mem::take(&mut self.dirty) {
            Some(self.snapshot.clone())
        } else {
            None
        }
    }

    /// Take `card_id` from the current pack.
    pub fn pick(&mut self, card_id: &str) -> bool {
        if self.snapshot.status != DraftStatus::Drafting
            || !self.snapshot.pack.iter().any(|id| id == card_id)
        {
            return false;
        }
        let mut pool = self.snapshot.pool.clone();
        pool.push(card_id.to_string());
        let picks_made = pool.len();
        self.set_position(picks_made, pool);
        true
    }

    /// Start a new draft.
    pub fn restart(&mut self) {
        let start = self.start_pool.min(PACK_SIZE * PACKS as usize);
        let pool = self.deal(start, &[]);
        self.set_position(start, pool);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_are_told_apart_by_id_or_by_their_pool() {
        let shot = |draft: &str, entry: &str, pool: &[&str]| DraftSnapshot {
            set: "OTJ".into(),
            event: "QuickDraft".into(),
            draft_id: draft.into(),
            transaction_id: entry.into(),
            pool: pool.iter().map(|id| (*id).to_owned()).collect(),
            ..DraftSnapshot::default()
        };
        let follow = |shots: &[DraftSnapshot]| {
            let mut last = (DraftKey::default(), DraftSnapshot::default());
            let mut keys = Vec::new();
            for next in shots {
                last = (last.0.follow(&last.1, next), next.clone());
                keys.push(last.0.clone());
            }
            keys
        };
        // The draft id arrives late; a look at another draft changes nothing.
        let keys = follow(&[
            shot("", "t1", &["1"]),
            shot("d1", "t1", &["1", "2"]),
            shot("d2", "t2", &["1", "2", "3"]),
            shot("d1", "t1", &["1", "2"]),
        ]);
        assert!(keys[0].same(&keys[1]) && keys[1].same(&keys[3]));
        assert!(!keys[1].same(&keys[2]));
        // A set that gets its name later is still the same draft.
        let unnamed = DraftSnapshot {
            set: "UNKN".into(),
            ..shot("d1", "t1", &["1"])
        };
        let keys = follow(&[unnamed, shot("d1", "t1", &["1"])]);
        assert!(keys[0].same(&keys[1]));
        // Without ids, a pool that starts over is another draft.
        let keys = follow(&[
            shot("", "", &["1"]),
            shot("", "", &["1", "2"]),
            shot("", "", &[]),
            shot("", "", &["1", "2"]),
        ]);
        assert!(keys[0].same(&keys[1]));
        assert!(!keys[1].same(&keys[3]));
    }

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| i.to_string()).collect()
    }

    fn unique(ids: &[String]) -> bool {
        let mut sorted = ids.to_vec();
        sorted.sort();
        sorted.dedup();
        sorted.len() == ids.len()
    }

    #[test]
    fn rng_is_deterministic_per_seed() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        assert_eq!(a.next_u64(), b.next_u64());
        assert_ne!(Rng::new(1).next_u64(), Rng::new(2).next_u64());
    }

    #[test]
    fn demo_starts_with_pool_and_matching_pack() {
        let mut demo = DemoDraft::new(ids(300), "PremierDraft", 6, 42);
        let snap = demo.poll().unwrap();
        assert_eq!(snap.status, DraftStatus::Drafting);
        assert_eq!((snap.pack_number, snap.pick_number), (1, 7));
        assert_eq!(snap.pool.len(), 6);
        assert_eq!(snap.pack.len(), PACK_SIZE - 6);
        assert!(unique(&snap.pack));
        assert!(snap.pack.iter().all(|id| !snap.pool.contains(id)));
        assert!(demo.poll().is_none(), "no change, no snapshot");
    }

    #[test]
    fn picking_moves_the_card_and_advances() {
        let mut demo = DemoDraft::new(ids(300), "PremierDraft", 0, 1);
        let snap = demo.poll().unwrap();
        assert_eq!(snap.pack.len(), PACK_SIZE);
        let taken = snap.pack[3].clone();
        assert!(demo.pick(&taken));
        let next = demo.poll().unwrap();
        assert_eq!(next.pool, vec![taken.clone()]);
        assert_eq!(next.pick_number, 2);
        assert_eq!(next.pack.len(), PACK_SIZE - 1);
        assert!(!next.pack.contains(&taken));
        assert!(!demo.pick("not in the pack"));
    }

    #[test]
    fn a_full_draft_ends_complete() {
        let mut demo = DemoDraft::new(ids(300), "PremierDraft", 0, 3);
        let mut seen_pack_two = false;
        while let Some(snap) = demo.poll() {
            seen_pack_two |= snap.pack_number == 2;
            match snap.status {
                DraftStatus::Drafting => assert!(demo.pick(&snap.pack[0])),
                _ => {
                    assert_eq!(snap.pool.len(), PACK_SIZE * PACKS as usize);
                    assert!(unique(&snap.pool));
                    break;
                }
            }
        }
        assert!(seen_pack_two);
        assert!(!demo.pick("0"));
    }

    #[test]
    fn small_candidate_lists_do_not_hang() {
        let mut demo = DemoDraft::new(ids(5), "PremierDraft", 2, 9);
        let snap = demo.poll().unwrap();
        assert_eq!(snap.pool.len(), 2);
        assert_eq!(snap.pack.len(), 3);
    }

    #[test]
    fn restart_deals_a_new_draft() {
        let mut demo = DemoDraft::new(ids(300), "PremierDraft", 4, 5);
        demo.poll();
        demo.restart();
        let snap = demo.poll().unwrap();
        assert_eq!(snap.pool.len(), 4);
    }
}
