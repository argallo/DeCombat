//! ROM-gated (skipped without CA_ROM): the evidence run of the co-op round world's statements (DSV-680). Extreme
//! (the difficulty row 2, twenty rounds) is played to its end as `coop_rounds_rom.rs` drives it: one human holds the
//! start, every AI is killed as soon as it stands. Every `msg` statement the world's scripts issue is kept with the
//! branch of the statement runner that took it, put in the round it ran in (the round counter's `inc` starts the next
//! one), resolved against the world's objects by name and graded:
//!
//! - **handled**: the server acts on it fully (its state and what it sends);
//! - **partly**: the server keeps or sends a part (named per kind below);
//! - **skipped**: nobody on the server takes it (an object kind it does not know, a name it does not find);
//! - **client-only**: taken, and nothing exists for a server to keep or send.
//!
//! The table is printed (statement words and object names go to the console only, nothing of the ROM is written in
//! this file; object kinds are named by their role, unknown classes by hash). The guard: every statement kind graded
//! handled in [`HANDLED_KINDS`] is still handled, and none of them is ever skipped.
// OBSERVED: ROM CabinFever (its triggers, counters, models, volumes and spawners, read at run time)
// DC-DEFAULT: DSV-680 (proposed)

use std::collections::{BTreeMap, BTreeSet};

use dc_bute::GameRoomData;
use dc_dserver::game::coop::AiState;
use dc_dserver::rom_tables::RomTables;
use dc_dserver::script::{MsgTrace, Taken};
use dc_dserver::session::{Output, Server, ServerTuning};
use dc_dserver::synth_client::{SynthClient, SynthConfig};
use dc_dserver::world::{load_from_rom, world_bytes_from_rom, NameForm, WorldInfo};
use dc_net_engine::sim::{Faults, SimChannel};
use dc_rez::RezVfs;

#[path = "support/statement_grades.rs"]
mod statement_grades;
use statement_grades::{grade, object_classes, target_kind, Grade};

/// The co-op mode key, the round world and its archive name.
fn round_world(rom: &std::path::Path) -> Option<(String, WorldInfo, String)> {
    let vfs = RezVfs::new(rom);
    let gr = GameRoomData::from_vfs(&vfs).ok()?;
    let modes = gr.modes(false);
    let (mi, key) = modes.iter().enumerate().find_map(|(i, m)| {
        let t = m.get("GameType")?.trim().trim_matches('"').to_string();
        let k = m.get("Key")?.trim().trim_matches('"').to_string();
        (t == "5").then_some((i, k))
    })?;
    for (i, m) in gr.maps().iter().enumerate() {
        if !m.contains_key(&format!("GMS_{key}")) {
            continue;
        }
        let (_md, doc) = dc_bute::gms_file_with_vfs(&vfs, &gr, i, mi, false);
        let Some(world) = doc.get_str("MapInfo", "Map") else {
            continue;
        };
        let w = world.trim().trim_matches('"').replace('/', "\\");
        let base = w.rsplit('\\').next().unwrap_or(&w).to_string();
        let base = base
            .strip_suffix(".dat")
            .or_else(|| base.strip_suffix(".DAT"))
            .unwrap_or(&base)
            .to_string();
        let arg = format!("Worlds\\{base}");
        let Ok(info) = load_from_rom(rom, &arg, NameForm::Listed, None) else {
            continue;
        };
        if info.coop.rounds.is_some() {
            return Some((key, info, arg));
        }
    }
    None
}

/// The room line's `trig=` field as the lobby builds it from the world's GMS.
// SPEC: DSERVER_PIPE.md §3.2 (room line)
fn trig_field(rom: &std::path::Path, key: &str, world: &str, goal: u32) -> String {
    let vfs = RezVfs::new(rom);
    let Some(doc) = dc_dserver::coop_rom::find_gms(&vfs, key, world) else {
        return String::new();
    };
    let get = |s: &str, k: &str| {
        doc.get_str(s, k)
            .map(|v| v.trim().trim_matches('"').to_string())
            .unwrap_or_default()
    };
    let o = format!("Object{goal}");
    format!(
        " trig={}|{}|{}|{}",
        get("Mission0", "StartTrigger"),
        get(&o, "StartTrigger"),
        get(&o, "EndTrigger"),
        get("Mission0", "Controller")
    )
}

struct Peer {
    client: SynthClient,
    up: SimChannel,
    down: SimChannel,
}

fn step(server: &mut Server<u32>, p: &mut Peer, now: u32) {
    for d in p.client.poll(now) {
        p.up.send(now, d);
    }
    for d in p.up.deliver(now) {
        server.handle_datagram(now, 1, &d);
    }
    for o in server.poll(now) {
        if let Output::Transmit { bytes, .. } = o {
            p.down.send(now, bytes);
        }
    }
    for d in p.down.deliver(now) {
        p.client.handle_datagram(now, &d);
    }
}

/// The statement kinds handled today: the guard of DSV-680 (each must be met in the run and stay handled).
const HANDLED_KINDS: &[&str] = &[
    "spawn > spawner",
    "inc > counter",
    "play > text trigger",
    "moveto > camera",
    "fov > camera",
    "on > camera",
    "off > camera",
    "on > music",
    "off > music",
    "trigger > trigger",
    "unlock > rotating door",
    "on > rotating door",
    "off > rotating door",
    "visible > model",
    "solid > model",
    "off > kill volume",
    "enable > AI volume",
    "disable > AI volume",
    "inclifecount > game control",
    "healinpart > game control",
    "aifreeze > game control",
    "cooptimer > game control",
    "missioncomplete > game control",
];

#[test]
fn rom_cabin_fever_extreme_statements_per_round() {
    statements_run(1);
}

/// DSV-684: started at round 16 (`start_round`), the rounds before it skipped, the guard still holds: their round
/// ends and the round counter's events run every statement kind the full run handles.
#[test]
fn rom_cabin_fever_extreme_statements_started_late() {
    statements_run(16);
}

fn statements_run(start_round: u32) {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some((key, w, arg)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let rounds = w.coop.rounds.clone().expect("a round world");
    // the class of every named object (names compare without case)
    let (_, bytes) = world_bytes_from_rom(&rom, &arg).expect("the world bytes");
    let classes = object_classes(&bytes);
    let goal = 2u32;
    let (tables, _) = RomTables::load(&rom);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.fall.enabled = false;
    cfg.game.coop.start_round = start_round;
    let trig = trig_field(&rom, &key, &w.announce, goal);
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    server.trace_world_statements();
    assert!(server.handle_line(
        0,
        &format!("room key={key} type=5 goal={goal} ff=0 time=36000{trig}")
    ));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    let mut c = SynthConfig::named("Dave");
    c.box_bounds = Some((w.extent_min, w.extent_max));
    c.walk_step = 0.0;
    c.mode_class_hint = Some(5);
    let mut p = Peer {
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    };
    let mut now = 0u32;
    // (round, statement) in run order; round 0 = before the first round
    let mut kept: Vec<(u32, MsgTrace)> = Vec::new();
    let mut round = 0u32;
    let take = |server: &mut Server<u32>, kept: &mut Vec<(u32, MsgTrace)>, round: &mut u32| {
        for t in server.take_statement_trace() {
            let starts = t.taken == Taken::Count(true)
                && t.word == b"inc"
                && t.target.eq_ignore_ascii_case(&rounds.round_counter);
            kept.push((*round, t));
            if starts {
                *round += 1;
            }
        }
    };
    while now < 30_000 && p.client.life_state() != 1 {
        step(&mut server, &mut p, now);
        take(&mut server, &mut kept, &mut round);
        now += 10;
    }
    assert_eq!(p.client.life_state(), 1, "alive");
    let pid = server.game().players().values().next().unwrap().pid;
    let start = server.game().players()[&pid].pos;
    // DC-DEFAULT: the cap is far above twenty rounds with their breaks
    let cap = 3 * 3600 * 1000;
    while now < cap && server.game().coop().expect("co-op").stage.is_none() {
        p.client.set_height(start[1]);
        p.client.walk_to(Some(start), 100_000.0);
        step(&mut server, &mut p, now);
        take(&mut server, &mut kept, &mut round);
        now += 10;
        if now.is_multiple_of(250) {
            let alive: Vec<usize> = server
                .game()
                .coop()
                .unwrap()
                .ais
                .iter()
                .filter(|a| a.state == AiState::Alive)
                .map(|a| a.slot)
                .collect();
            for s in alive {
                server.harness_kill_ai(now, s, pid);
            }
        }
    }
    // the ending's delayed statements
    for _ in 0..2000 {
        step(&mut server, &mut p, now);
        take(&mut server, &mut kept, &mut round);
        now += 10;
    }
    let coop = server.game().coop().unwrap().clone();
    assert_eq!(coop.round, 20, "Extreme ran its twenty rounds");
    assert!(!kept.is_empty(), "the statements were kept");

    // the table
    let mut per_round: BTreeMap<u32, BTreeMap<Grade, BTreeMap<String, Vec<String>>>> =
        BTreeMap::new();
    let mut handled_kinds: BTreeSet<String> = BTreeSet::new();
    let mut skipped_kinds: BTreeSet<String> = BTreeSet::new();
    let mut totals: BTreeMap<Grade, usize> = BTreeMap::new();
    for (r, t) in &kept {
        let kind = if t.taken == Taken::Unread && t.target.is_empty() {
            "unread form".to_string()
        } else {
            target_kind(&w, &classes, &t.target)
        };
        let (g, label) = grade(t, &kind);
        *totals.entry(g).or_default() += 1;
        match g {
            Grade::Handled => {
                handled_kinds.insert(label.clone());
            }
            Grade::Skipped => {
                skipped_kinds.insert(label.clone());
            }
            _ => {}
        }
        let mut what = String::from_utf8_lossy(&t.target).into_owned();
        if let Some(a) = &t.arg {
            what.push_str(&format!(" ({})", String::from_utf8_lossy(a)));
        }
        per_round
            .entry(*r)
            .or_default()
            .entry(g)
            .or_default()
            .entry(label)
            .or_default()
            .push(what);
    }
    println!(
        "co-op round world, Extreme from round {start_round}: {} statements in {} s; {:?}",
        kept.len(),
        now / 1000,
        totals
    );
    for (r, grades) in &per_round {
        let n = |g: Grade| grades.get(&g).map_or(0, |m| m.values().map(Vec::len).sum());
        println!(
            "round {r:>2}: handled {:>3}, partly {:>3}, skipped {:>3}, client-only {:>3}",
            n(Grade::Handled),
            n(Grade::Partly),
            n(Grade::Skipped),
            n(Grade::ClientOnly)
        );
        for (g, kinds) in grades {
            if *g == Grade::Handled && std::env::var("STATEMENTS_ALL").is_err() {
                continue;
            }
            for (label, targets) in kinds {
                let mut t = targets.clone();
                t.dedup();
                println!("    {g:?}: {label}: {}", t.join(", "));
            }
        }
    }
    println!("handled kinds: {handled_kinds:?}");
    println!("skipped kinds: {skipped_kinds:?}");

    // DSV-680, the guard: what the server handles today stays handled and is never skipped
    for k in HANDLED_KINDS {
        assert!(handled_kinds.contains(*k), "no longer handled: {k}");
        assert!(!skipped_kinds.contains(*k), "skipped: {k}");
    }
}
