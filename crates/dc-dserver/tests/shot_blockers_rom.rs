//! ROM-gated (skipped without CA_ROM): the linked world models of the shot trace (DSV-756).
//!
//! - Every ROM world: how many linked world models stop a shot (plain models solid or ray-hit as the file starts
//!   them, the sliding doors, the rotating doors and switches) and so were absent from the level-only trace, and the
//!   breakables (traced for misses by DSV-122, not added here).
//! - Three worlds: rays from every player start in fixed directions, the cost of one shot's trace before (the level
//!   only) and after (the level and the models), median and worst, and how many rays a model now stops first.
//! - Overdose: a closed door stops a ray through it; the same door slid open lets it pass.
//!
//! Counts, times and comparisons only; no ROM text appears in the output.
// DC-DEFAULT: DSV-756 (proposed)

use dc_dserver::game::{Game, GameTuning, MoverPose};
use dc_dserver::rom_tables::RomTables;
use dc_dserver::world::{load_from_rom, NameForm, WorldInfo, WORLD_ARCHIVE, WORLD_EXT};
use std::time::Instant;

/// The `Worlds\<name>` arguments of every world of the archive, in its order.
fn world_args(rom: &std::path::Path) -> Vec<(String, String)> {
    let Ok(arch) = dc_rez::RezArchive::open(&rom.join("Game").join(WORLD_ARCHIVE)) else {
        return Vec::new();
    };
    arch.entries()
        .iter()
        .filter_map(|e| {
            let u = e.0.to_ascii_uppercase();
            let base = e.0.rsplit('\\').next()?.to_string();
            u.ends_with(&WORLD_EXT.to_ascii_uppercase()).then(|| {
                let stem = base[..base.len() - WORLD_EXT.len()].to_string();
                (stem.to_ascii_uppercase(), format!("Worlds\\{stem}"))
            })
        })
        .collect()
}

/// Fixed directions over the sphere (a spiral), slightly downward on average as shots are.
fn dirs(n: usize) -> Vec<[f32; 3]> {
    (0..n)
        .map(|i| {
            let y = 0.6 - 1.0 * (i as f32 + 0.5) / n as f32;
            let r = (1.0 - y * y).max(0.0).sqrt();
            let a = i as f32 * 2.399_963;
            [r * a.cos(), y, r * a.sin()]
        })
        .collect()
}

struct Measure {
    rays: usize,
    stopped_by_model: usize,
    /// Per ray, microseconds: the level trace and the models' trace (the best of five each).
    level: Vec<f64>,
    models: Vec<f64>,
}

fn measure(g: &Game, w: &WorldInfo, per_start: usize) -> Measure {
    let len = 4000.0;
    let mut m = Measure {
        rays: 0,
        stopped_by_model: 0,
        level: Vec::new(),
        models: Vec::new(),
    };
    let ds = dirs(per_start);
    for s in &w.spawns {
        let eye = [s.pos[0], s.pos[1] + 40.0, s.pos[2]];
        for d in &ds {
            m.rays += 1;
            let level = g.wall_hit_along(eye, *d, len);
            let limit = level.map_or(len, |l| l.0);
            let best = |f: &dyn Fn()| {
                (0..5)
                    .map(|_| {
                        let t = Instant::now();
                        f();
                        t.elapsed().as_secs_f64() * 1e6
                    })
                    .fold(f64::MAX, f64::min)
            };
            m.level.push(best(&|| {
                std::hint::black_box(g.wall_hit_along(eye, *d, len));
            }));
            m.models.push(best(&|| {
                std::hint::black_box(g.model_along(eye, *d, limit));
            }));
            if g.model_along(eye, *d, limit).is_some() {
                m.stopped_by_model += 1;
            }
        }
    }
    m
}

fn median_worst(v: &mut [f64]) -> (f64, f64) {
    v.sort_by(f64::total_cmp);
    (v[v.len() / 2], v[v.len() - 1])
}

#[test]
fn rom_world_models_in_the_shot_trace_counted_and_timed() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let (tables, _) = RomTables::load(&rom);
    let worlds = world_args(&rom);
    assert!(!worlds.is_empty(), "the world archive lists worlds");
    println!("world | plain models stopping a shot | sliding doors | rotating doors + switches | breakables");
    let mut loaded = Vec::new();
    for (i, (stem, arg)) in worlds.iter().enumerate() {
        let Ok(w) = load_from_rom(&rom, arg, NameForm::Listed, None) else {
            continue;
        };
        let g = Game::new(GameTuning::default(), &w, tables.clone());
        let plain = g.sight_blockers().len();
        println!(
            "world {i} | {plain} | {} | {} | {}",
            w.doors.len(),
            w.turns.len(),
            w.destructibles.breakables.len()
        );
        if ["OVERDOSE", "JUNK_FLEA"].contains(&stem.as_str()) {
            loaded.push((i, w));
        }
    }
    // a third world: the one with the most doors
    let third = worlds
        .iter()
        .enumerate()
        .filter(|(i, _)| !loaded.iter().any(|(k, _)| k == i))
        .filter_map(|(i, (_, arg))| {
            let w = load_from_rom(&rom, arg, NameForm::Listed, None).ok()?;
            Some((i, w))
        })
        .max_by_key(|(_, w)| w.doors.len() + w.turns.len());
    loaded.extend(third);
    for (i, w) in &loaded {
        let g = Game::new(GameTuning::default(), w, tables.clone());
        let mut m = measure(&g, w, 64);
        let mut after: Vec<f64> = m.level.iter().zip(&m.models).map(|(a, b)| a + b).collect();
        let (b50, bmax) = median_worst(&mut m.level);
        let (a50, amax) = median_worst(&mut after);
        let (m50, mmax) = median_worst(&mut m.models);
        println!(
            "world {i}: {} rays, {} stopped first by a world model; per shot before (level) median {b50:.2} us \
             worst {bmax:.2} us; after (level + models) median {a50:.2} us worst {amax:.2} us; the models alone \
             median {m50:.2} us worst {mmax:.2} us",
            m.rays, m.stopped_by_model
        );
    }
}

/// DSV-780: the cost of the shot trace with the rooms' living breakables (window panes, crates, the lock bars) in it:
/// rays from every player start of three rooms (Overdose in Quarantine and in a team room, Junk Flea in free-for-all),
/// per shot the level alone (before) and the level and every world model (after), median and worst.
#[test]
fn rom_breakables_in_the_shot_trace_timed() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let (tables, _) = RomTables::load(&rom);
    let args = world_args(&rom);
    for (stem, class) in [("OVERDOSE", 11u8), ("OVERDOSE", 1), ("JUNK_FLEA", 6)] {
        let Some((_, arg)) = args.iter().find(|(s, _)| s == stem) else {
            println!("skipped: no {stem}");
            continue;
        };
        let w = load_from_rom(&rom, arg, NameForm::Listed, None).expect("world");
        let server = room_server(&rom, &w, &tables, stem, class);
        let g = server.game();
        let living = g.breakables().iter().filter(|b| !b.dead).count();
        let mut m = measure(g, &w, 64);
        let mut after: Vec<f64> = m.level.iter().zip(&m.models).map(|(a, b)| a + b).collect();
        let (b50, bmax) = median_worst(&mut m.level);
        let (a50, amax) = median_worst(&mut after);
        let (m50, mmax) = median_worst(&mut m.models);
        println!(
            "{stem}:{class}: {living} living breakables; {} rays, {} stopped first by a world model; per shot before median {b50:.2} us worst {bmax:.2} us; after median {a50:.2} us worst {amax:.2} us; the models alone median {m50:.2} us worst {mmax:.2} us",
            m.rays, m.stopped_by_model
        );
    }
}

/// A closed sliding door of Overdose stops a ray through its middle; slid open by its travel, the ray passes it.
#[test]
fn rom_a_closed_door_stops_a_shot_and_an_open_one_does_not() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let (tables, _) = RomTables::load(&rom);
    let Some((_, arg)) = world_args(&rom).into_iter().find(|(s, _)| s == "OVERDOSE") else {
        println!("skipped: no Overdose world");
        return;
    };
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("Overdose");
    let mut g = Game::new(GameTuning::default(), &w, tables);
    let mut checked = 0;
    for d in &w.doors {
        let mid = [0, 1, 2].map(|k| 0.5 * (d.lo[k] + d.hi[k]));
        // across the door's thinnest side
        let thin = (0..3)
            .filter(|&k| k != 1)
            .min_by(|&a, &b| (d.hi[a] - d.lo[a]).total_cmp(&(d.hi[b] - d.lo[b])))
            .unwrap();
        let mut from = mid;
        from[thin] -= 60.0;
        let mut dir = [0.0; 3];
        dir[thin] = 1.0;
        if g.wall_hit_along(from, dir, 120.0).is_some() {
            continue;
        }
        // the door itself first (a door beside another model or turned off its box's axes is left out)
        let Some((at, name)) = g.model_along(from, dir, 120.0) else {
            continue;
        };
        if !name.eq_ignore_ascii_case(&d.name) {
            continue;
        }
        assert!(at < 61.0, "stopped at the door, {at:.1} units along");
        // open: slid its whole travel
        let shift = d.dir.map(|v| v * d.dist);
        g.set_mover_pose(
            &d.name,
            Some(MoverPose {
                shift,
                pivot: [0.0; 3],
                rot: [0.0, 0.0, 0.0, 1.0],
            }),
        );
        let open = g.model_along(from, dir, 120.0);
        g.set_mover_pose(&d.name, None);
        if open
            .as_ref()
            .is_some_and(|o| o.1.eq_ignore_ascii_case(&d.name))
        {
            continue;
        }
        checked += 1;
    }
    println!(
        "{checked} of {} doors: stopped closed, passed open",
        w.doors.len()
    );
    assert!(checked > 0, "at least one door checked");
}

/// The recorded-shot measure (run by hand, `--ignored`, with `DC_SHOT_RAYS` naming a text file of recorded hits, one
/// per line: world stem and mode class (`<stem>:<class>`), airborne 0 / 1, accepted 0 / 1, shooter centre x y z, victim centre x y z): per kind, how
/// many accepted hits the level-only trace leaves clear and the linked world models would now stop on the line from
/// the shooter's eye to the victim's centre (the recordings keep no shot ray; this line stands for it).
#[test]
#[ignore]
fn rom_recorded_hits_against_the_world_models() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Ok(path) = std::env::var("DC_SHOT_RAYS") else {
        println!("skipped: DC_SHOT_RAYS unset");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let args = world_args(&rom);
    let text = std::fs::read_to_string(path).expect("rays file");
    let mut games: Vec<(String, Option<dc_dserver::session::Server<u32>>)> = Vec::new();
    // (airborne, accepted) -> (lines, level stops, model stops)
    let mut tally = std::collections::BTreeMap::<(u8, u8), (u32, u32, u32)>::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() != 9 {
            continue;
        }
        let v: Vec<f32> = f[3..].iter().filter_map(|x| x.parse().ok()).collect();
        let (air, acc) = (
            f[1].parse::<u8>().unwrap_or(0),
            f[2].parse::<u8>().unwrap_or(0),
        );
        // `<world stem>:<mode class>`: a room of that class on that world, its plan made
        if !games.iter().any(|(s, _)| s == f[0]) {
            let (stem, class) = f[0].split_once(':').unwrap_or((f[0], "1"));
            let class: u8 = class.parse().unwrap_or(1);
            let g = args
                .iter()
                .find(|(s, _)| s == stem)
                .and_then(|(_, a)| load_from_rom(&rom, a, NameForm::Listed, None).ok())
                .map(|w| room_server(&rom, &w, &tables, stem, class));
            games.push((f[0].to_string(), g));
        }
        let Some(g) = games
            .iter()
            .find(|(s, _)| s == f[0])
            .and_then(|(_, g)| g.as_ref())
            .map(|s| s.game())
        else {
            continue;
        };
        let eye = [v[0], v[1] + 27.0, v[2]];
        let to = [v[3], v[4], v[5]];
        let d = [0, 1, 2].map(|k| to[k] - eye[k]);
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len < 1.0 {
            continue;
        }
        let dir = d.map(|x| x / len);
        let reach = len - 16.0;
        let e = tally.entry((air, acc)).or_default();
        e.0 += 1;
        if reach <= 0.0 {
            continue;
        }
        match g.wall_hit_along(eye, dir, reach) {
            Some(_) => e.1 += 1,
            None if g.model_along(eye, dir, reach).is_some() => {
                e.2 += 1;
                if std::env::var("DC_SHOT_RAYS_SHOW").is_ok() {
                    let (t, name) = g.model_along(eye, dir, reach).unwrap_or_default();
                    // other points of the victim's body: which lines from the eye pass both the level and the models
                    let clear: Vec<bool> = [
                        [0.0, 30.0, 0.0],
                        [0.0, -30.0, 0.0],
                        [14.0, 0.0, 0.0],
                        [-14.0, 0.0, 0.0],
                        [0.0, 0.0, 14.0],
                        [0.0, 0.0, -14.0],
                    ]
                    .iter()
                    .map(|o| {
                        let p = [0, 1, 2].map(|k| to[k] + o[k]);
                        let d = [0, 1, 2].map(|k| p[k] - eye[k]);
                        let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                        let u = d.map(|x| x / l);
                        g.wall_hit_along(eye, u, l - 2.0).is_none()
                            && g.model_along(eye, u, l - 2.0).is_none()
                    })
                    .collect();
                    println!(
                        "stop {line} | model {} at {t:.0} of {len:.0}; other body points clear {:?}",
                        String::from_utf8_lossy(&name),
                        clear
                    );
                }
            }
            None => {}
        }
    }
    for ((air, acc), (n, lvl, mdl)) in &tally {
        println!(
            "{} {}: {n} hits; the level stops the line of {lvl}; a world model (level clear) of {mdl}",
            if *air == 1 { "airborne" } else { "grounded" },
            if *acc == 1 { "accepted" } else { "refused" }
        );
    }
}

struct Peer {
    addr: u32,
    client: dc_dserver::synth_client::SynthClient,
    up: dc_net_engine::sim::SimChannel,
    down: dc_net_engine::sim::SimChannel,
}

fn step(server: &mut dc_dserver::session::Server<u32>, peers: &mut [Peer], now: u32) {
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
        if let dc_dserver::session::Output::Transmit { to, bytes } = o {
            if let Some(p) = peers.iter_mut().find(|p| p.addr == to) {
                p.down.send(now, bytes);
            }
        }
    }
    for p in peers.iter_mut() {
        for d in p.down.deliver(now) {
            p.client.handle_datagram(now, &d);
        }
    }
}

/// A server with the room line of mode class `class` on world `stem` (its start triggers from the ROM's room tables)
/// and one player in the world.
fn room_server(
    rom: &std::path::Path,
    w: &WorldInfo,
    tables: &RomTables,
    stem: &str,
    class: u8,
) -> dc_dserver::session::Server<u32> {
    let g = dc_bute::GameRoomData::from_rom(rom).expect("room tables");
    let trig = dc_bute::room_triggers_for_world(rom, &g, stem, class)
        .into_iter()
        .find_map(|r| r.trig);
    let room = match trig {
        Some(t) => format!("room key=R type={class} goal=9 trig={t}"),
        None => format!("room key=R type={class} goal=9"),
    };
    room_server_with(w, tables, &room, class)
}

/// The plain models that stop a shot in a room of `room` on `w`, once a player is in the world, and the models the
/// room's plan created visible or solid.
fn room_blockers(
    rom: &std::path::Path,
    w: &WorldInfo,
    tables: &RomTables,
    stem: &str,
    class: u8,
) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let server = room_server(rom, w, tables, stem, class);
    let blockers: Vec<Vec<u8>> = server
        .game()
        .sight_blockers()
        .into_iter()
        .map(|n| n.to_ascii_lowercase())
        .collect();
    let created: Vec<Vec<u8>> = server
        .world_objects()
        .iter()
        .filter_map(|o| match o {
            dc_dserver::worldobj::WorldObject::Brush { brush, .. }
                if brush.visible || brush.solid =>
            {
                Some(brush.name.to_ascii_lowercase())
            }
            _ => None,
        })
        .collect();
    (blockers, created)
}

fn room_server_with(
    w: &WorldInfo,
    tables: &RomTables,
    room: &str,
    class: u8,
) -> dc_dserver::session::Server<u32> {
    use dc_dserver::synth_client::{SynthClient, SynthConfig};
    let mut cfg = dc_dserver::session::ServerTuning::default();
    cfg.game.move_check = false;
    let mut server = dc_dserver::session::Server::with_tables(cfg, w.clone(), tables.clone(), 0);
    assert!(server.handle_line(0, room));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    let mut c = SynthConfig::named("Dave");
    c.box_bounds = Some((w.extent_min, w.extent_max));
    c.walk_step = 0.0;
    c.mode_class_hint = Some(class);
    let mut peers = vec![Peer {
        addr: 1,
        client: SynthClient::new(c),
        up: dc_net_engine::sim::SimChannel::new(3, dc_net_engine::sim::Faults::clean(2)),
        down: dc_net_engine::sim::SimChannel::new(4, dc_net_engine::sim::Faults::clean(2)),
    }];
    let mut now = 0u32;
    while now < 30_000 && peers[0].client.life_state() != 1 {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    server
}

/// DSV-757: the plain models stop shots as the room's plan creates them: on Junk Flea a team room and a Quarantine
/// room have different blockers (the mode's own models), and every blocker is a created visible or solid model.
#[test]
fn rom_the_shot_blockers_follow_the_rooms_plan() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let (tables, _) = RomTables::load(&rom);
    let Some((_, arg)) = world_args(&rom).into_iter().find(|(s, _)| s == "JUNK_FLEA") else {
        println!("skipped: no Junk Flea world");
        return;
    };
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("Junk Flea");
    let (tdm, tdm_made) = room_blockers(&rom, &w, &tables, "JUNK_FLEA", 1);
    let (qrt, qrt_made) = room_blockers(&rom, &w, &tables, "JUNK_FLEA", 11);
    for (b, made) in [(&tdm, &tdm_made), (&qrt, &qrt_made)] {
        assert!(!b.is_empty());
        assert!(
            b.iter().all(|n| made.contains(n)),
            "a blocker the plan did not create"
        );
    }
    assert_ne!(tdm, qrt, "the two rooms' plans differ");
    println!(
        "team room {} blockers, Quarantine room {}",
        tdm.len(),
        qrt.len()
    );
}

/// DSV-758 (run by hand, about a minute in release; `DC_PROBE_WORLD` = one world stem): per world and room class of
/// the ROM's room tables, every plain model in the server's shot trace is one the room sends the client solid or
/// ray-hit, so the client's own trace (CLI-250) holds it too and an honest claim never crosses it.
/// `DC_PROBE_MODEL` prints a model's file flags and box, `DC_PROBE_ALL` every blocker.
#[test]
#[ignore]
fn rom_every_shot_blocker_is_solid_or_ray_hit_for_the_client() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let (tables, _) = RomTables::load(&rom);
    let g = dc_bute::GameRoomData::from_rom(&rom).expect("room tables");
    let only = std::env::var("DC_PROBE_WORLD").ok();
    for (stem, arg) in world_args(&rom) {
        if only
            .as_ref()
            .is_some_and(|o| !o.eq_ignore_ascii_case(&stem))
        {
            continue;
        }
        let Ok(w) = load_from_rom(&rom, &arg, NameForm::Listed, None) else {
            continue;
        };
        if let Ok(name) = std::env::var("DC_PROBE_MODEL") {
            for m in w
                .sight_models
                .iter()
                .filter(|m| m.name.eq_ignore_ascii_case(name.as_bytes()))
            {
                let (lo, hi) = m.model.bounds();
                println!(
                    "{stem} model {name}: file visible {} solid {} rayhit {}; box {:?} .. {:?}",
                    m.visible, m.solid, m.rayhit, lo, hi,
                );
            }
        }
        for class in 0u8..=15 {
            if dc_bute::room_triggers_for_world(&rom, &g, &stem, class).is_empty() {
                continue;
            }
            let server = room_server(&rom, &w, &tables, &stem, class);
            let blockers: Vec<Vec<u8>> = server
                .game()
                .sight_blockers()
                .into_iter()
                .map(|n| n.to_vec())
                .collect();
            let mut odd = Vec::new();
            for b in &blockers {
                let rec = server.world_objects().iter().find_map(|o| match o {
                    dc_dserver::worldobj::WorldObject::Brush { brush, .. }
                        if brush.name.eq_ignore_ascii_case(b) =>
                    {
                        Some((brush.visible, brush.solid, brush.rayhit))
                    }
                    _ => None,
                });
                let line = format!("{} {:?}", String::from_utf8_lossy(b), rec);
                if !rec.is_some_and(|r| r.1 || r.2) {
                    odd.push(line.clone());
                }
                if std::env::var("DC_PROBE_ALL").is_ok() {
                    println!("  {stem}:{class} {line}");
                }
            }
            // DSV-780: every living bound breakable is a created brush the client has solid or ray-hit
            let breakables: Vec<(u16, Vec<u8>)> = server
                .game()
                .breakables()
                .iter()
                .filter(|b| !b.dead)
                .map(|b| (b.obj, b.name.clone()))
                .collect();
            for (obj, name) in &breakables {
                let rec = server.world_objects().iter().find_map(|o| match o {
                    dc_dserver::worldobj::WorldObject::Brush { obj: id, brush } if id == obj => {
                        Some((brush.visible, brush.solid, brush.rayhit))
                    }
                    _ => None,
                });
                if !rec.is_some_and(|r| r.1 || r.2) {
                    odd.push(format!(
                        "breakable {} {:?}",
                        String::from_utf8_lossy(name),
                        rec
                    ));
                }
                if std::env::var("DC_PROBE_ALL").is_ok() {
                    let bounds = w.destructibles.shape(name).and_then(|s| {
                        s.models.first().map(|m| {
                            let (lo, hi) = m.bounds();
                            (
                                lo.to_array().map(|v| v as i32),
                                hi.to_array().map(|v| v as i32),
                            )
                        })
                    });
                    println!(
                        "  {stem}:{class} breakable {} {:?} {:?}",
                        String::from_utf8_lossy(name),
                        rec,
                        bounds
                    );
                }
            }
            println!(
                "{stem}:{class} blockers {} breakables {} server-only {} {:?}",
                blockers.len(),
                breakables.len(),
                odd.len(),
                odd
            );
            assert!(
                odd.is_empty(),
                "{stem}:{class}: a blocker the client does not trace"
            );
        }
    }
}

/// Probe (run by hand): from the point `DC_PROBE_AT` = "x,y,z" on world `DC_PROBE_WORLD` in a room of class
/// `DC_PROBE_CLASS`, the floor below and 16 level rays at three heights: what each meets first (level or a model).
#[test]
#[ignore]
fn rom_probe_rays_at() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let (Ok(stem), Ok(at)) = (
        std::env::var("DC_PROBE_WORLD"),
        std::env::var("DC_PROBE_AT"),
    ) else {
        return;
    };
    let class: u8 = std::env::var("DC_PROBE_CLASS")
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(6);
    let at: Vec<f32> = at
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    let (tables, _) = RomTables::load(&rom);
    let Some((_, arg)) = world_args(&rom)
        .into_iter()
        .find(|(s, _)| s.eq_ignore_ascii_case(&stem))
    else {
        return;
    };
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("world");
    let server = room_server(&rom, &w, &tables, &stem.to_ascii_uppercase(), class);
    let g = server.game();
    let first = |from: [f32; 3], dir: [f32; 3]| {
        let lvl = g.wall_hit_along(from, dir, 2000.0).map(|h| h.0);
        let mdl = g.model_along(from, dir, lvl.unwrap_or(2000.0));
        match mdl {
            Some((d, n)) => format!("{d:.0} model {}", String::from_utf8_lossy(&n)),
            None => format!("{:.0} level", lvl.unwrap_or(-1.0)),
        }
    };
    println!("down: {}", first([at[0], at[1], at[2]], [0.0, -1.0, 0.0]));
    for h in [-20.0f32, 20.0, 60.0] {
        let row: Vec<String> = (0..16)
            .map(|k| {
                let a = k as f32 * std::f32::consts::PI / 8.0;
                format!(
                    "{k}:{}",
                    first([at[0], at[1] + h, at[2]], [a.cos(), 0.0, a.sin()])
                )
            })
            .collect();
        println!("h {h}: {}", row.join(" | "));
    }
}

/// Probe (run by hand): pairs of standing spots on `DC_PROBE_WORLD` (room class `DC_PROBE_CLASS`) where a plain model
/// stops every line from the shooter's eye to seven points of the victim's body and the level stops none.
#[test]
#[ignore]
fn rom_probe_hidden_pairs() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Ok(stem) = std::env::var("DC_PROBE_WORLD") else {
        return;
    };
    let class: u8 = std::env::var("DC_PROBE_CLASS")
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(6);
    let (tables, _) = RomTables::load(&rom);
    let Some((_, arg)) = world_args(&rom)
        .into_iter()
        .find(|(s, _)| s.eq_ignore_ascii_case(&stem))
    else {
        return;
    };
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("world");
    let server = room_server(&rom, &w, &tables, &stem.to_ascii_uppercase(), class);
    let g = server.game();
    let hit = |from: [f32; 3], to: [f32; 3]| -> (bool, Option<Vec<u8>>) {
        let d = [0, 1, 2].map(|k| to[k] - from[k]);
        let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let u = d.map(|x| x / l);
        let lvl = g.wall_hit_along(from, u, l).is_some();
        (
            lvl,
            if lvl {
                None
            } else {
                g.model_along(from, u, l).map(|m| m.1)
            },
        )
    };
    // a standing centre above `p`: the first solid below within 200 units, the centre 50 above it, 60 free above
    let stand = |x: f32, y: f32, z: f32| -> Option<[f32; 3]> {
        let lvl = g
            .wall_hit_along([x, y, z], [0.0, -1.0, 0.0], 200.0)
            .map(|h| h.0);
        let mdl = g
            .model_along([x, y, z], [0.0, -1.0, 0.0], lvl.unwrap_or(200.0))
            .map(|m| m.0);
        let f = mdl.or(lvl)?;
        let c = [x, y - f + 50.0, z];
        let up = g.wall_hit_along(c, [0.0, 1.0, 0.0], 60.0).is_none()
            && g.model_along(c, [0.0, 1.0, 0.0], 60.0).is_none();
        let side = (0..8).all(|k| {
            let a = k as f32 * std::f32::consts::FRAC_PI_4;
            let u = [a.cos(), 0.0, a.sin()];
            g.wall_hit_along(c, u, 20.0).is_none() && g.model_along(c, u, 20.0).is_none()
        });
        (up && side).then_some(c)
    };
    // `DC_PROBE_AT` = "x,y,z,r": only victims within r of x, z, dropped from y; `DC_PROBE_NAME`: the model's name
    // must contain it; `DC_PROBE_STEP`: the grid step (48); `DC_PROBE_REACH`: the shooter's distance (250)
    let near: Option<Vec<f32>> = std::env::var("DC_PROBE_AT")
        .ok()
        .map(|a| a.split(',').filter_map(|v| v.trim().parse().ok()).collect());
    let want = std::env::var("DC_PROBE_NAME")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let step: f32 = std::env::var("DC_PROBE_STEP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(48.0);
    let reach: f32 = std::env::var("DC_PROBE_REACH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(250.0);
    let (lo, hi, drop) = match &near {
        Some(n) if n.len() >= 4 => (
            [n[0] - n[3], 0.0, n[2] - n[3]],
            [n[0] + n[3], 0.0, n[2] + n[3]],
            n[1],
        ),
        _ => (w.extent_min, w.extent_max, 300.0),
    };
    let named = |m: &Option<Vec<u8>>| {
        m.as_ref().is_some_and(|m| {
            want.is_empty()
                || String::from_utf8_lossy(m)
                    .to_ascii_lowercase()
                    .contains(&want)
        })
    };
    let mut found = 0;
    let mut x = lo[0];
    while x < hi[0] && found < 12 {
        let mut z = lo[2];
        while z < hi[2] && found < 12 {
            if let Some(v) = stand(x, drop, z) {
                for k in 0..8 {
                    let a = k as f32 * std::f32::consts::FRAC_PI_4;
                    let Some(s) = stand(x + reach * a.cos(), v[1] + 40.0, z + reach * a.sin())
                    else {
                        continue;
                    };
                    let eye = [s[0], s[1] + 27.0, s[2]];
                    let pts = [
                        [0.0, 0.0, 0.0],
                        [0.0, 30.0, 0.0],
                        [0.0, -35.0, 0.0],
                        [14.0, 0.0, 0.0],
                        [-14.0, 0.0, 0.0],
                        [0.0, 0.0, 14.0],
                        [0.0, 0.0, -14.0],
                    ];
                    let r: Vec<(bool, Option<Vec<u8>>)> = pts
                        .iter()
                        .map(|o| hit(eye, [0, 1, 2].map(|i| v[i] + o[i])))
                        .collect();
                    if r.iter().all(|(l, m)| !l && named(m)) {
                        println!(
                            "shooter {:.0},{:.0},{:.0} victim {:.0},{:.0},{:.0} model {}",
                            s[0],
                            s[1],
                            s[2],
                            v[0],
                            v[1],
                            v[2],
                            String::from_utf8_lossy(r[0].1.as_ref().unwrap())
                        );
                        found += 1;
                        break;
                    }
                }
            }
            z += step;
        }
        x += step;
    }
}
