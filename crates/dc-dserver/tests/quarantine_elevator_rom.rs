//! The Quarantine world's elevator doors (DSV-740): in a Quarantine room the world's statements move them. The start
//! texts lock both elevators (the inner bar gates down) and open them after two minutes; a player in the elevator's
//! touch box opens its outer wings, which close a little after he leaves; a human holding the use key in the lock box
//! for its time locks the elevator (the bar gates come down) and, a moment later, opens it again; an infected player
//! cannot work the box. Objects are found by their shape (statement doors, their direction, the boxes), not by name.
use dc_dserver::doors::{OpenBy, TurnKind};
use dc_dserver::rom_tables::RomTables;
use dc_dserver::session::{Output, Server, ServerTuning};
use dc_dserver::synth_client::{SynthClient, SynthConfig};
use dc_dserver::world::{load_from_rom, NameForm, WORLD_ARCHIVE, WORLD_EXT};
use dc_net_engine::sim::{Faults, SimChannel};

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
        if let Output::Transmit { to, bytes } = o {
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

/// The `Worlds\<name>` argument of the archive's world whose file name is `stem` + the world extension.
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

fn peers(lo: [f32; 3], hi: [f32; 3], names: &[(u32, &str)], class: u8) -> Vec<Peer> {
    names
        .iter()
        .map(|&(addr, name)| {
            let mut c = SynthConfig::named(name);
            c.box_bounds = Some((lo, hi));
            c.walk_step = 0.0;
            c.mode_class_hint = Some(class);
            Peer {
                addr,
                client: SynthClient::new(c),
                up: SimChannel::new(addr as u64 * 2 + 1, Faults::clean(2)),
                down: SimChannel::new(addr as u64 * 2 + 2, Faults::clean(2)),
            }
        })
        .collect()
}

fn run(server: &mut Server<u32>, peers: &mut [Peer], now: &mut u32, ms: u32) {
    let until = *now + ms;
    while *now < until {
        step(server, peers, *now);
        *now += 5;
    }
}

/// Peer `i` walks to `at` (held there) over `ms`.
fn stand_at(
    server: &mut Server<u32>,
    peers: &mut [Peer],
    i: usize,
    now: &mut u32,
    at: [f32; 3],
    ms: u32,
) {
    let until = *now + ms;
    while *now < until {
        peers[i].client.set_height(at[1]);
        peers[i].client.walk_to(Some(at), 100_000.0);
        step(server, peers, *now);
        *now += 5;
    }
}

/// Peer `i` presses the use key (no drop in reach) and the room runs on for `ms`.
fn press_use(
    server: &mut Server<u32>,
    peers: &mut [Peer],
    i: usize,
    now: &mut u32,
    at: [f32; 3],
    ms: u32,
) {
    let mut b = dc_wire::udp::BitWriter::new();
    b.write_u16(0xffff).write_u8(0);
    peers[i].client.send_raw_shell(0x59, &b);
    stand_at(server, peers, i, now, at, ms);
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn mid(lo: [f32; 3], hi: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]))
}

/// (wanted open, open fraction to the hundredth) of the server's door `i`.
fn door(server: &Server<u32>, i: usize) -> (bool, f32) {
    let d = &server.doors()[i];
    (
        d.want,
        (d.offset / d.info.dist.max(1.0) * 100.0).round() / 100.0,
    )
}

#[test]
fn rom_quarantine_elevator_doors_follow_the_worlds_statements() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some(arg) = world_arg(&rom, "OVERDOSE") else {
        println!("skipped: no Overdose world");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("Overdose");
    let Some(line) = room_line(&rom, "QRT", &arg) else {
        println!("skipped: no Quarantine room on the world");
        return;
    };
    // the lock boxes: the activation boxes of the Quarantine game type, the humans' only
    let boxes: Vec<_> = w
        .mission
        .activates
        .iter()
        .filter(|a| a.game_type == Some(dc_dserver::world::WORD_GAME_QUARANTINE))
        .collect();
    assert_eq!(boxes.len(), 2, "two lock boxes");
    assert!(boxes
        .iter()
        .all(|a| a.team == Some(dc_dserver::world::WORD_TEAM_HUMANS)));
    let lock = boxes[0];

    let (lo, hi) = (w.extent_min, w.extent_max);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.fall.enabled = false;
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(0, &line));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    assert!(server.handle_line(0, "user 8 3 99 0 120 Erin"));
    let mut peers = peers(lo, hi, &[(1, "Dave"), (2, "Erin")], 11);
    let mut now = 0u32;
    while now < 30_000 && peers.iter().any(|p| p.client.life_state() != 1) {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    run(&mut server, &mut peers, &mut now, 3000);

    // DSV-740: the elevator doors move by the statements; the bar gates near the lock box move up and down
    let msg: Vec<usize> = (0..server.doors().len())
        .filter(|&i| server.doors()[i].info.open_by == OpenBy::Message)
        .collect();
    assert_eq!(msg.len(), 8, "eight statement doors");
    let near = |i: usize| {
        dist(
            mid(server.doors()[i].info.lo, server.doors()[i].info.hi),
            lock.pos,
        ) < 300.0
    };
    let gates: Vec<usize> = msg
        .iter()
        .copied()
        .filter(|&i| near(i) && server.doors()[i].info.dir[1].abs() > 0.9)
        .collect();
    let wings: Vec<usize> = msg
        .iter()
        .copied()
        .filter(|&i| near(i) && server.doors()[i].info.dir[1].abs() < 0.1)
        .collect();
    assert_eq!(gates.len(), 2, "an upper and a lower bar gate");
    assert_eq!(wings.len(), 2, "two outer wings");
    let (upper, lower) =
        if server.doors()[gates[0]].info.lo[1] > server.doors()[gates[1]].info.lo[1] {
            (gates[0], gates[1])
        } else {
            (gates[1], gates[0])
        };
    assert!(
        server.doors()[upper].info.dir[1] < -0.9,
        "the upper gate comes down"
    );
    assert!(
        server.doors()[lower].info.dir[1] > 0.9,
        "the lower gate comes up"
    );
    let var = |server: &Server<u32>| -> Vec<f32> {
        server
            .world_statements()
            .net
            .vars
            .values()
            .copied()
            .collect()
    };
    // the start texts lock the elevators: the gates are closing the doorway
    for &g in &gates {
        assert_eq!(door(&server, g), (true, 1.0), "a gate down at the start");
    }
    assert!(
        var(&server).iter().all(|v| *v == 1.0),
        "both elevators locked: {:?}",
        var(&server)
    );
    println!("start: gates down, lock variables {:?}", var(&server));

    // two minutes in, the statements open the elevators
    let wait = 122_000u32.saturating_sub(now);
    run(&mut server, &mut peers, &mut now, wait);
    for &g in &gates {
        assert_eq!(
            door(&server, g),
            (false, 0.0),
            "a gate up after two minutes"
        );
    }
    assert!(var(&server).iter().all(|v| *v == 0.0));
    let humans: Vec<usize> = (0..2)
        .filter(|&i| {
            server.game().players().values().any(|p| {
                p.name8 == [&b"Dave"[..], &b"Erin"[..]][i]
                    && p.team == dc_dserver::game::infect::HUMANS
            })
        })
        .collect();
    let infected: Vec<usize> = (0..2).filter(|i| !humans.contains(i)).collect();
    assert_eq!(
        (humans.len(), infected.len()),
        (1, 1),
        "one human, one infected"
    );
    let (h, z) = (humans[0], infected[0]);

    // the touch box in front of the elevator: the wings open while the human stands in it, close after he leaves
    let touch = w
        .triggers
        .iter()
        .filter(|t| t.touch)
        .min_by(|a, b| dist(a.pos, lock.pos).total_cmp(&dist(b.pos, lock.pos)))
        .expect("a touch box");
    stand_at(&mut server, &mut peers, h, &mut now, touch.pos, 4000);
    for &d in &wings {
        assert_eq!(
            door(&server, d),
            (true, 1.0),
            "a wing open while the human stands in the box"
        );
    }
    let away = [touch.pos[0] + 300.0, touch.pos[1], touch.pos[2]];
    stand_at(&mut server, &mut peers, h, &mut now, away, 4000);
    for &d in &wings {
        assert_eq!(
            door(&server, d),
            (false, 0.0),
            "a wing closed after the human left"
        );
    }

    // the infected player at the lock box: the use key does nothing
    press_use(&mut server, &mut peers, z, &mut now, lock.pos, 2500);
    assert!(
        var(&server).iter().all(|v| *v == 0.0),
        "the infected cannot lock"
    );
    stand_at(&mut server, &mut peers, z, &mut now, away, 500);
    // the human holds the use key in the box for its time: the elevator locks, the gates come down
    press_use(&mut server, &mut peers, h, &mut now, lock.pos, 2500);
    assert!(var(&server).contains(&1.0), "locked: {:?}", var(&server));
    for &g in &gates {
        assert_eq!(door(&server, g), (true, 1.0), "a gate down after the lock");
    }
    // standing on without a press does not open it again; a second press does
    stand_at(&mut server, &mut peers, h, &mut now, lock.pos, 2000);
    assert!(var(&server).contains(&1.0));
    press_use(&mut server, &mut peers, h, &mut now, lock.pos, 2500);
    assert!(
        var(&server).iter().all(|v| *v == 0.0),
        "open again: {:?}",
        var(&server)
    );
    for &g in &gates {
        assert_eq!(
            door(&server, g),
            (false, 0.0),
            "a gate up after the second press"
        );
    }
    println!("lock box: the human locks and opens the elevator, the infected cannot");
}

/// DSV-742: in a Quarantine room the world's light groups reach the clients: each with the state the start texts leave,
/// and a light switch's use flips its room's group on the server and on the client.
#[test]
fn rom_quarantine_light_switches_switch_the_light_groups_on_the_clients() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some(arg) = world_arg(&rom, "OVERDOSE") else {
        println!("skipped: no Overdose world");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("Overdose");
    let Some(line) = room_line(&rom, "QRT", &arg) else {
        println!("skipped: no Quarantine room on the world");
        return;
    };
    let (lo, hi) = (w.extent_min, w.extent_max);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.fall.enabled = false;
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(0, &line));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    let mut peers = peers(lo, hi, &[(1, "Dave")], 11);
    let mut now = 0u32;
    while now < 30_000 && peers[0].client.life_state() != 1 {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    run(&mut server, &mut peers, &mut now, 2000);
    let groups = w.mission.lights.len();
    assert_eq!(groups, 2, "two light groups");
    let seen = |peers: &[Peer]| peers[0].client.seen.light_groups.clone();
    let start = seen(&peers);
    assert_eq!(start.len(), groups, "the client has every group's state");
    let server_on = server.world_statements().net.lights_on.clone();
    assert_eq!(start.iter().map(|g| g.1).collect::<Vec<_>>(), server_on);
    println!("start: groups on {server_on:?}");
    let switches: Vec<_> = server
        .turns()
        .iter()
        .filter(|t| t.info.kind == TurnKind::Switch)
        .map(|t| t.info.clone())
        .collect();
    assert_eq!(switches.len(), 2);
    for sw in &switches {
        let before = seen(&peers);
        let mut at = mid(sw.lo, sw.hi);
        at[1] -= 60.0;
        stand_at(&mut server, &mut peers, 0, &mut now, at, 500);
        press_use(&mut server, &mut peers, 0, &mut now, at, 1500);
        let after = seen(&peers);
        let flipped: Vec<usize> = (0..groups).filter(|&k| before[k].1 != after[k].1).collect();
        assert_eq!(flipped.len(), 1, "one group flips: {before:?} -> {after:?}");
        assert_eq!(
            after.iter().map(|g| g.1).collect::<Vec<_>>(),
            server.world_statements().net.lights_on
        );
    }
    println!("each switch flips its room's group on the client");
}

/// A bound bar: object, name, file place, door shift, hit points.
type Bar = (u16, Vec<u8>, [f32; 3], [f32; 3], f32);

/// DSV-743: the bars of the upper bar gate move with it, an infected player's claws break them stage by stage (each
/// stage with the file's hit points, the next one shown by the dead one's statements, on the server and on the
/// client), the second stage's death locks the elevator's switch box and the last one shows the broken bars. Found by
/// the gate's attachment list, not by name.
#[test]
fn rom_quarantine_bars_move_with_the_gate_and_the_claws_break_them() {
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some(arg) = world_arg(&rom, "OVERDOSE") else {
        println!("skipped: no Overdose world");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("Overdose");
    let Some(line) = room_line(&rom, "QRT", &arg) else {
        println!("skipped: no Quarantine room on the world");
        return;
    };
    let lock_i = w
        .mission
        .activates
        .iter()
        .position(|a| a.game_type == Some(dc_dserver::world::WORD_GAME_QUARANTINE))
        .expect("a lock box");
    let lock = w.mission.activates[lock_i].clone();
    let (lo, hi) = (w.extent_min, w.extent_max);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.fall.enabled = false;
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(0, &line));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    assert!(server.handle_line(0, "user 8 3 99 0 120 Erin"));
    let mut peers = peers(lo, hi, &[(1, "Dave"), (2, "Erin")], 11);
    let mut now = 0u32;
    while now < 30_000 && peers.iter().any(|p| p.client.life_state() != 1) {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    run(&mut server, &mut peers, &mut now, 3000);

    // the gate whose attachment list holds breakables: the upper bar gate of the lock box's elevator
    let gate = (0..server.doors().len())
        .filter(|&i| server.doors()[i].info.open_by == OpenBy::Message)
        .filter(|&i| {
            dist(
                mid(server.doors()[i].info.lo, server.doors()[i].info.hi),
                lock.pos,
            ) < 300.0
        })
        .find(|&i| {
            w.mission.door_attach.iter().any(|(n, list)| {
                n.eq_ignore_ascii_case(&server.doors()[i].info.name)
                    && list.iter().any(|a| w.destructibles.breakable(a).is_some())
            })
        })
        .expect("a gate with breakable attachments");
    let list = w
        .mission
        .door_attach
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(&server.doors()[gate].info.name))
        .map(|(_, l)| l.clone())
        .unwrap();
    let in_list = |n: &[u8]| list.iter().any(|a| a.eq_ignore_ascii_case(n));
    let alive = |server: &Server<u32>| -> Vec<Bar> {
        server
            .game()
            .breakables()
            .iter()
            .filter(|b| !b.dead && in_list(&b.name))
            .map(|b| (b.obj, b.name.clone(), b.pos, b.shift, b.hit_points))
            .collect()
    };
    // the start texts lock the elevator: the gate is down and its bars came down with it, on the client too
    assert_eq!(
        door(&server, gate),
        (true, 1.0),
        "the gate down at the start"
    );
    let d = &server.doors()[gate];
    let down = [0, 1, 2].map(|k| d.info.dir[k] * d.offset);
    let first = alive(&server);
    assert!(!first.is_empty(), "the first bar stage is bound");
    for (obj, _, pos, shift, _) in &first {
        assert!(
            dist(*shift, down) < 0.5,
            "a bar moved with the gate: {shift:?} vs {down:?}"
        );
        let seen = peers[0].client.seen.objects[obj]
            .pos
            .expect("a position record");
        let want = [0, 1, 2].map(|k| pos[k] + shift[k]);
        assert!(
            dist(seen, want) < 0.5,
            "the client has the bar down: {seen:?} vs {want:?}"
        );
    }
    println!(
        "start: {} bars came down {:.0} units with the gate, hit points {}",
        first.len(),
        -down[1],
        first[0].4
    );

    // after the outbreak: the infected player swings his claws at a bar until it breaks
    let wait = 122_000u32.saturating_sub(now);
    run(&mut server, &mut peers, &mut now, wait);
    let z = (0..2)
        .find(|&i| {
            server.game().players().values().any(|p| {
                p.name8 == [&b"Dave"[..], &b"Erin"[..]][i]
                    && p.team != dc_dserver::game::infect::HUMANS
            })
        })
        .expect("an infected player");
    let h = 1 - z;
    // the human locks the elevator again: the gate and its bars come down
    press_use(&mut server, &mut peers, h, &mut now, lock.pos, 2500);
    assert_eq!(
        door(&server, gate),
        (true, 1.0),
        "the gate down after the lock"
    );
    let bars = alive(&server);
    let (obj, name, pos, shift, hp) = bars[0].clone();
    let at = [0, 1, 2].map(|k| pos[k] + shift[k]);
    let stand = [at[0] + 40.0, at[1] - 20.0, at[2]];
    stand_at(&mut server, &mut peers, z, &mut now, stand, 500);
    let mut swings = 0;
    while swings < 400
        && server
            .game()
            .breakables()
            .iter()
            .any(|b| b.obj == obj && !b.dead)
    {
        peers[z].client.fire_at_point(obj, at, true);
        swings += 1;
        stand_at(&mut server, &mut peers, z, &mut now, stand, 600);
    }
    assert!(
        server
            .game()
            .breakables()
            .iter()
            .any(|b| b.obj == obj && b.dead),
        "the claws broke the bar ({swings} swings)"
    );
    println!("the claws broke a bar of {hp} hit points in {swings} swings");
    run(&mut server, &mut peers, &mut now, 500);
    // its statements show the second stage, bound with the file's hit points and down with the gate
    let second: Vec<_> = alive(&server)
        .into_iter()
        .filter(|b| !bars.iter().any(|f| f.0 == b.0))
        .collect();
    assert_eq!(second.len(), 1, "one second-stage bar shown");
    let (obj2, name2, pos2, shift2, hp2) = second[0].clone();
    assert!(hp2 > hp, "the next stage is stronger: {hp2} > {hp}");
    assert!(
        dist(shift2, down) < 0.5,
        "the next stage is down with the gate"
    );
    let seen2 = &peers[h].client.seen.objects[&obj2];
    let want2 = [0, 1, 2].map(|k| pos2[k] + shift2[k]);
    assert!(
        dist(seen2.pos.unwrap_or(seen2.create_pos), want2) < 0.5,
        "the client has the next stage at the gate"
    );
    assert!(
        !server.world_statements().net.activate_locked[lock_i],
        "the box is not locked by the first stage"
    );
    // the second stage's death locks the switch box; the third stage comes
    assert!(server.harness_break(now, &name2));
    run(&mut server, &mut peers, &mut now, 500);
    assert!(
        server.world_statements().net.activate_locked[lock_i],
        "the second stage's death locks the switch box"
    );
    let third: Vec<_> = alive(&server)
        .into_iter()
        .filter(|b| b.0 != obj2 && !bars.iter().any(|f| f.0 == b.0))
        .collect();
    assert_eq!(third.len(), 1, "one third-stage bar shown");
    assert!(third[0].4 > hp2);
    println!(
        "stages: {hp} -> {hp2} -> {} hit points; the second stage's death locked the switch box",
        third[0].4
    );
    // the claws on the third stage, by the ray alone (the real client names no object for a world-model hit): the
    // third stage keeps only the ends of the bar (its middle is bent away), so the claws reach it low, near its foot
    let (obj3, _, pos3, shift3, hp3) = third[0].clone();
    // (the bent bar is thin: its foot lies 3 units off the first stage's centre line; a scan found it)
    let at3 = [
        pos3[0] + shift3[0],
        pos3[1] + shift3[1] - 44.0,
        pos3[2] + shift3[2] + 3.0,
    ];
    let middle = [0, 1, 2].map(|k| pos3[k] + shift3[k]);
    let alive3 = |server: &Server<u32>| {
        server
            .game()
            .breakables()
            .iter()
            .any(|b| b.obj == obj3 && !b.dead)
    };
    // at its middle the claws pass through
    for _ in 0..5 {
        peers[z].client.fire_at_point(obj3, middle, false);
        stand_at(&mut server, &mut peers, z, &mut now, stand, 600);
    }
    let hp_mid = server
        .game()
        .breakables()
        .iter()
        .find(|b| b.obj == obj3)
        .map(|b| b.left);
    assert_eq!(
        hp_mid,
        Some(hp3),
        "the third stage's bent middle takes no claw"
    );
    let mut swings3 = 0;
    while swings3 < 100 && alive3(&server) {
        peers[z].client.fire_at_point(obj3, at3, false);
        swings3 += 1;
        stand_at(&mut server, &mut peers, z, &mut now, stand, 500);
    }
    assert!(
        !alive3(&server),
        "the claws broke the third stage at its foot ({swings3} swings)"
    );
    run(&mut server, &mut peers, &mut now, 500);
    println!(
        "third stage ({hp3} hit points): {swings3} swings at its foot; the switch box locked after it: {}",
        server.world_statements().net.activate_locked[lock_i]
    );
    let _ = name;
}

/// DSV-746, on the real room line: a Quarantine room below two humans keeps its round (no early end: a living human
/// is counted) and its outbreak waits for a second human, who is picked once he is in; two and three players get one
/// infected at the outbreak and play on.
#[test]
fn rom_quarantine_small_rooms_wait_for_the_outbreak_and_keep_the_round() {
    use dc_dserver::game::RoundPhase;
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some(arg) = world_arg(&rom, "OVERDOSE") else {
        println!("skipped: no Overdose world");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("Overdose");
    let Some(line) = room_line(&rom, "QRT", &arg) else {
        println!("skipped: no Quarantine room on the world");
        return;
    };
    let (lo, hi) = (w.extent_min, w.extent_max);
    let names: [(u32, &str); 4] = [(1, "Dave"), (2, "Erin"), (3, "Finn"), (4, "Gail")];
    for n in 1..=3usize {
        let mut cfg = ServerTuning::default();
        cfg.game.move_check = false;
        cfg.game.fall.enabled = false;
        let mut server = Server::with_tables(cfg, w.clone(), tables.clone(), 0);
        assert!(server.handle_line(0, &line));
        for (k, (_, name)) in names.iter().take(n).enumerate() {
            assert!(server.handle_line(0, &format!("user {} 3 99 0 120 {name}", 7 + k)));
        }
        let mut peers = peers(lo, hi, &names[..n], 11);
        let mut now = 0u32;
        while now < 30_000 && peers.iter().any(|p| p.client.life_state() != 1) {
            step(&mut server, &mut peers, now);
            now += 5;
        }
        run(&mut server, &mut peers, &mut now, 3000);
        // the start texts shut the vertical statement gates whatever the room's size
        let gates: Vec<usize> = (0..server.doors().len())
            .filter(|&i| {
                let d = &server.doors()[i].info;
                d.open_by == OpenBy::Message && d.dir[1].abs() > 0.9
            })
            .collect();
        assert!(!gates.is_empty());
        let down = gates
            .iter()
            .filter(|&&g| door(&server, g) == (true, 1.0))
            .count();
        println!(
            "{n} player(s): {down} of {} bar gates down at {} s",
            gates.len(),
            now / 1000
        );
        // the countdown is 20 s from the round start; well past it
        run(&mut server, &mut peers, &mut now, 27_000);
        let infected = server.game().infect().infected.len();
        assert_eq!(
            infected,
            usize::from(n >= 2),
            "{n} players: infected at the outbreak"
        );
        // 61 s and more: the round runs on (no team counted out while its players live)
        run(&mut server, &mut peers, &mut now, 40_000);
        assert!(
            matches!(server.game().phase(), RoundPhase::Running { .. }),
            "{n} players: the round runs at {} s: {:?}",
            now / 1000,
            server.game().phase()
        );
        assert_eq!(server.game().round_no(), 1);
        if n == 1 {
            // a second player joins: the waiting outbreak picks one of the two
            let (_, name) = names[1];
            assert!(server.handle_line(0, &format!("user 8 3 99 0 120 {name}")));
            let mut late = self::peers(lo, hi, &names[1..2], 11);
            peers.append(&mut late);
            let until = now + 30_000;
            while now < until && server.game().infect().infected.is_empty() {
                step(&mut server, &mut peers, now);
                now += 5;
            }
            assert_eq!(
                server.game().infect().infected.len(),
                1,
                "the late outbreak"
            );
            assert!(matches!(server.game().phase(), RoundPhase::Running { .. }));
        }
        println!(
            "{n} player(s): {infected} infected at the outbreak, round 1 running at {} s",
            now / 1000
        );
    }
}

/// The room line the lobby writes for mode `key` on the world `arg`.
fn room_line(rom: &std::path::Path, key: &str, arg: &str) -> Option<String> {
    let vfs = dc_rez::RezVfs::new(rom);
    let gr = dc_bute::GameRoomData::from_vfs(&vfs).ok()?;
    let unq = |s: &str| s.trim().trim_matches('"').to_string();
    let mode = gr.modes(false).iter().position(|m| {
        m.get("Key")
            .is_some_and(|k| unq(k).eq_ignore_ascii_case(key))
    })?;
    let base = |p: &str| {
        let n = p.replace('/', "\\").to_ascii_uppercase();
        let b = n.rsplit('\\').next().unwrap_or(&n).to_string();
        b.strip_suffix(WORLD_EXT).map(str::to_string).unwrap_or(b)
    };
    let want = base(arg);
    for (i, m) in gr.maps().iter().enumerate() {
        if !m.contains_key(&format!("GMS_{key}")) {
            continue;
        }
        let (_md, doc) = dc_bute::gms_file_with_vfs(&vfs, &gr, i, mode, false);
        if doc
            .get_str("MapInfo", "Map")
            .is_some_and(|w| base(&unq(w)) == want)
        {
            let cfg = dc_bute::RoomConfig {
                map: i,
                mode,
                ..dc_bute::RoomConfig::default()
            };
            return Some(dc_bute::room_line_with_vfs(
                &vfs,
                &gr,
                &cfg,
                &dc_bute::RoomOptions::default(),
            ));
        }
    }
    None
}

/// The worlds the ROM gives a Quarantine row (`GMS_QRT`): (map key, world argument, room line).
fn quarantine_worlds(rom: &std::path::Path) -> Vec<(String, String, String)> {
    let vfs = dc_rez::RezVfs::new(rom);
    let Ok(gr) = dc_bute::GameRoomData::from_vfs(&vfs) else {
        return Vec::new();
    };
    let unq = |s: &str| s.trim().trim_matches('"').to_string();
    let Some(mode) = gr.modes(false).iter().position(|m| {
        m.get("Key")
            .is_some_and(|k| unq(k).eq_ignore_ascii_case("QRT"))
    }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, m) in gr.maps().iter().enumerate() {
        if !m.contains_key("GMS_QRT") {
            continue;
        }
        let (_md, doc) = dc_bute::gms_file_with_vfs(&vfs, &gr, i, mode, false);
        let Some(world) = doc.get_str("MapInfo", "Map").map(unq) else {
            continue;
        };
        let n = world.replace('/', "\\").to_ascii_uppercase();
        let b = n.rsplit('\\').next().unwrap_or(&n).to_string();
        let stem = b.strip_suffix(WORLD_EXT).map(str::to_string).unwrap_or(b);
        let Some(arg) = world_arg(rom, &stem) else {
            continue;
        };
        let cfg = dc_bute::RoomConfig {
            map: i,
            mode,
            ..dc_bute::RoomConfig::default()
        };
        let line = dc_bute::room_line_with_vfs(&vfs, &gr, &cfg, &dc_bute::RoomOptions::default());
        out.push((m.get("Key").map(|k| unq(k)).unwrap_or_default(), arg, line));
    }
    out
}

/// Every Quarantine world of the ROM runs its statements through a round: two players, past the outbreak and the
/// two-minute reopen. No statement is counted skipped and none addresses a name the world lacks. DSV-750: a word no
/// part of the server acts on is filed `NotHandled` and counted apart; the test lists them (word > target kind).
#[test]
fn rom_quarantine_worlds_run_their_statements() {
    use dc_dserver::script::Taken;
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let worlds = quarantine_worlds(&rom);
    if worlds.is_empty() {
        println!("skipped: no Quarantine world");
        return;
    }
    let (tables, _) = RomTables::load(&rom);
    for (key, arg, line) in &worlds {
        let w = load_from_rom(&rom, arg, NameForm::Listed, None).expect("the world");
        // the names a statement may address: every named object of the file
        let (_, bytes) =
            dc_dserver::world::world_bytes_from_rom(&rom, arg).expect("the world bytes");
        let file = dc_world::World::parse(&bytes).expect("the world parses");
        let names: std::collections::BTreeMap<Vec<u8>, String> = file
            .objects
            .iter()
            .filter_map(|o| {
                o.name()
                    .map(|n| (n.to_ascii_lowercase(), format!("{:?}", o.role)))
            })
            .collect();
        let mut cfg = ServerTuning::default();
        cfg.game.move_check = false;
        cfg.game.fall.enabled = false;
        let mut server = Server::with_tables(cfg, w.clone(), tables.clone(), 0);
        server.trace_world_statements();
        assert!(server.handle_line(0, line));
        let two: [(u32, &str); 2] = [(1, "Dave"), (2, "Erin")];
        for (k, (_, name)) in two.iter().enumerate() {
            assert!(server.handle_line(0, &format!("user {} 3 99 0 120 {name}", 7 + k)));
        }
        let mut peers = peers(w.extent_min, w.extent_max, &two, 11);
        let mut now = 0u32;
        let mut kept = Vec::new();
        while now < 150_000 {
            step(&mut server, &mut peers, now);
            kept.extend(server.take_statement_trace());
            now += 5;
        }
        let mut kinds: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for t in &kept {
            let role = names
                .get(&t.target.to_ascii_lowercase())
                .map_or("-", String::as_str);
            *kinds.entry(format!("{:?} {role}", t.taken)).or_default() += 1;
        }
        let net = &server.world_statements().net;
        let unread: Vec<String> = kept
            .iter()
            .filter(|t| t.taken == Taken::Unread || t.taken == Taken::Count(false))
            .map(|t| {
                format!(
                    "{} {}",
                    String::from_utf8_lossy(&t.target),
                    String::from_utf8_lossy(&t.word)
                )
            })
            .collect();
        let nobody: Vec<String> = kept
            .iter()
            .filter(|t| {
                t.taken == Taken::Object && !names.contains_key(&t.target.to_ascii_lowercase())
            })
            .map(|t| {
                format!(
                    "{} {}",
                    String::from_utf8_lossy(&t.target),
                    String::from_utf8_lossy(&t.word)
                )
            })
            .collect();
        let mut not_handled: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for t in kept.iter().filter(|t| t.taken == Taken::NotHandled) {
            let role = names
                .get(&t.target.to_ascii_lowercase())
                .map_or("-", String::as_str);
            *not_handled
                .entry(format!("{} > {role}", String::from_utf8_lossy(&t.word)))
                .or_default() += 1;
        }
        assert_eq!(
            net.not_handled as usize,
            not_handled.values().sum::<usize>(),
            "{key}: the not-handled count is the trace's"
        );
        println!(
            "{key} ({arg}): {} statements run in 150 s {kinds:?}, {} skipped, {} client-only, {} not handled {not_handled:?}, unread {unread:?}, to no object {nobody:?}; infected {}",
            kept.len(),
            net.skipped,
            net.client_only,
            net.not_handled,
            server.game().infect().infected.len()
        );
        assert!(!kept.is_empty(), "{key}: the start statements ran");
        // DSV-783: the global light's words change the light every client gets (only where the world sends them)
        let sun_words = kept.iter().filter(|t| t.taken == Taken::Sun).count();
        let file = w.global_light.map(|l| (l.colour, l.extra));
        for p in &peers {
            let got = p.client.seen.dir_light.map(|(_, _, c, e)| (c, e));
            if sun_words > 0 {
                assert!(
                    got.is_some() && got != file,
                    "{key}: the light as the statements left it"
                );
            } else {
                assert_eq!(got, file, "{key}: the file's light");
            }
        }
        println!("{key}: {sun_words} global light statement(s); file light {file:?}");
        // DSV-784: the world-settings object's fog words change the fog variables every entering client gets (only
        // where the world sends them; here the start texts run before the clients are sent the world)
        let fog_words = kept.iter().filter(|t| t.taken == Taken::Fog).count();
        let fog_labels = ["fog_near_z", "fog_far_z", "fog_r", "fog_g", "fog_b"];
        let file_fog: Vec<(Vec<u8>, Vec<u8>)> = w
            .world_vars
            .iter()
            .filter(|v| fog_labels.contains(&v.label))
            .filter_map(|v| Some((v.name.clone()?, v.value.clone())))
            .collect();
        for p in &peers {
            let got: Vec<(Vec<u8>, Vec<u8>)> = file_fog
                .iter()
                .filter_map(|(n, _)| {
                    let v = p.client.seen.evars.iter().rev().find(|e| &e.1 == n)?;
                    Some((n.clone(), v.2.clone()))
                })
                .collect();
            assert_eq!(got.len(), file_fog.len(), "{key}: every fog variable sent");
            if fog_words > 0 {
                assert_ne!(got, file_fog, "{key}: the fog as the statements left it");
            } else {
                assert_eq!(got, file_fog, "{key}: the file's fog");
            }
        }
        println!(
            "{key}: {fog_words} fog statement(s), {} fog variable(s) named",
            file_fog.len()
        );
        // DSV-785: the lightmap factor reaches the entering clients only where the world's statement is in range (on
        // the ROM: Junk Flea and Warhead; the Two Towers statement has a component above 255)
        assert!(
            w.lightmap_factor_name.is_some(),
            "{key}: the lightmap factor's client name is found"
        );
        if let Some(n) = &w.lightmap_factor_name {
            let want = matches!(key.as_str(), "JunkFlea" | "Warhead");
            for p in &peers {
                let got = p.client.seen.evars.iter().any(|e| &e.1 == n);
                assert_eq!(got, want, "{key}: the lightmap factor sent");
            }
        }
        assert_eq!(net.skipped, 0, "{key}: skipped statements {unread:?}");
        assert!(
            nobody.is_empty(),
            "{key}: statements to no object {nobody:?}"
        );
    }
}

/// The state a round start leaves: every door (offset, wanted, locked), the brushes the clients get (by name:
/// visible, solid, place), the live bound breakables (by name: hit points left, door shift), the switch boxes' locks,
/// the light groups and the live kill volumes.
#[derive(Debug, Clone, PartialEq)]
struct RoundState {
    doors: Vec<(i32, bool, bool)>,
    brushes: Vec<(Vec<u8>, bool, bool, [i32; 3])>,
    bars: Vec<(Vec<u8>, i32, [i32; 3])>,
    boxes: Vec<bool>,
    lights: Vec<bool>,
    kill: Vec<usize>,
}

fn round_state(server: &Server<u32>) -> RoundState {
    let r = |v: f32| v.round() as i32;
    let mut brushes: Vec<_> = server
        .world_objects()
        .iter()
        .filter_map(|o| match o {
            dc_dserver::worldobj::WorldObject::Brush { brush, .. } => Some((
                brush.name.to_ascii_lowercase(),
                brush.visible,
                brush.solid,
                brush.pos.map(r),
            )),
            _ => None,
        })
        .collect();
    brushes.sort();
    let mut bars: Vec<_> = server
        .game()
        .breakables()
        .iter()
        .filter(|b| !b.dead)
        .map(|b| (b.name.to_ascii_lowercase(), r(b.left), b.shift.map(r)))
        .collect();
    bars.sort();
    let net = &server.world_statements().net;
    RoundState {
        doors: server
            .doors()
            .iter()
            .map(|d| (r(d.offset), d.want, d.locked))
            .collect(),
        brushes,
        bars,
        boxes: net.activate_locked.clone(),
        lights: net.lights_on.clone(),
        kill: server.active_kill_volumes().to_vec(),
    }
}

/// A Quarantine round that ends with its bars broken, its switch box locked and a light group switched starts the
/// next round as the first one started (DSV-747: the world's state is restored with the round, RND-5): doors, the
/// brushes the clients get, the bars and their stages, the switch boxes, the light groups and the kill volumes.
#[test]
fn rom_quarantine_next_round_starts_as_the_first() {
    use dc_dserver::game::RoundPhase;
    let rom = dc_rez::dc_rom::rom_or_skip!();
    let Some(arg) = world_arg(&rom, "OVERDOSE") else {
        println!("skipped: no Overdose world");
        return;
    };
    let (tables, _) = RomTables::load(&rom);
    let w = load_from_rom(&rom, &arg, NameForm::Listed, None).expect("Overdose");
    let Some(line) = room_line(&rom, "QRT", &arg) else {
        println!("skipped: no Quarantine room on the world");
        return;
    };
    let (lo, hi) = (w.extent_min, w.extent_max);
    let mut cfg = ServerTuning::default();
    cfg.game.move_check = false;
    cfg.game.fall.enabled = false;
    let mut server = Server::with_tables(cfg, w.clone(), tables, 0);
    assert!(server.handle_line(0, &line));
    assert!(server.handle_line(0, "user 7 3 99 0 120 Dave"));
    assert!(server.handle_line(0, "user 8 3 99 0 120 Erin"));
    let mut peers = peers(lo, hi, &[(1, "Dave"), (2, "Erin")], 11);
    let mut now = 0u32;
    let running =
        |server: &Server<u32>| matches!(server.game().phase(), RoundPhase::Running { .. });
    while now < 30_000 && !(running(&server) && peers.iter().all(|p| p.client.life_state() == 1)) {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    let r1_start = now;
    run(&mut server, &mut peers, &mut now, 3000);
    let first = round_state(&server);
    for t in server.take_statement_trace() {
        let s = String::from_utf8_lossy(&t.target).to_string();
        if s.to_ascii_lowercase().contains("light") {}
    }
    println!(
        "round 1 at 3 s: {} doors, {} brushes, {} live breakables, boxes {:?}, lights {:?}, {} kill volumes live",
        first.doors.len(),
        first.brushes.len(),
        first.bars.len(),
        first.boxes,
        first.lights,
        first.kill.len()
    );
    // past the two-minute reopen
    run(&mut server, &mut peers, &mut now, 125_000);
    let reopened = round_state(&server);
    assert_ne!(reopened.doors, first.doors, "the reopen moved the doors");
    // every bar of the gate and each stage after it: the stages come from the dead ones' statements
    let gate_bars: Vec<Vec<u8>> = w
        .mission
        .door_attach
        .iter()
        .flat_map(|(_, l)| l.iter())
        .filter(|a| w.destructibles.breakable(a).is_some())
        .map(|a| a.to_ascii_lowercase())
        .collect();
    assert!(!gate_bars.is_empty());
    for _ in 0..3 {
        let live: Vec<Vec<u8>> = server
            .game()
            .breakables()
            .iter()
            .filter(|b| !b.dead && gate_bars.contains(&b.name.to_ascii_lowercase()))
            .map(|b| b.name.clone())
            .collect();
        for n in live {
            assert!(server.harness_break(now, &n));
            run(&mut server, &mut peers, &mut now, 300);
        }
    }
    let broken = round_state(&server);
    assert!(
        broken.boxes.iter().any(|&l| l),
        "a second stage's death locked a switch box"
    );
    // a light group switched off by its switch
    let sw = server
        .turns()
        .iter()
        .find(|t| t.info.kind == TurnKind::Switch)
        .map(|t| t.info.clone())
        .expect("a light switch");
    let lights_before = server.world_statements().net.lights_on.clone();
    let mut at = mid(sw.lo, sw.hi);
    at[1] -= 60.0;
    stand_at(&mut server, &mut peers, 0, &mut now, at, 500);
    press_use(&mut server, &mut peers, 0, &mut now, at, 1500);
    assert_ne!(
        server.world_statements().net.lights_on,
        lights_before,
        "the switch flipped a group"
    );
    println!(
        "GROUPS {:?}",
        w.mission
            .lights
            .iter()
            .map(|l| String::from_utf8_lossy(&l.name).to_string())
            .collect::<Vec<_>>()
    );
    // the round ends: every human dies
    let humans: Vec<u8> = server
        .game()
        .players()
        .values()
        .filter(|p| !server.game().infect().infected.contains(&p.pid))
        .map(|p| p.pid)
        .collect();
    for pid in humans {
        server.harness_kill_human(now, pid);
    }
    let until = now + 60_000;
    while now < until && server.game().round_no() < 2 {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    assert_eq!(server.game().round_no(), 2, "the next round began");
    while now < until && !running(&server) {
        step(&mut server, &mut peers, now);
        now += 5;
    }
    let r2_start = now;
    run(&mut server, &mut peers, &mut now, 3000);
    let second = round_state(&server);
    println!(
        "round 1 began at {} s, round 2 at {} s; round 2 at 3 s: boxes {:?}, lights {:?}, {} kill volumes live, {} live breakables",
        r1_start / 1000,
        r2_start / 1000,
        second.boxes,
        second.lights,
        second.kill.len(),
        second.bars.len()
    );
    let diff = |a: &RoundState, b: &RoundState| -> Vec<String> {
        let mut out = Vec::new();
        for (i, (x, y)) in a.doors.iter().zip(&b.doors).enumerate() {
            if x != y {
                out.push(format!("door {i}: {x:?} -> {y:?}"));
            }
        }
        for x in &a.brushes {
            if !b.brushes.contains(x) {
                out.push(format!(
                    "brush {:?} {:?} gone or changed",
                    String::from_utf8_lossy(&x.0),
                    (x.1, x.2, x.3)
                ));
            }
        }
        for y in &b.brushes {
            if !a.brushes.contains(y) {
                out.push(format!(
                    "brush {:?} {:?} new or changed",
                    String::from_utf8_lossy(&y.0),
                    (y.1, y.2, y.3)
                ));
            }
        }
        if a.bars != b.bars {
            out.push(format!("breakables {} -> {}", a.bars.len(), b.bars.len()));
        }
        if a.boxes != b.boxes {
            out.push(format!("boxes {:?} -> {:?}", a.boxes, b.boxes));
        }
        if a.lights != b.lights {
            out.push(format!("lights {:?} -> {:?}", a.lights, b.lights));
        }
        if a.kill != b.kill {
            out.push(format!("kill volumes {:?} -> {:?}", a.kill, b.kill));
        }
        out
    };
    let d = diff(&first, &second);
    assert!(d.is_empty(), "round 2 does not start as round 1: {d:#?}");
}
