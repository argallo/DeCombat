//! ROM-gated (skipped without CA_ROM): the co-op round world's closed areas open at their rounds (DSV-681, DSV-682).
//! Extreme is played as `coop_rounds_rom.rs` drives it (one human holds the start, the AI do not hit him, every AI is
//! killed as soon as it stands), except that from round 11 the AI that the basement's spawners send (the spawners the
//! spawn tables first name in round 11), and from round 16 the upstairs' ones (first named in round 16), are left to
//! walk. Checked:
//!
//! - before round 11 both areas are closed: for the players the world's message door stands shut, the cover models
//!   are solid and the kill volumes in the way act; for the AI no way leads from those spawners to the human (the
//!   shut gates are walls of their navigation, the disabled AI volumes keep them out);
//! - from round 11 the basement is open for both (the door fully open, its cover not solid, its kill volumes off,
//!   its AI volumes enabled) and an AI from a basement spawner reaches the human; the upstairs is still closed;
//! - from round 16 the same for the upstairs.
//!
//! No ROM name is written here: spawners, gates and volumes are found by their role.
// OBSERVED: ROM CabinFever (its spawn tables, statements, models and volumes, read at run time)
// DC-DEFAULT: DSV-681, DSV-682 (proposed)

use dc_bute::GameRoomData;
use dc_dserver::coop_rom::CoopPlan;
use dc_dserver::game::coop::AiState;
use dc_dserver::rom_tables::RomTables;
use dc_dserver::session::{Output, Server, ServerTuning};
use dc_dserver::synth_client::{SynthClient, SynthConfig};
use dc_dserver::world::{load_from_rom, GateKind, NameForm, WorldInfo};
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
            Output::Log(l) if std::env::var("AREAS_LOG").is_ok() => println!("{now}: {l}"),
            _ => {}
        }
    }
    for d in p.down.deliver(now) {
        p.client.handle_datagram(now, &d);
    }
}

fn flat(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// Contact: an AI this near the human (flat, and within a storey) reached him.
// DC-DEFAULT: DSV-681 (proposed, test) 160 units flat, 96 units in height
const CONTACT: (f32, f32) = (160.0, 96.0);
/// A spawned AI belongs to a spawner when it stood this near it at its first look.
const AT_SPAWNER: f32 = 96.0;
/// Probes of the reach test (the whole house and its yard are a few thousand).
const PROBES: usize = 60_000;

/// What the AI navigation and the session hold now about the areas.
#[derive(Debug, Clone, PartialEq)]
struct Areas {
    round: u32,
    shut: Vec<bool>,
    kill_off: usize,
    volumes_off: usize,
    /// Of each area's spawners, how many have a whole way to the human.
    basement_reach: usize,
    upstairs_reach: usize,
}

fn areas(
    server: &Server<u32>,
    basement: &[[f32; 3]],
    upstairs: &[[f32; 3]],
    human: [f32; 3],
    dims: [f32; 3],
) -> Areas {
    let g = server.game();
    let st = g.coop_nav_state();
    Areas {
        round: g.coop().unwrap().round,
        shut: st.shut.clone(),
        kill_off: st.kill_off.len(),
        volumes_off: st.volumes_off.len(),
        basement_reach: basement
            .iter()
            .filter(|s| g.coop_nav_reach(**s, human, dims, PROBES) == Some(true))
            .count(),
        upstairs_reach: upstairs
            .iter()
            .filter(|s| g.coop_nav_reach(**s, human, dims, PROBES) == Some(true))
            .count(),
    }
}

#[test]
fn rom_cabin_fever_basement_and_upstairs_open_at_rounds_11_and_16() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some((key, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let goal = 2u32;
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
        let mut names: Vec<&String> = plan
            .rounds
            .iter()
            .filter(|r| r.round == round)
            .flat_map(|r| r.spawners.iter())
            .filter(|n| !earlier.iter().any(|e| e.eq_ignore_ascii_case(n)))
            .collect();
        names.dedup();
        names
            .iter()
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
    println!(
        "{} basement spawners, {} upstairs spawners; {} gates ({:?}), {} AI volumes",
        basement.len(),
        upstairs.len(),
        w.coop.gates.len(),
        w.coop.gates.iter().map(|g| g.kind).collect::<Vec<_>>(),
        w.coop.ai_volumes.len()
    );
    assert!(!basement.is_empty() && !upstairs.is_empty());
    // DSV-681: the round world's gates: its message door and the two cover models
    assert!(w.coop.gates.iter().any(|g| g.kind == GateKind::Turn));
    assert!(
        w.coop
            .gates
            .iter()
            .filter(|g| g.kind == GateKind::Model && g.solid)
            .count()
            >= 2
    );

    let (tables, _) = RomTables::load(&rom);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.fall.enabled = false;
    let fallback = cfg.game.player_dims;
    let trig = trig_field(&rom, &key, &w.announce, goal);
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
    let mut p = Peer {
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    };
    let mut now = 0u32;
    while now < 30_000 && p.client.life_state() != 1 {
        step(&mut server, &mut p, now);
        now += 10;
    }
    assert_eq!(p.client.life_state(), 1, "alive");
    let pid = server.game().players().values().next().unwrap().pid;
    let start = server.game().players()[&pid].pos;

    let mut dims = None;
    let mut seen: Vec<(u32, Option<usize>)> = Vec::new(); // (AI spawn time, area 0 / 1 when from its spawners)
    let mut looks: Vec<Areas> = Vec::new();
    // per area: the round it opened and when an AI of it reached the human
    let mut reached: [Option<(u32, u32)>; 2] = [None, None];
    let mut left_walking: [u32; 2] = [0, 0];
    let cap = 3 * 3600 * 1000;
    while now < cap && server.game().coop().unwrap().stage.is_none() {
        p.client.set_height(start[1]);
        p.client.walk_to(Some(start), 100_000.0);
        step(&mut server, &mut p, now);
        now += 10;
        if !now.is_multiple_of(250) {
            continue;
        }
        let coop = server.game().coop().unwrap().clone();
        let human = server.game().players()[&pid].pos;
        // the areas as the navigation holds them, once early in rounds 1, 12 and 17
        let d = *dims.get_or_insert_with(|| {
            coop.ais
                .iter()
                .find(|a| a.state == AiState::Alive)
                .map_or(fallback, |a| a.dims(fallback))
        });
        if [1, 12, 17].contains(&coop.round) && looks.last().is_none_or(|l| l.round != coop.round) {
            let l = areas(&server, &basement, &upstairs, start, d);
            println!("round {}: {l:?}", coop.round);
            looks.push(l);
        }
        for a in coop.ais.iter().filter(|a| a.state == AiState::Alive) {
            let i = match seen.iter().position(|s| s.0 == a.spawned_at()) {
                Some(i) => i,
                None => {
                    let near = |list: &[[f32; 3]]| {
                        list.iter().any(|s| {
                            flat(*s, a.pos) <= AT_SPAWNER && (s[1] - a.pos[1]).abs() <= 160.0
                        })
                    };
                    let area = if coop.round >= 11 && near(&basement) {
                        Some(0)
                    } else if coop.round >= 16 && near(&upstairs) {
                        Some(1)
                    } else {
                        None
                    };
                    seen.push((a.spawned_at(), area));
                    seen.len() - 1
                }
            };
            let walk = match seen[i].1 {
                Some(k) if reached[k].is_none() => {
                    if flat(a.pos, human) <= CONTACT.0 && (a.pos[1] - human[1]).abs() <= CONTACT.1 {
                        reached[k] = Some((coop.round, now));
                        println!(
                            "area {k}: an AI of its spawners reached the human in round {}",
                            coop.round
                        );
                        false
                    } else {
                        left_walking[k] += 1;
                        true
                    }
                }
                _ => false,
            };
            if !walk {
                server.harness_kill_ai(now, a.slot, pid);
            }
        }
        if reached.iter().all(Option::is_some) && coop.round >= 17 && looks.len() >= 3 {
            break;
        }
    }
    println!(
        "reached {reached:?}; {} s; navigation {:?}",
        now / 1000,
        server.game().coop_nav_stats()
    );
    assert_eq!(looks.len(), 3, "rounds 1, 12 and 17 looked at: {looks:?}");
    let n_gates = w.coop.gates.len();
    // round 1: both areas closed for the AI (gates shut as the file has them, three AI volumes disabled) and for
    // the players (no kill volume switched off yet)
    let r1 = &looks[0];
    assert_eq!(
        r1.shut,
        w.coop.gates.iter().map(|g| g.solid).collect::<Vec<_>>()
    );
    assert_eq!(r1.kill_off, 0);
    assert_eq!(r1.volumes_off, 3);
    assert_eq!(r1.basement_reach, 0, "basement closed in round 1");
    assert_eq!(r1.upstairs_reach, 0, "upstairs closed in round 1");
    // round 12: the basement open (its door and cover, two kill volumes off, two AI volumes enabled), the upstairs
    // closed
    let r12 = &looks[1];
    assert_eq!(
        r12.shut.iter().filter(|s| **s).count(),
        n_gates - 2,
        "{r12:?}"
    );
    assert_eq!(r12.kill_off, 2);
    assert_eq!(r12.volumes_off, 1);
    assert!(r12.basement_reach > 0, "basement open in round 12");
    assert_eq!(r12.upstairs_reach, 0, "upstairs closed in round 12");
    // round 17: both open
    let r17 = &looks[2];
    assert_eq!(
        r17.shut.iter().filter(|s| **s).count(),
        n_gates - 3,
        "{r17:?}"
    );
    assert_eq!(r17.kill_off, 4);
    assert_eq!(r17.volumes_off, 0);
    assert!(r17.basement_reach > 0);
    assert!(r17.upstairs_reach > 0, "upstairs open in round 17");
    // the AI of the basement's spawners reached the human from round 11, the upstairs' from round 16
    let (b_round, _) = reached[0].expect("a basement AI reached the human");
    let (u_round, _) = reached[1].expect("an upstairs AI reached the human");
    assert!(
        (11..=15).contains(&b_round),
        "basement AI in round {b_round}"
    );
    assert!(u_round >= 16, "upstairs AI in round {u_round}");
    println!("walking looks: {left_walking:?}");
}

/// DSV-683 on the round world, Extreme: before round 12 the power stays on (every light group the file starts on
/// is on); from round 12 the world's blackout statement closes the player-used rotating door that starts open (the
/// fuse box) some minutes later: the light groups flip and the box is unlocked; the human's use key on it opens it
/// again: the light groups are back and the box is locked. The box and the groups are found by their role.
// OBSERVED: ROM CabinFever (the round-12..20 events fire a trigger whose random delay closes the box, read at run
// time)
// DC-DEFAULT: DSV-683 (proposed)
#[test]
fn rom_cabin_fever_blackout_and_the_fuse_box() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some((key, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    assert!(
        w.mission.lights.len() >= 2,
        "the light groups: {}",
        w.mission.lights.len()
    );
    let goal = 2u32;
    let (tables, _) = RomTables::load(&rom);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.fall.enabled = false;
    let trig = trig_field(&rom, &key, &w.announce, goal);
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
    let mut p = Peer {
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    };
    let mut now = 0u32;
    while now < 30_000 && p.client.life_state() != 1 {
        step(&mut server, &mut p, now);
        now += 10;
    }
    let pid = server.game().players().values().next().unwrap().pid;
    let mut stand = server.game().players()[&pid].pos;
    let fuse = |s: &Server<u32>| {
        s.turns()
            .iter()
            .find(|t| t.info.open_by == dc_dserver::doors::OpenBy::Use && t.info.start_open)
            .cloned()
            .expect("the fuse box")
    };
    assert_eq!(fuse(&server).frac, 1.0, "the box starts open");
    let mut round12_at = None;
    let mut out_at = None;
    let mut used = false;
    let cap = 3 * 3600 * 1000;
    while now < cap && server.game().coop().unwrap().stage.is_none() {
        p.client.set_height(stand[1]);
        p.client.walk_to(Some(stand), 100_000.0);
        step(&mut server, &mut p, now);
        now += 10;
        if !now.is_multiple_of(250) {
            continue;
        }
        let round = server.game().coop().unwrap().round;
        let net = &server.world_statements().net;
        if round < 12 {
            assert!(
                net.power(),
                "the power holds before round 12 (round {round})"
            );
        } else if round12_at.is_none() {
            round12_at = Some(now);
        }
        if out_at.is_none() && !net.power() {
            out_at = Some(now);
            let f = fuse(&server);
            println!(
                "blackout in round {round}, {} s after round 12 started; box at {}, locked {}",
                (now - round12_at.unwrap_or(now)) / 1000,
                f.frac,
                f.locked
            );
            assert!(round >= 12);
            // every group flipped: the ones that start on are off, the others on
            for (l, on) in net.objects.lights.iter().zip(&net.lights_on) {
                assert_eq!(*on, !l.start_on);
            }
            assert!(!f.locked, "unlocked for a player");
            // the human goes to the box
            stand = f.info.pivot;
        }
        if out_at.is_some_and(|t| now >= t + 2000) && !used {
            used = true;
            assert!(server.harness_use(now, pid), "the use key turned the box");
        }
        if used && fuse(&server).frac >= 1.0 {
            let net = &server.world_statements().net;
            assert!(net.power(), "the power is back");
            for (l, on) in net.objects.lights.iter().zip(&net.lights_on) {
                assert_eq!(*on, l.start_on);
            }
            assert!(fuse(&server).locked, "the box locks itself");
            println!(
                "power back {} s after the blackout",
                (now - out_at.unwrap()) / 1000
            );
            return;
        }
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
    panic!(
        "no blackout and restore by {} s (blackout at {out_at:?})",
        now / 1000
    );
}

/// DSV-766 on the round world, the lowest difficulty: the AI of every spawner the first round's spawn table names
/// reach the human who holds the start. Each AI is killed as soon as it is within contact of him, so the round
/// clears and the spawners all take their turns; an AI that has not reached him 90 s after its spawn fails the test,
/// named by the spawner it came from (its index among the world's spawners, no ROM name). Before DSV-766 the AI of
/// one spawner walked to a wall the grid's sweep passes from its back, gave up its own node's good links one after
/// another and stood on an island for good: the first round never ended.
// OBSERVED: ROM CabinFever (its first spawn-table row and spawners, read at run time)
// DC-DEFAULT: DSV-766 (proposed)
#[test]
fn rom_cabin_fever_every_spawner_of_round_1_reaches_the_human() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some((key, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let goal = 0u32;
    let (tables, _) = RomTables::load(&rom);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.fall.enabled = false;
    let trig = trig_field(&rom, &key, &w.announce, goal);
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
    let mut p = Peer {
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    };
    let mut now = 0u32;
    while now < 30_000 && p.client.life_state() != 1 {
        step(&mut server, &mut p, now);
        now += 10;
    }
    assert_eq!(p.client.life_state(), 1, "alive");
    let pid = server.game().players().values().next().unwrap().pid;
    let start = server.game().players()[&pid].pos;
    let spawner_of = |pos: [f32; 3]| {
        w.coop
            .spawners
            .iter()
            .position(|s| flat(s.pos, pos) <= AT_SPAWNER && (s.pos[1] - pos[1]).abs() <= 160.0)
    };
    // per AI (its spawn time): the spawner it came from and whether it reached the human
    let mut seen: Vec<(u32, Option<usize>, bool)> = Vec::new();
    let mut late: Vec<(Option<usize>, [f32; 3])> = Vec::new();
    let cap = 15 * 60 * 1000;
    while now < cap && server.game().coop().unwrap().round < 2 {
        p.client.set_height(start[1]);
        p.client.walk_to(Some(start), 100_000.0);
        step(&mut server, &mut p, now);
        now += 10;
        if !now.is_multiple_of(250) {
            continue;
        }
        let coop = server.game().coop().unwrap().clone();
        let human = server.game().players()[&pid].pos;
        for a in coop.ais.iter().filter(|a| a.state == AiState::Alive) {
            let i = match seen.iter().position(|s| s.0 == a.spawned_at()) {
                Some(i) => i,
                None => {
                    seen.push((a.spawned_at(), spawner_of(a.pos), false));
                    seen.len() - 1
                }
            };
            if flat(a.pos, human) <= CONTACT.0 && (a.pos[1] - human[1]).abs() <= CONTACT.1 {
                seen[i].2 = true;
                server.harness_kill_ai(now, a.slot, pid);
            } else if now.wrapping_sub(a.spawned_at()) > 90_000 {
                late.push((seen[i].1, a.pos));
                server.harness_kill_ai(now, a.slot, pid);
            }
        }
    }
    let mut by_spawner: std::collections::BTreeMap<Option<usize>, (u32, u32)> =
        std::collections::BTreeMap::new();
    for s in &seen {
        let e = by_spawner.entry(s.1).or_default();
        e.0 += 1;
        e.1 += u32::from(s.2);
    }
    println!(
        "round {} after {} s; per spawner (AI, reached): {by_spawner:?}; late: {late:?}; navigation {:?}",
        server.game().coop().unwrap().round,
        now / 1000,
        server.game().coop_nav_stats()
    );
    assert!(late.is_empty(), "AI that never reached the human: {late:?}");
    // DSV-765: with the trace off (the default) no given-up link is kept, though links were given up
    let stats = server.game().coop_nav_stats().unwrap();
    assert!(stats.blocked_bans + stats.stuck_replans > 0, "{stats:?}");
    assert_eq!(server.game().coop_nav_bans_kept(), 0);
    assert!(
        server.game().coop().unwrap().round >= 2,
        "the first round cleared"
    );
}
