//! ROM-gated (skipped without CA_ROM): how many AI live at once on the co-op round world (DSV-691). The spawn table
//! rows carry their own limit (`LimitMaxAliveNum`, one per row = per round); the room follows it instead of the old
//! pool of 12 (FT-S4, a guess for the object budget). Checked:
//!
//! - every row of the round world gives the limit, the room's pool is the largest of them and each wave's cap is its
//!   row's (under the operator's ceiling `max_alive`);
//! - Hard from round 11 (DSV-684), the human never kills and the AI do not hit him: AI spawn at the basement's
//!   spawners while the earlier AI of the round still live, and one of them reaches the human, which it can only do
//!   through the basement's door (no way leads from those spawners before round 11, DSV-681), within a bounded time;
//! - the same run with the operator's ceiling at the old 12: no AI spawns at a basement spawner at all (the spawners
//!   take turns in the row's order and the first twelve fill the pool), the fault a real run showed.
//!
//! No ROM name is written here: the basement spawners are the ones the round-11 row names first.
// OBSERVED: ROM CabinFever (its spawn tables and statements, read at run time)
// DC-DEFAULT: DSV-691 (proposed)

use dc_bute::GameRoomData;
use dc_dserver::coop_rom::CoopPlan;
use dc_dserver::game::coop::AiState;
use dc_dserver::rom_tables::RomTables;
use dc_dserver::session::{Output, Server, ServerTuning};
use dc_dserver::synth_client::{SynthClient, SynthConfig};
use dc_dserver::world::{load_from_rom, NameForm, WorldInfo};
use dc_net_engine::sim::{Faults, SimChannel};
use dc_rez::RezVfs;

/// The co-op mode key and the round world.
fn round_world(rom: &std::path::Path) -> Option<(String, WorldInfo)> {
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
        let Ok(info) = load_from_rom(rom, &format!("Worlds\\{base}"), NameForm::Listed, None)
        else {
            continue;
        };
        if info.coop.rounds.is_some() {
            return Some((key, info));
        }
    }
    None
}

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
        match o {
            Output::Transmit { bytes, .. } => p.down.send(now, bytes),
            Output::Log(l) if std::env::var("ALIVE_LOG").is_ok() => println!("{now}: {l}"),
            _ => {}
        }
    }
    for d in p.down.deliver(now) {
        p.client.handle_datagram(now, &d);
    }
}

/// A room on the round world with one human at his spawn; the `-coop` settings given.
fn room(
    rom: &std::path::Path,
    key: &str,
    w: &WorldInfo,
    goal: u32,
    coop: &[(&str, &str)],
) -> (Server<u32>, Peer) {
    let (tables, _) = RomTables::load(rom);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.fall.enabled = false;
    for (k, v) in coop {
        cfg.game.coop.set(k, v).unwrap();
    }
    let trig = trig_field(rom, key, &w.announce, goal);
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(
        0,
        &format!("room key={key} type=5 goal={goal} ff=0 time=36000{trig}")
    ));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    let mut c = SynthConfig::named("Dave");
    c.box_bounds = Some((w.extent_min, w.extent_max));
    c.walk_step = 0.0;
    c.mode_class_hint = Some(5);
    let p = Peer {
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    };
    (server, p)
}

/// DSV-691: every row gives its limit; the pool and the waves' caps follow the rows, not the old 12.
#[test]
fn rom_cabin_fever_alive_limit_comes_from_the_rows() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some((key, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let vfs = RezVfs::new(&rom);
    let doc = dc_dserver::coop_rom::find_gms(&vfs, &key, &w.announce).expect("the GMS");
    for goal in 0..3 {
        let plan = CoopPlan::from_gms(&doc, goal);
        let limits: Vec<Option<u32>> = plan.rounds.iter().map(|r| r.max_alive).collect();
        println!(
            "difficulty {goal}: {} rows, limits {limits:?}",
            limits.len()
        );
        assert!(
            limits.iter().all(Option::is_some),
            "every row gives the limit"
        );
        let most = limits.iter().flatten().max().copied().unwrap();
        assert!(most > 12, "the rows allow more than the old pool: {most}");
        let (server, _) = room(&rom, &key, &w, goal, &[]);
        assert_eq!(server.game().coop_pool(), most as usize);
        // the operator's ceiling still lowers it
        let (server, _) = room(&rom, &key, &w, goal, &[("max_alive", "12")]);
        assert_eq!(server.game().coop_pool(), 12);
    }
}

/// What a run from round 11 on Hard saw: when the first AI stood at a basement spawner (ms after round 11 began) and
/// how many AI lived then, when one of them came near the human, the most alive at once.
#[derive(Debug, Default)]
struct BasementRun {
    first_spawn: Option<(u32, usize)>,
    reached: Option<u32>,
    most_alive: usize,
    basement_spawns: usize,
}

fn basement_run(
    rom: &std::path::Path,
    key: &str,
    w: &WorldInfo,
    coop: &[(&str, &str)],
) -> BasementRun {
    let goal = 1;
    let vfs = RezVfs::new(rom);
    let doc = dc_dserver::coop_rom::find_gms(&vfs, key, &w.announce).expect("the GMS");
    let plan = CoopPlan::from_gms(&doc, goal);
    // the spawners the round-11 row names first: the basement's
    let earlier: Vec<&String> = plan
        .rounds
        .iter()
        .filter(|r| r.round < 11)
        .flat_map(|r| r.spawners.iter())
        .collect();
    let basement: Vec<[f32; 3]> = plan
        .rounds
        .iter()
        .filter(|r| r.round == 11)
        .flat_map(|r| r.spawners.iter())
        .filter(|n| !earlier.iter().any(|e| e.eq_ignore_ascii_case(n)))
        .filter_map(|n| {
            w.coop
                .spawners
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(n.as_bytes()))
                .map(|s| s.pos)
        })
        .collect();
    assert!(!basement.is_empty(), "the round-11 row names new spawners");
    let mut all = vec![("start_round", "11")];
    all.extend_from_slice(coop);
    let (mut server, mut p) = room(rom, key, w, goal, &all);
    let mut now = 0u32;
    while now < 30_000 && p.client.life_state() != 1 {
        step(&mut server, &mut p, now);
        now += 10;
    }
    assert_eq!(p.client.life_state(), 1, "alive");
    let pid = server.game().players().values().next().unwrap().pid;
    let human = server.game().players()[&pid].pos;
    let mut run = BasementRun::default();
    // (slot, spawned at) of the AI that stood at a basement spawner
    let mut from_basement: Vec<(usize, u32)> = Vec::new();
    let mut seen: Vec<u32> = Vec::new();
    let mut began = None;
    // DC-DEFAULT: DSV-691 (proposed) bounded: 180 s of round 11
    let window = 180_000;
    while now < 600_000 {
        p.client.set_height(human[1]);
        p.client.walk_to(Some(human), 100_000.0);
        step(&mut server, &mut p, now);
        now += 10;
        if !now.is_multiple_of(50) {
            continue;
        }
        let coop = server.game().coop().unwrap();
        assert!(coop.stage.is_none(), "the mission ended");
        if coop.round < 11 {
            continue;
        }
        let at = *began.get_or_insert(now);
        if now > at + window {
            break;
        }
        let alive = coop.alive();
        run.most_alive = run.most_alive.max(alive);
        for a in coop.ais.iter().filter(|a| a.state == AiState::Alive) {
            if seen.len() <= a.slot {
                seen.resize(a.slot + 1, u32::MAX);
            }
            if seen[a.slot] == a.spawned_at() {
                continue;
            }
            // first sight of this AI (it moved at most a few units since its spawn)
            seen[a.slot] = a.spawned_at();
            let at_basement = basement.iter().any(|b| {
                (a.pos[0] - b[0]).hypot(a.pos[2] - b[2]) < 96.0 && (a.pos[1] - b[1]).abs() < 400.0
            });
            if at_basement {
                run.basement_spawns += 1;
                from_basement.push((a.slot, a.spawned_at()));
                run.first_spawn.get_or_insert((now - at, alive));
            }
        }
        if run.reached.is_none() {
            let near = from_basement.iter().any(|(s, t)| {
                coop.ais.get(*s).is_some_and(|a| {
                    a.state == AiState::Alive
                        && a.spawned_at() == *t
                        && (a.pos[0] - human[0]).hypot(a.pos[2] - human[2]) < 300.0
                        && (a.pos[1] - human[1]).abs() < 120.0
                })
            });
            if near {
                run.reached = Some(now - at);
            }
        }
        if run.reached.is_some() && run.first_spawn.is_some() {
            break;
        }
    }
    run
}

/// DSV-691 / DSV-681: from round 11 on Hard, nobody killed: the basement's AI come while the earlier AI live and one
/// reaches the human through the basement's door; with the old pool of 12 none spawns there.
#[test]
fn rom_cabin_fever_hard_round_11_basement_ai_come_while_others_live() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some((key, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let rows = basement_run(&rom, &key, &w, &[]);
    println!("the rows' limit: {rows:?}");
    let (t, alive) = rows.first_spawn.expect("an AI stood at a basement spawner");
    assert!(
        alive > 12,
        "{alive} alive when the basement's first AI stood"
    );
    assert!(t < 60_000, "the basement's first AI after {t} ms");
    let reached = rows.reached.expect("a basement AI reached the human");
    println!("a basement AI came within 300 units of the human after {reached} ms of round 11");
    let old = basement_run(&rom, &key, &w, &[("max_alive", "12")]);
    println!("the old pool of 12: {old:?}");
    assert_eq!(old.basement_spawns, 0, "the old pool: no basement AI");
    assert!(old.most_alive <= 12);
}
