//! ROM-gated (skipped without CA_ROM): the co-op mission world (the Desert Thunder room's world) runs its own trigger
//! network (DSV-570..DSV-575). One human walks the mission on the lowest difficulty: every player-triggerable box of
//! the world and every door the use key opens (DSV-690: the hostage room's door), in the order of their distance from
//! the start, again while new ones open; the world models the network needs are broken, the activation boxes are held.
//! Every statement the scripts issue is printed per stage, graded as in `coop_statements_rom.rs` (DSV-680). Checked: the spawners' statements create AI (the count rises stage by stage), the AI's
//! death commands run, the checkpoints give a life each, the goals of the difficulty row are added and completed, and
//! the final activation box ends the mission with success. What the clients are shown (DSV-579..DSV-584): the caption
//! and message triggers' texts as captions and banners, the music triggers' tracks, the ending's camera, no wave
//! banner; a second player who joins at the second checkpoint gets the goal list so far and the music.
//! No ROM name is written here: every object is found by its role in the network.
// OBSERVED: ROM SANDHOG_CP1 (its triggers, counters, timer, activation boxes and AI templates, read at run time)
// DC-DEFAULT: DSV-570..DSV-575 (proposed)

use std::collections::{BTreeMap, BTreeSet};

use dc_dserver::doors::{OpenBy, TurnKind};
use dc_dserver::game::coop::STAGE_COMPLETE;
use dc_dserver::rom_tables::RomTables;
use dc_dserver::script::MsgTrace;
use dc_dserver::session::{Output, Server, ServerTuning};
use dc_dserver::synth_client::{SynthClient, SynthConfig};
use dc_dserver::world::{
    load_from_rom, world_bytes_from_rom, NameForm, WorldInfo, WORLD_ARCHIVE, WORLD_EXT,
};
use dc_net_engine::sim::{Faults, SimChannel};

#[path = "support/statement_grades.rs"]
mod statement_grades;
use statement_grades::{grade, object_classes, target_kind, Grade};

struct Peer {
    addr: u32,
    client: SynthClient,
    up: SimChannel,
    down: SimChannel,
}

fn step(server: &mut Server<u32>, peers: &mut [Peer], now: u32) {
    for p in peers.iter_mut() {
        for d in p.client.poll(now) {
            p.up.send(now, d);
        }
    }
    for p in peers.iter_mut() {
        for d in p.up.deliver(now) {
            server.handle_datagram(now, p.addr, &d);
        }
    }
    for o in server.poll(now) {
        match o {
            Output::Transmit { to, bytes } => {
                if let Some(p) = peers.iter_mut().find(|p| p.addr == to) {
                    p.down.send(now, bytes);
                }
            }
            Output::Log(l) if std::env::var("MISSION_LOG").is_ok() => println!("{now}: {l}"),
            _ => {}
        }
    }
    for p in peers.iter_mut() {
        for d in p.down.deliver(now) {
            p.client.handle_datagram(now, &d);
        }
    }
}

fn world_arg(rom: &std::path::Path, stem: &str) -> Option<String> {
    let arch = dc_rez::RezArchive::open(&rom.join("Game").join(WORLD_ARCHIVE)).ok()?;
    let listed = arch.entries().iter().map(|e| e.0.clone()).find(|n| {
        let u = n.to_ascii_uppercase();
        let base = u.rsplit('\\').next().unwrap_or(&u).to_string();
        base == format!("{stem}{WORLD_EXT}")
    })?;
    let base = listed.rsplit('\\').next().unwrap_or(&listed).to_string();
    Some(format!("Worlds\\{}", &base[..base.len() - WORLD_EXT.len()]))
}

/// The co-op room key of the ROM room table (the mode whose game type is 5).
fn coop_key(rom: &std::path::Path) -> Option<String> {
    let vfs = dc_rez::RezVfs::new(rom);
    let gr = dc_bute::GameRoomData::from_vfs(&vfs).ok()?;
    gr.modes(false).iter().find_map(|m| {
        let t = m.get("GameType")?.trim().trim_matches('"').to_string();
        let k = m.get("Key")?.trim().trim_matches('"').to_string();
        (t == "5").then_some(k)
    })
}

/// The room line's `trig=` field as the lobby builds it from the world's GMS (start triggers, end trigger, controller).
// SPEC: DSERVER_PIPE.md §3.2 (room line); OBSERVED: ROM table key GMS [Mission0] StartTrigger / Controller,
// [Object<n>] StartTrigger / EndTrigger
fn trig_field(rom: &std::path::Path, key: &str, world: &str, goal: u32) -> String {
    let vfs = dc_rez::RezVfs::new(rom);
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

fn stand_at(server: &mut Server<u32>, peers: &mut [Peer], now: &mut u32, at: [f32; 3], ms: u32) {
    let until = *now + ms;
    while *now < until {
        peers[0].client.set_height(at[1]);
        peers[0].client.walk_to(Some(at), 100_000.0);
        step(server, peers, *now);
        *now += 5;
    }
}

/// A place the walk goes to: a player-triggerable box, or a door the use key opens (index into [`use_doors`]).
#[derive(Debug, Clone, Copy)]
enum Poi {
    Box(usize),
    Door(usize),
}

/// The doors and rotating doors a player opens with the use key (DSV-270 / DSV-460): name and the middle of the box.
fn use_doors(server: &Server<u32>) -> Vec<(Vec<u8>, [f32; 3])> {
    let mid = |lo: [f32; 3], hi: [f32; 3]| [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
    server
        .turns()
        .iter()
        .filter(|t| t.info.open_by == OpenBy::Use && t.info.kind == TurnKind::Door)
        .map(|t| (t.info.name.clone(), mid(t.info.lo, t.info.hi)))
        .chain(
            server
                .doors()
                .iter()
                .filter(|d| d.info.open_by == OpenBy::Use)
                .map(|d| (d.info.name.clone(), mid(d.info.lo, d.info.hi))),
        )
        .collect()
}

/// Whether the door of this name is open (or opening) and whether it is locked.
fn door_state(server: &Server<u32>, name: &[u8]) -> Option<(bool, bool)> {
    let is = |n: &[u8]| n.eq_ignore_ascii_case(name);
    server
        .turns()
        .iter()
        .find(|t| is(&t.info.name))
        .map(|t| (t.want, t.locked))
        .or_else(|| {
            server
                .doors()
                .iter()
                .find(|d| is(&d.info.name))
                .map(|d| (d.want, d.locked))
        })
}

/// The statements kept since the last call, put in `stage`.
fn take(server: &mut Server<u32>, kept: &mut Vec<(usize, MsgTrace)>, stage: usize) {
    kept.extend(
        server
            .take_statement_trace()
            .into_iter()
            .map(|t| (stage, t)),
    );
}

/// The table of the statements per stage (stage 1 = before the first checkpoint), printed as the round world's
/// table of `coop_statements_rom.rs` (DSV-680); the handled and the skipped kinds.
fn statement_table(
    w: &WorldInfo,
    classes: &BTreeMap<Vec<u8>, (String, usize)>,
    kept: &[(usize, MsgTrace)],
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut per_stage: BTreeMap<usize, BTreeMap<Grade, BTreeMap<String, Vec<String>>>> =
        BTreeMap::new();
    let (mut handled, mut skipped) = (BTreeSet::new(), BTreeSet::new());
    let mut totals: BTreeMap<Grade, usize> = BTreeMap::new();
    for (st, t) in kept {
        let kind = if t.target.is_empty() {
            "unread form".to_string()
        } else {
            target_kind(w, classes, &t.target)
        };
        let (g, label) = grade(t, &kind);
        *totals.entry(g).or_default() += 1;
        match g {
            Grade::Handled => {
                handled.insert(label.clone());
            }
            Grade::Skipped => {
                skipped.insert(label.clone());
            }
            _ => {}
        }
        let mut what = String::from_utf8_lossy(&t.target).into_owned();
        if let Some(a) = &t.arg {
            what.push_str(&format!(" ({})", String::from_utf8_lossy(a)));
        }
        per_stage
            .entry(*st)
            .or_default()
            .entry(g)
            .or_default()
            .entry(label)
            .or_default()
            .push(what);
    }
    println!("co-op mission world: {} statements; {totals:?}", kept.len());
    for (s, grades) in &per_stage {
        let n = |g: Grade| grades.get(&g).map_or(0, |m| m.values().map(Vec::len).sum());
        println!(
            "stage {}: handled {:>3}, partly {:>3}, skipped {:>3}, client-only {:>3}",
            s + 1,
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
                t.sort();
                t.dedup();
                println!("    {g:?}: {label}: {}", t.join(", "));
            }
        }
    }
    println!("handled kinds: {handled:?}");
    println!("skipped kinds: {skipped:?}");
    (handled, skipped)
}

/// The statement kinds of the mission world the server handles (DSV-680's guard for the mission walk).
const MISSION_HANDLED_KINDS: &[&str] = &[
    "spawn > spawner",
    "inc > counter",
    "start > timer",
    "stop > timer",
    "timeamount > timer",
    "add > mission trigger",
    "check > mission trigger",
    "play > text trigger",
    "moveto > camera",
    "fov > camera",
    "on > camera",
    "off > camera",
    "on > music",
    "trigger > trigger",
    "lock > trigger",
    "unlock > trigger",
    "remove > trigger",
    "lock > activation box",
    "unlock > activation box",
    "lock > player start point",
    "unlock > player start point",
    "unlock > rotating door",
    "visible > model",
    "solid > model",
    "remove > model",
    "inclifecount > game control",
    "aifreeze > game control",
    "cooptimer > game control",
    "missioncomplete > game control",
    "on > effect object",
    "on > explosion",
];

struct Stage {
    spawns: u32,
    alive: usize,
    lives: u32,
    goals: Vec<(u32, u8)>,
}

#[test]
fn rom_desert_thunder_runs_its_trigger_network_to_the_end() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some(arg) = world_arg(&rom, "SANDHOG_CP1") else {
        println!("skipped: no co-op mission world");
        return;
    };
    let Some(key) = coop_key(&rom) else {
        println!("skipped: no co-op mode in the room table");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("mission world");
    assert!(
        w.coop.mission,
        "the world's statements spawn AI: a mission world"
    );
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    // the test walks the mission: the AI do not hit the walker
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.coop.full_accuracy = false;
    let cap = cfg.game.coop.speed;
    // the walker is moved from box to box: no fall damage
    cfg.game.fall.enabled = false;
    let trig = trig_field(&rom, &key, &w.announce, 0);
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    // DSV-680: every statement the world's scripts issue, per stage
    server.trace_world_statements();
    let (_, bytes) = world_bytes_from_rom(&rom, &arg).expect("the world bytes");
    let classes = object_classes(&bytes);
    assert!(server.handle_line(
        0,
        &format!("room key={key} type=5 goal=0 ff=0 time=1260{trig}")
    ));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    let mut c = SynthConfig::named("Dave");
    c.box_bounds = Some((w.extent_min, w.extent_max));
    c.walk_step = 0.0;
    c.mode_class_hint = Some(5);
    let mut peers = vec![Peer {
        addr: 1,
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    }];
    let mut now = 0u32;
    while now < 30_000 && peers[0].client.life_state() != 1 {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    assert_eq!(peers[0].client.life_state(), 1, "alive");
    // (stage, statement): stage 1 until the first checkpoint
    let mut kept: Vec<(usize, MsgTrace)> = Vec::new();
    let pid = server.game().players().values().next().unwrap().pid;
    let start = server.game().players()[&pid].pos;
    let coop = |s: &Server<u32>| s.game().coop().expect("a co-op room").clone();
    assert!(
        coop(&server).mission && coop(&server).waves_total() == 0,
        "no wave plan"
    );
    let placed = coop(&server).mission_spawns;
    println!("start: {placed} placed AI spawned");

    // the walk: the boxes a player walks into (the logic boxes of the file are 16-unit cubes outside the level) and
    // the doors a player opens with the use key (DSV-270 / DSV-460), in the order of their distance from the start
    let use_doors = use_doors(&server);
    let mut order: Vec<Poi> = (0..w.triggers.len())
        .filter(|i| w.triggers[*i].touch && w.triggers[*i].dims.iter().any(|d| *d > 16.5))
        .map(Poi::Box)
        .chain((0..use_doors.len()).map(Poi::Door))
        .collect();
    let d = |p: &Poi| {
        let p = match p {
            Poi::Box(i) => w.triggers[*i].pos,
            Poi::Door(k) => use_doors[*k].1,
        };
        (p[0] - start[0]).hypot(p[2] - start[2])
    };
    order.sort_by(|a, b| d(a).total_cmp(&d(b)));
    let boxes: Vec<usize> = order
        .iter()
        .filter_map(|p| match p {
            Poi::Box(i) => Some(*i),
            Poi::Door(_) => None,
        })
        .collect();
    let mut used = vec![false; use_doors.len()];
    let mut opened: Vec<String> = Vec::new();
    let mut stages: Vec<Stage> = Vec::new();
    let mut joined: Option<(u32, bool, usize)> = None;
    let mut broke = false;
    let mut kills = 0u32;
    // DSV-588..DSV-590: the soldiers the statements spawn hold their guns and walk at `coop.speed`
    let mut armed = 0u32;
    let mut single_shot = 0u32;
    for pass in 0..16 {
        let mut progress = false;
        for &poi in &order {
            let i = match poi {
                Poi::Box(i) => i,
                Poi::Door(k) => {
                    // a closed door the walk has not used: the use key in front of it, once
                    let (name, at) = &use_doors[k];
                    if used[k]
                        || door_state(&server, name).is_none_or(|(open, locked)| open || locked)
                    {
                        continue;
                    }
                    used[k] = true;
                    stand_at(&mut server, &mut peers, &mut now, *at, 200);
                    let turned = server.harness_use(now, pid);
                    stand_at(&mut server, &mut peers, &mut now, *at, 1500);
                    take(&mut server, &mut kept, stages.len());
                    if turned {
                        progress = true;
                        opened.push(String::from_utf8_lossy(name).into_owned());
                    }
                    continue;
                }
            };
            let st = server.world_statements();
            let t = &w.triggers[i];
            // each box once (a box without an activation limit fires on every entry)
            if st.locked[i] || st.fires[i] > 0 {
                continue;
            }
            let fires = st.fires[i];
            let lives = server.game().coop_lives_of(pid);
            stand_at(&mut server, &mut peers, &mut now, t.pos, 400);
            // away again (a box fires on the way in)
            stand_at(
                &mut server,
                &mut peers,
                &mut now,
                [t.pos[0], t.pos[1] + 3000.0, t.pos[2]],
                50,
            );
            if server.world_statements().fires[i] > fires {
                progress = true;
            } else if std::env::var("MISSION_LOG").is_ok() {
                let me = &server.game().players()[&pid];
                println!(
                    "box {i} at {:?} dims {:?} did not fire: me {:?} {:?}",
                    t.pos, t.dims, me.pos, me.life
                );
            }
            let l = server.game().coop_lives_of(pid);
            // the box's statements belong to the stage it opens
            take(
                &mut server,
                &mut kept,
                stages.len() + usize::from(l > lives),
            );
            if l > lives {
                let c = coop(&server);
                stages.push(Stage {
                    spawns: c.mission_spawns,
                    alive: c.alive(),
                    lives: l,
                    goals: c.goals.clone(),
                });
                // DSV-584: a player who joins the running mission (at the second checkpoint)
                if stages.len() == 2 && joined.is_none() {
                    assert!(server.handle_line(now, "user 8 4 99 0 120 Erin"));
                    let mut c = SynthConfig::named("Erin");
                    c.box_bounds = Some((w.extent_min, w.extent_max));
                    c.walk_step = 0.0;
                    c.mode_class_hint = Some(5);
                    peers.push(Peer {
                        addr: 2,
                        client: SynthClient::new(c),
                        up: SimChannel::new(5, Faults::clean(2)),
                        down: SimChannel::new(6, Faults::clean(2)),
                    });
                    let until = now + 30_000;
                    while now < until && peers[1].client.life_state() != 1 {
                        step(&mut server, &mut peers, now);
                        now += 5;
                    }
                    assert_eq!(peers[1].client.life_state(), 1, "the joiner is in");
                    let goals = coop(&server).goals.len() as u32;
                    let looping = server
                        .game()
                        .coop()
                        .unwrap()
                        .show
                        .music
                        .is_some_and(|i| w.coop.music[i].looped);
                    let plays = peers[1]
                        .client
                        .seen
                        .music
                        .iter()
                        .filter(|m| m.1.is_some())
                        .count();
                    joined = Some((goals, looping, plays));
                }
            }
            for a in coop(&server)
                .ais
                .iter()
                .filter(|a| a.state == dc_dserver::game::coop::AiState::Alive && !a.spec.unarmed)
            {
                assert!(a.spec.melee.is_none(), "{}: a soldier shoots", a.spec.key);
                assert!(
                    a.spec.look.weapon.is_some(),
                    "{}: holds its gun",
                    a.spec.key
                );
                assert_eq!(a.spec.speed, cap, "{}", a.spec.key);
                // DSV-640 / DSV-641: the soldier's weapon row gives its bursts, its attribute row the full-accuracy
                // distance (the few templates holding a player row fire every `fire_ms`)
                if let Some(b) = a.spec.burst {
                    single_shot += u32::from(b.shots == (1, 1));
                    assert!(b.pause_s.0 >= 0.0 && b.pause_s.1 >= b.pause_s.0);
                }
                assert!(
                    a.spec.full_accuracy.is_some_and(|r| r > 0.0),
                    "{}",
                    a.spec.key
                );
                armed += 1;
            }
            // the AI fall: their death commands run (respawns, counters)
            let alive: Vec<usize> = coop(&server)
                .ais
                .iter()
                .filter(|a| a.state == dc_dserver::game::coop::AiState::Alive)
                .map(|a| a.slot)
                .collect();
            for s in alive {
                server.harness_kill_ai(now, s, pid);
                kills += 1;
            }
            if peers[0].client.life_state() != 1 {
                // a kill box of the level: wait for the respawn
                let until = now + 15_000;
                while now < until && peers[0].client.life_state() != 1 {
                    step(&mut server, &mut peers, now);
                    now += 5;
                }
            }
        }
        if coop(&server).stage.is_some() {
            break;
        }
        if !progress && !broke {
            // the world models whose death drives the network (the armoured vehicle's engines)
            broke = true;
            for b in w
                .destructibles
                .breakables
                .iter()
                .filter(|b| !b.script.is_empty())
            {
                let hit = server.harness_break(now, &b.name);
                println!("pass {pass}: broke a network world model: {hit}");
            }
            stand_at(&mut server, &mut peers, &mut now, start, 2000);
            take(&mut server, &mut kept, stages.len());
            continue;
        }
        if !progress {
            // the activation boxes that are open: stay in each for its time
            let net = &server.world_statements().net;
            let open: Vec<(usize, [f32; 3], f32)> = net
                .objects
                .activates
                .iter()
                .enumerate()
                .filter(|(k, a)| {
                    !net.activate_locked[*k] && (a.max == 0 || net.activate_fires[*k] < a.max)
                })
                .map(|(k, a)| (k, a.pos, a.secs))
                .collect();
            for (k, at, secs) in open {
                let before = server.world_statements().net.activate_fires[k];
                stand_at(
                    &mut server,
                    &mut peers,
                    &mut now,
                    at,
                    (secs * 1000.0) as u32 + 1500,
                );
                take(&mut server, &mut kept, stages.len());
                if server.world_statements().net.activate_fires[k] > before {
                    progress = true;
                    println!("pass {pass}: activation box {k} done");
                }
            }
        }
        if !progress {
            break;
        }
    }
    // the end: the final box's commands complete the mission after their delays
    let until = now + 40_000;
    while now < until && coop(&server).stage.is_none() {
        stand_at(&mut server, &mut peers, &mut now, start, 100);
    }
    // the ending's delayed statements
    stand_at(&mut server, &mut peers, &mut now, start, 15_000);
    take(&mut server, &mut kept, stages.len());
    let c = coop(&server);
    let (handled, skipped) = statement_table(&w, &classes, &kept);
    println!("doors opened with the use key: {opened:?}");
    for (k, s) in stages.iter().enumerate() {
        println!(
            "checkpoint {}: {} AI spawned so far, {} alive, {} lives, goals {:?}",
            k + 1,
            s.spawns,
            s.alive,
            s.lives,
            s.goals
        );
    }
    println!(
        "end: stage {:?}, {} AI spawned by statements ({} dropped), {kills} killed, goals {:?}, {} statements skipped, {} s",
        c.stage,
        c.mission_spawns,
        c.mission_dropped,
        c.goals,
        server.world_statements().net.skipped,
        now / 1000
    );
    assert!(armed > 0, "armed soldiers were spawned");
    assert!(
        single_shot > 0,
        "one-shot bursts (the launcher and bolt rifle rows)"
    );
    let net = &server.world_statements().net;
    println!(
        "counters {:?}, activation boxes locked {:?} fired {:?}, vars {}",
        net.counters,
        net.activate_locked,
        net.activate_fires,
        net.vars.len()
    );
    let unfired: Vec<String> = boxes
        .iter()
        .filter(|i| server.world_statements().fires[**i] == 0)
        .map(|i| {
            format!(
                "{}{}",
                i,
                if server.world_statements().locked[*i] {
                    "L"
                } else {
                    ""
                }
            )
        })
        .collect();
    println!("boxes never fired: {unfired:?}");
    // DSV-571: the spawners' statements created AI, more at every stage
    assert!(
        stages.len() >= 3,
        "three checkpoints with a life each: {}",
        stages.len()
    );
    assert!(
        stages.windows(2).all(|p| p[1].spawns > p[0].spawns),
        "the AI count rises stage by stage"
    );
    assert!(stages[0].spawns > placed);
    // DSV-572: each checkpoint gave a life
    assert!(stages.windows(2).all(|p| p[1].lives > p[0].lives));
    // DSV-574: the goals were added and the first ones completed
    assert!(c.goals.len() >= 4, "{:?}", c.goals);
    assert!(
        c.goals
            .iter()
            .filter(|g| g.1 == dc_dserver::game::coop::GOAL_DONE)
            .count()
            >= 3
    );
    // DSV-571 / DSV-573: the final activation box ended the mission with success
    assert_eq!(c.stage, Some(STAGE_COMPLETE), "mission complete");
    // DSV-579..DSV-581: the walker was shown the captions (three fields each, checked by the reader), the message
    // trigger's banners (no wave banner, no goal-text banner: the world has its own), the music, the ending's camera
    let seen = &peers[0].client.seen;
    assert!(seen.errors.is_empty(), "{:?}", seen.errors);
    let show = &c.show;
    println!(
        "shown: {} captions, {} banners, {} music changes, {} camera fields of view, {} unresolved, characters hidden {} times",
        seen.captions.len(),
        seen.banners.len(),
        seen.music.len(),
        seen.camera_fov.len(),
        show.unresolved,
        show.hide_changes
    );
    assert!(seen.captions.len() >= 10, "{}", seen.captions.len());
    assert_eq!(seen.captions.len() as u32, show.captions);
    assert!(seen.banners.len() >= 4 && seen.banners.len() as u32 == show.banners);
    assert!(!seen.banners.iter().any(|b| b.starts_with(b"Wave")));
    assert!(seen.music.iter().filter(|m| m.1.is_some()).count() >= 3);
    // DSV-690: the walk opened the hostage room's door with the use key: the door's opening command stopped the
    // stage's timer in time, its in-time command completed the stage's goal and ran the stage-2 cut scene (the world
    // camera's shots with their fields of view on the walker's client); no goal failed, every goal is complete
    assert!(!opened.is_empty(), "doors opened with the use key");
    assert!(
        c.goals
            .iter()
            .all(|g| g.1 == dc_dserver::game::coop::GOAL_DONE),
        "every goal complete: {:?}",
        c.goals
    );
    assert!(
        seen.camera_fov.len() >= 7,
        "the cut scene's shots: {}",
        seen.camera_fov.len()
    );
    // DSV-680 / DSV-690: four stages, each with its statements; the kinds the mission needs are handled, never skipped
    assert!(
        kept.iter().map(|k| k.0).collect::<BTreeSet<_>>().len() >= 4,
        "statements in four stages"
    );
    for k in MISSION_HANDLED_KINDS {
        assert!(handled.contains(*k), "no longer handled: {k}");
        assert!(!skipped.contains(*k), "skipped: {k}");
    }
    // DSV-693: the statements' effects became placed effects on the clients and their explosions went off
    let [placed, unknown, blasts] = server.statement_switches();
    println!("statement effects placed {placed}, not placed {unknown}, explosions {blasts}");
    assert!(placed >= 20 && blasts >= 3, "{placed} / {blasts}");
    // the ending's shot: the world camera live on the walker's client
    let live: Vec<u16> = server
        .world_cameras()
        .iter()
        .filter(|c| c.live)
        .map(|c| c.obj)
        .collect();
    assert_eq!(live.len(), 1, "the ending's camera");
    assert_eq!(seen.objects[&live[0]].uflags, Some(0x20));
    assert_eq!(show.unresolved, 0);
    // DSV-584: the joiner got the goal list as it stood and the looping track that played
    let (goals, looping, plays) = joined.expect("a second player joined");
    let j = &peers[1].client.seen;
    assert!(j.errors.is_empty(), "{:?}", j.errors);
    assert!(
        j.missions.iter().any(|m| m.0 == goals && goals > 0),
        "the joiner's goal lists {:?}, {goals} goals",
        j.missions
    );
    assert!(!looping || plays >= 1, "the looping track to the joiner");
}

/// DSV-642: the AI the players leave behind do not starve the mission's later spawns. One human walks the boxes once
/// in the order of their distance from the start, stands 2 s in each and kills only the AI within 1500 units of the
/// box (the placed AI the file keeps far below the level and the AI of the areas he walks past live on). After the
/// third checkpoint (the way into the last area) the statements' spawns still appear while he walks 30 boxes on
/// (without the rule: none, 2026-11-08).
#[test]
fn rom_desert_thunder_spawns_go_on_past_the_ai_left_behind() {
    // long enough a stay for the AI to come to him and for those he passed to age (DSV-642's `retire_age_ms`)
    let stay = 2_000;
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let (Some(arg), Some(key)) = (world_arg(&rom, "SANDHOG_CP1"), coop_key(&rom)) else {
        println!("skipped: no co-op mission world");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("mission world");
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.coop.full_accuracy = false;
    cfg.game.fall.enabled = false;
    let trig = trig_field(&rom, &key, &w.announce, 0);
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(
        0,
        &format!("room key={key} type=5 goal=0 ff=0 time=1260{trig}")
    ));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    let mut c = SynthConfig::named("Dave");
    c.box_bounds = Some((w.extent_min, w.extent_max));
    c.walk_step = 0.0;
    c.mode_class_hint = Some(5);
    let mut peers = vec![Peer {
        addr: 1,
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    }];
    let mut now = 0u32;
    while now < 30_000 && peers[0].client.life_state() != 1 {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    let pid = server.game().players().values().next().unwrap().pid;
    let start = server.game().players()[&pid].pos;
    let mut order: Vec<usize> = (0..w.triggers.len())
        .filter(|i| w.triggers[*i].touch && w.triggers[*i].dims.iter().any(|d| *d > 16.5))
        .collect();
    let d = |i: &usize| {
        let p = w.triggers[*i].pos;
        (p[0] - start[0]).hypot(p[2] - start[2])
    };
    order.sort_by(|a, b| d(a).total_cmp(&d(b)));
    let spawns = |s: &Server<u32>| s.game().coop().unwrap().mission_spawns;
    let (mut checkpoints, mut after, mut boxes_after) = (0u32, None, 0u32);
    for &i in &order {
        let st = server.world_statements();
        if st.locked[i] || st.fires[i] > 0 {
            continue;
        }
        let t = &w.triggers[i];
        let (fires, lives) = (st.fires[i], server.game().coop_lives_of(pid));
        stand_at(&mut server, &mut peers, &mut now, t.pos, stay);
        stand_at(
            &mut server,
            &mut peers,
            &mut now,
            [t.pos[0], t.pos[1] + 3000.0, t.pos[2]],
            50,
        );
        if server.world_statements().fires[i] > fires && after.is_some() {
            boxes_after += 1;
        }
        if server.game().coop_lives_of(pid) > lives {
            checkpoints += 1;
            if checkpoints == 3 {
                after = Some(spawns(&server));
            }
        }
        let near: Vec<usize> = server
            .game()
            .coop()
            .unwrap()
            .ais
            .iter()
            .filter(|a| a.state == dc_dserver::game::coop::AiState::Alive)
            .filter(|a| {
                (0..3).map(|k| (a.pos[k] - t.pos[k]).powi(2)).sum::<f32>() < 1500.0f32.powi(2)
            })
            .map(|a| a.slot)
            .collect();
        for s in near {
            server.harness_kill_ai(now, s, pid);
        }
        if peers[0].client.life_state() != 1 {
            let until = now + 15_000;
            while now < until && peers[0].client.life_state() != 1 {
                step(&mut server, &mut peers, now);
                now += 5;
            }
        }
        if boxes_after >= 30 {
            break;
        }
    }
    let at3 = after.expect("the third checkpoint was reached");
    let later = spawns(&server);
    println!("spawns at the third checkpoint {at3}, {boxes_after} boxes later {later}");
    assert!(
        boxes_after >= 30,
        "{boxes_after} boxes after the checkpoint"
    );
    assert!(
        later >= at3 + 8,
        "the last area's spawns appear: {at3} -> {later}"
    );
}

/// DSV-697: the way to the hostage room as a player has to take it. At the start the doors of the stairs up to the
/// hostage floor are locked; using a locked one runs its locked command, which fires the logic trigger that unlocks
/// the stair doors of the other side (and spawns that side's AI). After that a walk over the navigation grid of the
/// level model plus the world models solid at the start (the upper floors are such models) leads from the first
/// checkpoint to the hostage room's door; every door that walk passes is unlocked, at least one of them was locked
/// before; the walk is played and the use key at the end opens the door, whose statements move the goal list.
/// No ROM name is written here: every object is found by its role.
// OBSERVED: ROM SANDHOG_CP1 (doors' locked commands, logic triggers, the upper floors as named models; read at run
// time)
#[test]
fn rom_desert_thunder_stair_doors_open_from_the_other_side_and_a_way_leads_to_the_hostage_door() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some(arg) = world_arg(&rom, "SANDHOG_CP1") else {
        println!("skipped: no co-op mission world");
        return;
    };
    let Some(key) = coop_key(&rom) else {
        println!("skipped: no co-op mode in the room table");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("mission world");
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.coop.full_accuracy = false;
    cfg.game.fall.enabled = false;
    let trig = trig_field(&rom, &key, &w.announce, 0);
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(
        0,
        &format!("room key={key} type=5 goal=0 ff=0 time=1260{trig}")
    ));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    let mut c = SynthConfig::named("Dave");
    c.box_bounds = Some((w.extent_min, w.extent_max));
    c.walk_step = 0.0;
    c.mode_class_hint = Some(5);
    let mut peers = vec![Peer {
        addr: 1,
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    }];
    let mut now = 0u32;
    while now < 30_000 && peers[0].client.life_state() != 1 {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    let pid = server.game().players().values().next().unwrap().pid;
    let start = server.game().players()[&pid].pos;
    let mid = |lo: [f32; 3], hi: [f32; 3]| [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
    let flat = |a: [f32; 3], b: [f32; 3]| (a[0] - b[0]).hypot(a[2] - b[2]);

    // the first checkpoint: the nearest player box that gives a life
    let mut boxes: Vec<usize> = (0..w.triggers.len())
        .filter(|i| w.triggers[*i].touch && w.triggers[*i].dims.iter().any(|d| *d > 16.5))
        .collect();
    boxes.sort_by(|a, b| {
        flat(w.triggers[*a].pos, start).total_cmp(&flat(w.triggers[*b].pos, start))
    });
    let mut cp1 = None;
    for &i in &boxes {
        let lives = server.game().coop_lives_of(pid);
        let p = w.triggers[i].pos;
        stand_at(&mut server, &mut peers, &mut now, p, 400);
        stand_at(
            &mut server,
            &mut peers,
            &mut now,
            [p[0], p[1] + 3000.0, p[2]],
            50,
        );
        if server.game().coop_lives_of(pid) > lives {
            // the box's floor, a body's height above it
            cp1 = Some([p[0], p[1] - w.triggers[i].dims[1] + 40.0, p[2]]);
            break;
        }
    }
    let cp1 = cp1.expect("a checkpoint box");
    let goals_cp1 = server.game().coop().unwrap().goals.clone();

    // the locked use doors with a locked command; one use of each until the locks change
    let locks = |s: &Server<u32>| -> Vec<(Vec<u8>, bool)> {
        s.turns()
            .iter()
            .filter(|t| t.info.open_by == OpenBy::Use && t.info.kind == TurnKind::Door)
            .map(|t| (t.info.name.clone(), t.locked))
            .collect()
    };
    let before = locks(&server);
    let locked_with_cmd: Vec<(Vec<u8>, [f32; 3])> = server
        .turns()
        .iter()
        .filter(|t| t.locked && t.info.open_by == OpenBy::Use && !t.info.cmds.locked.is_empty())
        .map(|t| (t.info.name.clone(), mid(t.info.lo, t.info.hi)))
        .collect();
    assert!(
        !locked_with_cmd.is_empty(),
        "locked doors with a locked command"
    );
    let mut unlocked_by_use = Vec::new();
    for (name, at) in &locked_with_cmd {
        stand_at(&mut server, &mut peers, &mut now, *at, 200);
        let turned = server.harness_use(now, pid);
        stand_at(&mut server, &mut peers, &mut now, *at, 500);
        assert!(!turned, "a locked door does not turn");
        let after = locks(&server);
        let freed: Vec<String> = before
            .iter()
            .zip(&after)
            .filter(|(b, a)| b.1 && !a.1)
            .map(|(b, _)| String::from_utf8_lossy(&b.0).into_owned())
            .collect();
        if !freed.is_empty() {
            println!(
                "use at locked {}: unlocked {freed:?}",
                String::from_utf8_lossy(name)
            );
            unlocked_by_use = freed;
            break;
        }
    }
    assert!(
        unlocked_by_use.len() >= 2,
        "the use of a locked door unlocks doors (its locked command fires the unlocking trigger)"
    );

    // the upper floors carry trap boxes (a player inside drops that floor) and the only passages cross them; the
    // breakable sensor whose death fires one trap box (that floor falls, with what stands on it) locks the other box
    // and removes its sensor: the player shoots it from the open side
    let trap_text = |t: &dc_dserver::doors::ScriptTrigger| {
        t.cmds
            .iter()
            .map(|c| String::from_utf8_lossy(c).to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let solid_gates: Vec<String> = w
        .coop
        .gates
        .iter()
        .filter(|g| g.solid)
        .map(|g| String::from_utf8_lossy(&g.name).to_ascii_lowercase())
        .collect();
    let drops: Vec<usize> = (0..w.triggers.len())
        .filter(|i| w.triggers[*i].touch)
        .filter(|i| {
            let text = trap_text(&w.triggers[*i]);
            solid_gates
                .iter()
                .any(|n| text.contains(&format!("msg {n} remove")))
        })
        .collect();
    let lname = |i: usize| String::from_utf8_lossy(&w.triggers[i].name).to_ascii_lowercase();
    let (sensor, fired) = w
        .destructibles
        .breakables
        .iter()
        .find_map(|b| {
            let text = String::from_utf8_lossy(&b.script).to_ascii_lowercase();
            drops
                .iter()
                .find(|i| text.contains(&format!("msg {} trigger", lname(**i))))
                .map(|i| (b.name.clone(), *i))
        })
        .expect("a breakable sensor that fires a box that drops a model");
    // the trap boxes: the one the sensor fires and the ones that box locks
    let fired_text = trap_text(&w.triggers[fired]);
    let traps: Vec<usize> = drops
        .iter()
        .copied()
        .filter(|i| *i == fired || fired_text.contains(&format!("msg {} lock", lname(*i))))
        .collect();
    assert_eq!(traps.len(), 2, "a trap box per upper floor");
    assert!(server.harness_break(now, &sensor), "the sensor breaks");
    stand_at(&mut server, &mut peers, &mut now, cp1, 4000);
    let armed: Vec<usize> = traps
        .iter()
        .copied()
        .filter(|i| {
            let st = server.world_statements();
            !st.locked[*i] && st.fires[*i] == 0
        })
        .collect();
    println!(
        "sensor {} broken: {} of {} trap boxes still armed",
        String::from_utf8_lossy(&sensor),
        armed.len(),
        traps.len()
    );
    assert!(
        armed.is_empty(),
        "the sensor's floor fell and the other trap box is locked"
    );

    // the navigation world: the level model and the world models solid now (DSV-681's gates, as the statements left
    // them)
    let level = w.trace.clone().expect("level model");
    let mut models = level.models.clone();
    models.extend(
        w.coop
            .gates
            .iter()
            .filter(|g| server.statement_model_solid(&g.name).unwrap_or(g.solid))
            .map(|g| (*g.model).clone()),
    );
    // DSV-760: with the world's player clips, which every client collides with
    let (_, bytes) = world_bytes_from_rom(&rom, &arg).expect("world bytes");
    let clips = player_clips(&dc_world::World::parse(&bytes).expect("world"));
    let nav = std::sync::Arc::new(dc_sim::CollisionWorld::from_parts(models, &clips));
    // the candidates for the hostage door: unlocked use doors whose opening command fires a trigger
    // (name, middle, lo, hi) of each door
    type Door = (Vec<u8>, [f32; 3], [f32; 3], [f32; 3]);
    let candidates: Vec<Door> = server
        .turns()
        .iter()
        .filter(|t| !t.locked && t.info.open_by == OpenBy::Use && t.info.kind == TurnKind::Door)
        .filter(|t| {
            String::from_utf8_lossy(&t.info.cmds.opening)
                .to_ascii_lowercase()
                .contains("trigger")
        })
        .map(|t| {
            (
                t.info.name.clone(),
                mid(t.info.lo, t.info.hi),
                t.info.lo,
                t.info.hi,
            )
        })
        .collect();
    // the player boxes whose statements remove a solid world model (a floor that falls when a player walks into
    // its box, a trap): the way keeps out of them
    let drop_boxes: Vec<(String, [f32; 3], [f32; 3])> = traps
        .iter()
        .map(|i| &w.triggers[*i])
        .map(|t| {
            (
                String::from_utf8_lossy(&t.name).into_owned(),
                [0, 1, 2].map(|k| t.pos[k] - t.dims[k]),
                [0, 1, 2].map(|k| t.pos[k] + t.dims[k]),
            )
        })
        .collect();
    let v3 = |a: [f32; 3]| dc_sim::V3::new(a[0], a[1], a[2]);
    let keep_out: Vec<dc_sim::ConvexVolume> = drop_boxes
        .iter()
        .map(|(_, lo, hi)| dc_sim::ConvexVolume::from_box(v3(*lo), v3(*hi)))
        .collect();
    let mut by_distance = candidates.clone();
    by_distance.sort_by(|a, b| flat(a.1, cp1).total_cmp(&flat(b.1, cp1)));
    let crosses = |path: &[[f32; 3]], lo: [f32; 3], hi: [f32; 3]| {
        path.windows(2).any(|s| {
            (0..=20).any(|k| {
                let f = k as f32 / 20.0;
                let p = [0, 1, 2].map(|j| s[0][j] + f * (s[1][j] - s[0][j]));
                p[0] >= lo[0] - 8.0
                    && p[0] <= hi[0] + 8.0
                    && p[2] >= lo[2] - 8.0
                    && p[2] <= hi[2] + 8.0
                    && p[1] + 60.0 >= lo[1]
                    && p[1] - 60.0 <= hi[1]
            })
        })
    };
    let mut done = false;
    for (name, at, lo, hi) in by_distance {
        // the door's two sides along its thin axis
        let thin = if hi[0] - lo[0] < hi[2] - lo[2] { 0 } else { 2 };
        for side in [-48.0f32, 48.0] {
            let mut goal = at;
            goal[thin] += side;
            goal[1] = lo[1] + 40.0;
            let mut grid = dc_nav::NavGrid::new(nav.clone(), [16.0, 40.0, 16.0])
                .with_kill_volumes(keep_out.clone())
                .without_pits();
            let cp = cp1;
            if !grid.seed(cp) {
                println!("no seed at {cp:?}");
                continue;
            }
            let mut path = None;
            for _ in 0..200 {
                grid.expand_between(5000, cp, goal);
                if let Some(p) = grid.path(cp, goal) {
                    if p.last()
                        .is_some_and(|l| flat(*l, goal) < 32.0 && (l[1] - goal[1]).abs() < 80.0)
                    {
                        path = Some(p);
                        break;
                    }
                }
            }
            let Some(path) = path else {
                println!(
                    "no way to {} side {side} goal {goal:?} (closest {:?})",
                    String::from_utf8_lossy(&name),
                    grid.path(cp, goal).and_then(|p| p.last().copied())
                );
                continue;
            };
            // every use door the way passes is unlocked now; at least one was locked at the start
            let passed: Vec<(Vec<u8>, bool)> = server
                .turns()
                .iter()
                .filter(|t| t.info.open_by == OpenBy::Use && t.info.kind == TurnKind::Door)
                .filter(|t| !t.info.name.eq_ignore_ascii_case(&name))
                .filter(|t| crosses(&path, t.info.lo, t.info.hi))
                .map(|t| (t.info.name.clone(), t.locked))
                .collect();
            let drops: Vec<&String> = drop_boxes
                .iter()
                .filter(|(_, lo, hi)| crosses(&path, *lo, *hi))
                .map(|d| &d.0)
                .collect();
            let was_locked = passed
                .iter()
                .filter(|p| before.iter().any(|b| b.0 == p.0 && b.1))
                .count();
            println!(
                "way to {} ({} points {:?}): doors passed {:?}",
                String::from_utf8_lossy(&name),
                path.len(),
                path.iter()
                    .map(|p| [p[0] as i32, p[1] as i32, p[2] as i32])
                    .collect::<Vec<_>>(),
                passed
                    .iter()
                    .map(|p| (String::from_utf8_lossy(&p.0).into_owned(), p.1))
                    .collect::<Vec<_>>()
            );
            // walk it, the use key at each door on the way, then at the door
            for p in &path {
                stand_at(&mut server, &mut peers, &mut now, *p, 60);
            }
            stand_at(&mut server, &mut peers, &mut now, goal, 200);
            let goals_before = server.game().coop().unwrap().goals.clone();
            let turned = server.harness_use(now, pid);
            stand_at(&mut server, &mut peers, &mut now, goal, 2000);
            let goals_after = server.game().coop().unwrap().goals.clone();
            if turned && goals_after != goals_before {
                println!(
                    "hostage door {}: goals {goals_cp1:?} -> {goals_before:?} -> {goals_after:?}",
                    String::from_utf8_lossy(&name)
                );
                assert!(
                    passed.iter().all(|p| !p.1),
                    "every door on the way is unlocked: {passed:?}"
                );
                assert!(
                    drops.is_empty(),
                    "the way keeps out of the boxes that drop a floor: {drops:?}"
                );
                println!("{was_locked} door(s) on the way were locked at the start");
                done = true;
            }
            break;
        }
        if done {
            break;
        }
    }
    assert!(
        done,
        "a way from the checkpoint to a door that moves the goals"
    );
}

/// The world's blocker polygons (player clips) as collision polygons.
fn player_clips(pw: &dc_world::World) -> Vec<dc_sim::ConvexPoly> {
    pw.blockers
        .polys
        .iter()
        .map(|b| dc_sim::ConvexPoly {
            normal: dc_sim::V3::from_array(b.normal),
            dist: b.dist,
            verts: b.verts.iter().map(|&v| dc_sim::V3::from_array(v)).collect(),
            flags: 0,
        })
        .collect()
}

/// DSV-760: the "invisible wall" in front of the first checkpoint is the world's player clips (blocker polygons), not
/// a stage gate. A walk over the level model and the models solid at the start, without the clips, runs into clip
/// polygons on the way from the start to the first checkpoint, and no door, turning model or gate stands where it
/// does; with the clips the grid finds the way through their opening, which every 2009 client had to take as well
/// (the clips are the client's collision, MOVEMENT_2009 §9.6). The first stage's goal is completed by entering the
/// checkpoint box (no kill is needed), so a player who takes the opening finishes stage 1 whatever the AI count.
/// No ROM name is written here: every object is found by its role.
// OBSERVED: ROM SANDHOG_CP1 (the blocker polygons, the checkpoint box, the gates; read at run time)
#[test]
fn rom_desert_thunder_first_wall_is_the_player_clips_and_their_opening_leads_to_the_checkpoint() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some(arg) = world_arg(&rom, "SANDHOG_CP1") else {
        println!("skipped: no co-op mission world");
        return;
    };
    let Some(key) = coop_key(&rom) else {
        println!("skipped: no co-op mode in the room table");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("mission world");
    let (_, bytes) = world_bytes_from_rom(&rom, &arg).expect("world bytes");
    let pw = dc_world::World::parse(&bytes).expect("world");
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [0.0; 3];
    cfg.game.coop.melee_hit = 0.0;
    cfg.game.fall.enabled = false;
    let trig = trig_field(&rom, &key, &w.announce, 0);
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(
        0,
        &format!("room key={key} type=5 goal=0 ff=0 time=1260{trig}")
    ));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    let mut c = SynthConfig::named("Dave");
    c.box_bounds = Some((w.extent_min, w.extent_max));
    c.walk_step = 0.0;
    c.mode_class_hint = Some(5);
    let mut peers = vec![Peer {
        addr: 1,
        client: SynthClient::new(c),
        up: SimChannel::new(3, Faults::clean(2)),
        down: SimChannel::new(4, Faults::clean(2)),
    }];
    let mut now = 0u32;
    while now < 30_000 && peers[0].client.life_state() != 1 {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    let pid = server.game().players().values().next().unwrap().pid;
    let start = server.game().players()[&pid].pos;
    let flat = |a: [f32; 3], b: [f32; 3]| (a[0] - b[0]).hypot(a[2] - b[2]);
    let goals_start = server.game().coop().unwrap().goals.clone();

    // the navigation worlds: level model + the models solid at the start, without and with the player clips
    let level = w.trace.clone().expect("level model");
    let mut models = level.models.clone();
    models.extend(
        w.coop
            .gates
            .iter()
            .filter(|g| g.solid)
            .map(|g| (*g.model).clone()),
    );
    let clips = player_clips(&pw);
    assert!(!clips.is_empty(), "the world has player clips");
    let bare = std::sync::Arc::new(dc_sim::CollisionWorld::from_parts(models.clone(), &[]));
    let clipped = std::sync::Arc::new(dc_sim::CollisionWorld::from_parts(models, &clips));
    let clips_only = dc_sim::CollisionWorld::from_parts(Vec::new(), &clips);

    // the first checkpoint: the nearest player box that gives a life (its floor, a body's height above it)
    let mut boxes: Vec<usize> = (0..w.triggers.len())
        .filter(|i| w.triggers[*i].touch && w.triggers[*i].dims.iter().any(|d| *d > 16.5))
        .collect();
    boxes.sort_by(|a, b| {
        flat(w.triggers[*a].pos, start).total_cmp(&flat(w.triggers[*b].pos, start))
    });
    let mut cp1 = None;
    for &i in &boxes {
        let lives = server.game().coop_lives_of(pid);
        let p = w.triggers[i].pos;
        stand_at(&mut server, &mut peers, &mut now, p, 400);
        stand_at(
            &mut server,
            &mut peers,
            &mut now,
            [p[0], p[1] + 3000.0, p[2]],
            50,
        );
        if server.game().coop_lives_of(pid) > lives {
            cp1 = Some([p[0], p[1] - w.triggers[i].dims[1] + 40.0, p[2]]);
            break;
        }
    }
    let cp1 = cp1.expect("a checkpoint box");
    let goals_cp1 = server.game().coop().unwrap().goals.clone();
    println!("start {start:?}, checkpoint {cp1:?}, goals {goals_start:?} -> {goals_cp1:?}");
    // stage 1: entering the box completes the first goal and adds the next (no kill on the way)
    assert!(
        goals_cp1.iter().any(|g| g.1 == 1) && goals_cp1.len() > goals_start.len(),
        "the checkpoint completes stage 1: {goals_start:?} -> {goals_cp1:?}"
    );

    let way = |nav: &std::sync::Arc<dc_sim::CollisionWorld>| -> Option<Vec<[f32; 3]>> {
        let mut grid = dc_nav::NavGrid::new(nav.clone(), [16.0, 40.0, 16.0]).without_pits();
        if !grid.seed(start) {
            return None;
        }
        let mut best = None;
        for _ in 0..400 {
            grid.expand_between(5000, start, cp1);
            // a way that ends at the checkpoint (the search may also return one to the nearest reached cell)
            if let Some(p) = grid
                .path(start, cp1)
                .filter(|p| p.last().is_some_and(|e| flat(*e, cp1) < 64.0))
            {
                best = Some(p);
                break;
            }
        }
        best
    };
    let v = |p: [f32; 3]| dc_sim::V3::new(p[0], p[1], p[2]);
    // the first clip a walk's legs run into, at chest height
    let wall = |p: &[[f32; 3]]| -> Option<[f32; 3]> {
        p.windows(2).find_map(|s| {
            let up = dc_sim::V3::new(0.0, 20.0, 0.0);
            let (a, b) = (v(s[0]) + up, v(s[1]) + up);
            clips_only.ray(a, b).map(|h| {
                let q = a + (b - a) * h.t;
                [q.x, q.y, q.z]
            })
        })
    };
    // the upright clips between the start and the checkpoint that stand where the level and the gates have nothing:
    // a short walk through each one's middle hits nothing of the bare world
    let (zlo, zhi) = (start[2].min(cp1[2]), start[2].max(cp1[2]));
    let mut free = Vec::new();
    for c in &clips {
        if c.normal.y.abs() > 0.3 || c.verts.is_empty() {
            continue;
        }
        let n = c.verts.len() as f32;
        let m = c
            .verts
            .iter()
            .fold(dc_sim::V3::new(0.0, 0.0, 0.0), |a, b| a + *b)
            * (1.0 / n);
        if m.z < zlo || m.z > zhi {
            continue;
        }
        let d = c.normal * 24.0;
        if clips_only.ray(m + d, m - d).is_some() && bare.ray(m + d, m - d).is_none() {
            free.push([m.x, m.y, m.z]);
        }
    }
    println!(
        "{} upright clips between start and checkpoint stand in the open",
        free.len()
    );
    assert!(
        !free.is_empty(),
        "the invisible wall: clips in the open between the start and the checkpoint"
    );
    // nothing of the world's moving or switched objects stands there
    for hit in &free {
        let inside = |lo: [f32; 3], hi: [f32; 3]| {
            (0..3).all(|k| hit[k] >= lo[k] - 32.0 && hit[k] <= hi[k] + 32.0)
        };
        for t in server.turns() {
            assert!(
                !inside(t.info.lo, t.info.hi),
                "a turning object at the wall: {}",
                String::from_utf8_lossy(&t.info.name)
            );
        }
        for g in &w.coop.gates {
            let (lo, hi) = g.model.bounds();
            assert!(
                !inside([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]),
                "a gate at the wall: {}",
                String::from_utf8_lossy(&g.name)
            );
        }
    }
    if let Some(b) = way(&bare) {
        println!(
            "without clips: {} legs, first clip on the way: {:?}",
            b.len() - 1,
            wall(&b)
        );
    }
    let clipped_way = way(&clipped).expect("a way through the clips' opening");
    println!(
        "with clips: {} legs {:?}",
        clipped_way.len() - 1,
        clipped_way
            .iter()
            .map(|p| p.map(|c| c as i32))
            .collect::<Vec<_>>()
    );
    assert!(
        wall(&clipped_way).is_none(),
        "the way through the opening touches no clip"
    );
}
