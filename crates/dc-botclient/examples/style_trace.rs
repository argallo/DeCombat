//! BOT-203: a seeded trace of a bot's decisions, for the proof that `--style classic` plays as it did before the
//! switch existed. It runs the sans-IO parts with a fixed seed and a scripted scene (no network, no clock, no ROM) and
//! prints every decision: the shooter's look and actions at each poll at three skill levels, and a body's place under
//! a scripted evasive move. Two builds whose classic bots decide alike print the same text.
//!
//! ```text
//! cargo run -p dc-botclient --example style_trace -- --style classic > before.txt     (the build before a change)
//! cargo run -p dc-botclient --example style_trace -- --style classic > after.txt      (the build after it)
//! ```
//! and the two files must not differ. `--style human` prints the same scene under the human rules (it differs).
// DC-DEFAULT: BOT-203 (proposed)

use std::sync::Arc;

use dc_botclient::evade::Move;
use dc_botclient::motion::{Body, MotionKind, BOT_STAND_DIMS};
use dc_botclient::shooter::{Action, RomWeapon, RomWeapons, Seen, Shooter, ShooterConfig, View};
use dc_botclient::skill::Skill;
use dc_botclient::style::Style;
use dc_botclient::weapon::WeaponGrant;
use dc_cone::{ConeRow, MoveState};

fn rifle() -> Arc<RomWeapons> {
    let mut r = RomWeapons::default();
    // made-up rows (no ROM data): an automatic rifle, a fast gun, a scatter gun
    r.rows.insert(
        9,
        RomWeapon {
            pellets: Some(1),
            clip: Some(30),
            ammo: Some(9),
            range: Some(10_000.0),
            max_amount: Some(300),
            spread: [None; 4],
            cone: ConeRow {
                min: 3,
                max: 30,
                ..ConeRow::default()
            },
            cycle_ms: Some(100),
            fire_radius: None,
        },
    );
    r.rows.insert(
        10,
        RomWeapon {
            pellets: Some(1),
            clip: Some(30),
            ammo: Some(10),
            range: Some(10_000.0),
            max_amount: Some(300),
            spread: [None; 4],
            cone: ConeRow {
                min: 5,
                max: 40,
                ..ConeRow::default()
            },
            cycle_ms: Some(70),
            fire_radius: None,
        },
    );
    r.rows.insert(
        11,
        RomWeapon {
            pellets: Some(6),
            clip: Some(7),
            ammo: Some(11),
            range: Some(1500.0),
            max_amount: Some(70),
            spread: [None; 4],
            cone: ConeRow {
                min: 20,
                max: 60,
                ..ConeRow::default()
            },
            cycle_ms: Some(700),
            fire_radius: None,
        },
    );
    Arc::new(r)
}

fn grant(weapon: u16) -> WeaponGrant {
    WeaponGrant {
        weapon,
        ammo_kind: weapon,
        ammo: 300.0,
        clip: None,
        class_pos: 0,
        slot: 0,
        equip: false,
        parts: [-1; 4],
    }
}

fn enemy(pid: u8, pos: [f32; 3]) -> Seen {
    Seen {
        pid,
        team: 1,
        obj: 40 + u16::from(pid),
        pos: Some(pos),
        dims: Some([15.0, 50.0, 15.0]),
        silent_ms: 0,
        parked: false,
        pos_known: true,
    }
}

/// One shooter of `level` with `weapon` and `seed` against two scripted enemies for 45 s: one walks a wide arc that
/// passes behind the wall of `dc_nav::testworld::walled` (in and out of sight), one strafes in the open on the other
/// side from 15 s on; the bot itself moves in turns of 3 s and its look is fed back as its facing, as the session does.
fn shooter_scene(style: Style, level: u8, weapon: u16, seed: u64) {
    println!("# shooter level {level} weapon {weapon} seed {seed}");
    let mut s = Shooter::new(ShooterConfig {
        rom: Some(rifle()),
        skill: Some(Skill::new(level)),
        seed,
        style,
        ..ShooterConfig::default()
    });
    s.on_life(0, 1);
    s.on_grant(grant(weapon));
    let mut v = View {
        own_pid: Some(0),
        own_team: Some(2),
        own_pos: [0.0, 50.0, 0.0],
        own_dims: [15.0, 50.0, 15.0],
        players: Vec::new(),
        time_ms: 0,
        world: Some(dc_nav::testworld::walled()),
        shot_world: None,
        facing: Some((0.0, 0.0)),
        moving: MoveState::default(),
        prefer: None,
        mates: Vec::new(),
        rushers: Vec::new(),
        claw: None,
    };
    let mut t = 0u32;
    while t <= 45_000 {
        let secs = t as f32 / 1000.0;
        // behind the wall while |x| < 600 (the wall spans x -400..400 at z 600, seen from the origin)
        let a = [900.0 * (secs / 2.3).sin(), 50.0, 900.0];
        let mut players = vec![enemy(1, a)];
        if t >= 15_000 {
            let leg = (t / 700) & 1 == 0;
            let into = (t % 700) as f32 / 700.0;
            let x = if leg { -150.0 + 300.0 * into } else { 150.0 - 300.0 * into };
            players.push(enemy(2, [x, 50.0, -350.0 - 20.0 * secs]));
        }
        v.players = players;
        v.time_ms = t;
        v.moving = MoveState {
            airborne: false,
            any_move: (t / 3000) % 2 == 1,
            run: false,
        };
        let acts = s.poll(t, &v);
        v.facing = s.look().or(v.facing);
        println!("{t} look {:?} target {:?} dist {:?}", s.look(), s.target(), s.target_dist());
        for a in acts {
            match a {
                Action::Fire(reports) => {
                    for r in reports {
                        println!(
                            "{t} fire yaw {:?} dir {:?} aim {:?} seed {} frac {} hit {:?} extra {:?}",
                            r.yaw, r.dir, r.aim, r.seed, r.frac, r.hit, r.extra
                        );
                    }
                }
                other => println!("{t} {other:?}"),
            }
        }
        t += 16;
    }
    println!("# stats {:?}", s.stats);
}

/// A body on a flat floor under a scripted evasive move, advanced every 8 ms as the session's loop does (the mover
/// steps at 60 Hz): a strafe that flips every 900 ms and a jump asked for on one call every 1100 ms.
fn body_scene(style: Style) {
    println!("# body");
    let mut b = Body::new([0.0, 50.0, 0.0], BOT_STAND_DIMS, 0.0, MotionKind::Hunt, 60, None);
    b.keep_jump = style.human();
    for k in 0..2500u32 {
        let t = k * 8;
        b.evade = Some(Move {
            yaw: 0.0,
            strafe: if (t / 900) % 2 == 0 { 1 } else { -1 },
            back: false,
            jump: t % 1100 == 0 && t > 0,
            crouch: (t / 4000) % 3 == 2,
            push: false,
            note: None,
        });
        b.advance(8_000);
        if k % 5 == 0 {
            println!("{t} pos {:?} vel {:?} ticks {}", b.pos(), b.vel(), b.ticks);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let style = match args.as_slice() {
        [] => Style::Classic,
        [flag, v] if flag == "--style" => Style::parse(v).unwrap_or_else(|| {
            eprintln!("--style: classic or human, not {v}");
            std::process::exit(2);
        }),
        _ => {
            eprintln!("usage: style_trace [--style <classic|human>]");
            std::process::exit(2);
        }
    };
    println!("# style_trace (the scene and the seeds are fixed)");
    for (level, weapon, seed) in [(30u8, 9u16, 11u64), (50, 9, 12), (85, 9, 13), (50, 10, 14), (65, 11, 15)] {
        shooter_scene(style, level, weapon, seed);
    }
    body_scene(style);
}
