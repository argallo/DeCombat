//! DSV-671..674: the match recorder (docs/MATCH_RECORDING.md), our own design. OFF unless the operator gives it a
//! folder (`-recorddir <folder>` or the config key `dserver.record_dir`); then every match of this server is written
//! to one file in that folder: a header, then a stream of length-prefixed records (samples of every player at a
//! fixed rate, and the match's events).
//!
//! The rules it keeps:
//! - off = no [`Recorder`] at all (`Game::rec` is `None`): one branch per tick, no allocation, no thread, no file;
//! - it records play under the in-game name only: no account number, no login, no address, no room name and no
//!   chat ever goes in; a player is a per-file number drawn at random ([`Numbers`]) whose PLAYER record carries his
//!   in-game name and whether he is a bot;
//! - the tick never waits for the disk: records are batched per sample into a chunk that goes to a writer thread
//!   through a bounded channel ([`CHANNEL_CHUNKS`]); a full channel drops the chunk and counts its samples and
//!   records, and the trailer says how many;
//! - bounded: one file holds at most `max_file_bytes` (the rest of the match is dropped and the trailer says so);
//!   before a file opens, the writer removes the folder's oldest recordings until the folder plus one full file
//!   fits `max_total_bytes`;
//! - a folder that cannot be made or written, or a full disk, never disturbs the match: the writer stops, the
//!   recorder turns itself off for the rest of this server's life and says so in one log line;
//! - the file is written in whole records: a reader takes a cut file up to its last whole record; the match's end
//!   (the report) or the server's stop closes it with the trailer.
//!
//! Nothing a client receives changes: the recorder only reads the game state (`Game::players`, the shot, hit,
//! death, spawn, throw and bomb paths, the visibility's own sight times).
// DC-DEFAULT: DSV-671 (proposed; OWNER REQUEST 2026-12-07) the recorder is off unless a folder is given
// DC-DEFAULT: DSV-672 (proposed; OWNER REQUEST 2026-12-07) 20 samples a second, the record set of MATCH_RECORDING.md

use super::{Game, Life, Motion, Player, RoundPhase};
use dc_net_engine::time::since;
use dc_net_engine::Millis;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

/// The format version in the header.
pub const FORMAT_VERSION: u16 = 1;
/// The file's first four bytes.
pub const MAGIC: &[u8; 4] = b"DCMR";
/// The file name's extension.
pub const EXTENSION: &str = "dcrec";
/// Samples a second, whatever the tick rate.
pub const SAMPLE_HZ: u32 = 20;
/// The chunks (one per sample with the events before it) the channel to the writer holds: about 12 s at 20 samples
/// a second. A full channel drops, never blocks.
// DC-DEFAULT: DSV-673 (proposed) 256 chunks; the writer flushes at least once a second
pub const CHANNEL_CHUNKS: usize = 256;
/// The writer's buffer and its flush period.
const WRITE_BUFFER: usize = 64 * 1024;
const FLUSH_MS: u128 = 1000;
/// A sight counts for a sample when the visibility's last real sight of the pair is at most this old.
pub const SIGHT_MS: u32 = 250;
/// A player's step sounds are written at most this far apart (2.5 a second).
// DC-DEFAULT: DSV-672 (proposed) a running player's steps are SOUND records at most every 400 ms
pub const STEP_GAP_MS: u32 = 400;
/// A step needs this much flat speed (units a second): a runner held against a wall makes none.
pub const STEP_MIN_SPEED: f32 = 100.0;
/// "No player" in a number field.
pub const NO_NUM: u8 = 0xff;
/// "No weapon" in a weapon field.
pub const NO_WEAPON: u16 = 0xffff;
/// The longest in-game name a PLAYER record carries (UTF-8 bytes, cut on a character boundary).
pub const NAME_MAX: usize = 32;
/// The folder's default cap on all recordings together, and on one file (MiB).
// DC-DEFAULT: DSV-673 (proposed) 1024 MiB in all, 64 MiB a file
pub const DEFAULT_MAX_TOTAL_MB: u64 = 1024;
pub const DEFAULT_MAX_FILE_MB: u64 = 64;
/// The bytes a file keeps free under its cap for its trailer.
const TRAILER_ROOM: u64 = 32;

/// Record types (docs/MATCH_RECORDING.md). Type 10 is an objective act: its word says which ([`act`]); no other
/// number is in use.
pub mod kind {
    pub const PLAYER: u8 = 1;
    pub const LEAVE: u8 = 2;
    pub const SAMPLE: u8 = 3;
    pub const SIGHT: u8 = 4;
    pub const SHOT: u8 = 5;
    pub const HIT: u8 = 6;
    pub const DEATH: u8 = 7;
    pub const SPAWN: u8 = 8;
    pub const THROW: u8 = 9;
    pub const OBJECTIVE: u8 = 10;
    pub const ROUND: u8 = 11;
    pub const RELOAD: u8 = 12;
    pub const HEALTH: u8 = 13;
    pub const SOUND: u8 = 14;
    pub const TRAILER: u8 = 0xff;
}

/// The words of an OBJECTIVE record. Its payload after `t`: u8 num, u8 word length, the word; then (DSV-720, every
/// record this writer makes) u8 other (a second player, [`NO_NUM`] none), u8 team, u8 has place, f32 place[3] (zeros
/// without one), u8 why length, why. A reader that knows only the first three fields skips the rest by the record's
/// length.
// DC-DEFAULT: DSV-720 (proposed; OWNER REQUEST 2026-12-07) the objective acts of CTF, S&D, Quarantine, Spy Hunt and
// every round's end reason
pub mod act {
    /// The bomb (S&D family): planted, defused, blew up; each site's centre at the file's start.
    pub const PLANT: &str = "plant";
    pub const DEFUSE: &str = "defuse";
    pub const EXPLODED: &str = "exploded";
    pub const BOMB_SITE: &str = "bomb_site";
    /// Capture the Flag: each flag's base at the file's start (team: the flag's), then its life.
    pub const FLAG_BASE: &str = "flag_base";
    pub const FLAG_TAKEN: &str = "flag_taken";
    pub const FLAG_DROPPED: &str = "flag_dropped";
    pub const FLAG_RETURNED: &str = "flag_returned";
    pub const FLAG_CAPTURED: &str = "flag_captured";
    /// Quarantine: a human turned (other: who infected him, none at the outbreak); a human alive at a round's end.
    pub const INFECTED: &str = "infected";
    pub const SURVIVED: &str = "survived";
    /// Spy Hunt: a case seized or dropped, the agent made, the upload done, the agent down.
    pub const INTEL_TAKEN: &str = "intel_taken";
    pub const INTEL_DROPPED: &str = "intel_dropped";
    pub const AGENT: &str = "agent";
    pub const UPLOAD: &str = "upload";
    pub const AGENT_DOWN: &str = "agent_down";
    /// A round's end: team = the winner, why = the rule that ended it.
    pub const ROUND_END: &str = "round_end";
}

/// One objective act as the game reports it to the recorder (an OBJECTIVE record; [`act`] lists the words).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Act {
    pub word: &'static str,
    /// The player who did it (none: the rule, a timer).
    pub by: Option<u8>,
    /// A second player (the infector).
    pub other: Option<u8>,
    pub team: u8,
    pub at: Option<[f32; 3]>,
    /// The cause (`killed`, `left`, `timeout`, `outbreak`, a round end's rule).
    pub why: &'static str,
}

/// Stance byte of a sample.
pub mod stance {
    pub const STAND: u8 = 0;
    pub const CROUCH: u8 = 1;
    pub const AIR: u8 = 2;
    pub const LADDER: u8 = 3;
}

/// The `kind` byte of a SOUND record.
pub mod sound {
    pub const STEP: u8 = 1;
    pub const SHOT: u8 = 2;
    pub const JUMP: u8 = 3;
    pub const LAND: u8 = 4;
}

/// Flag bits of a sample's player block. Bit 4 (aiming down sights) is not written: this server does not track it.
pub mod flag {
    pub const BOT: u8 = 1;
    pub const ALIVE: u8 = 2;
    pub const FIRED: u8 = 8;
}

/// The bytes of one player block in a sample.
pub const SAMPLE_BLOCK: usize = 38;

/// The operator's recorder options (`-recorddir`, `-recordmaxmb`, `-recordfilemb` or `dserver.record_*`; the
/// sample rate, the seed and the channel are for tests).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordOptions {
    pub dir: PathBuf,
    pub sample_hz: u32,
    /// The seed of the per-match numbers; `None`: from the clock at the server's start.
    pub seed: Option<u64>,
    pub channel_chunks: usize,
    /// All recordings of the folder together, a new file's room included.
    pub max_total_bytes: u64,
    /// One file.
    pub max_file_bytes: u64,
}

impl RecordOptions {
    pub fn new(dir: PathBuf) -> RecordOptions {
        RecordOptions {
            dir,
            sample_hz: SAMPLE_HZ,
            seed: None,
            channel_chunks: CHANNEL_CHUNKS,
            max_total_bytes: DEFAULT_MAX_TOTAL_MB << 20,
            max_file_bytes: DEFAULT_MAX_FILE_MB << 20,
        }
    }

    /// The caps in MiB (0 keeps the default); a file never gets more than the whole folder.
    pub fn with_caps_mb(mut self, total_mb: u64, file_mb: u64) -> RecordOptions {
        if total_mb > 0 {
            self.max_total_bytes = total_mb.saturating_mul(1 << 20);
        }
        if file_mb > 0 {
            self.max_file_bytes = file_mb.saturating_mul(1 << 20);
        }
        self.max_file_bytes = self.max_file_bytes.min(self.max_total_bytes);
        self
    }
}

/// What the last player update said that the rest of the player state does not keep (the pitch, the crouch key,
/// the ladder): three stores per accepted update, read only by the recorder.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pose {
    pub pitch: f32,
    pub crouch: bool,
    pub ladder: bool,
}

/// Counters the producer keeps and the writer reads for the trailer, and the writer's failure.
#[derive(Debug, Default)]
pub struct Counts {
    pub samples: AtomicU32,
    pub dropped_samples: AtomicU32,
    pub dropped_records: AtomicU32,
    pub end_ms: AtomicU32,
    /// The joins that got no number (the file's 254 were used up): never recorded, never merged.
    pub players_not_recorded: AtomicU32,
    /// 1 once the file reached its cap.
    pub capped: AtomicU32,
    /// Why the writer stopped (the folder, the disk); `None` while it works.
    pub failed: Mutex<Option<String>>,
}

impl Counts {
    fn fail(&self, why: String) {
        if let Ok(mut f) = self.failed.lock() {
            f.get_or_insert(why);
        }
    }
}

/// How long a server's stop waits for a writer to finish its file (a hung disk is then left behind: its file has
/// no trailer and reads as cut).
// DC-DEFAULT: DSV-673 (proposed) 500 ms
pub const STOP_WAIT_MS: u64 = 500;

/// Waits for a writer thread at most until `deadline`, then leaves it (detached; the process's end takes it).
fn join_bounded(t: std::thread::JoinHandle<()>, deadline: std::time::Instant) {
    while !t.is_finished() {
        if std::time::Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let _ = t.join();
}

/// The way to the writer thread of one file.
struct Sink {
    tx: Option<SyncSender<Vec<u8>>>,
    counts: Arc<Counts>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// What a writer thread opens.
pub(crate) type OpenFn = Box<dyn FnOnce() -> std::io::Result<Box<dyn Write + Send>> + Send>;

impl Sink {
    /// Starts the writer of a new file in `dir` (made when missing; the oldest recordings removed first when the
    /// folder is over its cap) whose name starts with `stem`.
    fn to_file(opts: &RecordOptions, stem: String, header: Vec<u8>) -> Sink {
        let (dir, total, file) = (opts.dir.clone(), opts.max_total_bytes, opts.max_file_bytes);
        Sink::start(
            header,
            opts.channel_chunks,
            Box::new(move || {
                std::fs::create_dir_all(&dir)?;
                make_room(&dir, total, file)?;
                open_new(&dir, &stem).map(|(f, _)| Box::new(f) as Box<dyn Write + Send>)
            }),
        )
    }

    /// Starts a writer thread on whatever `open` gives (a file; a slow or failing writer in the tests).
    fn start(header: Vec<u8>, cap: usize, open: OpenFn) -> Sink {
        let (tx, rx) = sync_channel::<Vec<u8>>(cap.max(1));
        let counts = Arc::new(Counts::default());
        let c = counts.clone();
        let thread = std::thread::Builder::new()
            .name("match-recorder".into())
            .spawn(move || {
                // the open happens here, off the tick (a slow or missing disk only costs this thread)
                match open() {
                    Ok(w) => write_loop(w, header, rx, &c),
                    Err(e) => {
                        c.fail(format!("cannot write a recording ({e})"));
                        for _ in rx {}
                    }
                }
            })
            .ok();
        if thread.is_none() {
            counts.fail("no writer thread".into());
        }
        Sink {
            tx: Some(tx),
            counts,
            thread,
        }
    }

    /// Hands a chunk to the writer; a full channel drops it (counted by the caller). Never blocks. A writer thread
    /// that is gone (it stopped on a fault) is a failure: the recorder turns itself off at the next tick.
    fn offer(&mut self, chunk: Vec<u8>) -> bool {
        match self.tx.as_ref().map(|tx| tx.try_send(chunk)) {
            Some(Ok(())) => true,
            Some(Err(TrySendError::Disconnected(_))) => {
                self.counts.fail("the writer thread stopped".into());
                false
            }
            Some(Err(TrySendError::Full(_))) | None => false,
        }
    }

    /// Ends the stream: the writer writes the trailer, flushes and closes. Returns the thread to join (never joined
    /// on the tick).
    fn close(mut self) -> Option<std::thread::JoinHandle<()>> {
        self.tx = None;
        self.thread.take()
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            join_bounded(
                t,
                std::time::Instant::now() + std::time::Duration::from_millis(STOP_WAIT_MS),
            );
        }
    }
}

/// The writer thread: the header, every chunk as it comes, a flush at least once a second, the trailer at the end.
/// A failed write (a full disk) stops the file and says why; the chunks after it are taken and dropped.
fn write_loop(w: Box<dyn Write + Send>, header: Vec<u8>, rx: Receiver<Vec<u8>>, counts: &Counts) {
    let mut w = std::io::BufWriter::with_capacity(WRITE_BUFFER, w);
    let mut ok = check(w.write_all(&header).and_then(|_| w.flush()), counts);
    let mut flushed = std::time::Instant::now();
    for chunk in rx {
        if ok {
            ok = check(w.write_all(&chunk), counts);
            if ok && flushed.elapsed().as_millis() >= FLUSH_MS {
                ok = check(w.flush(), counts);
                flushed = std::time::Instant::now();
            }
        }
    }
    if ok {
        let mut t = Vec::with_capacity(28);
        let ld = |a: &AtomicU32| a.load(Ordering::Relaxed);
        record(&mut t, kind::TRAILER, |b| {
            for v in [
                ld(&counts.samples),
                ld(&counts.dropped_samples),
                ld(&counts.dropped_records),
                ld(&counts.end_ms),
                ld(&counts.players_not_recorded),
                ld(&counts.capped),
            ] {
                b.extend_from_slice(&v.to_le_bytes());
            }
        });
        let _ = w.write_all(&t).and_then(|_| w.flush());
    }
}

fn check(r: std::io::Result<()>, counts: &Counts) -> bool {
    match r {
        Ok(()) => true,
        Err(e) => {
            counts.fail(format!("a write failed ({e})"));
            false
        }
    }
}

/// A recording changed within this time may be another server's live match (each writer flushes every second): it
/// is never removed, so the folder can pass its cap by one file cap per server recording at that moment.
pub const LIVE_SECS: u64 = 60;

/// Removes the oldest recordings (files with the `.dcrec` extension in `dir`, by change time, then name) until the
/// rest plus one full file (`file`) fits `total`; one changed within [`LIVE_SECS`] is never removed. Other files of
/// the folder are never touched. Fails when that cannot be reached.
pub fn make_room(dir: &Path, total: u64, file: u64) -> std::io::Result<()> {
    let now = std::time::SystemTime::now();
    let live = |t: std::time::SystemTime| {
        now.duration_since(t)
            .map_or(true, |age| age.as_secs() < LIVE_SECS)
    };
    let mut have: Vec<(std::time::SystemTime, PathBuf, u64)> = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let Ok(e) = e else {
            continue;
        };
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some(EXTENSION) {
            continue;
        }
        let Ok(m) = e.metadata() else {
            continue;
        };
        if m.is_file() {
            let t = m.modified().unwrap_or(std::time::UNIX_EPOCH);
            have.push((t, p, m.len()));
        }
    }
    have.sort();
    let mut sum: u64 = have.iter().map(|h| h.2).sum();
    for (t, p, len) in &have {
        if sum.saturating_add(file) <= total {
            break;
        }
        if live(*t) {
            continue;
        }
        if std::fs::remove_file(p).is_ok() {
            sum = sum.saturating_sub(*len);
        }
    }
    if sum.saturating_add(file) > total {
        return Err(std::io::Error::other(format!(
            "the folder holds {} MiB of recordings, over its cap of {} MiB with room for one file",
            sum >> 20,
            total >> 20
        )));
    }
    Ok(())
}

/// Creates `<stem>.dcrec` in `dir`, or `<stem>-2.dcrec`, ... when one is there (two rooms started in one second).
fn open_new(dir: &Path, stem: &str) -> std::io::Result<(std::fs::File, PathBuf)> {
    let mut last = None;
    for n in 1..1000u32 {
        let name = if n == 1 {
            format!("{stem}.{EXTENSION}")
        } else {
            format!("{stem}-{n}.{EXTENSION}")
        };
        let p = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
        {
            Ok(f) => return Ok((f, p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free name")))
}

/// One record as read back: its type and its payload.
pub type Record = (u8, Vec<u8>);

/// Reads a recording (tests;`tools/match_recording.py` is the reader for everyone else): the header's JSON text
/// and every whole record `(type, payload)`; a cut last record is left out. `None`: no header.
pub fn read_records(bytes: &[u8]) -> Option<(String, Vec<Record>)> {
    if bytes.len() < 8 || &bytes[..4] != MAGIC {
        return None;
    }
    let n = u16::from_le_bytes([bytes[6], bytes[7]]) as usize;
    let json = String::from_utf8(bytes.get(8..8 + n)?.to_vec()).ok()?;
    let mut at = 8 + n;
    let mut out = Vec::new();
    while at + 3 <= bytes.len() {
        let len = u16::from_le_bytes([bytes[at + 1], bytes[at + 2]]) as usize;
        let Some(p) = bytes.get(at + 3..at + 3 + len) else {
            break;
        };
        out.push((bytes[at], p.to_vec()));
        at += 3 + len;
    }
    Some((json, out))
}

/// One record: type, payload length (u16 LE), payload. A payload longer than the length field holds is refused whole
/// (false; nothing of it stays in `buf`), so the stream stays readable.
fn record(buf: &mut Vec<u8>, ty: u8, payload: impl FnOnce(&mut Vec<u8>)) -> bool {
    let start = buf.len();
    buf.push(ty);
    let at = buf.len();
    buf.extend_from_slice(&[0, 0]);
    payload(buf);
    let Ok(len) = u16::try_from(buf.len() - at - 2) else {
        buf.truncate(start);
        return false;
    };
    buf[at..at + 2].copy_from_slice(&len.to_le_bytes());
    true
}

fn put_f3(b: &mut Vec<u8>, v: [f32; 3]) {
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
}

/// A text of the header cut to plain characters (letters, digits, `_`, `-`, `.`, at most 32): nothing to escape, no
/// path, nothing a room line could smuggle in.
pub fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(32)
        .collect()
}

/// The map's name from the announced world path (`Worlds\Name.dat` -> `Name`).
pub fn map_name(announce: &str) -> String {
    let base = announce.rsplit(['\\', '/']).next().unwrap_or(announce);
    let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
    plain(stem)
}

/// An in-game name for a PLAYER record: control characters dropped, at most [`NAME_MAX`] bytes of UTF-8.
pub fn record_name(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > NAME_MAX {
            break;
        }
        out.push(c);
    }
    out
}

/// The player's in-game name: the roster's, else the hello's.
fn name_of(p: &Player) -> String {
    match p.roster.as_ref() {
        Some(e) if !e.nick.is_empty() => record_name(&e.nick),
        _ => record_name(&String::from_utf16_lossy(&p.name16)),
    }
}

/// `bot` (any ASCII case) at the end of a name followed by one or more digits (`Bot1`, `pcbot12`): the names the
/// bot launchers give.
pub fn bot_name(name: &str) -> bool {
    let head = name.trim_end_matches(|c: char| c.is_ascii_digit());
    head.len() < name.len() && head.to_ascii_lowercase().ends_with("bot")
}

/// Whether `p` is a bot: the lobby's `bot` token when the `user` line carries one, else the name rule.
// DC-DEFAULT: DSV-674 (proposed) the lobby's `bot=1` token, else a name ending in `bot<digits>`
pub fn is_bot(p: &Player) -> bool {
    match p
        .roster
        .as_ref()
        .and_then(|e| e.token(crate::pipe::TOKEN_BOT))
    {
        Some(v) => v.trim() == "1",
        None => bot_name(&name_of(p)),
    }
}

/// The header: magic, version, the length of a one-line JSON text, the text.
pub fn header(
    map: &str,
    mode: &str,
    mode_class: u8,
    tick_hz: u32,
    sample_hz: u32,
    sight: bool,
    bounds: ([f32; 3], [f32; 3]),
) -> Vec<u8> {
    let f = |v: f32| {
        if v.is_finite() {
            format!("{v:.1}")
        } else {
            "0".into()
        }
    };
    let json = format!(
        "{{\"format\":{FORMAT_VERSION},\"map\":\"{}\",\"mode\":\"{}\",\"mode_class\":{mode_class},\"tick_hz\":{tick_hz},\"sample_hz\":{sample_hz},\"sight\":{sight},\"bounds\":[{},{},{},{},{},{}]}}",
        plain(map),
        plain(mode),
        f(bounds.0[0]),
        f(bounds.0[1]),
        f(bounds.0[2]),
        f(bounds.1[0]),
        f(bounds.1[1]),
        f(bounds.1[2]),
    );
    let mut h = Vec::with_capacity(8 + json.len());
    h.extend_from_slice(MAGIC);
    h.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    h.extend_from_slice(&(json.len() as u16).to_le_bytes());
    h.extend_from_slice(json.as_bytes());
    h
}

/// The per-match numbers: 1..=254 in an order drawn for this file, handed out in join order (a rejoin is a new
/// join: a new number). A number says nothing outside its file.
struct Numbers {
    pool: Vec<u8>,
    by_serial: BTreeMap<u64, u8>,
}

impl Numbers {
    fn new(seed: u64) -> Numbers {
        let mut pool: Vec<u8> = (1..=254).collect();
        let mut s = seed;
        for i in (1..pool.len()).rev() {
            let j = (splitmix(&mut s) % (i as u64 + 1)) as usize;
            pool.swap(i, j);
        }
        Numbers {
            pool,
            by_serial: BTreeMap::new(),
        }
    }

    /// The number of a join, and whether it is new; `None` once the pool is used up (a number is never reused).
    fn of(&mut self, serial: u64) -> Option<(u8, bool)> {
        if let Some(&n) = self.by_serial.get(&serial) {
            return Some((n, false));
        }
        let n = *self.pool.get(self.by_serial.len())?;
        self.by_serial.insert(serial, n);
        Some((n, true))
    }
}

fn splitmix(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// One open file: its numbers, its clock, the chunk being filled.
struct Open {
    sink: Sink,
    nums: Numbers,
    t0: Millis,
    next_k: u64,
    buf: Vec<u8>,
    buf_samples: u32,
    buf_records: u32,
    /// The bytes handed to the writer so far (the header included), against the file's cap.
    bytes: u64,
    max_bytes: u64,
    /// The file reached its cap: nothing more is sampled.
    capped: bool,
    /// The pids that fired since the last sample (a bit per pid).
    fired: [u64; 4],
    /// The joins written (serial -> pid) to see a leave.
    present: BTreeMap<u64, u8>,
    running: bool,
    round_no: u32,
    sight: Vec<(u8, u8)>,
    end_ms: u32,
    /// The joins that got no number (counted once each in the trailer).
    unnumbered: std::collections::BTreeSet<u64>,
    /// What the sampler last saw of each player (by number), for the records of a change.
    watch: BTreeMap<u8, Watch>,
}

/// What the sampler keeps of one player between two samples (a few bytes; none when the recorder is off).
#[derive(Debug, Clone, Copy, Default)]
struct Watch {
    /// The health last written (`None`: not yet).
    hp: Option<u16>,
    /// The time (ms of the file) of the last step sound written.
    step_at: Option<u32>,
    /// He was in the air at the last sample.
    air: bool,
}

impl Open {
    fn t(&self, now: Millis) -> u32 {
        since(now, self.t0)
    }

    fn rec(&mut self, ty: u8, now: Millis, payload: impl FnOnce(&mut Vec<u8>)) {
        let t = self.t(now);
        self.end_ms = self.end_ms.max(t);
        let written = record(&mut self.buf, ty, |b| {
            b.extend_from_slice(&t.to_le_bytes());
            payload(b);
        });
        if written {
            self.buf_records += 1;
        } else {
            self.sink
                .counts
                .dropped_records
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The number of a player (a PLAYER record the first time); [`NO_NUM`] for none or for a player without a number.
    fn num(&mut self, players: &BTreeMap<u8, Player>, pid: Option<u8>, now: Millis) -> u8 {
        self.subject(players, pid, now).unwrap_or(NO_NUM)
    }

    /// The number of a player; `None` for none, or when the file's numbers are used up (he is not recorded).
    fn subject(
        &mut self,
        players: &BTreeMap<u8, Player>,
        pid: Option<u8>,
        now: Millis,
    ) -> Option<u8> {
        let p = pid.and_then(|pid| players.get(&pid))?;
        let Some((n, new)) = self.nums.of(p.join_serial) else {
            if self.unnumbered.insert(p.join_serial) {
                self.sink
                    .counts
                    .players_not_recorded
                    .fetch_add(1, Ordering::Relaxed);
            }
            return None;
        };
        if new {
            self.present.insert(p.join_serial, p.pid);
            let (bot, team, name) = (is_bot(p), p.team, name_of(p));
            self.rec(kind::PLAYER, now, |b| {
                b.extend_from_slice(&[n, u8::from(bot), team, name.len() as u8]);
                b.extend_from_slice(name.as_bytes());
            });
        }
        Some(n)
    }

    /// The number of an act's player: [`NO_NUM`] for none; a player who left in this tick (a flag carrier) keeps the
    /// number his join had until the recorder writes his leave; `None` when he has no number (he is not recorded).
    fn actor(
        &mut self,
        players: &BTreeMap<u8, Player>,
        pid: Option<u8>,
        now: Millis,
    ) -> Option<u8> {
        let Some(pid) = pid else {
            return Some(NO_NUM);
        };
        if players.contains_key(&pid) {
            return self.subject(players, Some(pid), now);
        }
        let serial = self
            .present
            .iter()
            .find(|(_, p)| **p == pid)
            .map(|(s, _)| *s);
        Some(
            serial
                .and_then(|s| self.nums.by_serial.get(&s).copied())
                .unwrap_or(NO_NUM),
        )
    }

    /// The chunk to the writer (a full channel or the file's cap: dropped and counted). True when this chunk was
    /// the first the cap refused.
    fn flush(&mut self) -> bool {
        if self.buf.is_empty() {
            return false;
        }
        let cap = self.buf.capacity();
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(cap.min(16 * 1024)));
        let (s, r) = (self.buf_samples, self.buf_records);
        self.buf_samples = 0;
        self.buf_records = 0;
        let c = self.sink.counts.clone();
        let len = chunk.len() as u64;
        let mut newly_capped = false;
        let fits = self.bytes.saturating_add(len).saturating_add(TRAILER_ROOM) <= self.max_bytes;
        if !fits && !self.capped {
            self.capped = true;
            newly_capped = true;
            c.capped.store(1, Ordering::Relaxed);
        }
        if fits && self.sink.offer(chunk) {
            self.bytes += len;
            c.samples.fetch_add(s, Ordering::Relaxed);
        } else {
            c.dropped_samples.fetch_add(s, Ordering::Relaxed);
            c.dropped_records.fetch_add(r, Ordering::Relaxed);
        }
        c.end_ms.store(self.end_ms, Ordering::Relaxed);
        newly_capped
    }

    fn close(mut self) -> Option<std::thread::JoinHandle<()>> {
        self.flush();
        let Open { sink, .. } = self;
        sink.close()
    }
}

/// The recorder of one server: its options, its files' counter and the file of the match now running.
pub struct Recorder {
    opts: RecordOptions,
    tick_hz: u32,
    /// The server's start time (UTC) in the file names.
    stamp: String,
    seed: u64,
    files: u32,
    open: Option<Open>,
    /// Writers of closed files still finishing (joined when the server stops).
    closing: Vec<std::thread::JoinHandle<()>>,
    /// Tests: the writer of the next file instead of a file (a slow disk, a byte buffer).
    #[cfg(test)]
    pub(crate) test_open: Option<OpenFn>,
}

impl Recorder {
    pub fn new(opts: RecordOptions, tick_hz: u32) -> Recorder {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let seed = opts.seed.unwrap_or_else(|| {
            let mut s = wall.as_nanos() as u64 ^ (u64::from(std::process::id()) << 32);
            splitmix(&mut s)
        });
        Recorder {
            stamp: utc_stamp(wall.as_secs()),
            opts,
            tick_hz,
            seed,
            files: 0,
            open: None,
            closing: Vec::new(),
            #[cfg(test)]
            test_open: None,
        }
    }

    /// The files this server opened so far.
    pub fn files(&self) -> u32 {
        self.files
    }

    /// The options it runs with.
    pub fn options(&self) -> &RecordOptions {
        &self.opts
    }

    /// Why the open file's writer stopped, if it did.
    fn failure(&self) -> Option<String> {
        let o = self.open.as_ref()?;
        o.sink.counts.failed.lock().ok()?.clone()
    }

    fn close(&mut self) {
        if let Some(o) = self.open.take() {
            if let Some(t) = o.close() {
                self.closing.retain(|t| !t.is_finished());
                self.closing.push(t);
            }
        }
    }
}

impl Drop for Recorder {
    /// The server's stop: every writer gets at most [`STOP_WAIT_MS`] in all to write its trailer; a writer on a hung
    /// disk is left behind (its file reads as cut), the stop never waits on it longer.
    fn drop(&mut self) {
        self.close();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(STOP_WAIT_MS);
        for t in self.closing.drain(..) {
            join_bounded(t, deadline);
        }
    }
}

/// `YYYYMMDD-HHMMSS` (UTC) of a Unix time.
pub fn utc_stamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // civil from days (proleptic Gregorian)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// The stance byte of a player.
fn stance_of(p: &Player) -> u8 {
    if p.rec_pose.ladder {
        stance::LADDER
    } else if !p.on_ground_report {
        stance::AIR
    } else if p.rec_pose.crouch
        || matches!(
            p.motion,
            Motion::Crouch | Motion::Step(super::Gait::Crouch, _)
        )
    {
        stance::CROUCH
    } else {
        stance::STAND
    }
}

fn round_record(o: &mut Open, now: Millis, what: u8, n: u32, win: u8) {
    o.rec(kind::ROUND, now, |b| {
        b.push(what);
        b.extend_from_slice(&(n.min(u16::MAX as u32) as u16).to_le_bytes());
        b.push(win);
    });
}

impl Game {
    /// Switches the recorder on (the session does, only when a folder was given).
    pub fn start_recorder(&mut self, opts: RecordOptions, tick_hz: u32) {
        self.rec = Some(Box::new(Recorder::new(opts, tick_hz)));
    }

    /// Whether this server records (false unless a folder was given, and after a failure of its folder or disk).
    pub fn recording(&self) -> bool {
        self.rec.is_some()
    }

    /// The recorder (tests).
    pub fn recorder(&self) -> Option<&Recorder> {
        self.rec.as_deref()
    }

    /// The recorder's step, after the game's tick: opens the match's file at its first running round, writes the
    /// joins, leaves and round changes it sees, and a sample when one is due. Off: one branch.
    pub fn tick_record(&mut self, now: Millis, vis: Option<&crate::visibility::Visibility>) {
        let Some(r) = self.rec.as_deref_mut() else {
            return;
        };
        // a folder that cannot be written or a full disk: the recorder goes, the match goes on
        if let Some(why) = r.failure() {
            let dir = r.opts.dir.display().to_string();
            self.rec = None;
            self.log(format!(
                "match recorder OFF for this server: {why} in {dir}; the match goes on unrecorded"
            ));
            return;
        }
        let running = matches!(self.phase, RoundPhase::Running { .. });
        if r.open.is_none() {
            if !running || self.reported {
                return;
            }
            r.files += 1;
            let h = header(
                &map_name(&self.world_announce),
                self.room.mode_key(),
                self.rules.mode_class,
                r.tick_hz,
                r.opts.sample_hz,
                vis.is_some_and(|v| v.enabled()),
                (self.pbox.min, self.pbox.max),
            );
            let stem = format!("{}-{:03}", r.stamp, r.files);
            let header_len = h.len() as u64;
            #[cfg(test)]
            let sink = match r.test_open.take() {
                Some(open) => Sink::start(h, r.opts.channel_chunks, open),
                None => Sink::to_file(&r.opts, stem.clone(), h),
            };
            #[cfg(not(test))]
            let sink = Sink::to_file(&r.opts, stem.clone(), h);
            let mut s = r.seed ^ u64::from(r.files).wrapping_mul(0xa076_1d64_78bd_642f);
            r.open = Some(Open {
                sink,
                nums: Numbers::new(splitmix(&mut s)),
                t0: now,
                next_k: 0,
                buf: Vec::with_capacity(4096),
                buf_samples: 0,
                buf_records: 0,
                bytes: header_len,
                max_bytes: r.opts.max_file_bytes,
                capped: false,
                fired: [0; 4],
                present: BTreeMap::new(),
                running: false,
                round_no: 0,
                sight: Vec::new(),
                end_ms: 0,
                unnumbered: std::collections::BTreeSet::new(),
                watch: BTreeMap::new(),
            });
            self.log(format!("match recording: started file {stem}.{EXTENSION}"));
            // the players already alive when the file opens (the round's first spawns came before it) get their
            // spawn at the file's start
            let alive: Vec<u8> = self
                .players
                .values()
                .filter(|p| p.introduced && p.life == Life::Alive)
                .map(|p| p.pid)
                .collect();
            for pid in alive {
                self.record_spawn(pid, now);
            }
            self.record_objective_places(now);
        }
        // a Quarantine round's survivors, only when its end is written now (a few players, once a round)
        let ends = self
            .rec
            .as_deref()
            .and_then(|r| r.open.as_ref())
            .is_some_and(|o| o.running && (!running || o.round_no != self.round_no) && !o.capped);
        let survivors = if ends { self.survivors() } else { Vec::new() };
        let Some(r) = self.rec.as_deref_mut() else {
            return;
        };
        let sample_hz = u64::from(r.opts.sample_hz.max(1));
        let cap_mb = r.opts.max_file_bytes >> 20;
        let Some(o) = r.open.as_mut() else {
            return;
        };
        if o.capped {
            return;
        }
        let players = &self.players;
        // the rounds
        let last_round = o.round_no;
        if running && (!o.running || last_round != self.round_no) {
            if o.running {
                survivor_records(o, players, &survivors, now);
                round_record(o, now, 2, last_round, 0);
            }
            round_record(o, now, 1, self.round_no, 0);
            o.running = true;
            o.round_no = self.round_no;
        } else if !running && o.running {
            let win = match self.phase {
                RoundPhase::Over { win, .. } => win,
                _ => 0,
            };
            survivor_records(o, players, &survivors, now);
            round_record(o, now, 2, last_round, win);
            o.running = false;
        }
        // the leaves (a join is written at its first sample or event)
        let gone: Vec<u64> = o
            .present
            .iter()
            .filter(|(serial, pid)| players.get(pid).is_none_or(|p| p.join_serial != **serial))
            .map(|(s, _)| *s)
            .collect();
        for s in gone {
            o.present.remove(&s);
            let Some((n, _)) = o.nums.of(s) else {
                continue;
            };
            o.rec(kind::LEAVE, now, |b| b.push(n));
        }
        // the sample
        let elapsed = u64::from(o.t(now));
        if elapsed * sample_hz < o.next_k * 1000 {
            return;
        }
        o.next_k = elapsed * sample_hz / 1000 + 1;
        // a player without a number (the file's 254 used up) is not in the sample
        let mut shown: Vec<(&Player, u8)> = Vec::new();
        for p in players.values().filter(|p| p.introduced) {
            if let Some(n) = o.subject(players, Some(p.pid), now) {
                shown.push((p, n));
            }
        }
        let fired = o.fired;
        o.fired = [0; 4];
        o.rec(kind::SAMPLE, now, |b| {
            b.push(shown.len().min(255) as u8);
            for (p, n) in shown.iter().take(255) {
                let mut f = 0;
                if is_bot(p) {
                    f |= flag::BOT;
                }
                if p.life == Life::Alive {
                    f |= flag::ALIVE;
                }
                if fired[(p.pid / 64) as usize] & (1u64 << (p.pid % 64)) != 0 {
                    f |= flag::FIRED;
                }
                let weapon = p
                    .current
                    .and_then(|i| p.weapons.get(i))
                    .map_or(NO_WEAPON, |w| w.weapon);
                b.extend_from_slice(&[*n, f, p.team, stance_of(p)]);
                b.extend_from_slice(&weapon.to_le_bytes());
                put_f3(b, p.pos);
                put_f3(b, p.vel);
                b.extend_from_slice(&p.yaw.to_le_bytes());
                b.extend_from_slice(&p.rec_pose.pitch.to_le_bytes());
            }
        });
        o.buf_samples += 1;
        // the health (when it changed) and the sounds the server can derive (steps, landings): a few compares per
        // player per sample
        let t_now = o.t(now);
        for (p, n) in shown.iter() {
            let w = o.watch.entry(*n).or_default();
            let alive = p.life == Life::Alive;
            let hp = if p.health.is_finite() {
                p.health.clamp(0.0, f32::from(u16::MAX)).round() as u16
            } else {
                0
            };
            let hp_new = w.hp != Some(hp);
            w.hp = Some(hp);
            let air = alive && stance_of(p) == stance::AIR;
            let landed = w.air && alive && !air;
            w.air = air;
            let runs = alive
                && p.on_ground_report
                && !p.rec_pose.ladder
                && matches!(p.motion, Motion::Step(super::Gait::Run, _))
                && p.vel[0].hypot(p.vel[2]) >= STEP_MIN_SPEED;
            let step = runs
                && w.step_at
                    .is_none_or(|at| t_now.wrapping_sub(at) >= STEP_GAP_MS);
            if step {
                w.step_at = Some(t_now);
            }
            if hp_new {
                o.rec(kind::HEALTH, now, |b| {
                    b.push(*n);
                    b.extend_from_slice(&hp.to_le_bytes());
                });
            }
            for (yes, what) in [(step, sound::STEP), (landed, sound::LAND)] {
                if yes {
                    o.rec(kind::SOUND, now, |b| {
                        b.extend_from_slice(&[*n, what]);
                        put_f3(b, p.pos);
                    });
                }
            }
        }
        // who could see whom: the visibility's own sight times (no ray cast of ours), written when the set changed
        if let Some(v) = vis.filter(|v| v.enabled()) {
            let mut pairs: Vec<(u8, u8)> = Vec::new();
            for (a, e) in v.sight_pairs(now, SIGHT_MS) {
                let (Some(pa), Some(pe)) = (players.get(&a), players.get(&e)) else {
                    continue;
                };
                if !pa.introduced || !pe.introduced {
                    continue;
                }
                if let (Some(na), Some(ne)) = (
                    o.subject(players, Some(a), now),
                    o.subject(players, Some(e), now),
                ) {
                    pairs.push((na, ne));
                }
            }
            pairs.sort_unstable();
            if pairs != o.sight {
                o.rec(kind::SIGHT, now, |b| {
                    let n = pairs.len().min(u16::MAX as usize / 2 - 8);
                    b.extend_from_slice(&(n as u16).to_le_bytes());
                    for (a, e) in pairs.iter().take(n) {
                        b.extend_from_slice(&[*a, *e]);
                    }
                });
                o.sight = pairs;
            }
        }
        if o.flush() {
            self.log(format!(
                "match recording: the file reached its cap of {cap_mb} MiB; the rest of this match is not recorded"
            ));
        }
    }

    /// The match is over (its report) or the server stops: the file gets its trailer and is closed.
    pub(super) fn record_close(&mut self) {
        let survivors = if self.rec.is_some() {
            self.survivors()
        } else {
            Vec::new()
        };
        let players = &self.players;
        let Some(r) = self.rec.as_deref_mut() else {
            return;
        };
        if let Some(o) = r.open.as_mut() {
            // the end is the file's last time (the report has no clock of its own)
            let now = o.t0.wrapping_add(o.end_ms);
            if o.running && !o.capped {
                let win = match self.phase {
                    RoundPhase::Over { win, .. } => win,
                    _ => 0,
                };
                survivor_records(o, players, &survivors, now);
                let n = o.round_no;
                round_record(o, now, 2, n, win);
                o.running = false;
            }
        }
        r.close();
    }

    /// An event of the open file with the numbers it names (none once the file reached its cap).
    fn record_with(&mut self, f: impl FnOnce(&mut Open, &BTreeMap<u8, Player>)) {
        let Some(o) = self
            .rec
            .as_deref_mut()
            .and_then(|r| r.open.as_mut())
            .filter(|o| !o.capped)
        else {
            return;
        };
        f(o, &self.players);
    }

    /// A shot (one per trigger pull): who, the weapon row, where from and the aim direction; and its sound.
    pub(super) fn record_shot(
        &mut self,
        pid: u8,
        weapon: u16,
        origin: [f32; 3],
        dir: [f32; 3],
        now: Millis,
    ) {
        self.record_with(|o, players| {
            o.fired[(pid / 64) as usize] |= 1u64 << (pid % 64);
            let Some(n) = o.subject(players, Some(pid), now) else {
                return;
            };
            o.rec(kind::SHOT, now, |b| {
                b.push(n);
                b.extend_from_slice(&weapon.to_le_bytes());
                put_f3(b, dir);
                put_f3(b, origin);
            });
            // the shot is also a sound at its origin (what the others could hear)
            o.rec(kind::SOUND, now, |b| {
                b.extend_from_slice(&[n, sound::SHOT]);
                put_f3(b, origin);
            });
        });
    }

    /// A reload notice for the ammunition `ammo`: the weapon the server books it on (the one in hand with that
    /// ammunition, else the first carried one, as `on_reload` picks it); a notice it ignores writes nothing.
    pub(super) fn record_reload_of(&mut self, pid: u8, ammo: u16, now: Millis) {
        let Some(p) = self.players.get(&pid) else {
            return;
        };
        let w = p
            .current
            .and_then(|i| p.weapons.get(i))
            .filter(|w| w.ammo == ammo)
            .or_else(|| p.weapons.iter().find(|w| w.ammo == ammo));
        // a reload starts only when the magazine has room and rounds are carried (the server books nothing else);
        // a notice on a full magazine or with nothing left is not one
        let w = w.filter(|w| w.clip < w.clip_size && w.stock > 0);
        if let Some((weapon, empty)) = w.map(|w| (w.weapon, w.clip == 0)) {
            self.record_reload(pid, weapon, empty, now);
        }
    }

    /// A reload: who, the weapon row, whether the magazine was empty.
    pub(super) fn record_reload(&mut self, pid: u8, weapon: u16, empty: bool, now: Millis) {
        self.record_with(|o, players| {
            let Some(n) = o.subject(players, Some(pid), now) else {
                return;
            };
            o.rec(kind::RELOAD, now, |b| {
                b.push(n);
                b.extend_from_slice(&weapon.to_le_bytes());
                b.push(u8::from(empty));
            });
        });
    }

    /// A sound a client could hear (`sound::*`): its source and its place. What it records is the sound, not who
    /// heard it.
    pub(super) fn record_sound(&mut self, pid: u8, what: u8, at: [f32; 3], now: Millis) {
        self.record_with(|o, players| {
            let Some(n) = o.subject(players, Some(pid), now) else {
                return;
            };
            o.rec(kind::SOUND, now, |b| {
                b.extend_from_slice(&[n, what]);
                put_f3(b, at);
            });
        });
    }

    /// A hit claim's verdict on a player: accepted (with the damage taken) or refused with the hit counters' word.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_hit(
        &mut self,
        by: Option<u8>,
        victim: u8,
        zone: u8,
        damage: f32,
        weapon: u16,
        verdict: &str,
        accepted: bool,
        now: Millis,
    ) {
        self.record_with(|o, players| {
            let Some(v) = o.subject(players, Some(victim), now) else {
                return;
            };
            let a = o.num(players, by, now);
            let why = verdict.as_bytes();
            let wl = why.len().min(64);
            o.rec(kind::HIT, now, |b| {
                b.extend_from_slice(&[a, v, zone, u8::from(accepted)]);
                b.extend_from_slice(&damage.to_le_bytes());
                b.extend_from_slice(&weapon.to_le_bytes());
                b.push(wl as u8);
                b.extend_from_slice(&why[..wl]);
            });
        });
    }

    /// A death: who, by whom (none: a fall, a volume), the weapon row, the zone.
    pub(super) fn record_death(
        &mut self,
        victim: u8,
        killer: Option<u8>,
        weapon: u16,
        zone: u8,
        now: Millis,
    ) {
        self.record_with(|o, players| {
            let Some(v) = o.subject(players, Some(victim), now) else {
                return;
            };
            let k = o.num(players, killer, now);
            o.rec(kind::DEATH, now, |b| {
                b.extend_from_slice(&[v, k]);
                b.extend_from_slice(&weapon.to_le_bytes());
                b.push(zone);
            });
        });
    }

    /// A spawn: who, where, facing.
    pub(super) fn record_spawn(&mut self, pid: u8, now: Millis) {
        if self.rec.is_none() {
            return;
        }
        let Some((pos, yaw)) = self.players.get(&pid).map(|p| (p.pos, p.yaw)) else {
            return;
        };
        self.record_with(|o, players| {
            let Some(n) = o.subject(players, Some(pid), now) else {
                return;
            };
            o.rec(kind::SPAWN, now, |b| {
                b.push(n);
                put_f3(b, pos);
                b.extend_from_slice(&yaw.to_le_bytes());
            });
        });
    }

    /// A thrown thing's end: who threw it, the weapon row, where it ended.
    pub(super) fn record_throw(&mut self, owner: u8, weapon: u16, at: [f32; 3], now: Millis) {
        self.record_with(|o, players| {
            // a thrower who is no player (a co-op AI) is "none"; a player without a number is left out
            let n = match players.get(&owner) {
                Some(_) => match o.subject(players, Some(owner), now) {
                    Some(n) => n,
                    None => return,
                },
                None => NO_NUM,
            };
            o.rec(kind::THROW, now, |b| {
                b.push(n);
                b.extend_from_slice(&weapon.to_le_bytes());
                put_f3(b, at);
            });
        });
    }

    /// An objective act (an OBJECTIVE record, DSV-720): who, its word, a second player, a team, a place, why. An act
    /// of a player without a number is left out (he is not recorded).
    pub(super) fn record_act(&mut self, a: Act, now: Millis) {
        if self.rec.is_none() {
            return;
        }
        self.record_with(|o, players| {
            let Some(n) = o.actor(players, a.by, now) else {
                return;
            };
            let m = o.actor(players, a.other, now).unwrap_or(NO_NUM);
            write_act(o, n, m, &a, now);
        });
    }

    /// Quarantine: `pid` turned, by `by` (none: the outbreak), where he stood (one call in infect.rs).
    pub(super) fn record_infected(&mut self, pid: u8, by: Option<u8>, now: Millis) {
        if self.rec.is_none() {
            return;
        }
        let at = self.players.get(&pid).map(|p| p.pos);
        self.record_act(
            Act {
                word: act::INFECTED,
                by: Some(pid),
                other: by,
                team: super::infect::INFECTED,
                at,
                why: if by.is_none() { "outbreak" } else { "claws" },
            },
            now,
        );
    }

    /// Spy Hunt: `pid`'s act `word` (an intel case seized or dropped, the agent made) with his team and place.
    pub(super) fn record_spy_act(&mut self, word: &'static str, pid: u8, now: Millis) {
        if self.rec.is_none() {
            return;
        }
        let (team, at) = self
            .players
            .get(&pid)
            .map_or((0, None), |p| (p.team, Some(p.pos)));
        self.record_act(
            Act {
                word,
                by: Some(pid),
                team,
                at,
                ..Act::default()
            },
            now,
        );
    }

    /// A round's end with its winner and the rule that ended it (`why`), written by the rule just before it ends the
    /// round; nothing once the round is over (the end call then does nothing either).
    pub(super) fn record_round_end(&mut self, win: u8, why: &'static str, now: Millis) {
        if self.rec.is_none() || !matches!(self.phase, RoundPhase::Running { .. }) {
            return;
        }
        self.record_act(
            Act {
                word: act::ROUND_END,
                team: win,
                why,
                ..Act::default()
            },
            now,
        );
    }

    /// The acts of a file's start: each flag's base (CTF) and each bomb site's centre (S&D), so a reader knows where
    /// the objectives stand.
    fn record_objective_places(&mut self, now: Millis) {
        let mut acts: Vec<Act> = Vec::new();
        if self.is_flag() {
            for f in &self.ctf.flags {
                acts.push(Act {
                    word: act::FLAG_BASE,
                    team: f.team,
                    at: Some(f.base),
                    ..Act::default()
                });
            }
        }
        if self.is_bomb() {
            for s in &self.bomb.sites {
                acts.push(Act {
                    word: act::BOMB_SITE,
                    at: Some(s.centre()),
                    ..Act::default()
                });
            }
        }
        for a in acts {
            self.record_act(a, now);
        }
    }

    /// The humans alive at a Quarantine round's end (number, place); empty in every other mode.
    fn survivors(&self) -> Vec<(u8, [f32; 3])> {
        if !self.is_infect() {
            return Vec::new();
        }
        self.players
            .values()
            .filter(|p| p.introduced && p.life == Life::Alive && p.team == super::infect::HUMANS)
            .map(|p| (p.pid, p.pos))
            .collect()
    }
}

/// The SURVIVED acts of a round's end (before its ROUND record).
fn survivor_records(
    o: &mut Open,
    players: &BTreeMap<u8, Player>,
    survivors: &[(u8, [f32; 3])],
    now: Millis,
) {
    for &(pid, pos) in survivors {
        let Some(n) = o.subject(players, Some(pid), now) else {
            continue;
        };
        let a = Act {
            word: act::SURVIVED,
            team: super::infect::HUMANS,
            at: Some(pos),
            ..Act::default()
        };
        write_act(o, n, NO_NUM, &a, now);
    }
}

/// One OBJECTIVE record (DSV-720 layout, see [`act`]).
fn write_act(o: &mut Open, n: u8, other: u8, a: &Act, now: Millis) {
    let (w, y) = (a.word.as_bytes(), a.why.as_bytes());
    let (wl, yl) = (w.len().min(64), y.len().min(64));
    o.rec(kind::OBJECTIVE, now, |b| {
        b.extend_from_slice(&[n, wl as u8]);
        b.extend_from_slice(&w[..wl]);
        b.extend_from_slice(&[other, a.team, u8::from(a.at.is_some())]);
        put_f3(b, a.at.unwrap_or([0.0; 3]));
        b.push(yl as u8);
        b.extend_from_slice(&y[..yl]);
    });
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod record_tests;
