//! Arena log input. A worker thread owns the scanner, so a large first scan or
//! a slow set-list download cannot block the window. The Arena log is only
//! read, never written.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, SystemTime};

use mtga_core::constants::LIMITED_TYPE_UNKNOWN;
use mtga_core::file_extractor::{Environment, search_arena_log_locations};
use mtga_core::limited_sets::{LimitedSets, SetDictionary, SetInfo};
use mtga_core::log_scanner::{ArenaScanner, ScannerOptions};
use mtga_core::paths::Paths;

use crate::appdata;
use crate::draft::{DraftSnapshot, DraftStatus};

const POLL: Duration = Duration::from_millis(500);
/// While the log is missing, look for it again every this many polls.
const REDISCOVER_POLLS: u32 = 20;

/// The scanner's code for an event whose set it could not tell.
const UNKNOWN_SET: &str = "UNKN";

#[derive(Debug, Clone)]
pub struct Config {
    /// Arena's log; empty when it was not found.
    pub log: PathBuf,
    /// Look for the log again while `log` does not exist.
    pub rediscover: bool,
    pub paths: Paths,
    /// Set codes with a local dataset, recognized even without a set list.
    pub known_sets: Vec<String>,
    /// Allow fetching the set list from 17Lands and Scryfall.
    pub online: bool,
    /// Write `Logs/DraftLog_*.log` files.
    pub draft_log: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Update {
    pub snapshot: DraftSnapshot,
    pub players: i64,
    pub cards_per_pick: i64,
    /// The file on screen: Arena's log or a past draft log.
    pub log: PathBuf,
    pub is_past_log: bool,
    pub note: Option<String>,
}

enum Event {
    Status(String),
    Sets(SetDictionary),
    Update(Box<Update>),
}

/// Requests from the window.
#[derive(Debug, Clone)]
pub enum Command {
    /// Show this log, usually a past draft's.
    Open(PathBuf),
    /// Back to Arena's log.
    Live,
    /// Arena's log moved (Settings).
    LiveLog(PathBuf),
    /// Forget the draft and read the log again from the start.
    Rescan,
    DraftLog(bool),
    KnownSets(Vec<String>),
}

/// What arrived since the last [`LiveDraft::poll`].
#[derive(Default)]
pub struct News {
    pub update: Option<Update>,
    pub sets: Option<SetDictionary>,
    /// The worker's current activity, `Some("")` when it went idle.
    pub status: Option<String>,
}

/// Handle to the worker. Dropping it ends the worker.
pub struct LiveDraft {
    events: Receiver<Event>,
    commands: Sender<Command>,
}

impl LiveDraft {
    pub fn spawn(config: Config, repaint: impl Fn() + Send + 'static) -> Self {
        let (events, from_worker) = mpsc::channel();
        let (commands, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let send = |event| {
                let sent = events.send(event).is_ok();
                repaint();
                sent
            };
            send(Event::Status("Loading the set list…".into()));
            let sets = load_sets(&config);
            send(Event::Sets(sets.clone()));
            send(Event::Status("Reading the Arena log…".into()));
            let mut reader = LogReader::new(config, sets);
            let mut first = true;
            loop {
                if let Some(update) = reader.poll()
                    && !send(Event::Update(Box::new(update)))
                {
                    return;
                }
                if std::mem::take(&mut first) {
                    // Nothing in Arena's log: show the last recorded draft.
                    if let Some(update) = reader.open_latest_draft() {
                        send(Event::Update(Box::new(update)));
                    }
                    send(Event::Status(String::new()));
                }
                match requests.recv_timeout(POLL) {
                    Ok(command) => {
                        reader.handle(command);
                        // Take every queued request before the next scan.
                        while let Ok(command) = requests.try_recv() {
                            reader.handle(command);
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Self {
            events: from_worker,
            commands,
        }
    }

    pub fn poll(&self) -> News {
        let mut news = News::default();
        for event in self.events.try_iter() {
            match event {
                Event::Status(status) => news.status = Some(status),
                Event::Sets(sets) => news.sets = Some(sets),
                Event::Update(update) => news.update = Some(*update),
            }
        }
        news
    }

    pub fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            log::error!("the log worker has stopped");
        }
    }
}

fn load_sets(config: &Config) -> SetDictionary {
    let file = config.paths.temp_folder().join("temp_set_list.json");
    let _ = fs::create_dir_all(config.paths.temp_folder());
    let mut limited = LimitedSets::with_http(file);
    let mut sets = if config.online {
        limited.retrieve_limited_sets().clone()
    } else {
        limited.read_sets_file().0
    };
    add_sets(&mut sets, &config.known_sets);
    sets
}

/// Set codes compare without punctuation and case: dataset files say
/// `Cube - Powered` where the set list says `CUBE-POWERED`.
pub fn same_set(a: &str, b: &str) -> bool {
    let letters = |code: &str| {
        code.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_uppercase())
            .collect::<String>()
    };
    letters(a) == letters(b)
}

fn add_sets(sets: &mut SetDictionary, codes: &[String]) {
    for code in codes {
        if !sets
            .data
            .values()
            .any(|info| same_set(&info.set_code, code))
        {
            sets.data.insert(
                code.clone(),
                SetInfo {
                    set_code: code.clone(),
                    ..SetInfo::default()
                },
            );
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    identity: (u64, u64),
    len: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    fn read(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the log path is not a regular file",
            ));
        }
        Ok(Self {
            identity: (meta.dev(), meta.ino()),
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// A log and the scanner reading it.
struct Source {
    scanner: ArenaScanner,
    stamp: Option<Stamp>,
    missing: bool,
}

impl Source {
    fn new(scanner: ArenaScanner) -> Self {
        Self {
            scanner,
            stamp: None,
            missing: false,
        }
    }

    /// Read what is new; `false` when the file did not change.
    fn read(&mut self) -> io::Result<bool> {
        let stamp = Stamp::read(&self.scanner.arena_file).inspect_err(|_| self.missing = true)?;
        if !std::mem::take(&mut self.missing) && self.stamp.as_ref() == Some(&stamp) {
            return Ok(false);
        }
        if self
            .stamp
            .as_ref()
            .is_some_and(|previous| previous.identity != stamp.identity || stamp.len < previous.len)
        {
            self.scanner.clear_draft(true);
        }
        self.stamp = Some(stamp);
        self.scanner.draft_start_search();
        self.scanner.draft_data_search();
        Ok(true)
    }

    /// Forget the draft; the next [`Self::read`] starts at the beginning.
    fn restart(&mut self) {
        self.scanner.clear_draft(true);
        self.stamp = None;
    }

    /// The draft in this log, `None` without one.
    fn draft(&self) -> Option<[String; 3]> {
        let scanner = &self.scanner;
        (scanner.draft_type != LIMITED_TYPE_UNKNOWN).then(|| {
            [
                &scanner.event_string,
                &scanner.current_transaction_id,
                &scanner.current_draft_id,
            ]
            .map(String::clone)
        })
    }

    /// Whether this names a set the scanner could not tell before.
    fn add_sets(&mut self, codes: &[String]) -> bool {
        add_sets(&mut self.scanner.set_list, codes);
        let unknown = self.scanner.retrieve_current_limited_event().0 == UNKNOWN_SET;
        unknown && self.scanner.name_set_again()
    }
}

struct LogReader {
    /// Arena's log. It is followed, recorded and saved for recovery also while
    /// a past draft is on screen.
    live: Source,
    past: Option<Source>,
    rediscover: bool,
    missing_polls: u32,
    /// Another log is on screen since the last update.
    switched: bool,
    last_update: Option<Update>,
}

impl LogReader {
    fn new(config: Config, sets: SetDictionary) -> Self {
        let mut scanner =
            ArenaScanner::new(config.log, sets, &config.paths, ScannerOptions::default());
        scanner.log_enable(config.draft_log);
        Self {
            live: Source::new(scanner),
            past: None,
            rediscover: config.rediscover,
            missing_polls: 0,
            switched: false,
            last_update: None,
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Open(path) => self.open(path),
            Command::Live => self.show(None),
            Command::LiveLog(path) => {
                self.rediscover = false;
                if self.live.scanner.arena_file != path {
                    self.live.scanner.set_arena_file(path);
                    self.live.stamp = None;
                }
                self.show(None);
            }
            Command::Rescan => {
                self.past.as_mut().unwrap_or(&mut self.live).restart();
                self.switched = true;
            }
            Command::DraftLog(enabled) => self.live.scanner.log_enable(enabled),
            Command::KnownSets(codes) => {
                for source in [Some(&mut self.live), self.past.as_mut()]
                    .into_iter()
                    .flatten()
                {
                    self.switched |= source.add_sets(&codes);
                }
            }
        }
    }

    fn open(&mut self, path: PathBuf) {
        let live = &self.live.scanner;
        if path == live.arena_file {
            self.show(None);
            return;
        }
        // A scanner of its own, so the live draft and its saved state stay.
        let options = ScannerOptions {
            transient: true,
            ..ScannerOptions::default()
        };
        let past = ArenaScanner::new(path, live.set_list.clone(), &live.paths, options);
        self.show(Some(Source::new(past)));
    }

    fn show(&mut self, past: Option<Source>) {
        self.past = past;
        self.switched = true;
    }

    /// With no draft in Arena's log, switch to the newest recorded one.
    fn open_latest_draft(&mut self) -> Option<Update> {
        if self.live.draft().is_some()
            || !self
                .live
                .scanner
                .retrieve_current_limited_event()
                .0
                .is_empty()
        {
            return None;
        }
        let logs = appdata::draft_logs(&self.live.scanner.paths.draft_log_folder());
        let (latest, _) = logs.into_iter().next()?;
        self.open(latest);
        self.poll()
    }

    fn poll(&mut self) -> Option<Update> {
        let before = self.live.draft();
        let mut read = self.live.read();
        if read.is_err() && self.find_log() {
            read = self.live.read();
        }
        let draft = self.live.draft();
        if self.past.is_some() && draft.is_some() && draft != before {
            log::info!("A draft started in Arena; leaving the past draft.");
            self.show(None);
        }
        if let Some(past) = &mut self.past {
            read = past.read();
        }
        let switched = std::mem::take(&mut self.switched);
        let note = match read {
            Ok(false) if !switched => return None,
            Ok(_) => None,
            Err(_) if self.shown().arena_file.as_os_str().is_empty() => Some(
                "Arena log not found. Start Arena, or set the path in File > Preferences."
                    .to_owned(),
            ),
            Err(error) => Some(format!("Waiting for the Arena log: {error}")),
        };
        let mut update = self.update();
        update.note = note;
        self.emit(update)
    }

    /// Look for a missing Arena log again, every now and then.
    fn find_log(&mut self) -> bool {
        if !self.rediscover {
            return false;
        }
        let due = self.missing_polls.is_multiple_of(REDISCOVER_POLLS);
        self.missing_polls += 1;
        if !due {
            return false;
        }
        let found = search_arena_log_locations(&Environment::current(), None, None, false);
        if found.is_empty() || self.live.scanner.arena_file == Path::new(&found) {
            return false;
        }
        // Not `set_arena_file`: that forgets the draft saved for recovery.
        self.live.scanner.arena_file = found.into();
        true
    }

    fn shown(&self) -> &ArenaScanner {
        &self.past.as_ref().unwrap_or(&self.live).scanner
    }

    fn emit(&mut self, update: Update) -> Option<Update> {
        if self.last_update.as_ref() == Some(&update) {
            return None;
        }
        self.last_update = Some(update.clone());
        Some(update)
    }

    fn update(&self) -> Update {
        let scanner = self.shown();
        let (pack_number, pick_number) = scanner.retrieve_current_pack_and_pick();
        let (set, event) = scanner.retrieve_current_limited_event();
        // Use exact pack/pick history, not the reused wheel slot. The slot can
        // contain an earlier pack if Arena confirms a pick before sending a pack.
        let pack = if (pack_number, pick_number)
            > (scanner.previous_picked_pack, scanner.current_picked_pick)
        {
            scanner
                .draft_history
                .iter()
                .rev()
                .find(|entry| entry.pack == pack_number && entry.pick == pick_number)
                .map_or_else(Vec::new, |entry| entry.cards.clone())
        } else {
            Vec::new()
        };
        Update {
            snapshot: DraftSnapshot {
                status: if scanner.draft_type == LIMITED_TYPE_UNKNOWN {
                    DraftStatus::Waiting
                } else {
                    DraftStatus::Drafting
                },
                set,
                event,
                draft_type: scanner.draft_type,
                pack_number,
                pick_number,
                pack,
                pool: scanner.taken_cards.clone(),
                missing: scanner.current_missing_ids(),
                picked: scanner.current_picked_ids(),
                returning: scanner.returning_packs(),
                history: scanner.draft_history.clone(),
                picks_by_slot: scanner.picked_cards.clone(),
                draft_id: scanner.current_draft_id.clone(),
                transaction_id: scanner.current_transaction_id.clone(),
            },
            players: scanner.number_of_players as i64,
            cards_per_pick: scanner.cards_per_pick() as i64,
            log: scanner.arena_file.clone(),
            is_past_log: self.past.is_some(),
            note: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write;

    use super::*;

    const JOIN: &str = "[UnityCrossThreadLogger]==> Event_Join {\"id\":\"t1\",\"EventName\":\"PremierDraft_OTJ_20240416\"}\n";
    const PACK: &str = "[UnityCrossThreadLogger]Draft.Notify {\"draftId\":\"d1\",\"SelfPack\":1,\"SelfPick\":1,\"PackCards\":\"123,456\"}\n";

    fn reader(root: &Path, log: &Path) -> LogReader {
        let config = Config {
            log: log.to_path_buf(),
            rediscover: false,
            paths: Paths::new(root.join("data"), root),
            known_sets: vec!["OTJ".into()],
            online: false,
            draft_log: false,
        };
        let sets = load_sets(&config);
        LogReader::new(config, sets)
    }

    fn append(path: &Path, text: &str) {
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn tails_a_log_through_picks_and_rotation() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("Player.log");
        let mut reader = reader(temp.path(), &log);
        assert!(reader.poll().unwrap().note.is_some());
        assert!(reader.poll().is_none());

        fs::write(&log, [JOIN, PACK].concat()).unwrap();
        let update = reader.poll().unwrap();
        assert_eq!(update.snapshot.set, "OTJ");
        assert_eq!(update.snapshot.event, "PremierDraft");
        assert_eq!(update.snapshot.status, DraftStatus::Drafting);
        assert_eq!(update.snapshot.pack, ["123", "456"]);
        assert_eq!(update.snapshot.history.len(), 1);
        assert!(reader.poll().is_none());

        append(
            &log,
            "[UnityCrossThreadLogger]==> Event_PlayerDraftMakePick {\"DraftId\":\"d1\",\"Pack\":1,\"Pick\":1,\"GrpId\":123}\n",
        );
        let picked = reader.poll().unwrap().snapshot;
        assert_eq!(picked.pool, ["123"]);
        assert!(picked.pack.is_empty());
        append(&log, "other Arena output\n");
        assert!(reader.poll().is_none());
        assert!(
            temp.path()
                .join("data/Temp/active_draft_state.json")
                .is_file()
        );

        // Same directory entry, new inode and a larger file: this is still
        // rotation, even though the scanner's size-only guard would miss it.
        let replacement = temp.path().join("replacement");
        fs::write(&replacement, "irrelevant\n".repeat(100)).unwrap();
        fs::rename(replacement, &log).unwrap();
        let update = reader.poll().unwrap();
        assert_eq!(update.snapshot.status, DraftStatus::Waiting);
        assert!(update.snapshot.pool.is_empty());
    }

    #[test]
    fn a_new_draft_in_arena_replaces_the_past_one() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("Player.log");
        fs::write(&log, "nothing yet\n").unwrap();
        let logs = temp.path().join("data/Logs");
        fs::create_dir_all(&logs).unwrap();
        let past = logs.join("DraftLog_OTJ_PremierDraft_d0.log");
        fs::write(&past, [JOIN, PACK].concat()).unwrap();

        let mut reader = reader(temp.path(), &log);
        reader.poll();
        let update = reader.open_latest_draft().unwrap();
        assert!(update.is_past_log);
        assert_eq!(update.log, past);
        assert_eq!(update.snapshot.pack.len(), 2);

        append(&log, "ordinary output\n");
        assert!(reader.poll().is_none());
        // A line still being written does not count, and is not skipped.
        append(&log, JOIN.trim_end());
        assert!(reader.poll().is_none());
        append(&log, "\n");
        let update = reader.poll().unwrap();
        assert!(!update.is_past_log);
        assert_eq!(update.log, log);
        assert!(update.snapshot.pool.is_empty());
        assert_eq!(fs::read_to_string(&past).unwrap(), [JOIN, PACK].concat());
    }

    const PICK: &str = "[UnityCrossThreadLogger]==> Event_PlayerDraftMakePick {\"DraftId\":\"d1\",\"Pack\":1,\"Pick\":1,\"GrpId\":123}\n";

    #[test]
    fn a_look_at_a_past_draft_keeps_the_live_one() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("Player.log");
        fs::write(&log, [JOIN, PACK, PICK].concat()).unwrap();
        reader(temp.path(), &log).poll();
        // Arena restarted, so the pick is only in the saved state.
        fs::write(&log, "nothing\n").unwrap();
        let logs = temp.path().join("data/Logs");
        let past = logs.join("DraftLog_BLB_PremierDraft_t0.log");
        fs::write(&past, JOIN.replace("OTJ", "BLB")).unwrap();

        let mut reader = reader(temp.path(), &log);
        assert_eq!(reader.poll().unwrap().snapshot.pool, ["123"]);
        reader.handle(Command::Open(past.clone()));
        let update = reader.poll().unwrap();
        assert!(update.is_past_log && update.snapshot.pool.is_empty());
        assert!(reader.poll().is_none());
        // The live draft goes on without taking over the window.
        append(&log, &PACK.replace("\"SelfPick\":1", "\"SelfPick\":2"));
        assert!(reader.poll().is_none());
        reader.handle(Command::Live);
        let update = reader.poll().unwrap();
        assert!(!update.is_past_log);
        assert_eq!(update.snapshot.pool, ["123"]);
        assert_eq!(update.snapshot.pick_number, 2);
    }

    #[test]
    fn a_rotated_log_with_a_new_draft_replaces_the_past_one() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("Player.log");
        fs::write(&log, "nothing\n").unwrap();
        let past = temp.path().join("DraftLog_OTJ_PremierDraft_d0.log");
        fs::write(&past, [JOIN, PACK].concat()).unwrap();
        let mut reader = reader(temp.path(), &log);
        reader.handle(Command::Open(past));
        assert!(reader.poll().unwrap().is_past_log);

        // The new log is longer, and its draft starts before the old end.
        let replacement = temp.path().join("replacement");
        let text = [&JOIN.replace("t1", "t2"), PACK, &"more\n".repeat(50)].concat();
        fs::write(&replacement, text).unwrap();
        fs::rename(replacement, &log).unwrap();
        let update = reader.poll().unwrap();
        assert!(!update.is_past_log);
        assert_eq!(update.snapshot.transaction_id, "t2");
    }

    #[test]
    fn a_dataset_name_does_not_duplicate_a_listed_set() {
        let mut sets = SetDictionary::default();
        add_sets(&mut sets, &["CUBE-POWERED".into()]);
        add_sets(&mut sets, &["Cube - Powered".into(), "OTJ".into()]);
        let codes: Vec<&str> = sets.data.values().map(|s| s.set_code.as_str()).collect();
        assert_eq!(codes, ["CUBE-POWERED", "OTJ"]);
    }

    #[test]
    fn sets_learned_later_are_recognized() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("Player.log");
        fs::write(&log, JOIN.replace("OTJ", "ZZZZZ")).unwrap();
        let mut reader = reader(temp.path(), &log);
        reader.poll();
        append(&log, PACK);
        append(&log, PICK);
        assert_eq!(reader.poll().unwrap().snapshot.set, UNKNOWN_SET);
        reader.handle(Command::KnownSets(vec!["ZZZZZ".into()]));
        let snapshot = reader.poll().unwrap().snapshot;
        assert_eq!(snapshot.set, "ZZZZZ");
        assert_eq!(snapshot.pool, ["123"]);
        assert!(reader.poll().is_none());
    }
}
