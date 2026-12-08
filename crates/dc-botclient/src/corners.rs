//! BOT-229: a human-style bot (`--style human`, BOT-203) that walks its way toward a bend looks where an enemy could
//! be: the far side of the corner it is about to see round, not straight along its path. A better player looks
//! earlier and more exactly. Sans-IO: the way's points in, a place to look at out. A DeCombat bot rule (our own bot
//! design).
// Provenance: ORIGINAL (our own bot design; no 2009 behaviour)
// DC-DEFAULT: BOT-229 (proposed)

use crate::skill::{curve, AimRng};

/// BOT-229: the tunable anchors, `(level, value)` read with [`crate::skill::curve`].
// DC-DEFAULT: BOT-229 (proposed) the anchors below
pub mod table {
    /// BOT-229: the bend is looked round once it is within this far along the way, units.
    pub const LEAD_U: [(u8, f32); 3] = [(0, 160.0), (50, 300.0), (100, 440.0)];
    /// BOT-229: the look's error at a bend, at most this many degrees either way (drawn once a bend).
    pub const ERR_DEG: [(u8, f32); 3] = [(0, 22.0), (50, 11.0), (100, 4.0)];
}

/// BOT-229: a turn of the way sharper than this at one of its points is a bend, degrees.
// DC-DEFAULT: BOT-229 (proposed) 35 degrees; the far side looked at lies 240 units past the bend along the way
pub const BEND_DEG: f32 = 35.0;
pub const FAR_U: f32 = 240.0;
/// A way point nearer than this to the bot is where it stands, not a bend ahead.
pub const NEAR_U: f32 = 24.0;
/// BOT-229: the headings into and out of a point of the way are taken over this much of it, units.
pub const BASE_U: f32 = 96.0;

fn flat(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

fn heading(a: [f32; 3], b: [f32; 3]) -> f32 {
    (b[0] - a[0]).atan2(b[2] - a[2])
}

/// The point `d` units along the polyline `from`, `rest...` (its end when shorter).
fn along(from: [f32; 3], rest: &[[f32; 3]], d: f32) -> [f32; 3] {
    let mut left = d;
    let mut a = from;
    for &b in rest {
        let l = flat(a, b);
        if l > 0.0 && l >= left {
            let k = left / l;
            return [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k];
        }
        left -= l;
        a = b;
    }
    a
}

/// The first bend of the way within `lead` units of walking from `pos`: (the bend's point, the far side to look at).
pub fn bend_ahead(pos: [f32; 3], way: &[[f32; 3]], lead: f32) -> Option<([f32; 3], [f32; 3])> {
    // the grid's ways step in eighths of a turn (a diagonal is a staircase of 45-degree steps): the headings into and
    // out of a point are taken over BASE_U of the way on each side, so only a real bend turns them apart
    let mut poly = Vec::with_capacity(way.len() + 1);
    poly.push(pos);
    poly.extend_from_slice(way);
    let mut walked = 0.0;
    for i in 1..poly.len() {
        walked += flat(poly[i - 1], poly[i]);
        if walked > lead {
            return None;
        }
        let v = poly[i];
        let back: Vec<[f32; 3]> = poly[..i].iter().rev().copied().collect();
        let from = along(v, &back, BASE_U);
        let to = along(v, &poly[i + 1..], BASE_U);
        if flat(from, v) < NEAR_U || flat(v, to) < NEAR_U {
            continue;
        }
        if crate::skill::wrap_diff(heading(v, to), heading(from, v)).abs() > BEND_DEG.to_radians() {
            return Some((v, along(v, &poly[i + 1..], FAR_U)));
        }
    }
    None
}

/// BOT-229: one bot's eye for bends: its lead, its error at the bend it looks round now.
#[derive(Debug, Clone)]
pub struct CornerEye {
    lead: f32,
    err_max: f32,
    rng: AimRng,
    /// The bend looked round now and the error drawn for it (radians).
    bend: Option<([f32; 3], f32)>,
}

impl CornerEye {
    pub fn new(level: u8, seed: u64) -> Self {
        CornerEye {
            lead: curve(&table::LEAD_U, level),
            err_max: curve(&table::ERR_DEG, level).to_radians(),
            rng: AimRng::new(seed ^ 0x636f_726e),
            bend: None,
        }
    }

    /// The (yaw, pitch) to look along while walking `way` from `pos` (the eye `eye_up` above it), when a bend is
    /// near; `None`: look along the walk.
    pub fn look(&mut self, pos: [f32; 3], eye_up: f32, way: &[[f32; 3]]) -> Option<(f32, f32)> {
        let Some((v, far)) = bend_ahead(pos, way, self.lead) else {
            self.bend = None;
            return None;
        };
        let err = match self.bend {
            Some((b, e)) if flat(b, v) < NEAR_U => e,
            _ => {
                let e = self.err_max * (2.0 * self.rng.unit() - 1.0);
                self.bend = Some((v, e));
                e
            }
        };
        let eye = [pos[0], pos[1] + eye_up, pos[2]];
        let (yaw, pitch) = crate::shooter::aim_angles(eye, [far[0], far[1] + eye_up, far[2]]);
        Some((crate::skill::wrap_diff(yaw + err, 0.0), pitch.clamp(-0.5, 0.5)))
    }
}

/// BOT-230: a side opening (a doorway, a crossing alley) off a walled stretch of the way: looked into briefly.
// DC-DEFAULT: BOT-230 (proposed) the values below
pub mod side {
    /// BOT-230: the opening is probed at this far ahead along the way, units.
    pub const AHEAD_U: f32 = 200.0;
    /// BOT-230: a side is open when a sight line runs this far across from the probe point, units.
    pub const OPEN_U: f32 = 240.0;
    /// BOT-230: ... and walled at the bot when a sight line across from where it stands ends within this, units.
    pub const WALL_U: f32 = 120.0;
    /// BOT-230: a glance lasts a draw between these, ms.
    pub const GLANCE_MS: (u32, u32) = (400, 800);
    /// BOT-230: the chance an opening is looked into, by level.
    pub const CHANCE: [(u8, f32); 3] = [(0, 0.3), (50, 0.6), (100, 0.85)];
    /// BOT-230: an opening within this of the last one decided is the same opening, units.
    pub const SAME_U: f32 = 150.0;
}

/// BOT-230: one bot's glances into side openings while it walks its way.
#[derive(Debug, Clone)]
pub struct SideEye {
    chance: f32,
    rng: AimRng,
    /// The opening decided last (its probe point) and the glance in force (until, the place looked at).
    decided: Option<[f32; 3]>,
    glance: Option<(u32, [f32; 3])>,
}

impl SideEye {
    pub fn new(level: u8, seed: u64) -> Self {
        SideEye {
            chance: curve(&side::CHANCE, level),
            rng: AimRng::new(seed ^ 0x7369_6465),
            decided: None,
            glance: None,
        }
    }

    /// The (yaw, pitch) of a glance into a side opening ahead on `way` at `now`; `None`: no glance. `clear(a, b)`:
    /// whether the sight line from `a` to `b` is free (eye heights).
    pub fn look(
        &mut self,
        now: u32,
        pos: [f32; 3],
        eye_up: f32,
        way: &[[f32; 3]],
        clear: &dyn Fn([f32; 3], [f32; 3]) -> bool,
    ) -> Option<(f32, f32)> {
        let eye = [pos[0], pos[1] + eye_up, pos[2]];
        if let Some((until, at)) = self.glance {
            if (until.wrapping_sub(now) as i32) > 0 {
                return Some(crate::shooter::aim_angles(eye, at)).map(|(y, p)| (y, p.clamp(-0.3, 0.3)));
            }
            self.glance = None;
        }
        let probe = along(pos, way, side::AHEAD_U);
        let d = flat(pos, probe);
        if d < side::AHEAD_U * 0.5 {
            return None;
        }
        if self.decided.is_some_and(|o| flat(o, probe) < side::SAME_U) {
            return None;
        }
        let (fx, fz) = ((probe[0] - pos[0]) / d, (probe[2] - pos[2]) / d);
        let up = |p: [f32; 3]| [p[0], p[1] + eye_up, p[2]];
        let at = |p: [f32; 3], sx: f32, sz: f32, k: f32| up([p[0] + sx * k, p[1], p[2] + sz * k]);
        for (sx, sz) in [(fz, -fx), (-fz, fx)] {
            let walled = !clear(eye, at(pos, sx, sz, side::WALL_U));
            if walled && clear(up(probe), at(probe, sx, sz, side::OPEN_U)) && clear(eye, up(probe)) {
                self.decided = Some(probe);
                if self.rng.unit() < self.chance {
                    let (lo, hi) = side::GLANCE_MS;
                    let ms = lo + ((hi - lo) as f32 * self.rng.unit()) as u32;
                    let to = at(probe, sx, sz, side::OPEN_U);
                    self.glance = Some((now.wrapping_add(ms), to));
                    let (y, p) = crate::shooter::aim_angles(eye, to);
                    return Some((y, p.clamp(-0.3, 0.3)));
                }
                return None;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An L: 400 units along +z, then a turn to +x.
    fn ell() -> Vec<[f32; 3]> {
        vec![[0.0, 0.0, 200.0], [0.0, 0.0, 400.0], [200.0, 0.0, 400.0], [500.0, 0.0, 400.0]]
    }

    /// BOT-229: near a bend the look goes to the far side (round the corner, toward +x), not along the walk (+z);
    /// far from it, or on a straight way, along the walk.
    #[test]
    fn near_a_bend_the_bot_looks_round_it() {
        let mut eye = CornerEye::new(100, 7);
        let (yaw, _) = eye.look([0.0, 0.0, 100.0], 50.0, &ell()).expect("a bend 300 units ahead");
        let far = (240.0f32).atan2(300.0);
        assert!((yaw - far).abs() < 5f32.to_radians(), "yaw {} want about {}", yaw.to_degrees(), far.to_degrees());
        assert!(yaw.to_degrees() > 30.0, "toward the far side, not along the walk");
        assert!(eye.look([0.0, 0.0, -400.0], 50.0, &ell()).is_none(), "800 units off: along the walk");
        let straight = vec![[0.0, 0.0, 300.0], [0.0, 0.0, 600.0]];
        assert!(eye.look([0.0, 0.0, 0.0], 50.0, &straight).is_none());
        // the grid's staircase along a diagonal (45-degree steps) is no bend
        let stairs: Vec<[f32; 3]> = (1..12)
            .map(|k| [48.0 * ((k + 1) / 2) as f32, 0.0, 48.0 * (k / 2) as f32 + 48.0])
            .collect();
        assert!(bend_ahead([0.0, 0.0, 0.0], &stairs, 440.0).is_none(), "{stairs:?}");
    }

    /// BOT-229: a better player looks round a bend from farther and more exactly.
    #[test]
    fn skill_looks_earlier_and_more_exactly() {
        let from = [0.0, 0.0, 400.0 - 380.0];
        assert!(CornerEye::new(100, 1).look(from, 50.0, &ell()).is_some());
        assert!(CornerEye::new(20, 1).look(from, 50.0, &ell()).is_none(), "a beginner turns late");
        let spread = |level: u8| {
            let want = (240.0f32).atan2(150.0);
            (0..200u64)
                .map(|s| {
                    let (y, _) = CornerEye::new(level, s).look([0.0, 0.0, 250.0], 50.0, &ell()[1..]).unwrap();
                    (y - want).abs()
                })
                .fold(0.0f32, f32::max)
        };
        assert!(spread(100) < 5f32.to_radians());
        assert!(spread(20) > 12f32.to_radians());
        // one error a bend: the look holds still while the bot walks on to it
        let mut eye = CornerEye::new(20, 3);
        let a = eye.look([0.0, 0.0, 250.0], 50.0, &ell()[1..]).unwrap().0;
        let b = eye.look([0.0, 0.0, 260.0], 50.0, &ell()[1..]).unwrap().0;
        assert!((a - b).abs() < 3f32.to_radians());
    }
    /// BOT-230: a corridor (walls 100 units either side) with a doorway on its +x side 200 units ahead: the bot
    /// glances into it (level 100: chance 0.85 over seeds), for at most GLANCE_MS, once per opening; in the open, or
    /// with no opening, it does not.
    #[test]
    fn a_side_opening_ahead_is_glanced_into() {
        // the walls: x = +-100 for all z, except +x is open for z 280..360
        let clear = |a: [f32; 3], b: [f32; 3]| {
            let hits = |x: f32, gap: bool| {
                if (a[0] - x) * (b[0] - x) >= 0.0 {
                    return false;
                }
                let t = (x - a[0]) / (b[0] - a[0]);
                let z = a[2] + t * (b[2] - a[2]);
                !(gap && (280.0..360.0).contains(&z))
            };
            !hits(100.0, true) && !hits(-100.0, false)
        };
        let way = vec![[0.0, 0.0, 200.0], [0.0, 0.0, 600.0]];
        let mut glanced = 0;
        for seed in 0..40u64 {
            let mut eye = SideEye::new(100, seed);
            if let Some((yaw, _)) = eye.look(0, [0.0, 0.0, 120.0], 50.0, &way, &clear) {
                glanced += 1;
                assert!(yaw.to_degrees() > 45.0, "toward +x: {}", yaw.to_degrees());
                assert!(eye.look(side::GLANCE_MS.0 - 1, [0.0, 0.0, 125.0], 50.0, &way, &clear).is_some(), "it lasts");
                assert!(eye.look(side::GLANCE_MS.1 + 1, [0.0, 0.0, 130.0], 50.0, &way, &clear).is_none(), "once");
            }
        }
        assert!((25..40).contains(&glanced), "{glanced} of 40");
        // no opening ahead; and the open (no wall at the bot)
        let mut eye = SideEye::new(100, 1);
        assert!(eye.look(0, [0.0, 0.0, 400.0], 50.0, &way, &clear).is_none());
        let open = |_: [f32; 3], _: [f32; 3]| true;
        assert!(SideEye::new(100, 1).look(0, [0.0, 0.0, 120.0], 50.0, &way, &open).is_none());
    }
}
