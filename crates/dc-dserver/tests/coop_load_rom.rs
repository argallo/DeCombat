//! ROM-gated and ignored (a measurement, run in release): the server's cost of the co-op round world's AI at the
//! rows' alive limit (DSV-691) against the old pool of 12. Per difficulty (Hard, Extreme) the round whose row sends
//! the most AI is started (DSV-684); one human holds his spawn, kills nothing and is not hit, so the AI pile up to
//! the limit. For 120 s of that round: the server's time per tick (mean, 95th percentile, worst; the client's time
//! is not counted), the AI steps' time and its navigation and line-of-sight shares, the AI alive, the bytes per
//! second sent to the client. Run:
//! `cargo test --release -p dc-dserver --test coop_load_rom -- --ignored --nocapture`.
//! No ROM name or value is written here.
// OBSERVED: ROM CabinFever (its spawn tables, read at run time)
// DC-DEFAULT: DSV-691 (proposed)

use std::time::Instant;

use dc_bute::GameRoomData;
use dc_dserver::coop_rom::CoopPlan;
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

// SPEC: DSERVER_PIPE.md Â§3.2 (room line)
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

/// One step of the room and its client: the server's wall time (microseconds) and the bytes sent to the client.
fn step(server: &mut Server<u32>, p: &mut Peer, now: u32) -> (u64, usize) {
    for d in p.client.poll(now) {
        p.up.send(now, d);
    }
    let t0 = Instant::now();
    for d in p.up.deliver(now) {
        server.handle_datagram(now, 1, &d);
    }
    let out = server.poll(now);
    let us = t0.elapsed().as_micros() as u64;
    let mut sent = 0;
    for o in out {
        if let Output::Transmit { bytes, .. } = o {
            sent += bytes.len();
            p.down.send(now, bytes);
        }
    }
    for d in p.down.deliver(now) {
        p.client.handle_datagram(now, &d);
    }
    (us, sent)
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
    let mut cfg = ServerTuning {
        tick_hz: TICK_HZ,
        ..ServerTuning::default()
    };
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

/// The live servers' tick rate (the deployment's `dserver.tick_hz`).
const TICK_HZ: u32 = 30;

#[allow(dead_code)] // printed
#[derive(Debug, Default)]
struct Load {
    ticks: usize,
    mean_us: f64,
    p95_us: u64,
    worst_us: u64,
    alive_mean: f64,
    alive_most: usize,
    ai_steps: u64,
    ai_step_mean_us: f64,
    ai_step_worst_us: u64,
    nav_share: f64,
    sight_share: f64,
    rays_per_step: f64,
    bytes_per_s: f64,
}

fn measure(
    rom: &std::path::Path,
    key: &str,
    w: &WorldInfo,
    goal: u32,
    round: i32,
    coop: &[(&str, &str)],
) -> Load {
    let start = round.to_string();
    let mut all = vec![("start_round", start.as_str())];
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
    // to the round, then 30 s for the AI to pile up
    let mut began = None;
    while now < 300_000 {
        p.client.set_height(human[1]);
        p.client.walk_to(Some(human), 100_000.0);
        step(&mut server, &mut p, now);
        now += 10;
        let c = server.game().coop().unwrap();
        assert!(c.stage.is_none(), "the mission ended");
        if c.round as i32 >= round {
            let at = *began.get_or_insert(now);
            if now >= at + 30_000 {
                break;
            }
        }
    }
    let nav0 = server.game().coop_nav_stats().unwrap_or_default();
    let (steps0, step_us0, rays0, ray_ns0) = {
        let p = &server.game().coop().unwrap().prof;
        (p.steps, p.step_us, p.rays.get(), p.ray_ns.get())
    };
    let tick_ms = 1000 / TICK_HZ;
    let mut buckets: Vec<u64> = Vec::new();
    let (mut sent, mut alive_sum, mut samples, mut most) = (0usize, 0usize, 0usize, 0usize);
    let end = now + 120_000;
    let first = now;
    while now < end {
        p.client.set_height(human[1]);
        p.client.walk_to(Some(human), 100_000.0);
        let (us, bytes) = step(&mut server, &mut p, now);
        let b = ((now - first) / tick_ms) as usize;
        if buckets.len() <= b {
            buckets.resize(b + 1, 0);
        }
        buckets[b] += us;
        sent += bytes;
        now += 5;
        if now.is_multiple_of(100) {
            let a = server.game().coop().unwrap().alive();
            alive_sum += a;
            samples += 1;
            most = most.max(a);
        }
    }
    let c = server.game().coop().unwrap();
    assert!(c.stage.is_none(), "the mission ended");
    let nav = server.game().coop_nav_stats().unwrap_or_default();
    let steps = c.prof.steps - steps0;
    let step_us = c.prof.step_us - step_us0;
    let mut sorted = buckets.clone();
    sorted.sort_unstable();
    Load {
        ticks: buckets.len(),
        mean_us: buckets.iter().sum::<u64>() as f64 / buckets.len() as f64,
        p95_us: sorted[sorted.len() * 95 / 100],
        worst_us: *sorted.last().unwrap(),
        alive_mean: alive_sum as f64 / samples as f64,
        alive_most: most,
        ai_steps: steps,
        ai_step_mean_us: step_us as f64 / steps.max(1) as f64,
        ai_step_worst_us: c.prof.step_max_us,
        nav_share: (nav.busy_us - nav0.busy_us) as f64 / step_us.max(1) as f64,
        sight_share: (c.prof.ray_ns.get() - ray_ns0) as f64 / 1000.0 / step_us.max(1) as f64,
        rays_per_step: (c.prof.rays.get() - rays0) as f64 / steps.max(1) as f64,
        bytes_per_s: sent as f64 / 120.0,
    }
}

/// DSV-691: the server's cost at the rows' limit against the old 12 (a measurement: printed, not asserted beyond the
/// run's own sanity).
#[test]
#[ignore = "a measurement: run in release with --ignored"]
fn rom_cabin_fever_ai_load_at_the_rows_limit() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some((key, w)) = round_world(&rom) else {
        println!("skipped: no co-op round world");
        return;
    };
    let vfs = RezVfs::new(&rom);
    let doc = dc_dserver::coop_rom::find_gms(&vfs, &key, &w.announce).expect("the GMS");
    println!("tick {TICK_HZ} Hz: budget {} us", 1_000_000 / TICK_HZ);
    for goal in [1u32, 2] {
        let plan = CoopPlan::from_gms(&doc, goal);
        let sends: Vec<(i32, u32)> = plan
            .rounds
            .iter()
            .filter(|r| r.round as usize <= plan.last_round())
            .map(|r| (r.round, r.groups.iter().map(|g| g.count).sum()))
            .collect();
        println!("difficulty {goal}: AI per round {sends:?}");
        let rounds: Vec<i32> = match std::env::var("LOAD_ROUND")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            Some(r) => vec![r],
            None => {
                let most = sends.iter().map(|s| s.1).max().unwrap();
                vec![sends.iter().find(|s| s.1 == most).unwrap().0]
            }
        };
        for round in rounds {
            for (label, coop) in [("rows", vec![]), ("ceiling 12", vec![("max_alive", "12")])] {
                let l = measure(&rom, &key, &w, goal, round, &coop);
                println!("difficulty {goal} round {round} {label}: {l:#?}");
                assert!(l.alive_most > 0);
            }
        }
    }
}
