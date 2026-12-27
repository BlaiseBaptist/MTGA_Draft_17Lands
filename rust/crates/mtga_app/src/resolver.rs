//! Names for Arena ids the dataset does not know: Arena's own card database
//! first, then Scryfall. Lookups run on a worker thread; the [`Dataset`] stays
//! with its owner, which hands out a job and takes it back when it is done.
//!
//! [`Dataset`]: mtga_core::dataset::Dataset

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use mtga_core::dataset::{Dataset, ResolutionJob, ScryfallHttp};
use mtga_core::file_extractor::ArenaDatabase;

pub struct Resolver {
    jobs: Sender<ResolutionJob>,
    done: Receiver<ResolutionJob>,
    busy: bool,
    clock: Instant,
}

impl Resolver {
    /// `online` allows the Scryfall fallback. `repaint` runs on the worker
    /// after each finished job.
    pub fn spawn(online: bool, repaint: impl Fn() + Send + 'static) -> Self {
        let (jobs, queue) = mpsc::channel::<ResolutionJob>();
        let (finished, done) = mpsc::channel();
        std::thread::spawn(move || {
            for mut job in queue {
                let mut source = ArenaDatabase::new(job.db_path().map(Path::to_path_buf));
                if online {
                    source = source.with_fallback(Box::new(ScryfallHttp));
                }
                job.run(&mut source);
                if finished.send(job).is_err() {
                    return;
                }
                repaint();
            }
        });
        Self {
            jobs,
            done,
            busy: false,
            clock: Instant::now(),
        }
    }

    /// Publish finished lookups and start the next batch. Returns `true` when
    /// cards became known, so the caller shows them.
    pub fn pump(&mut self, dataset: &mut Dataset) -> bool {
        let now = self.clock.elapsed().as_secs_f64();
        let mut changed = false;
        while let Ok(job) = self.done.try_recv() {
            self.busy = false;
            changed |= dataset.finish_resolution(job, now);
        }
        if !self.busy
            && let Some(job) = dataset.begin_resolution(now)
        {
            self.busy = self.jobs.send(job).is_ok();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The smallest database the lookup accepts.
    fn arena_data(dir: &Path) {
        let raw = dir.join("Downloads/Raw");
        std::fs::create_dir_all(&raw).unwrap();
        let db = rusqlite::Connection::open(raw.join("Raw_CardDatabase_x.mtga")).unwrap();
        db.execute_batch(
            "CREATE TABLE Cards (GrpId INTEGER, TitleId INTEGER);
             CREATE TABLE Localizations_enUS (LocId INTEGER, Loc TEXT, Formatted INTEGER);
             INSERT INTO Cards VALUES (77, 5);
             INSERT INTO Localizations_enUS VALUES (5, 'Mystery Card', 1);",
        )
        .unwrap();
    }

    #[test]
    fn unknown_ids_become_named_cards() {
        let dir = tempfile::tempdir().unwrap();
        arena_data(dir.path());
        let mut dataset = Dataset::detached(true, Some(dir.path().into()));
        assert!(dataset.get_data_by_id(&["77"]).is_empty());
        let (tx, rx) = mpsc::channel();
        let mut resolver = Resolver::spawn(false, move || tx.send(()).unwrap());
        assert!(!resolver.pump(&mut dataset));
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(resolver.pump(&mut dataset));
        assert_eq!(dataset.get_names_by_id(&["77"]), ["Mystery Card"]);
    }
}
