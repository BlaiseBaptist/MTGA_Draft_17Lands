//! Arena log input. A worker thread owns the scanner, so a large first scan or
//! a slow set-list download cannot block the window. The Arena log is only
//! read, never written.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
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
/// Lines that start a draft (or restore a pool), as in Python's
/// `_check_live_log_for_draft`.
const DRAFT_ACTIVITY: &[&str] = &["Event_Join", "EventJoin", "BotDraft", "\"CardPool\":["];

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
    /// Show this log: Arena's or a past draft log.
    Open(PathBuf),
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

/// Watches Arena's log while a past draft is on screen.
struct Tail {
    offset: u64,
}

impl Tail {
    fn at_end(path: &Path) -> Self {
        Self {
            offset: fs::metadata(path).map_or(0, |meta| meta.len()),
        }
    }

    /// Whether new lines show a draft starting.
    fn draft_started(&mut self, path: &Path) -> io::Result<bool> {
        let len = fs::metadata(path)?.len();
        if len == self.offset {
            return Ok(false);
        }
        if len < self.offset {
            self.offset = 0; // Arena restarted and truncated its log.
        }
        let mut reader = BufReader::new(File::open(path)?);
        reader.seek(SeekFrom::Start(self.offset))?;
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if line.last() != Some(&b'\n') {
                return Ok(false); // The rest of this line is still coming.
            }
            self.offset += read as u64;
            let text = String::from_utf8_lossy(&line);
            if DRAFT_ACTIVITY.iter().any(|key| text.contains(key)) {
                return Ok(true);
            }
        }
    }
}

struct LogReader {
    scanner: ArenaScanner,
    live_log: PathBuf,
    rediscover: bool,
    missing_polls: u32,
    draft_log: bool,
    tail: Tail,
    stamp: Option<Stamp>,
    last_error: Option<String>,
    last_update: Option<Update>,
}

impl LogReader {
    fn new(config: Config, sets: SetDictionary) -> Self {
        let mut scanner = ArenaScanner::new(
            config.log.clone(),
            sets,
            &config.paths,
            ScannerOptions::default(),
        );
        scanner.log_enable(config.draft_log);
        Self {
            scanner,
            tail: Tail::at_end(&config.log),
            live_log: config.log,
            rediscover: config.rediscover,
            missing_polls: 0,
            draft_log: config.draft_log,
            stamp: None,
            last_error: None,
            last_update: None,
        }
    }

    fn is_past_log(&self) -> bool {
        self.scanner.arena_file != self.live_log
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Open(path) => self.open(path),
            Command::LiveLog(path) => {
                self.rediscover = false;
                self.live_log.clone_from(&path);
                self.open(path);
            }
            Command::Rescan => {
                self.scanner.clear_draft(true);
                self.restart();
            }
            Command::DraftLog(enabled) => {
                self.draft_log = enabled;
                let past = self.is_past_log();
                self.scanner.log_enable(enabled && !past);
            }
            Command::KnownSets(codes) => {
                let before = self.scanner.set_list.data.len();
                add_sets(&mut self.scanner.set_list, &codes);
                // A set we could not name before may be the current event's.
                let set = self.scanner.retrieve_current_limited_event().0;
                let unknown = set.is_empty() || set == UNKNOWN_SET;
                if self.scanner.set_list.data.len() != before && unknown {
                    self.handle(Command::Rescan);
                }
            }
        }
    }

    fn open(&mut self, path: PathBuf) {
        self.tail = Tail::at_end(&self.live_log);
        self.scanner.set_arena_file(path);
        let past = self.is_past_log();
        self.scanner.log_enable(self.draft_log && !past);
        self.restart();
    }

    fn restart(&mut self) {
        self.stamp = None;
        self.last_error = None;
        self.last_update = None;
    }

    /// With no draft in Arena's log, switch to the newest recorded one.
    fn open_latest_draft(&mut self) -> Option<Update> {
        if self.scanner.draft_type != LIMITED_TYPE_UNKNOWN
            || !self.scanner.retrieve_current_limited_event().0.is_empty()
        {
            return None;
        }
        let logs = appdata::draft_logs(&self.scanner.paths.draft_log_folder());
        let (latest, _) = logs.into_iter().next()?;
        self.open(latest);
        self.poll()
    }

    fn poll(&mut self) -> Option<Update> {
        if self.is_past_log() {
            match self.tail.draft_started(&self.live_log) {
                Ok(true) => {
                    log::info!("A draft started in Arena; leaving the past draft.");
                    self.open(self.live_log.clone());
                }
                Ok(false) => {}
                Err(error) => log::debug!("Arena log: {error}"),
            }
        }
        let stamp = match Stamp::read(&self.scanner.arena_file) {
            Ok(stamp) => stamp,
            Err(error) => return self.log_missing(&error),
        };
        let recovered = self.last_error.take().is_some();
        if !recovered && self.stamp.as_ref() == Some(&stamp) {
            return None;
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
        self.emit(self.update())
    }

    fn log_missing(&mut self, error: &io::Error) -> Option<Update> {
        if self.rediscover && !self.is_past_log() {
            if self.missing_polls.is_multiple_of(REDISCOVER_POLLS) {
                let found = search_arena_log_locations(&Environment::current(), None, None, false);
                if !found.is_empty() && self.live_log != Path::new(&found) {
                    self.live_log = found.into();
                    self.open(self.live_log.clone());
                    return self.poll();
                }
            }
            self.missing_polls += 1;
        }
        let note = if self.scanner.arena_file.as_os_str().is_empty() {
            "Arena log not found. Start Arena, or set the path in File > Preferences.".to_owned()
        } else {
            format!("Waiting for the Arena log: {error}")
        };
        if self.last_error.as_ref() == Some(&note) {
            return None;
        }
        self.last_error = Some(note.clone());
        let mut update = self.update();
        update.note = Some(note);
        self.emit(update)
    }

    fn emit(&mut self, update: Update) -> Option<Update> {
        if self.last_update.as_ref() == Some(&update) {
            return None;
        }
        self.last_update = Some(update.clone());
        Some(update)
    }

    fn update(&self) -> Update {
        let scanner = &self.scanner;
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
            is_past_log: self.is_past_log(),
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
        reader.handle(Command::KnownSets(vec!["ZZZZZ".into()]));
        assert_eq!(reader.poll().unwrap().snapshot.set, "ZZZZZ");
    }
}
