//! DSV-671..674: the match recorder on a fake clock (every `now` below is a made-up server time).

use super::*;
use crate::game::{Dir, Gait, GameTuning, RoundPhase, EVENT_CATEGORY_MOVE, EVENT_RELAYED_JUMP};
use crate::pipe::{RoomSettings, RosterEntry};
use crate::rom_tables::RomTables;
use crate::up::Up;
use crate::world::{synthetic_world_bytes, world_from_bytes, SpawnPoint, WorldInfo};

fn world() -> WorldInfo {
    let mut w = world_from_bytes(&synthetic_world_bytes(), "Worlds\\Rec.dat", "Rec").unwrap();
    let sp = |pos: [f32; 3], team: Option<&[u8]>| SpawnPoint {
        pos,
        rot: [0.0; 3],
        team_filter: team.map(<[u8]>::to_vec),
    };
    w.spawns = vec![
        sp([-300.0, 0.0, 0.0], Some(b"Red")),
        sp([300.0, 0.0, 0.0], Some(b"blue")),
    ];
    w
}

fn tables() -> RomTables {
    RomTables {
        teams: crate::rom_tables::TeamNames {
            names: [Some(b"RED".to_vec()), Some(b"Blue".to_vec())],
        },
        ..RomTables::default()
    }
}

const START: Millis = 20;

fn entry(pid: u8, uid: u32, nick: &str, bot: Option<&str>) -> RosterEntry {
    RosterEntry {
        uid,
        sid: 0,
        key: 0,
        team: pid % 2,
        exp: 10,
        nick: nick.into(),
        extra: bot
            .map(|b| vec![(crate::pipe::TOKEN_BOT.to_string(), b.to_string())])
            .unwrap_or_default(),
    }
}

fn join_as(g: &mut Game, pid: u8, e: &RosterEntry, at: Millis) {
    g.note_identified(e);
    g.add_player(
        pid,
        Some(e),
        None,
        1 + 2 * u16::from(pid),
        [0.0; 3],
        [0.0; 3],
        at,
    );
    g.on_up(pid, Up::PlayerInfo(Box::default()), at);
    g.on_up(pid, Up::WorldReady, at + 10);
}

fn join(g: &mut Game, pid: u8, uid: u32, nick: &str, at: Millis) {
    join_as(g, pid, &entry(pid, uid, nick, None), at);
}

/// A TDM room with two named players, the round running.
fn room() -> Game {
    let mut g = Game::new(
        GameTuning {
            move_check: false,
            rng_seed: 7,
            ..GameTuning::default()
        },
        &world(),
        tables(),
    );
    let mut r = RoomSettings::default();
    r.pairs.insert("key".into(), "TDM".into());
    r.pairs.insert("type".into(), "1".into());
    r.pairs.insert("name".into(), "Secret_Room_Name".into());
    g.set_room(&r);
    join(&mut g, 1, 7_340_021, "Zebulon_Quixote", START);
    join(&mut g, 2, 7_340_022, "Big_Erin", START);
    assert!(matches!(g.phase, RoundPhase::Running { .. }));
    g.take_out();
    g
}

/// A writer that holds its first write until the gate's sender is dropped (a disk that hangs), then keeps the bytes.
struct Gated {
    gate: Option<std::sync::mpsc::Receiver<()>>,
    out: Arc<Mutex<Vec<u8>>>,
}

impl Write for Gated {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if let Some(g) = self.gate.take() {
            let _ = g.recv();
        }
        self.out.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(g) = self.gate.take() {
            let _ = g.recv();
        }
        Ok(())
    }
}

/// A writer whose disk is full after `room` bytes.
struct Full {
    room: usize,
}

impl Write for Full {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if b.len() > self.room {
            return Err(std::io::Error::other("no space left on device"));
        }
        self.room -= b.len();
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn opts(chunks: usize) -> RecordOptions {
    opts_seeded(chunks, 1)
}

fn opts_seeded(chunks: usize, seed: u64) -> RecordOptions {
    RecordOptions {
        seed: Some(seed),
        channel_chunks: chunks,
        ..RecordOptions::new(PathBuf::from("unused"))
    }
}

/// A writer that keeps its bytes.
fn memory_writer(out: &Arc<Mutex<Vec<u8>>>) -> OpenFn {
    let o = out.clone();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    drop(tx);
    Box::new(move || {
        Ok(Box::new(Gated {
            gate: Some(rx),
            out: o,
        }) as Box<dyn Write + Send>)
    })
}

/// Ticks the recorder every 10 ms for `ms`.
fn run(g: &mut Game, ms: u32) {
    let mut now = START + 20;
    while now < START + 20 + ms {
        g.tick_record(now, None);
        now += 10;
    }
}

/// Records `ms` of the room into memory (a writer that hangs until `hang` ends), returns the bytes.
fn record_into_memory(g: &mut Game, o: RecordOptions, ms: u32, hang: bool) -> Vec<u8> {
    let out = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    g.start_recorder(o, 30);
    let w = out.clone();
    g.rec.as_mut().unwrap().test_open = Some(Box::new(move || {
        Ok(Box::new(Gated {
            gate: Some(rx),
            out: w,
        }) as Box<dyn Write + Send>)
    }));
    if !hang {
        drop(tx);
        run(g, ms);
    } else {
        run(g, ms);
        drop(tx);
    }
    g.report_aborted();
    if hang {
        g.rec = None;
    } else {
        finish(g);
    }
    let b = out.lock().unwrap().clone();
    b
}

/// DSV-751: a channel this long holds every chunk of a test's run, so none is dropped however late the writer thread
/// runs (the drop tests pass their own short channel).
const WHOLE_RUN_CHUNKS: usize = 1 << 16;

/// DSV-751: the recorder's stop for a test: the file is closed and its writer joined without the stop's deadline
/// ([`STOP_WAIT_MS`] is for a hung disk; a loaded test machine can need longer and then read a cut file).
fn finish(g: &mut Game) {
    if let Some(mut r) = g.rec.take() {
        r.close();
        for t in r.closing.drain(..) {
            let _ = t.join();
        }
    }
}

fn of_kind(recs: &[(u8, Vec<u8>)], k: u8) -> Vec<&Vec<u8>> {
    recs.iter().filter(|r| r.0 == k).map(|r| &r.1).collect()
}

fn trailer(recs: &[(u8, Vec<u8>)]) -> [u32; 6] {
    let t = of_kind(recs, kind::TRAILER);
    assert_eq!(t.len(), 1, "one trailer");
    assert_eq!(t[0].len(), 24);
    let w = |i: usize| u32::from_le_bytes(t[0][i * 4..i * 4 + 4].try_into().unwrap());
    [w(0), w(1), w(2), w(3), w(4), w(5)]
}

/// A fresh empty folder under the system's temp folder.
fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "dc-rec-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn recordings(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|x| x.to_str()) == Some(EXTENSION))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// DSV-671: without its option there is no recorder: nothing is made, the tick's step and every hook return at once.
#[test]
fn there_is_no_recorder_without_the_option() {
    assert_eq!(crate::session::ServerTuning::default().record, None);
    let a = crate::cli::parse(
        ["-worldfile", "w.dat", "-port", "0"]
            .iter()
            .map(|s| s.to_string()),
    )
    .unwrap();
    assert_eq!(a.server.record, None);
    let mut g = room();
    for t in 0..100 {
        g.tick_record(START + 20 + t * 10, None);
        g.record_shot(1, 3, [0.0; 3], [1.0, 0.0, 0.0], START + 30);
        g.record_reload(1, 3, true, START + 30);
        g.record_sound(1, sound::JUMP, [0.0; 3], START + 30);
        g.record_spawn(1, START + 30);
    }
    assert!(!g.recording());
    assert!(g.recorder().is_none());
    // and the environment without the key leaves it off too
    let a = crate::cli::parse_with_env(
        ["-worldfile", "w.dat"].iter().map(|s| s.to_string()),
        &[("DC_DSERVER__TICK_HZ".into(), "30".into())],
    )
    .unwrap();
    assert_eq!(a.server.record, None);
}

fn parse_rec(args: &[&str]) -> crate::cli::Args {
    let mut v = vec!["-worldfile".to_string(), "w.dat".to_string()];
    v.extend(args.iter().map(|s| s.to_string()));
    crate::cli::parse(v).expect("the server still starts")
}

fn refused(a: &crate::cli::Args) -> bool {
    a.server.record.is_none()
        && a.ignored
            .iter()
            .any(|l| l.starts_with("-recorddir") && l.contains("not recording"))
}

/// DSV-671: `-recorddir` with no value, an empty value, a relative path or a file is refused with a line and the
/// server runs without recording. An absolute folder switches it on (a missing one is made by the writer).
#[test]
fn a_bad_record_folder_is_refused_and_the_server_runs_without_recording() {
    assert!(refused(&parse_rec(&["-recorddir"])));
    assert!(refused(&parse_rec(&["-recorddir", ""])));
    assert!(refused(&parse_rec(&["-recorddir", "   "])));
    assert!(refused(&parse_rec(&["-recorddir", "recs"])));
    assert!(refused(&parse_rec(&["-recorddir", "./recs", "-port", "0"])));
    let file = std::env::temp_dir().join(format!("dc-rec-file-{}", std::process::id()));
    std::fs::write(&file, b"x").unwrap();
    assert!(
        refused(&parse_rec(&["-recorddir", file.to_str().unwrap()])),
        "a file is no folder"
    );
    let _ = std::fs::remove_file(&file);
    let dir = std::env::temp_dir();
    let a = parse_rec(&["-recorddir", dir.to_str().unwrap()]);
    assert_eq!(a.server.record.as_ref().map(|r| r.dir.clone()), Some(dir));
    assert!(a.ignored.iter().all(|l| !l.starts_with("-recorddir")));
}

/// DSV-671, DSV-673: the environment turns it on (one line in the service's environment file), the caps follow
/// their keys or flags, a flag wins, and a bad cap keeps the default.
#[test]
fn the_environment_turns_the_recorder_on_with_its_caps() {
    let dir = std::env::temp_dir().join("dc-rec-env");
    let d = dir.to_str().unwrap().to_string();
    let env = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let a = crate::cli::parse_with_env(
        ["-worldfile", "w.dat"].iter().map(|s| s.to_string()),
        &env(&[("DC_DSERVER__RECORD_DIR", &d)]),
    )
    .unwrap();
    let r = a.server.record.expect("on");
    assert_eq!(r.dir, dir);
    assert_eq!(
        (r.max_total_bytes, r.max_file_bytes),
        (DEFAULT_MAX_TOTAL_MB << 20, DEFAULT_MAX_FILE_MB << 20)
    );
    assert!(a
        .config_notes
        .iter()
        .any(|n| n.contains("match recorder on")));
    let a = crate::cli::parse_with_env(
        ["-worldfile", "w.dat", "-recordfilemb", "8"]
            .iter()
            .map(|s| s.to_string()),
        &env(&[
            ("DC_DSERVER__RECORD_DIR", &d),
            ("DC_DSERVER__RECORD_MAX_MB", "100"),
            ("DC_DSERVER__RECORD_FILE_MB", "50"),
        ]),
    )
    .unwrap();
    let r = a.server.record.unwrap();
    assert_eq!((r.max_total_bytes, r.max_file_bytes), (100 << 20, 8 << 20));
    // a relative folder in the environment: refused with a line, the server starts unrecorded
    let a = crate::cli::parse_with_env(
        ["-worldfile", "w.dat"].iter().map(|s| s.to_string()),
        &env(&[("DC_DSERVER__RECORD_DIR", "recs")]),
    )
    .unwrap();
    assert!(a.server.record.is_none());
    assert!(a
        .ignored
        .iter()
        .any(|l| l.starts_with("dserver.record_dir")));
    // a bad cap flag: the default, said once
    let a = parse_rec(&["-recorddir", &d, "-recordmaxmb", "lots"]);
    assert_eq!(
        a.server.record.unwrap().max_total_bytes,
        DEFAULT_MAX_TOTAL_MB << 20
    );
    assert!(a.ignored.iter().any(|l| l.starts_with("-recordmaxmb")));
    // one file never gets more than the whole folder
    let r = RecordOptions::new(dir).with_caps_mb(10, 64);
    assert_eq!(r.max_file_bytes, 10 << 20);
}

/// DSV-672: the samples hold at 20 a second, the file is whole; it names each player by his in-game name and
/// carries no account number, room name, address or chat.
#[test]
fn the_samples_hold_their_rate_and_the_file_holds_names_only() {
    for seed in [1u64, 2] {
        let mut g = room();
        g.set_endpoint(b"198.51.100.23", 27_016);
        g.on_chat_for_test();
        let b = record_into_memory(&mut g, opts_seeded(WHOLE_RUN_CHUNKS, seed), 3_000, false);
        let (json, recs) = read_records(&b).expect("a header");
        assert!(
            json.contains("\"map\":\"Rec\"") && json.contains("\"mode\":\"TDM\""),
            "{json}"
        );
        assert!(
            json.contains("\"sample_hz\":20") && json.contains("\"tick_hz\":30"),
            "{json}"
        );
        let samples = of_kind(&recs, kind::SAMPLE);
        assert!(
            (59..=61).contains(&samples.len()),
            "{} samples in 3 s",
            samples.len()
        );
        assert!(samples
            .iter()
            .all(|s| s[4] == 2 && s.len() == 5 + 2 * SAMPLE_BLOCK));
        let players = of_kind(&recs, kind::PLAYER);
        let names: Vec<String> = players
            .iter()
            .map(|p| String::from_utf8(p[8..8 + p[7] as usize].to_vec()).unwrap())
            .collect();
        assert_eq!(names, ["Zebulon_Quixote", "Big_Erin"]);
        assert!(players.iter().all(|p| p[5] == 0), "people, not bots");
        let tr = trailer(&recs);
        assert_eq!(
            (tr[0] as usize, tr[1], tr[2], tr[5]),
            (samples.len(), 0, 0, 0)
        );
        for bad in ["Secret_Room", "7340021", "7340022", "north gate"] {
            assert!(
                !b.windows(bad.len()).any(|w| w == bad.as_bytes()),
                "{bad} in the file"
            );
            let wide: Vec<u8> = bad.encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert!(
                !b.windows(wide.len()).any(|w| w == wide),
                "{bad} (UTF-16) in the file"
            );
        }
        for uid in [7_340_021u32, 7_340_022] {
            assert!(
                !b.windows(4).any(|w| w == uid.to_le_bytes()),
                "uid {uid} in the file"
            );
            assert!(
                !b.windows(4).any(|w| w == uid.to_be_bytes()),
                "uid {uid} (big-endian) in the file"
            );
        }
        for bad in ["198.51.100.23", "198.51"] {
            assert!(
                !b.windows(bad.len()).any(|w| w == bad.as_bytes()),
                "{bad} in the file"
            );
        }
        assert!(
            !b.windows(4)
                .any(|w| w == [198, 51, 100, 23] || w == [23, 100, 51, 198]),
            "the address octets"
        );
    }
}

/// DSV-674: the lobby's `bot=1` marks a bot, `bot=0` a person whatever his name; without the token a name ending in
/// `bot<digits>` is a bot. The PLAYER record and every sample block carry it.
#[test]
fn bots_are_told_from_people_by_the_token_else_by_the_name() {
    let mut g = room();
    join_as(&mut g, 3, &entry(3, 11, "Sniper_Wolf", Some("1")), START);
    join_as(&mut g, 4, &entry(4, 12, "PcBot7", None), START);
    join_as(&mut g, 5, &entry(5, 13, "Bot9", Some("0")), START);
    let b = record_into_memory(&mut g, opts(WHOLE_RUN_CHUNKS), 300, false);
    let (_, recs) = read_records(&b).unwrap();
    let mut bots = BTreeMap::new();
    for p in of_kind(&recs, kind::PLAYER) {
        let name = String::from_utf8(p[8..8 + p[7] as usize].to_vec()).unwrap();
        bots.insert(name, (p[4], p[5] == 1));
    }
    assert!(bots["Sniper_Wolf"].1 && bots["PcBot7"].1);
    assert!(!bots["Bot9"].1 && !bots["Big_Erin"].1);
    let s = of_kind(&recs, kind::SAMPLE)[0];
    for blk in s[5..].chunks(SAMPLE_BLOCK) {
        let (_, (_, bot)) = bots.iter().find(|(_, v)| v.0 == blk[0]).unwrap();
        assert_eq!(blk[1] & flag::BOT != 0, *bot);
    }
    assert!(
        bot_name("vpsBOT12") && !bot_name("Bot") && !bot_name("robotics") && !bot_name("Abbot")
    );
    assert_eq!(record_name("a\u{7}b"), "ab");
    assert_eq!(record_name(&"é".repeat(40)).len(), NAME_MAX);
}

/// DSV-671..673: on, with a real folder: the writer makes the folder, the match's file is read back whole, and the
/// reader's record set is there.
#[test]
fn a_real_folder_gets_one_whole_file_per_match() {
    let dir = temp_dir("real").join("made");
    let mut g = room();
    g.start_recorder(
        RecordOptions {
            seed: Some(3),
            ..RecordOptions::new(dir.clone())
        },
        30,
    );
    run(&mut g, 1_000);
    g.report_aborted();
    g.rec = None;
    let files = recordings(&dir);
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0].file_name().unwrap().to_str().unwrap().to_string();
    assert!(name.ends_with("-001.dcrec") && name.len() == "YYYYMMDD-HHMMSS-001.dcrec".len());
    let b = std::fs::read(&files[0]).unwrap();
    let (_, recs) = read_records(&b).unwrap();
    assert!(of_kind(&recs, kind::SAMPLE).len() >= 19);
    assert_eq!(trailer(&recs)[1], 0);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

/// DSV-673: before a file opens, the oldest recordings go until the folder plus one full file fits its cap; other
/// files of the folder are never touched; when nothing can make room the file is not written.
#[test]
fn the_folder_cap_removes_the_oldest_recordings_first() {
    let dir = temp_dir("cap");
    std::fs::create_dir_all(&dir).unwrap();
    let mb = 1u64 << 20;
    for (i, name) in ["a.dcrec", "b.dcrec", "c.dcrec"].iter().enumerate() {
        std::fs::write(dir.join(name), vec![0u8; mb as usize]).unwrap();
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(300 - i as u64 * 100);
        std::fs::File::options()
            .write(true)
            .open(dir.join(name))
            .unwrap()
            .set_modified(t)
            .unwrap();
    }
    std::fs::write(dir.join("notes.txt"), vec![0u8; 2 * mb as usize]).unwrap();
    // 3 MiB of recordings, a 4 MiB cap and 2 MiB a file: the oldest one goes
    make_room(&dir, 4 * mb, 2 * mb).unwrap();
    let left: Vec<String> = recordings(&dir)
        .iter()
        .map(|p| p.file_name().unwrap().to_str().unwrap().to_string())
        .collect();
    assert_eq!(left, ["b.dcrec", "c.dcrec"]);
    assert!(dir.join("notes.txt").exists(), "not a recording: kept");
    // a cap below one file: everything goes and it still does not fit
    assert!(make_room(&dir, mb, 2 * mb).is_err());
    assert!(recordings(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// DSV-673: a recording changed in the last minute may be another server's live match: it is never removed, even
/// when that leaves the folder over its cap (by one file cap per server recording at that moment).
#[test]
fn the_folder_cap_never_removes_a_live_recording() {
    let dir = temp_dir("live");
    std::fs::create_dir_all(&dir).unwrap();
    let mb = 1u64 << 20;
    let age = |name: &str, secs: u64| {
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(dir.join(name))
            .unwrap()
            .set_modified(t)
            .unwrap();
    };
    for name in ["old.dcrec", "live-1.dcrec", "live-2.dcrec"] {
        std::fs::write(dir.join(name), vec![0u8; mb as usize]).unwrap();
    }
    age("old.dcrec", 600);
    age("live-1.dcrec", 5);
    // 3 MiB with a 3 MiB cap and 1 MiB a file: only the old one may go, and that is enough
    make_room(&dir, 3 * mb, mb).unwrap();
    let left: Vec<String> = recordings(&dir)
        .iter()
        .map(|p| p.file_name().unwrap().to_str().unwrap().to_string())
        .collect();
    assert_eq!(left, ["live-1.dcrec", "live-2.dcrec"]);
    // a cap the two live files alone pass: both stay, and the new file is refused
    assert!(make_room(&dir, 2 * mb, mb).is_err());
    assert_eq!(recordings(&dir).len(), 2, "the live files stay");
    let _ = std::fs::remove_dir_all(&dir);
}

/// DSV-673: one file stops at its cap: the rest of the match is not recorded, the trailer says so, and the file is
/// never longer than the cap.
#[test]
fn one_file_stops_at_its_cap_and_says_so() {
    let mut g = room();
    let o = RecordOptions {
        max_file_bytes: 4 * 1024,
        ..opts(WHOLE_RUN_CHUNKS)
    };
    let b = record_into_memory(&mut g, o, 5_000, false);
    assert!(b.len() as u64 <= 4 * 1024, "{} bytes", b.len());
    let (_, recs) = read_records(&b).unwrap();
    let kept = of_kind(&recs, kind::SAMPLE).len() as u32;
    let tr = trailer(&recs);
    assert_eq!(tr[5], 1, "capped");
    assert_eq!(tr[0], kept);
    assert!(kept > 10 && kept < 60, "{kept} samples");
    assert!(g
        .take_out()
        .iter()
        .any(|o| matches!(o, crate::game::GameOut::Log(l) if l.contains("reached its cap"))));
}

/// DSV-671: a folder that cannot be made or a full disk never disturbs the match: the recorder turns itself off and
/// says so in one line; the game goes on.
#[test]
fn a_failing_folder_or_disk_turns_the_recorder_off_with_one_line() {
    // a folder that cannot be made: its parent is a file
    let base = temp_dir("fail");
    std::fs::create_dir_all(&base).unwrap();
    let file = base.join("plain-file");
    std::fs::write(&file, b"x").unwrap();
    let mut g = room();
    g.start_recorder(RecordOptions::new(file.join("recs")), 30);
    let mut lines = Vec::new();
    // DSV-751: the writer thread reports the folder it could not make: up to a few seconds on a loaded machine
    for t in 0..2_000u32 {
        g.tick_record(START + 20 + t * 10, None);
        lines.extend(g.take_out().into_iter().filter_map(|o| match o {
            crate::game::GameOut::Log(l) if l.contains("recorder OFF") => Some(l),
            _ => None,
        }));
        if !g.recording() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!g.recording(), "the recorder went");
    assert_eq!(lines.len(), 1, "{lines:?}");
    // the match goes on: the next tick and the hooks do nothing
    g.tick_record(START + 5_000, None);
    g.record_shot(1, 3, [0.0; 3], [1.0, 0.0, 0.0], START + 5_000);
    let _ = std::fs::remove_dir_all(&base);
    // a full disk in the middle of the file
    let mut g = room();
    g.start_recorder(opts(CHANNEL_CHUNKS), 30);
    g.rec.as_mut().unwrap().test_open = Some(Box::new(|| {
        Ok(Box::new(Full { room: 2_000 }) as Box<dyn Write + Send>)
    }));
    // the writer flushes once a second (wall clock): give it up to a few seconds
    let mut off = 0;
    for t in 0..2_000u32 {
        g.tick_record(START + 20 + t * 10, None);
        off += g
            .take_out()
            .iter()
            .filter(|o| matches!(o, crate::game::GameOut::Log(l) if l.contains("recorder OFF")))
            .count();
        if !g.recording() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!g.recording());
    assert_eq!(off, 1);
    // a writer thread that dies: the next chunk finds it gone
    let mut g = room();
    g.start_recorder(opts(CHANNEL_CHUNKS), 30);
    g.rec.as_mut().unwrap().test_open =
        Some(Box::new(|| -> std::io::Result<Box<dyn Write + Send>> {
            panic!("the test's writer thread dies")
        }));
    let mut off = 0;
    for t in 0..2_000u32 {
        g.tick_record(START + 20 + t * 10, None);
        off += g
            .take_out()
            .iter()
            .filter(|o| matches!(o, crate::game::GameOut::Log(l) if l.contains("recorder OFF")))
            .count();
        if !g.recording() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!g.recording(), "a dead writer turns the recorder off");
    assert_eq!(off, 1);
}

/// A player who joins after the file's 254 numbers are used up is not recorded (no number is reused, no two
/// players' data merge) and the trailer counts him.
#[test]
fn a_join_past_the_numbers_is_not_recorded_and_counted() {
    let mut g = room();
    let out = Arc::new(Mutex::new(Vec::new()));
    // a channel that holds the whole run: a busy test machine must not drop chunks here
    g.start_recorder(opts(8192), 30);
    g.rec.as_mut().unwrap().test_open = Some(memory_writer(&out));
    let mut now = START + 20;
    for i in 0..260u32 {
        join(&mut g, 3, 9_000_000 + i, "Rejoiner", now);
        g.tick_record(now, None);
        now += 60;
        g.tick_record(now, None);
        g.remove_player(3, false);
        g.tick_record(now, None);
        now += 10;
    }
    g.report_aborted();
    g.rec = None;
    let b = out.lock().unwrap().clone();
    let (_, recs) = read_records(&b).unwrap();
    let nums: Vec<u8> = of_kind(&recs, kind::PLAYER).iter().map(|p| p[4]).collect();
    let distinct: std::collections::BTreeSet<u8> = nums.iter().copied().collect();
    assert_eq!(
        (nums.len(), distinct.len()),
        (254, 254),
        "every recorded join has its own number"
    );
    assert!(!distinct.contains(&NO_NUM));
    assert_eq!(trailer(&recs)[4], 260 + 2 - 254, "players not recorded");
    for s in of_kind(&recs, kind::SAMPLE) {
        assert!(s[5..]
            .chunks(SAMPLE_BLOCK)
            .all(|p| distinct.contains(&p[0])));
    }
}

/// A server's stop waits for a hung writer at most [`STOP_WAIT_MS`], then leaves it.
#[test]
fn the_stop_does_not_wait_on_a_hung_disk() {
    let mut g = room();
    let out = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    g.start_recorder(opts(CHANNEL_CHUNKS), 30);
    let o = out.clone();
    g.rec.as_mut().unwrap().test_open = Some(Box::new(move || {
        Ok(Box::new(Gated {
            gate: Some(rx),
            out: o,
        }) as Box<dyn Write + Send>)
    }));
    for t in 0..50 {
        g.tick_record(START + 20 + t * 10, None);
    }
    let t = std::time::Instant::now();
    drop(g);
    let waited = t.elapsed().as_millis() as u64;
    assert!(waited < STOP_WAIT_MS + 400, "the stop waited {waited} ms");
    assert!(
        waited + 50 >= STOP_WAIT_MS,
        "the stop gave the writer its time ({waited} ms)"
    );
    drop(tx);
}

/// DSV-673: a writer that hangs never holds the tick: the full channel drops whole samples and the trailer counts
/// them.
#[test]
fn a_full_buffer_drops_samples_and_the_trailer_counts_them() {
    let mut g = room();
    let t = std::time::Instant::now();
    let b = record_into_memory(&mut g, opts(2), 2_000, true);
    assert!(t.elapsed().as_secs() < 10, "the tick waited for the writer");
    let (_, recs) = read_records(&b).unwrap();
    let kept = of_kind(&recs, kind::SAMPLE).len() as u32;
    let tr = trailer(&recs);
    assert_eq!(tr[0], kept);
    assert!(tr[1] > 30 && kept <= 3, "kept {kept}, dropped {}", tr[1]);
    assert!((39..=41).contains(&(kept + tr[1])), "{kept} + {}", tr[1]);
    assert!(tr[2] >= tr[1], "every dropped sample is a dropped record");
}

/// A file cut in the middle is read up to its last whole record.
#[test]
fn a_cut_file_is_read_to_its_last_whole_record() {
    let mut g = room();
    let b = record_into_memory(&mut g, opts(WHOLE_RUN_CHUNKS), 1_000, false);
    let (_, all) = read_records(&b).unwrap();
    let cut = b.len() / 2 + 7;
    let (_, part) = read_records(&b[..cut]).unwrap();
    assert!(!part.is_empty() && part.len() < all.len());
    assert_eq!(part[..], all[..part.len()]);
}

/// The per-match numbers are drawn per file and never reused in one file.
#[test]
fn the_numbers_are_drawn_per_file_and_never_reused() {
    let firsts: Vec<u8> = (1..40u64)
        .map(|s| Numbers::new(s).of(1).unwrap().0)
        .collect();
    assert!(
        firsts.iter().filter(|&&n| n == firsts[0]).count() < 5,
        "{firsts:?}"
    );
    let mut n = Numbers::new(4);
    let mut seen = std::collections::BTreeSet::new();
    for serial in 0..254u64 {
        let (k, new) = n.of(serial).expect("a number while the pool lasts");
        assert!(new && seen.insert(k), "number {k} given twice");
    }
    assert_eq!(n.of(254), None, "a 255th join must get no number");
    assert_eq!(
        n.of(10).map(|x| x.1),
        Some(false),
        "an earlier join keeps his"
    );
}

#[test]
fn header_texts_are_plain_and_the_stamp_is_utc() {
    assert_eq!(map_name("Worlds\\Freight Hall.dat"), "FreightHall");
    assert_eq!(map_name("maps/x/Range.dat"), "Range");
    assert_eq!(plain("a\"b\\c}{d"), "abcd");
    assert_eq!(utc_stamp(0), "19700101-000000");
    assert_eq!(utc_stamp(1_795_266_245), "20261121-130405");
}

/// A record's payload longer than its u16 length field is refused whole (the stream stays readable).
#[test]
fn an_oversize_record_is_refused_and_the_stream_stays_whole() {
    let mut b = Vec::new();
    assert!(record(&mut b, kind::OBJECTIVE, |p| p
        .extend(std::iter::repeat_n(7u8, u16::MAX as usize))));
    assert_eq!(b.len(), 3 + u16::MAX as usize);
    assert!(!record(&mut b, kind::OBJECTIVE, |p| p
        .extend(std::iter::repeat_n(7u8, u16::MAX as usize + 1))));
    assert_eq!(b.len(), 3 + u16::MAX as usize);
    assert!(record(&mut b, kind::LEAVE, |p| p
        .extend_from_slice(&[0, 0, 0, 0, 9])));
    let mut h = header("m", "TDM", 1, 30, 20, false, ([0.0; 3], [1.0; 3]));
    h.extend_from_slice(&b);
    let (_, recs) = read_records(&h).unwrap();
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[1], (kind::LEAVE, vec![0, 0, 0, 0, 9]));
}

impl Game {
    /// A chat line in the room (the recorder must never see it).
    fn on_chat_for_test(&mut self) {
        let text = "meet at the north gate".encode_utf16().collect();
        self.on_up(
            1,
            Up::Chat {
                text,
                tag: Vec::new(),
                scope: Some(0),
            },
            START + 30,
        );
    }
}

// ---- reloads, health changes and sounds ----

/// A room recorded into memory: `play` drives it before each tick.
fn record_play(
    g: &mut Game,
    ms: u32,
    mut play: impl FnMut(&mut Game, Millis),
) -> Vec<(u8, Vec<u8>)> {
    let out = Arc::new(Mutex::new(Vec::new()));
    // DSV-751: a channel for every chunk of the run and a writer joined to its end: the file does not depend on how
    // fast the writer thread runs on a loaded machine
    g.start_recorder(opts(WHOLE_RUN_CHUNKS), 30);
    g.rec.as_mut().unwrap().test_open = Some(memory_writer(&out));
    let mut now = START + 20;
    while now < START + 20 + ms {
        play(g, now);
        g.tick_record(now, None);
        now += 10;
    }
    g.report_aborted();
    finish(g);
    let b = out.lock().unwrap().clone();
    read_records(&b).expect("a header").1
}

/// The file's number of the player that joined `k`-th.
fn num_at(recs: &[(u8, Vec<u8>)], k: usize) -> u8 {
    of_kind(recs, kind::PLAYER)[k][4]
}

/// Player 1 holds a 30-round gun (row 500, ammunition 77) in hand; returns (row, ammunition).
fn arm(g: &mut Game) -> (u16, u16) {
    let i = g.carried_slot(1, 500, Some(77));
    let p = g.players.get_mut(&1).unwrap();
    p.current = Some(i);
    let w = &mut p.weapons[i];
    (w.clip_size, w.clip, w.stock) = (30, 30, 90);
    (w.weapon, w.ammo)
}

/// A reload notice that starts a reload is a RELOAD record: his number, the weapon row, whether the magazine was
/// empty; a part-full one says so; a notice the server ignores, on a full magazine or with nothing left, writes
/// nothing.
#[test]
fn a_reload_notice_is_recorded_with_its_weapon_and_whether_the_magazine_was_empty() {
    for (clip, empty) in [(0u32, 1u8), (3, 0)] {
        let mut g = room();
        let (row, ammo) = arm(&mut g);
        let recs = record_play(&mut g, 400, |g, now| {
            if now == START + 20 + 100 {
                let p = g.players.get_mut(&1).unwrap();
                let i = p.current.unwrap();
                p.weapons[i].clip = clip;
                g.on_up(1, Up::Reload { ammo_id: ammo }, now);
                g.on_up(1, Up::Reload { ammo_id: 0xfff0 }, now);
            }
        });
        let r = of_kind(&recs, kind::RELOAD);
        assert_eq!(r.len(), 1, "one reload: {r:?}");
        assert_eq!(r[0].len(), 4 + 4, "t, num, weapon, empty");
        assert_eq!(r[0][4], num_at(&recs, 0));
        assert_eq!(u16::from_le_bytes([r[0][5], r[0][6]]), row);
        assert_eq!(r[0][7], empty);
    }
    // a notice that starts no reload: a full magazine, or nothing left to load
    for (clip, stock) in [(30u32, 90u32), (0, 0)] {
        let mut g = room();
        let (_, ammo) = arm(&mut g);
        let recs = record_play(&mut g, 400, |g, now| {
            if now == START + 20 + 100 {
                let p = g.players.get_mut(&1).unwrap();
                let i = p.current.unwrap();
                (p.weapons[i].clip, p.weapons[i].stock) = (clip, stock);
                g.on_up(1, Up::Reload { ammo_id: ammo }, now);
            }
        });
        assert!(
            of_kind(&recs, kind::RELOAD).is_empty(),
            "clip {clip}, stock {stock}"
        );
    }
}

/// An accepted hit is a HIT with the health plus armour it took; a blast that reaches a player already dying writes
/// no HIT (it would read as a hit for nothing).
#[test]
fn a_hit_is_recorded_only_on_a_living_victim() {
    let mut g = room();
    let src = crate::game::combat::DamageSource {
        weapon: 500,
        dtype: 0,
    };
    let recs = record_play(&mut g, 600, |g, now| {
        if now == START + 20 + 100 {
            g.apply_damage(1, Some(0), 10.0, [1.0, 0.0, 0.0], src, 2, now);
        }
        if now == START + 20 + 300 {
            g.players.get_mut(&1).unwrap().life = crate::game::Life::Dying { died: now };
            g.apply_damage(1, Some(0), 10.0, [1.0, 0.0, 0.0], src, 2, now);
        }
    });
    let hits = of_kind(&recs, kind::HIT);
    assert_eq!(hits.len(), 1, "{hits:?}");
    let dmg = f32::from_le_bytes(hits[0][8..12].try_into().unwrap());
    assert!(dmg > 0.0, "{dmg}");
}

/// A player's health is written when it first shows, and then only when it changes.
#[test]
fn health_is_written_only_when_it_changes() {
    let mut g = room();
    let recs = record_play(&mut g, 1_000, |g, now| {
        if now == START + 20 + 300 {
            g.players.get_mut(&1).unwrap().health = 40.0;
        }
        if now == START + 20 + 700 {
            g.players.get_mut(&1).unwrap().health = 0.4;
        }
    });
    let (n1, n2) = (num_at(&recs, 0), num_at(&recs, 1));
    let h = |n: u8| -> Vec<u16> {
        of_kind(&recs, kind::HEALTH)
            .iter()
            .filter(|p| p[4] == n)
            .map(|p| u16::from_le_bytes([p[5], p[6]]))
            .collect()
    };
    let full = h(n2);
    assert_eq!(full.len(), 1, "{full:?}");
    assert_eq!(h(n1), vec![full[0], 40, 0]);
}

fn sounds(recs: &[(u8, Vec<u8>)], num: u8, what: u8) -> Vec<[f32; 3]> {
    of_kind(recs, kind::SOUND)
        .iter()
        .filter(|p| p[4] == num && p[5] == what)
        .map(|p| {
            assert_eq!(p.len(), 4 + 2 + 12, "t, num, kind, pos");
            let f = |i: usize| f32::from_le_bytes(p[6 + 4 * i..10 + 4 * i].try_into().unwrap());
            [f(0), f(1), f(2)]
        })
        .collect()
}

/// A jump (the relayed jump event) and a shot are SOUND records at their places.
#[test]
fn a_jump_and_a_shot_are_sounds_at_their_places() {
    let mut g = room();
    let pos = g.players[&1].pos;
    let recs = record_play(&mut g, 400, |g, now| {
        if now == START + 20 + 100 {
            g.on_up(
                1,
                Up::Event {
                    category: EVENT_CATEGORY_MOVE,
                    event: EVENT_RELAYED_JUMP,
                },
                now,
            );
            g.record_shot(1, 3, [5.0, 6.0, 7.0], [1.0, 0.0, 0.0], now);
        }
    });
    let n1 = num_at(&recs, 0);
    assert_eq!(sounds(&recs, n1, sound::JUMP), vec![pos]);
    assert_eq!(sounds(&recs, n1, sound::SHOT), vec![[5.0, 6.0, 7.0]]);
    assert_eq!(of_kind(&recs, kind::SHOT).len(), 1);
}

/// Running on the ground makes steps, at most one per STEP_GAP_MS; crouch-walking makes none; leaving the ground
/// and coming back is one landing.
#[test]
fn steps_come_only_from_running_and_a_landing_once() {
    let mut g = room();
    let recs = record_play(&mut g, 3_000, |g, now| {
        let p = g.players.get_mut(&1).unwrap();
        p.motion = Motion::Step(Gait::Run, Dir::Forward);
        p.on_ground_report = true;
        p.vel = [250.0, 0.0, 0.0];
        let q = g.players.get_mut(&2).unwrap();
        q.motion = Motion::Step(Gait::Crouch, Dir::Forward);
        q.on_ground_report = !(START + 20 + 300..START + 20 + 600).contains(&now);
        q.vel = [60.0, 0.0, 0.0];
    });
    let (n1, n2) = (num_at(&recs, 0), num_at(&recs, 1));
    let steps = sounds(&recs, n1, sound::STEP).len();
    assert!(
        (6..=3_000 / STEP_GAP_MS as usize + 1).contains(&steps),
        "{steps} steps in 3 s"
    );
    assert!(
        sounds(&recs, n2, sound::STEP).is_empty(),
        "a crouch walk is quiet"
    );
    assert_eq!(sounds(&recs, n2, sound::LAND).len(), 1);
}

// ---- objective acts (DSV-720) ----

/// One OBJECTIVE record read with the DSV-720 layout.
#[derive(Debug, PartialEq)]
struct ActRec {
    n: u8,
    word: String,
    other: u8,
    team: u8,
    at: Option<[f32; 3]>,
    why: String,
}

fn acts(recs: &[(u8, Vec<u8>)]) -> Vec<ActRec> {
    of_kind(recs, kind::OBJECTIVE)
        .iter()
        .map(|p| {
            let wl = p[5] as usize;
            let i = 6 + wl;
            let f =
                |k: usize| f32::from_le_bytes(p[i + 3 + 4 * k..i + 7 + 4 * k].try_into().unwrap());
            let yl = p[i + 15] as usize;
            assert_eq!(p.len(), i + 16 + yl, "nothing after why");
            ActRec {
                n: p[4],
                word: String::from_utf8(p[6..6 + wl].to_vec()).unwrap(),
                other: p[i],
                team: p[i + 1],
                at: (p[i + 2] == 1).then(|| [f(0), f(1), f(2)]),
                why: String::from_utf8(p[i + 16..].to_vec()).unwrap(),
            }
        })
        .collect()
}

/// An act carries its player, a second player, a team, a place and why, after the three fields of the old layout
/// (num, word length, word) that an older reader stops at; a round end is an act of no player that the rule writes
/// once, before the round is over.
#[test]
fn an_objective_act_carries_its_players_team_place_and_why() {
    let mut g = room();
    let (p1, p2) = (g.players[&1].pos, g.players[&2].pos);
    let recs = record_play(&mut g, 600, |g, now| {
        if now == START + 20 + 100 {
            g.record_act(
                Act {
                    word: act::FLAG_DROPPED,
                    by: Some(1),
                    other: Some(2),
                    team: 2,
                    at: Some([1.0, 2.0, 3.0]),
                    why: "killed",
                },
                now,
            );
            g.record_spy_act(act::INTEL_TAKEN, 2, now);
            g.record_infected(1, None, now);
        }
        if now == START + 20 + 300 {
            g.record_round_end(1, "captures", now);
            g.end_round(now, 1);
            // the round is over: a second end reason is not written
            g.record_round_end(2, "time", now);
        }
    });
    let (n1, n2) = (num_at(&recs, 0), num_at(&recs, 1));
    let team2 = g.players[&2].team;
    assert_eq!(
        acts(&recs),
        vec![
            ActRec {
                n: n1,
                word: "flag_dropped".into(),
                other: n2,
                team: 2,
                at: Some([1.0, 2.0, 3.0]),
                why: "killed".into()
            },
            ActRec {
                n: n2,
                word: "intel_taken".into(),
                other: NO_NUM,
                team: team2,
                at: Some(p2),
                why: String::new()
            },
            ActRec {
                n: n1,
                word: "infected".into(),
                other: NO_NUM,
                team: super::super::infect::INFECTED,
                at: Some(p1),
                why: "outbreak".into()
            },
            ActRec {
                n: NO_NUM,
                word: "round_end".into(),
                other: NO_NUM,
                team: 1,
                at: None,
                why: "captures".into()
            },
        ]
    );
    // the round end comes before the ROUND record that closes the round
    let order: Vec<u8> = recs
        .iter()
        .map(|r| r.0)
        .filter(|k| *k == kind::OBJECTIVE || *k == kind::ROUND)
        .collect();
    assert_eq!(&order[order.len() - 2..], &[kind::OBJECTIVE, kind::ROUND]);
}

/// Quarantine: the outbreak's host and each human the claws turn are INFECTED acts (who turned whom, where); the
/// humans alive at the round's end are SURVIVED acts just before its ROUND record.
#[test]
fn quarantine_infections_and_survivors_are_acts() {
    use super::super::infect::{COUNTDOWN_SECS, HUMANS, INFECTED};
    let mut g = Game::new(
        GameTuning {
            move_check: false,
            rng_seed: 7,
            ..GameTuning::default()
        },
        &world(),
        tables(),
    );
    let mut r = RoomSettings::default();
    r.pairs.insert("type".into(), "11".into());
    r.pairs.insert("goal".into(), "2".into());
    g.set_room(&r);
    g.tables.weapons.commands = vec![10, 20, 30];
    g.tables.weapons.class_ends = vec![1, 2, 3];
    for pid in 1..=3u8 {
        join(
            &mut g,
            pid,
            7_340_020 + u32::from(pid),
            &format!("Player{pid}"),
            START,
        );
    }
    g.take_out();
    let outbreak = START + 20 + 100 + COUNTDOWN_SECS * 1000 + 100;
    let mut host = None;
    let mut victim = None;
    let recs = record_play(&mut g, COUNTDOWN_SECS * 1000 + 2_000, |g, now| {
        if now % 100 == 0 {
            g.tick(now);
        }
        if now == outbreak + 500 {
            let h = *g.infect().infected.iter().next().expect("the outbreak");
            let v = (1..=3u8).find(|p| *p != h).unwrap();
            let src = crate::game::combat::DamageSource {
                weapon: 30,
                dtype: 0,
            };
            g.apply_damage(v, Some(h), 50.0, [1.0, 0.0, 0.0], src, 2, now);
            assert_eq!(g.players[&v].team, INFECTED);
            (host, victim) = (Some(h), Some(v));
        }
        if now == outbreak + 1_000 {
            g.end_round(now, HUMANS);
        }
    });
    let (h, v) = (host.unwrap(), victim.unwrap());
    let survivor = (1..=3u8).find(|p| *p != h && *p != v).unwrap();
    let num = |pid: u8| num_at(&recs, usize::from(pid - 1));
    let a = acts(&recs);
    let words: Vec<&str> = a.iter().map(|x| x.word.as_str()).collect();
    assert_eq!(words, vec!["infected", "infected", "survived"], "{a:?}");
    assert_eq!(
        (a[0].n, a[0].other, a[0].why.as_str()),
        (num(h), NO_NUM, "outbreak")
    );
    assert_eq!(
        (a[1].n, a[1].other, a[1].why.as_str()),
        (num(v), num(h), "claws")
    );
    assert_eq!((a[2].n, a[2].team), (num(survivor), HUMANS));
    assert!(a.iter().all(|x| x.at.is_some()), "every one has its place");
    let order: Vec<u8> = recs
        .iter()
        .map(|r| r.0)
        .filter(|k| *k == kind::OBJECTIVE || *k == kind::ROUND)
        .collect();
    let last_round_end = order.iter().rposition(|k| *k == kind::ROUND).unwrap();
    assert_eq!(
        order[last_round_end - 1],
        kind::OBJECTIVE,
        "survivors before the round's end"
    );
}
