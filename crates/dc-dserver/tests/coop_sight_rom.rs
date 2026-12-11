//! ROM-gated (skipped without CA_ROM): the co-op AI sees and shoots only along a line no plain world model stops
//! (DSV-761), on the real room line of both co-op worlds (the Desert Thunder room's mission world and the Cabin Fever
//! room's round world). Per world: an AI held on one side of a small plain model (a crate) and a human held on the
//! other, the line between them clear of the level model: the AI fires no shot and the human takes no hit from it;
//! the same model then made invisible and non-solid by a statement: the AI fires and hits. The count of AI node pairs
//! the level leaves in sight and the plain models now block is printed per world. No ROM name is written here: the
//! worlds are found by their role (the co-op mode's GMS, a world whose statements spawn AI, a world with a round
//! loop).
// OBSERVED: ROM SANDHOG_CP1, CabinFever (their plain world models and AI nodes, read at run time)

use dc_bute::GameRoomData;
use dc_dserver::game::coop::AiState;
use dc_dserver::rom_tables::RomTables;
use dc_dserver::session::{Output, Server, ServerTuning};
use dc_dserver::synth_client::{SynthClient, SynthConfig};
use dc_dserver::world::{load_from_rom, NameForm, SightModel, WorldInfo};
use dc_net_engine::sim::{Faults, SimChannel};
use dc_rez::RezVfs;
use dc_sim::{CollisionWorld, V3};

/// The co-op mode key and the co-op worlds of the room table: (mission world, round world).
fn coop_worlds(rom: &std::path::Path) -> Option<(String, Option<WorldInfo>, Option<WorldInfo>)> {
    let vfs = RezVfs::new(rom);
    let gr = GameRoomData::from_vfs(&vfs).ok()?;
    let modes = gr.modes(false);
    let (mi, key) = modes.iter().enumerate().find_map(|(i, m)| {
        let t = m.get("GameType")?.trim().trim_matches('"').to_string();
        let k = m.get("Key")?.trim().trim_matches('"').to_string();
        (t == "5").then_some((i, k))
    })?;
    let (mut mission, mut rounds) = (None, None);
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
            rounds.get_or_insert(info);
        } else if info.coop.mission {
            mission.get_or_insert(info);
        }
    }
    Some((key, mission, rounds))
}

/// The room line's `trig=` field as the lobby builds it from the world's GMS.
// SPEC: DSERVER_PIPE.md §3.2 (room line); OBSERVED: ROM table key GMS [Mission0] StartTrigger / Controller,
// [Object<n>] StartTrigger / EndTrigger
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

thread_local! {
    /// The server's log lines of the running room.
    static LOGS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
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
            Output::Log(l) => LOGS.with(|v| v.borrow_mut().push(l)),
            _ => {}
        }
    }
    for d in p.down.deliver(now) {
        p.client.handle_datagram(now, &d);
    }
}

fn v(a: [f32; 3]) -> V3 {
    V3::from_array(a)
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// The plain models that stop a ray in the file's state.
fn blockers(w: &WorldInfo) -> Vec<&SightModel> {
    w.sight_models
        .iter()
        .filter(|m| SightModel::blocks(m.visible, m.solid, m.rayhit))
        .collect()
}

/// The AI node pairs (48..2000 units apart) the level model leaves in sight at eye height, and of those the ones a
/// plain model now blocks.
fn sight_lines(w: &WorldInfo) -> (usize, usize) {
    let Some(level) = w.trace.as_ref() else {
        return (0, 0);
    };
    let models: Vec<dc_sim::CollModel> = blockers(w).iter().map(|m| m.model.clone()).collect();
    let plain = CollisionWorld::from_parts(models, &[]);
    let nodes = &w.coop.nodes;
    let (mut clear, mut blocked) = (0, 0);
    for (i, a) in nodes.iter().enumerate() {
        for b in &nodes[i + 1..] {
            let d = (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>().sqrt();
            if !(48.0..2000.0).contains(&d) {
                continue;
            }
            let (ea, eb) = (add(*a, [0.0, 42.0, 0.0]), add(*b, [0.0, 42.0, 0.0]));
            if level.ray(v(ea), v(eb)).is_some() {
                continue;
            }
            clear += 1;
            if plain.ray(v(ea), v(eb)).is_some() {
                blocked += 1;
            }
        }
    }
    (clear, blocked)
}

/// A small plain model (a crate) with two standing places on either side of it, on the floor the model stands on,
/// whose eye lines (`eye` above the box centre, +- 12) the level leaves clear and the model stops, within the AI's
/// `reach`: (model name, AI place, human place), box centres for a character of half height `h`.
fn crate_line(
    w: &WorldInfo,
    h: f32,
    eye: f32,
    reach: f32,
) -> Option<(Vec<u8>, [f32; 3], [f32; 3])> {
    let level = w.trace.as_ref()?;
    let all: Vec<dc_sim::CollModel> = level
        .models
        .iter()
        .cloned()
        .chain(blockers(w).iter().map(|m| m.model.clone()))
        .collect();
    let floor_world = CollisionWorld::from_parts(all, &[]);
    let mut models = blockers(w);
    let size = |m: &SightModel| {
        let (lo, hi) = m.model.bounds();
        let (lo, hi) = (lo.to_array(), hi.to_array());
        (hi[0] - lo[0]) * (hi[1] - lo[1]) * (hi[2] - lo[2])
    };
    models.sort_by(|a, b| size(a).total_cmp(&size(b)));
    for m in models {
        let (lo, hi) = m.model.bounds();
        let (lo, hi) = (lo.to_array(), hi.to_array());
        let ext = [0, 1, 2].map(|k| (hi[k] - lo[k]) * 0.5);
        // small across the floor (a crate, or a door model a few units thin), taller than the eyes
        if !(24.0..=200.0).contains(&ext[0].max(ext[2]))
            || ext[0].min(ext[2]) > 200.0
            || hi[1] - lo[1] < eye + 24.0
        {
            continue;
        }
        let c = [0, 1, 2].map(|k| (hi[k] + lo[k]) * 0.5);
        let one = CollisionWorld::from_parts(vec![m.model.clone()], &[]);
        let sides = [(0usize, 1.0f32), (0, -1.0), (2, 1.0), (2, -1.0)];
        for (axis, sign, off) in [160.0f32, 100.0, 60.0, 40.0, 30.0]
            .iter()
            .flat_map(|o| sides.map(|(a, s)| (a, s, *o)))
        {
            if 2.0 * (ext[axis] + off) > reach * 0.9 {
                continue;
            }
            let mut d = [0.0; 3];
            d[axis] = sign * (ext[axis] + off);
            let floor = |x: [f32; 3]| {
                let from = [x[0], hi[1] + 40.0, x[2]];
                let to = [x[0], lo[1] - 200.0, x[2]];
                let hit = floor_world.ray(v(from), v(to))?;
                Some(from[1] + (to[1] - from[1]) * hit.t.clamp(0.0, 1.0))
            };
            let (pa, pb) = (
                [c[0] - d[0], 0.0, c[2] - d[2]],
                [c[0] + d[0], 0.0, c[2] + d[2]],
            );
            let (Some(fa), Some(fb)) = (floor(pa), floor(pb)) else {
                continue;
            };
            if (fa - lo[1]).abs() > 24.0 || (fb - lo[1]).abs() > 24.0 {
                continue;
            }
            let pa = [pa[0], fa + h + 1.0, pa[2]];
            let pb = [pb[0], fb + h + 1.0, pb[2]];
            let ok = [-12.0f32, 0.0, 12.0].iter().all(|o| {
                let (ea, eb) = (add(pa, [0.0, eye + o, 0.0]), add(pb, [0.0, eye + o, 0.0]));
                level.ray(v(ea), v(eb)).is_none() && one.ray(v(ea), v(eb)).is_some()
            });
            if ok {
                return Some((m.name.clone(), pa, pb));
            }
        }
    }
    None
}

/// What the held AI did in one phase: its shots and hits, and the human's health lost.
#[derive(Debug, Default)]
struct Phase {
    shots: u32,
    hits: u32,
    lost: f32,
}

/// One human joins the room, an armed AI stands up; the two are held on either side of a crate for 8 s (the AI's
/// shots counted), then the crate is switched off by a statement and they are held 8 s more.
fn crate_test(rom: &std::path::Path, key: &str, w: &WorldInfo, name: &str) {
    let (tables, _) = RomTables::load(rom);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.coop.hit_chance = [1.0; 3];
    cfg.game.fall.enabled = false;
    cfg.kill_volumes = false;
    let trig = trig_field(rom, key, &w.announce, 0);
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(
        0,
        &format!("room key={key} type=5 goal=0 ff=0 time=36000{trig}")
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
    assert_eq!(p.client.life_state(), 1, "{name}: alive");
    let pid = server.game().players().values().next().unwrap().pid;
    let start = server.game().players()[&pid].pos;
    // an armed AI: a spawner whose AI holds a weapon spawns it (as the world's statements do)
    let armed = w.coop.spawners.iter().find(|s| {
        s.target.as_ref().is_some_and(|t| {
            w.coop
                .templates
                .iter()
                .any(|x| x.name.eq_ignore_ascii_case(t) && x.right_hand.is_some())
        })
    });
    let armed = armed.unwrap_or_else(|| panic!("{name}: no spawner of an armed AI"));
    server.game_mut().coop_effects(
        vec![dc_dserver::script::Effect::Spawn {
            spawner: armed.name.clone(),
            name: None,
        }],
        now,
    );
    let slot = loop {
        assert!(
            now < 240_000,
            "{name}: no armed AI stood within 4 min: {:?}",
            server
                .game()
                .ai_chars()
                .iter()
                .map(|a| (a.state, a.spec.unarmed))
                .collect::<Vec<_>>()
        );
        p.client.set_height(start[1]);
        p.client.walk_to(Some(start), 100_000.0);
        step(&mut server, &mut p, now);
        now += 10;
        if let Some(a) = server
            .game()
            .ai_chars()
            .iter()
            .find(|a| a.state == AiState::Alive && !a.spec.unarmed)
        {
            break a.slot;
        }
    };
    let h = server.game().ai_dims(slot)[1];
    // a melee AI strikes within its reach (DSV-589), a shooting one within the shot range
    let reach = server.game().ai_chars()[slot].spec.melee.unwrap_or(1500.0);
    let (model, at_ai, at_human) = crate_line(w, h, h * 0.8, reach)
        .unwrap_or_else(|| panic!("{name}: no crate with a clear level line"));
    println!(
        "{name}: AI slot {slot} (half height {h}) at {at_ai:?}, the human at {at_human:?}, the crate {} between",
        String::from_utf8_lossy(&model)
    );
    let hold = |server: &mut Server<u32>, p: &mut Peer, now: &mut u32| {
        let a0 = server.game().ai_chars()[slot].clone();
        let h0 = server.game().players()[&pid].health;
        let until = *now + 8_000;
        while *now < until {
            server.game_mut().place_ai(slot, at_ai);
            p.client.set_height(at_human[1]);
            p.client.walk_to(Some(at_human), 100_000.0);
            step(server, p, *now);
            *now += 10;
        }
        let a = &server.game().ai_chars()[slot];
        assert_eq!(a.state, AiState::Alive, "{name}: the held AI is alive");
        Phase {
            shots: a.shots - a0.shots,
            hits: a.hits - a0.hits,
            lost: h0 - server.game().players()[&pid].health,
        }
    };
    LOGS.with(|v| v.borrow_mut().clear());
    let behind = hold(&mut server, &mut p, &mut now);
    println!("{name}: behind the crate {behind:?}");
    // the server says which model stopped the line, once
    let said = format!(
        "AI {slot} holds fire: plain model {} stops",
        String::from_utf8_lossy(&model)
    );
    let lines = LOGS.with(|v| v.borrow().iter().filter(|l| l.contains(&said)).count());
    assert_eq!(lines, 1, "{name}: one log line \"{said}\"");
    assert!(
        server
            .game()
            .sight_blockers()
            .iter()
            .any(|n| n.eq_ignore_ascii_case(&model)),
        "{name}: the crate stops a ray"
    );
    assert_eq!(behind.shots, 0, "{name}: the AI fired through the crate");
    assert_eq!(behind.hits, 0, "{name}: the AI hit through the crate");
    assert_eq!(
        behind.lost, 0.0,
        "{name}: the human was hurt behind the crate"
    );
    // a statement makes the crate invisible and non-solid (DSV-562): the AI's line is open
    server
        .game_mut()
        .switch_sight_model(&model, Some(false), Some(false));
    let open = hold(&mut server, &mut p, &mut now);
    println!("{name}: the crate switched off {open:?}");
    assert!(
        open.shots > 0,
        "{name}: the AI never fired with the line open"
    );
    assert!(open.hits > 0, "{name}: the AI never hit with the line open");
    assert!(
        open.lost > 0.0,
        "{name}: the human was never hurt with the line open"
    );
}

#[test]
fn rom_coop_ai_neither_see_nor_hit_through_a_plain_world_model() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some((key, mission, rounds)) = coop_worlds(&rom) else {
        println!("skipped: no co-op mode in the room table");
        return;
    };
    let mission = mission.expect("a co-op mission world");
    let rounds = rounds.expect("a co-op round world");
    for (name, w) in [("mission world", &mission), ("round world", &rounds)] {
        let (clear, blocked) = sight_lines(w);
        let m = &w.sight_models;
        let count = |f: &dyn Fn(&SightModel) -> bool| m.iter().filter(|x| f(x)).count();
        println!(
            "{name}: {} plain models; solid {}, ray-hit {}, invisible {}, neither solid nor ray-hit {}",
            m.len(),
            count(&|x| x.solid),
            count(&|x| x.rayhit),
            count(&|x| !x.visible),
            count(&|x| !x.solid && !x.rayhit)
        );
        println!(
            "{name}: {} plain models stop a ray; {clear} AI node pairs in sight over the level, {blocked} of them \
             blocked by a plain model",
            blockers(w).len()
        );
        crate_test(&rom, &key, w, name);
    }
}
