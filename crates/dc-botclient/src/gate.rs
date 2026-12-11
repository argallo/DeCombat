//! BOT-255..257: the Quarantine lock gate. A Quarantine world may have a room the humans can lock: a lock box (an
//! activation box of the Quarantine game type that only the humans' team may work) and, by its doorway, a gate whose
//! bars come down when the box is worked; an infected's claws break the bars stage by stage (DSV-740, DSV-743).
//!
//! The bot reads what a player's client has: the world file (the lock boxes and the breakable models near them, read
//! from the ROM at run time) and the server's objects (the bars' named brushes: a bar stands while its brush is solid,
//! it is down, closing the doorway, while its brush lies away from its place in the file, and a stage that broke is
//! switched off). No message of the server's own is needed.
// SPEC: UDP_SESSION_2009_B.md §3.3 (kind 2 `[name]`), §4.2 items 3, 6 (flag words, position); FMT_DAT85.md §6.2
// (breakable role, name-linked brush); DC_DEFAULTS DSV-740 (the lock box), DSV-743 (the bars move with the gate, the
// claws break them by stage)

use std::sync::Arc;

use dc_sim::vec3::V3;
use dc_sim::CollisionWorld;
use dc_world::names::{Key, PROP_MODES, PROP_TEAM};
use dc_world::{ObjectRole, PropKey, World};

use crate::objects::{kind, ObjectTable};

/// The activation box class, its time property and the words of the Quarantine game type and of its humans' team.
// OBSERVED: the ROM world files' activation boxes (class and property names, hashes only; the same keys as
// dc-dserver `world::{CLASS_ACTIVATE_BOX, PROP_TIME_AMOUNT, WORD_GAME_QUARANTINE, WORD_TEAM_HUMANS}`)
pub const CLASS_ACTIVATE_BOX: Key = Key::rom_only("86ea234676d3a48e", 15);
pub const PROP_TIME_AMOUNT: Key = Key::rom_only("098f31e1d92bb971", 10);
pub const WORD_QUARANTINE: Key = Key::rom_only("f24a1d904fd1b482", 10);
pub const WORD_HUMANS: Key = Key::rom_only("3678e7be93004d49", 3);

/// A breakable model belongs to the lock box whose place lies within this of the model's middle.
// DC-DEFAULT: BOT-255 (proposed) 300 units (the bars stand in the doorway a few steps from the box)
pub const BAR_NEAR: f32 = 300.0;
/// A bar is no thicker than this across (in x or z).
// DC-DEFAULT: BOT-255 (proposed) 24 units
pub const BAR_THIN: f32 = 24.0;
/// A room reaches this far beside the row of its bars (the box may stand beside the doorway).
// DC-DEFAULT: BOT-255 (proposed) 80 units
pub const SIDE_PAD: f32 = 80.0;
/// A bar is down (its gate closed) while its brush lies this far or more from its place in the file.
// DC-DEFAULT: BOT-255 (proposed) 8 units
pub const DOWN_EPS: f32 = 8.0;
/// Flag bit of a named brush that makes it solid (the client's collision rule; a broken stage is switched off).
// SPEC: UDP_SESSION_2009_B.md §4.2 item 3; DC-DEFAULT: CLI-230 (proposed) 0x2000 collides
pub const FLAG_SOLID: u16 = 0x2000;
/// An infected stands this far outside the bar's middle to claw it.
// DC-DEFAULT: BOT-255 (proposed) 36 units
pub const STAND_OUT: f32 = 36.0;

/// An infected gives up a bar plan whose standing bars did not change for this long, for [`OFF_MS`]; a human gives up
/// a press that did not shut the gate for as long.
// DC-DEFAULT: BOT-256 (proposed) 60 s, BOT-257 (proposed) 20 s off
pub const GIVE_UP_MS: u32 = 60_000;
pub const OFF_MS: u32 = 20_000;
/// A human locks when an infected outside the room is this near the box.
// DC-DEFAULT: BOT-257 (proposed) 900 units
pub const LOCK_THREAT: f32 = 900.0;
/// A human does not lock while a team mate outside the room is this near the box.
// DC-DEFAULT: BOT-257 (proposed) 350 units
pub const MATE_WAIT: f32 = 350.0;
/// A human stands in the box this long past the box's time after its press.
// DC-DEFAULT: BOT-257 (proposed) 800 ms
pub const HOLD_EXTRA_MS: u32 = 800;

/// BOT-283: how far across from a lock box's sides and above or below its half height a human presses the use key at
/// it (the server's DSV-753: 48 across, 16 beyond the half height; a few units kept in hand).
// DC-DEFAULT: BOT-283 (proposed) 40 units across, 12 units of height
pub const PRESS_REACH: f32 = 40.0;
pub const PRESS_BAND: f32 = 12.0;

/// A lock box of the world file: its place, its half size and how long the use key is held in it.
#[derive(Debug, Clone, PartialEq)]
pub struct LockBox {
    pub pos: [f32; 3],
    pub dims: [f32; 3],
    pub secs: f32,
}

impl LockBox {
    pub fn contains(&self, p: [f32; 3]) -> bool {
        (0..3).all(|k| (p[k] - self.pos[k]).abs() <= self.dims[k])
    }

    /// Whether a body at `p` stands in the box (horizontally inside it, a little in from its sides, and on its floor).
    /// BOT-283: whether the use key works the box from `p`: the server takes a press within 48 units across of the
    /// box's sides and within its height band (the half height and 16, DSV-753); [`PRESS_REACH`] across and 4 units
    /// of the band are kept in hand.
    pub fn in_reach(&self, p: [f32; 3]) -> bool {
        let d2: f32 = [0, 2]
            .iter()
            .map(|&k| ((p[k] - self.pos[k]).abs() - self.dims[k]).max(0.0).powi(2))
            .sum();
        d2 <= PRESS_REACH * PRESS_REACH && (p[1] - self.pos[1]).abs() <= self.dims[1] + PRESS_BAND
    }

    pub fn contains_feet(&self, p: [f32; 3]) -> bool {
        [0, 2].iter().all(|&k| (p[k] - self.pos[k]).abs() <= (self.dims[k] - 4.0).max(4.0))
            && (p[1] - self.pos[1]).abs() <= self.dims[1] + 60.0
    }
}

/// A breakable model by a lock box: its name (lower case), the object's place in the file, the model's box there, the
/// lock box it belongs to and the model alone as a collision set (the claws' aim is traced against it).
#[derive(Debug, Clone)]
pub struct Bar {
    pub name: Vec<u8>,
    pub file_pos: [f32; 3],
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    pub lock: usize,
    pub model: Arc<CollisionWorld>,
}

impl Bar {
    pub fn middle(&self) -> [f32; 3] {
        [0, 1, 2].map(|k| 0.5 * (self.lo[k] + self.hi[k]))
    }
}

/// The lock boxes and their bars of a world.
#[derive(Debug, Clone, Default)]
pub struct Gates {
    pub locks: Vec<LockBox>,
    pub bars: Vec<Bar>,
}

fn real(v: Option<&dc_world::FieldValue<'_>>) -> Option<f32> {
    match v? {
        dc_world::FieldValue::Real(r) if r.is_finite() => Some(*r),
        dc_world::FieldValue::Int(i) => Some(*i as f32),
        _ => None,
    }
}

fn word_is(o: &dc_world::Object<'_>, prop: &Key, word: &Key) -> bool {
    matches!(o.prop_named(prop).map(|p| &p.value),
        Some(dc_world::FieldValue::Text(t)) if word.matches(t))
}

fn flat(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// The lock boxes (the Quarantine game type's activation boxes of the humans' team) and the breakable models by them.
// DC-DEFAULT: BOT-255 (proposed)
pub fn from_world(w: &World<'_>) -> Gates {
    let locks: Vec<LockBox> = w
        .objects
        .iter()
        .filter(|o| CLASS_ACTIVATE_BOX.matches(o.class_name))
        .filter(|o| word_is(o, &PROP_MODES, &WORD_QUARANTINE) && word_is(o, &PROP_TEAM, &WORD_HUMANS))
        .filter_map(|o| {
            Some(LockBox {
                pos: o.position()?,
                dims: o
                    .vec3(PropKey::BoxExtent)
                    .filter(|d| d.iter().all(|c| c.is_finite()))
                    .map_or([32.0; 3], |d| d.map(f32::abs)),
                secs: real(o.prop_named(&PROP_TIME_AMOUNT).map(|p| &p.value)).unwrap_or(0.0).max(0.0),
            })
        })
        .collect();
    let mut bars = Vec::new();
    if !locks.is_empty() {
        for o in w.objects_with_role(ObjectRole::Breakable) {
            let (Some(name), Some(pos), Some(m)) = (o.name(), o.position(), w.brush_of(o)) else {
                continue;
            };
            let model = dc_sim::from_world::coll_model(m);
            let (lo, hi) = model.bounds();
            let (lo, hi) = (lo.to_array(), hi.to_array());
            if (0..3).any(|k| lo[k] > hi[k]) {
                continue;
            }
            let mid = [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
            let Some((lock, d)) = locks
                .iter()
                .enumerate()
                .map(|(i, l)| (i, flat(l.pos, mid)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
            else {
                continue;
            };
            // a bar is thin across the doorway (a crate near the box is no bar)
            if d > BAR_NEAR || (hi[0] - lo[0]).min(hi[2] - lo[2]) > BAR_THIN {
                continue;
            }
            bars.push(Bar {
                name: name.to_ascii_lowercase(),
                file_pos: pos,
                lo,
                hi,
                lock,
                model: Arc::new(CollisionWorld::from_parts(vec![model], &[])),
            });
        }
    }
    Gates { locks, bars }
}

/// A bar that stands now: its index in [`Gates::bars`] and how far the server moved it from its place in the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Standing {
    pub bar: usize,
    pub shift: [f32; 3],
}

impl Standing {
    pub fn down(&self) -> bool {
        self.shift.iter().map(|c| c * c).sum::<f32>().sqrt() >= DOWN_EPS
    }
}

/// The bars standing now (a solid named brush of the bar's name with a known place).
pub fn standing(g: &Gates, table: &ObjectTable) -> Vec<Standing> {
    let mut out = Vec::new();
    for o in table.objects.values() {
        if o.kind != kind::BRUSH || o.flags & FLAG_SOLID == 0 {
            continue;
        }
        let (Some(n), Some(p)) = (&o.name, o.pos) else {
            continue;
        };
        let n = n.to_ascii_lowercase();
        if let Some(i) = g.bars.iter().position(|b| b.name == n) {
            let f = g.bars[i].file_pos;
            out.push(Standing {
                bar: i,
                shift: [p[0] - f[0], p[1] - f[1], p[2] - f[2]],
            });
        }
    }
    out
}

/// Whether lock `lock` is shut: one of its bars stands down.
pub fn locked(g: &Gates, now: &[Standing], lock: usize) -> bool {
    now.iter().any(|s| s.down() && g.bars[s.bar].lock == lock)
}

/// The doorway of lock `lock`'s room: the horizontal axis across its bars (0 = x, 2 = z) with the sign that points out
/// of the room, the bars' plane on that axis, and the span of the bars along the other axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Doorway {
    pub axis: usize,
    pub sign: f32,
    pub plane: f32,
    pub span: (f32, f32),
}

impl Doorway {
    /// The horizontal unit vector out of the room, as (x, z).
    pub fn out(&self) -> [f32; 2] {
        if self.axis == 0 {
            [self.sign, 0.0]
        } else {
            [0.0, self.sign]
        }
    }
}

/// The doorway of lock `lock` from the boxes of its bars: the bars stand in a row, the row's long side is the doorway.
// DC-DEFAULT: BOT-255 (proposed)
pub fn doorway(g: &Gates, lock: usize) -> Option<Doorway> {
    let l = &g.locks[lock];
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for b in g.bars.iter().filter(|b| b.lock == lock) {
        for k in 0..3 {
            lo[k] = lo[k].min(b.lo[k]);
            hi[k] = hi[k].max(b.hi[k]);
        }
    }
    if lo[0] > hi[0] {
        return None;
    }
    let (axis, along) = if hi[2] - lo[2] >= hi[0] - lo[0] { (0, 2) } else { (2, 0) };
    let plane = 0.5 * (lo[axis] + hi[axis]);
    Some(Doorway {
        axis,
        sign: if l.pos[axis] < plane { 1.0 } else { -1.0 },
        plane,
        span: (lo[along], hi[along]),
    })
}

/// The lock whose room holds `p`: on the box's side of its bars, across from them, near the box and on its floor.
// DC-DEFAULT: BOT-255 (proposed)
pub fn room_of(g: &Gates, p: [f32; 3]) -> Option<usize> {
    (0..g.locks.len()).find(|&i| {
        let Some(d) = doorway(g, i) else {
            return false;
        };
        let l = g.locks[i].pos;
        let along = 2 - d.axis;
        d.sign * (p[d.axis] - d.plane) < -4.0
            && p[along] > d.span.0 - SIDE_PAD
            && p[along] < d.span.1 + SIDE_PAD
            && (l[1] - p[1]).abs() < 120.0
            && flat(l, p) < BAR_NEAR
    })
}

/// BOT-283: the lock a human at `p` works: the one whose room holds him, else the one whose box his use key reaches
/// (a box set behind a wall is worked from in front of it, outside the bars: Overdose's room 2 from the strip before
/// its door).
pub fn lock_at(g: &Gates, p: [f32; 3]) -> Option<usize> {
    room_of(g, p).or_else(|| g.locks.iter().position(|l| l.in_reach(p)))
}

/// Where an infected stands to claw the standing bar `s`: outside its middle, at its foot.
pub fn claw_stand(g: &Gates, s: &Standing) -> Option<[f32; 3]> {
    let b = &g.bars[s.bar];
    let out = doorway(g, b.lock)?.out();
    let m = b.middle();
    Some([
        m[0] + s.shift[0] + out[0] * STAND_OUT,
        b.lo[1] + s.shift[1] + 1.0,
        m[2] + s.shift[2] + out[1] * STAND_OUT,
    ])
}

/// The point of bar `s` the claws reach from `eye` within `reach`: of a grid of aim points over the bar's box, the
/// nearest place where the line from the eye meets the bar itself (a broken stage keeps only parts of its bar).
// DC-DEFAULT: BOT-256 (proposed) a 5 x 7 x 5 grid
pub fn claw_point(g: &Gates, s: &Standing, eye: [f32; 3], reach: f32) -> Option<[f32; 3]> {
    let b = &g.bars[s.bar];
    let local_eye = [0, 1, 2].map(|k| eye[k] - s.shift[k]);
    let steps = [5usize, 7, 5];
    let mut best: Option<(f32, [f32; 3])> = None;
    for i in 0..steps[0] {
        for j in 0..steps[1] {
            for k in 0..steps[2] {
                let f = [i, j, k];
                let pt: [f32; 3] = [0, 1, 2].map(|a| {
                    let t = (f[a] as f32 + 0.5) / steps[a] as f32;
                    b.lo[a] + t * (b.hi[a] - b.lo[a])
                });
                let d = [0, 1, 2].map(|a| pt[a] - local_eye[a]);
                let len = d.iter().map(|c| c * c).sum::<f32>().sqrt();
                if len < 1.0 || len > reach + 40.0 {
                    continue;
                }
                let to = [0, 1, 2].map(|a| local_eye[a] + d[a] / len * (reach + 8.0));
                let Some(h) = b.model.ray(V3::from_array(local_eye), V3::from_array(to)) else {
                    continue;
                };
                let dist = h.t * (reach + 8.0);
                if dist > reach || best.is_some_and(|x| x.0 <= dist) {
                    continue;
                }
                let hit = [0, 1, 2].map(|a| local_eye[a] + d[a] / len * (dist + 1.0) + s.shift[a]);
                best = Some((dist, hit));
            }
        }
    }
    best.map(|b| b.1)
}

/// A collision model of a box (tests).
#[cfg(test)]
pub(crate) fn box_model(lo: [f32; 3], hi: [f32; 3]) -> dc_sim::CollModel {
    use dc_sim::collide::ConvexPoly;
    let c = |x: usize, y: usize, z: usize| {
        V3::new(
            if x == 0 { lo[0] } else { hi[0] },
            if y == 0 { lo[1] } else { hi[1] },
            if z == 0 { lo[2] } else { hi[2] },
        )
    };
    let faces = vec![
        ConvexPoly::from_corners(vec![c(0, 0, 0), c(0, 0, 1), c(0, 1, 1), c(0, 1, 0)], dc_sim::SURF_SOLID),
        ConvexPoly::from_corners(vec![c(1, 0, 0), c(1, 1, 0), c(1, 1, 1), c(1, 0, 1)], dc_sim::SURF_SOLID),
        ConvexPoly::from_corners(vec![c(0, 0, 0), c(1, 0, 0), c(1, 0, 1), c(0, 0, 1)], dc_sim::SURF_SOLID),
        ConvexPoly::from_corners(vec![c(0, 1, 0), c(0, 1, 1), c(1, 1, 1), c(1, 1, 0)], dc_sim::SURF_SOLID),
        ConvexPoly::from_corners(vec![c(0, 0, 0), c(0, 1, 0), c(1, 1, 0), c(1, 0, 0)], dc_sim::SURF_SOLID),
        ConvexPoly::from_corners(vec![c(0, 0, 1), c(1, 0, 1), c(1, 1, 1), c(0, 1, 1)], dc_sim::SURF_SOLID),
    ];
    dc_sim::CollModel::from_polys(&faces)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A room: the box at the origin, one bar 100 units out along +x (the doorway), 80 units tall.
    fn gates() -> Gates {
        let (lo, hi) = ([98.0, 0.0, -30.0], [102.0, 80.0, 30.0]);
        Gates {
            locks: vec![LockBox {
                pos: [0.0, 10.0, 0.0],
                dims: [20.0, 40.0, 20.0],
                secs: 2.0,
            }],
            bars: vec![Bar {
                name: b"bar1".to_vec(),
                file_pos: [100.0, 120.0, 0.0],
                lo,
                hi,
                lock: 0,
                model: Arc::new(CollisionWorld::from_parts(vec![box_model(lo, hi)], &[])),
            }],
        }
    }

    #[test]
    fn bot255_the_room_the_way_out_and_the_claws_stand() {
        let g = gates();
        assert_eq!(room_of(&g, [40.0, 0.0, 10.0]), Some(0));
        assert_eq!(room_of(&g, [140.0, 0.0, 0.0]), None, "outside the bars");
        assert_eq!(room_of(&g, [0.0, 400.0, 0.0]), None, "another floor");
        // BOT-283: the box is worked from 40 across its sides within its height band, from inside the room or not
        let l = &g.locks[0];
        assert!(l.in_reach([0.0, 10.0, 59.0]) && !l.in_reach([0.0, 10.0, 61.0]));
        assert!(l.in_reach([0.0, 61.0, 30.0]) && !l.in_reach([0.0, 63.0, 30.0]), "the height band");
        assert_eq!(lock_at(&g, [40.0, 0.0, 10.0]), Some(0), "in the room");
        assert_eq!(lock_at(&g, [140.0, 0.0, 0.0]), None, "outside the bars, out of the box's reach");
        let up = Standing { bar: 0, shift: [0.0; 3] };
        assert!(!up.down());
        let down = Standing { bar: 0, shift: [0.0, -120.0, 0.0] };
        assert!(down.down());
        assert!(locked(&g, &[down], 0));
        assert!(!locked(&g, &[up], 0));
        let st = claw_stand(&g, &down).unwrap();
        assert!((st[0] - (100.0 + STAND_OUT)).abs() < 0.01 && st[2].abs() < 0.01, "{st:?}");
        assert!((st[1] - (0.0 - 120.0 + 1.0)).abs() < 0.01, "{st:?}");
    }

    #[test]
    fn bot256_the_claws_aim_at_a_point_of_the_bar_in_reach() {
        let g = gates();
        let s = Standing { bar: 0, shift: [0.0, -120.0, 0.0] };
        let eye = [140.0, -120.0 + 50.0, 0.0];
        let p = claw_point(&g, &s, eye, 70.0).expect("a point in reach");
        assert!((p[0] - 102.0).abs() < 2.0, "on the bar's near face: {p:?}");
        assert!(claw_point(&g, &s, [300.0, -70.0, 0.0], 70.0).is_none(), "out of reach");
    }
}
