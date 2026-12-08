//! ROM-gated (skipped without CA_ROM): the operator's test setting `start_round` (DSV-684) on the co-op round world.
//! One human holds the start, the AI do not hit him. A late start clears the rounds before it as they start (nothing
//! spawns) and runs their round ends in order, so the round counter, the wave table and the areas are those of the
//! start round. Checked:
//!
//! - Hard from round 11: no AI before round 11, ten rounds counted cleared, and once the round-11 statements have
//!   run the areas stand as `coop_areas_rom.rs` finds them early in round 12 (the basement's door and cover open,
//!   two kill volumes off, one AI volume still disabled, a basement spawner reaches the human, no upstairs one);
//! - Extreme from round 16: as that test finds them in round 17 (both areas open);
//! - no `start_round` and `start_round=1` send the same bytes.
//!
//! No ROM name is written here: spawners, gates and volumes are found by their role.
// OBSERVED: ROM CabinFever (its spawn tables, statements, models and volumes, read at run time)
// DC-DEFAULT: DSV-684 (proposed)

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

/// One 10 ms step; the bytes the server sent to the client are appended to `sent` when given.
fn step(server: &mut Server<u32>, p: &mut Peer, now: u32, mut sent: Option<&mut Vec<u8>>) {
    for d in p.client.poll(now) {
        p.up.send(now, d);
    }
    for d in p.up.deliver(now) {
        server.handle_datagram(now, 1, &d);
    }
    for o in server.poll(now) {
        match o {
            Output::Transmit { bytes, .. } => {
                if let Some(s) = sent.as_deref_mut() {
                    s.extend_from_slice(&bytes);
                }
                p.down.send(now, bytes)
            }
            Output::Log(l) if std::env::var("STARTROUND_LOG").is_ok() => println!("{now}: {l}"),
            _ => {}
        }
    }
    for d in p.down.deliver(now) {
        p.client.handle_datagram(now, &d);
    }
}

/// Probes of the reach test (the whole house and its yard are a few thousand).
const PROBES: usize = 60_000;

/// A room on the round world with one human standing at his spawn; `start_round` set unless `None`.
fn room(
    rom: &std::path::Path,
    key: &str,
    w: &WorldInfo,
    goal: u32,
    start_round: Option<&str>,
) -> (Server<u32>, Peer, u32) {
    let (tables, _) = RomTables::load(rom);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.fall.enabled = false;
    if let Some(n) = start_round {
        cfg.game.coop.set("start_round", n).unwrap();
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
    (server, p, 0)
}

/// What the areas look like when a late start has run the statements of round `start`.
#[derive(Debug)]
struct Look {
    shut: usize,
    kill_off: usize,
    volumes_off: usize,
    basement_reach: usize,
    upstairs_reach: usize,
}

/// Plays from `start` on difficulty `goal` until the gates shut count is `want_shut` in round `start` (the door
/// turns for a few seconds); returns the look and the seconds from the match start to round `start`.
fn late_start(goal: u32, start: u32, want_shut: usize) -> Option<(Look, u32, usize)> {
    let rom = dc_rez::dc_rom::test_rom()?;
    let (key, w) = round_world(&rom)?;
    let vfs = RezVfs::new(&rom);
    let doc = dc_dserver::coop_rom::find_gms(&vfs, &key, &w.announce).expect("the GMS");
    let plan = CoopPlan::from_gms(&doc, goal);
    // the spawners each spawn-table round names first
    let first_named = |round: i32| -> Vec<[f32; 3]> {
        let earlier: Vec<&String> = plan
            .rounds
            .iter()
            .filter(|r| r.round < round)
            .flat_map(|r| r.spawners.iter())
            .collect();
        plan.rounds
            .iter()
            .filter(|r| r.round == round)
            .flat_map(|r| r.spawners.iter())
            .filter(|n| !earlier.iter().any(|e| e.eq_ignore_ascii_case(n)))
            .filter_map(|n| {
                w.coop
                    .spawners
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case(n.as_bytes()))
                    .map(|s| s.pos)
            })
            .collect()
    };
    let basement = first_named(11);
    let upstairs = first_named(16);
    let (mut server, mut p, mut now) = room(&rom, &key, &w, goal, Some(&start.to_string()));
    while now < 30_000 && p.client.life_state() != 1 {
        step(&mut server, &mut p, now, None);
        now += 10;
    }
    assert_eq!(p.client.life_state(), 1, "alive");
    let pid = server.game().players().values().next().unwrap().pid;
    let human = server.game().players()[&pid].pos;
    let fallback = ServerTuning::default().game.player_dims;
    let mut reached_at = None;
    let cap = 600_000;
    while now < cap {
        p.client.set_height(human[1]);
        p.client.walk_to(Some(human), 100_000.0);
        step(&mut server, &mut p, now, None);
        now += 10;
        if !now.is_multiple_of(250) {
            continue;
        }
        let coop = server.game().coop().unwrap().clone();
        assert!(coop.stage.is_none(), "the mission ended early");
        if coop.round < start {
            assert!(
                coop.ais.iter().all(|a| a.state != AiState::Alive),
                "an AI stood in skipped round {}",
                coop.round
            );
            continue;
        }
        assert_eq!(coop.round, start, "round {} past the start", coop.round);
        let at = *reached_at.get_or_insert(now);
        let st = server.game().coop_nav_state();
        let shut = st.shut.iter().filter(|s| **s).count();
        if shut != want_shut {
            assert!(now < at + 60_000, "gates shut {shut}, want {want_shut}");
            continue;
        }
        let dims = coop
            .ais
            .iter()
            .find(|a| a.state == AiState::Alive)
            .map_or(fallback, |a| a.dims(fallback));
        let g = server.game();
        let reach = |list: &[[f32; 3]]| {
            list.iter()
                .filter(|s| g.coop_nav_reach(**s, human, dims, PROBES) == Some(true))
                .count()
        };
        let look = Look {
            shut,
            kill_off: st.kill_off.len(),
            volumes_off: st.volumes_off.len(),
            basement_reach: reach(&basement),
            upstairs_reach: reach(&upstairs),
        };
        println!(
            "start {start}, difficulty {goal}: round {start} at {} s, {} rounds cleared; {look:?}",
            at / 1000,
            coop.waves_cleared
        );
        return Some((look, at / 1000, coop.waves_cleared as usize));
    }
    panic!(
        "round {start} not reached with its areas by {} s",
        now / 1000
    );
}

#[test]
fn rom_cabin_fever_hard_from_round_11_has_the_basement_open() {
    let Some(rom) = dc_rez::dc_rom::test_rom() else {
        println!("skipped: no ROM");
        return;
    };
    let Some((_, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let n = w.coop.gates.len();
    let (look, _, cleared) = late_start(1, 11, n - 2).expect("the run");
    // as coop_areas_rom.rs finds round 12
    assert_eq!(cleared, 10, "rounds 1..10 counted cleared");
    assert_eq!(look.shut, n - 2, "the basement's door and cover open");
    assert_eq!(look.kill_off, 2);
    assert_eq!(look.volumes_off, 1);
    assert!(look.basement_reach > 0, "basement open from round 11");
    assert_eq!(look.upstairs_reach, 0, "upstairs closed in round 11");
}

#[test]
fn rom_cabin_fever_extreme_from_round_16_has_the_upstairs_open() {
    let Some(rom) = dc_rez::dc_rom::test_rom() else {
        println!("skipped: no ROM");
        return;
    };
    let Some((_, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let n = w.coop.gates.len();
    let (look, _, cleared) = late_start(2, 16, n - 3).expect("the run");
    // as coop_areas_rom.rs finds round 17
    assert_eq!(cleared, 15, "rounds 1..15 counted cleared");
    assert_eq!(look.shut, n - 3, "both areas' gates open");
    assert_eq!(look.kill_off, 4);
    assert_eq!(look.volumes_off, 0);
    assert!(look.basement_reach > 0);
    assert!(look.upstairs_reach > 0, "upstairs open from round 16");
}

/// DSV-684: without the key, or with `start_round=1`, the room sends the same bytes (60 s, AI killed as they stand).
#[test]
fn rom_start_round_1_is_todays_behaviour() {
    let Some(rom) = dc_rez::dc_rom::test_rom() else {
        println!("skipped: no ROM");
        return;
    };
    let Some((key, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let run = |start: Option<&str>| -> Vec<u8> {
        let (mut server, mut p, mut now) = room(&rom, &key, &w, 1, start);
        let mut sent = Vec::new();
        while now < 90_000 {
            step(&mut server, &mut p, now, Some(&mut sent));
            now += 10;
            if now.is_multiple_of(250) {
                let Some(pid) = server.game().players().values().next().map(|p| p.pid) else {
                    continue;
                };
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
        sent
    };
    let a = run(None);
    let b = run(Some("1"));
    assert!(a.len() > 10_000, "the room sent {} bytes", a.len());
    assert!(a == b, "start_round=1 changed what is sent");
}
