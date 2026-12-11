//! Trail keys (effect type 11): a ribbon behind the key's place. While the key lives a point is laid down every
//! period up to a cap; the newest point rides with the emitter; every point ages, takes its colour from the key's
//! colour keys at its age and expires at its life; each pair of neighbouring points is one textured quad whose
//! half-width points across the trail as the camera sees it (or along an axis of the key's rotation).
//!
//! Effect property names are ROM data of the effect module: they are matched by name key, never quoted.
// SPEC: FMT_SPR_LTC_FX.md §6.4 (type 11: properties, instance state, init, update, draw)

use crate::fx::{colour_at, Blend, ColourKey};
use dc_fx_data::fxf::{FieldValue, Property};
use dc_render::{name_key, NameKey};
use glam::{Mat4, Quat, Vec3};
use std::collections::VecDeque;

/// Name keys of the trail properties (lower-case names; the names are ROM data).
// SPEC: FMT_SPR_LTC_FX.md §6.4.2 (the twelve own properties)
// EVIDENCE: clientfx+0x21fc0 (the trail parser), clientfx+0x222d0 (the declarations)
pub mod prop {
    use dc_render::NameKey;
    pub const IMAGE: NameKey = ([0x38, 0xa3, 0xc5, 0x0b, 0x7c, 0x1f, 0x96, 0x35], 7);
    pub const HALF_WIDTH: NameKey = ([0x15, 0x8e, 0x5a, 0xe2, 0xc3, 0x8b, 0x4c, 0x22], 10);
    pub const TAPER: NameKey = ([0x70, 0xae, 0x93, 0xc8, 0x91, 0x33, 0xc2, 0x34], 10);
    pub const POINT_CAP: NameKey = ([0x96, 0xf0, 0x4e, 0x0a, 0xe0, 0xf2, 0x78, 0xf4], 8);
    pub const POINT_LIFE: NameKey = ([0x31, 0xda, 0x84, 0xf7, 0x8f, 0xb0, 0x05, 0x6f], 15);
    pub const U_SPEED: NameKey = ([0x3d, 0xd7, 0xf6, 0x90, 0x08, 0xc0, 0xad, 0x4a], 4);
    pub const LAY_PERIOD: NameKey = ([0xaf, 0xaa, 0x25, 0x36, 0x6e, 0xed, 0x5c, 0xad], 15);
    pub const MIX: NameKey = ([0x64, 0x67, 0x3b, 0x24, 0xc2, 0xe4, 0x94, 0x07], 9);
    pub const CUTOFF: NameKey = ([0x85, 0x6a, 0x3c, 0x18, 0xd0, 0xbc, 0x5f, 0x7e], 9);
    pub const TINT: NameKey = ([0x27, 0xdb, 0xf0, 0xdc, 0x70, 0xf6, 0xa3, 0xab], 7);
    pub const RASTER: NameKey = ([0xef, 0xe4, 0xbd, 0x34, 0x90, 0xf8, 0x60, 0x14], 8);
    pub const FACING: NameKey = ([0x32, 0xea, 0x29, 0x4e, 0xc9, 0x2c, 0x94, 0xcc], 10);
}

/// A trail key's settings (FMT_SPR_LTC_FX §6.4.2).
#[derive(Debug, Clone, PartialEq)]
pub struct TrailKey {
    /// Texture path (`None`: untextured).
    pub image: Option<String>,
    /// Half the ribbon's width, units (the quad corners lie this far either side of a point).
    pub half_width: f32,
    /// How the width follows the live point count: 0 constant, 1 grows, 2 grows then shrinks, 3 shrinks.
    pub taper: i32,
    /// The most points alive at once.
    pub point_cap: u32,
    /// A point's life, seconds.
    pub point_life: f32,
    /// Texture U scroll, units per second.
    pub u_speed: f32,
    /// Seconds between two laid points.
    pub lay_period: f32,
    /// Indexes of the draw-primitive tables of RENDER_2009.md §12.3: blend, alpha test, colour op.
    pub mix: i32,
    pub cutoff: i32,
    pub tint: i32,
    /// 0 wireframe, 1 solid.
    pub raster: i32,
    /// 0 across the trail as the camera sees it; 1 / 2 / 3 the up / right / forward axis of the key's rotation.
    pub facing: i32,
}

fn find(list: &[Property], k: NameKey) -> Option<&FieldValue> {
    list.iter()
        .find(|p| name_key(p.name.to_ascii_lowercase().as_bytes()) == k)
        .map(|p| &p.value)
}

fn f32_of(list: &[Property], k: NameKey, d: f32) -> f32 {
    match find(list, k) {
        Some(FieldValue::Float(x)) if x.is_finite() => *x,
        Some(FieldValue::Int(i)) => *i as f32,
        _ => d,
    }
}

fn i32_of(list: &[Property], k: NameKey, d: i32) -> i32 {
    match find(list, k) {
        Some(FieldValue::Int(i)) => *i,
        Some(FieldValue::Choice { index, .. }) => *index,
        Some(FieldValue::Float(x)) if x.is_finite() => *x as i32,
        _ => d,
    }
}

impl TrailKey {
    /// The key of a trail key's property list; `None` when it can draw nothing (a cap of 0 or a width of 0: the 2009
    /// init fails then).
    // EVIDENCE: clientfx+0x21fc0 (parser: the int cap kept unsigned, the choices by their leading index),
    // clientfx+0x21e10 (what a key that omits a property keeps: period 0.1, life 2.0, cap 50, half-width 20, solid),
    // clientfx+0x22c90 (init fails on a cap of 0 or a half-width of 0)
    pub fn of(list: &[Property]) -> Option<TrailKey> {
        let image = find(list, prop::IMAGE)
            .and_then(|v| v.path_parts())
            .and_then(|(_, p)| p)
            .filter(|p| !p.trim().is_empty())
            .map(|p| p.to_string());
        let k = TrailKey {
            image,
            half_width: f32_of(list, prop::HALF_WIDTH, 20.0),
            taper: i32_of(list, prop::TAPER, 0),
            point_cap: i32_of(list, prop::POINT_CAP, 50) as u32,
            point_life: f32_of(list, prop::POINT_LIFE, 2.0),
            u_speed: f32_of(list, prop::U_SPEED, 0.0),
            lay_period: f32_of(list, prop::LAY_PERIOD, 0.1),
            mix: i32_of(list, prop::MIX, 0),
            cutoff: i32_of(list, prop::CUTOFF, 0),
            tint: i32_of(list, prop::TINT, 0),
            raster: i32_of(list, prop::RASTER, 1),
            facing: i32_of(list, prop::FACING, 0),
        };
        (k.point_cap != 0 && k.half_width != 0.0).then_some(k)
    }

    /// The half-width of every point of a trail with `n` live points (one value for the whole trail per update).
    // EVIDENCE: clientfx+0x22190
    pub fn style_width(&self, n: u32) -> f32 {
        let (n, l, w) = (n as f32, self.point_cap as f32, self.half_width);
        match self.taper {
            0 => w,
            1 => (n - 2.0) / l * w,
            2 if n < (l + 1.0) / 2.0 => (n - 2.0) / l * w,
            2 | 3 => (l - n + 2.0) / l * w,
            _ => 0.0,
        }
    }
}

/// How a trail's blend index (the draw object's blend table, RENDER_2009.md §12.3) is drawn.
// SPEC: RENDER_2009.md §12.3 (blend 1 ONE / ONE, 3 SRCALPHA / INVSRCALPHA, 7 SRCALPHA / ONE, 10 DESTCOLOR / ZERO)
// DC-DEFAULT: CLI-1984 (proposed) 1 full-strength add, 7 add by alpha, 10 multiply, anything else alpha blending
// (every ROM trail uses 1); the alpha-test, colour-op and raster indexes are not applied: the ROM's are off,
// texture x vertex colour and solid, which is how every effect quad draws
pub fn blend_of(mix: i32) -> Blend {
    match mix {
        1 => Blend::AddOne,
        7 => Blend::Additive,
        10 => Blend::Multiply,
        _ => Blend::Alpha,
    }
}

/// Steps per second of the trail clock.
// DC-DEFAULT: CLI-1983 (proposed) 60 steps per second from the key's start, as CLI-513's effect clock: the 2009 trail
// stepped once per drawn frame (clientfx+0x22e90 takes the frame time), so its point spacing followed the frame rate;
// here the same session time gives the same ribbon at any frame rate. The place of every step of one drawn frame is
// the key's place in that frame.
pub const TRAIL_HZ: f32 = 60.0;

/// One point of the ribbon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub pos: Vec3,
    /// The half-width direction of a facing 1..3 trail (the rotation's axis when the point was laid).
    pub axis: Vec3,
    pub u: f32,
    /// Seconds.
    pub age: f32,
}

/// One running trail.
#[derive(Debug, Clone, Default)]
pub struct Trail {
    pub points: VecDeque<Point>,
    /// Seconds since the last point was laid.
    since: f32,
    /// Texture U scroll.
    pub scroll: f32,
    /// Clock steps taken.
    steps: u64,
    /// The section count the last step's widths were taken at (before that step's expiry; 0: no step yet).
    width_n: u32,
    /// The time and place of the last [`Trail::advance`] (the steps up to the next one go from there).
    last: Option<(f32, Vec3)>,
}

/// The rotation's axis a facing 1 / 2 / 3 trail lays its points along (zero for facing 0).
// EVIDENCE: clientfx+0x1b10 (up), clientfx+0x1ac0 (right), clientfx+0x1b60 (forward)
fn axis_of(facing: i32, rot: Quat) -> Vec3 {
    match facing {
        1 => rot * Vec3::Y,
        2 => rot * Vec3::X,
        3 => rot * Vec3::Z,
        _ => Vec3::ZERO,
    }
}

impl Trail {
    /// A trail whose first point lies at `at` (U 0, age 0).
    // EVIDENCE: clientfx+0x22c90
    // DC-DEFAULT: CLI-2012 (proposed) the first section lies at the key's place when the key starts (the 2009 init laid
    // it at the create position unless that was more than 256 units from the new object's position, FMT_SPR_LTC_FX
    // §6.4.4 init step 4; for a key without an offset or socket both are the group's place)
    pub fn new(at: Vec3) -> Trail {
        let mut t = Trail::default();
        t.points.push_back(Point {
            pos: at,
            axis: Vec3::ZERO,
            u: 0.0,
            age: 0.0,
        });
        t
    }

    /// No point is left: the trail has ended.
    // EVIDENCE: clientfx+0x22740
    pub fn finished(&self) -> bool {
        self.points.is_empty()
    }

    /// Steps the trail on [`TRAIL_HZ`] to `t` seconds after the key's start. `place` and `rot`: the key's place and
    /// rotation now; `ended`: the key's life is over (no new point, the newest stops following).
    // DC-DEFAULT: CLI-2012 (proposed) "stopped" (the 2009 shared flag bit 2, whose setter is not traced,
    // FMT_SPR_LTC_FX §6.4.3) is taken as the key's time past its end
    // DC-DEFAULT: CLI-2014 (proposed; amends CLI-1983) the steps between two drawn frames take the key's place
    // linearly between its places in those frames (before, every step of a frame took that frame's place: a client
    // drawing every 0.25 s laid all its sections at one point and the 0.2 s sections of a socket trail had expired by
    // the next frame, so the ribbon had no length)
    pub fn advance(&mut self, key: &TrailKey, t: f32, place: Vec3, rot: Quat, ended: bool) {
        // a step that falls on this frame's time is taken (float rounding of `t` must not hold it a frame)
        let want = (t.max(0.0) * TRAIL_HZ + 1e-3) as u64;
        let from = self.last.filter(|(t0, _)| t > *t0);
        while self.steps < want && !self.finished() {
            let at = match from {
                Some((t0, p0)) => {
                    let ts = (self.steps + 1) as f32 / TRAIL_HZ;
                    p0.lerp(place, ((ts - t0) / (t - t0)).clamp(0.0, 1.0))
                }
                None => place,
            };
            self.step(key, 1.0 / TRAIL_HZ, at, rot, ended);
            self.steps += 1;
        }
        self.last = Some((t, place));
    }

    /// One update of the 2009 trail.
    // EVIDENCE: clientfx+0x22e90 (update), clientfx+0x13040 (append at the tail), clientfx+0x21f00 (unlink),
    // clientfx+0x11b30 (clear)
    fn step(&mut self, key: &TrailKey, dt: f32, place: Vec3, rot: Quat, ended: bool) {
        if self.points.len() < 2 && ended {
            self.points.clear();
            return;
        }
        self.since += dt;
        let n = self.points.len() as u32;
        if !ended && n < key.point_cap && (self.since > key.lay_period || n == 1) {
            let u = match self.points.back() {
                Some(tail) => tail.u + (place - tail.pos).length() / key.half_width,
                None => 0.0,
            };
            self.points.push_back(Point {
                pos: place,
                axis: axis_of(key.facing, rot),
                u,
                age: 0.0,
            });
            self.since = 0.0;
        }
        if self.points.len() < 2 {
            return;
        }
        if !ended {
            if let Some(tail) = self.points.back_mut() {
                tail.pos = place;
            }
        }
        for p in self.points.iter_mut() {
            p.age += dt;
        }
        // the widths of this update are taken before its expiry (clientfx+0x22e90: the sideways loop runs before the
        // unlink loop)
        self.width_n = self.points.len() as u32;
        // every point but the newest expires at its life
        let last = self.points.len() - 1;
        let mut i = 0;
        self.points.retain(|p| {
            let keep = i == last || p.age < key.point_life;
            i += 1;
            keep
        });
        self.scroll += dt * key.u_speed;
    }

    /// The trail's triangles: per neighbouring pair (older A, newer B) six corners, (A+, B+, B-) and (A+, B-, A-), in
    /// the space of `place` (world, or eye space for a first-person group). `view` maps that space to the camera's
    /// (identity in eye space); facing 0 finds the half-width across the trail there.
    // EVIDENCE: clientfx+0x227e0 (the corners; V 0 on the + side, 1 on the - side; U + scroll), clientfx+0x22e90
    // (facing 0: (dy, -dx, 0) of the neighbours in the camera frame, every half-width scaled to the taper's width),
    // clientfx+0x1110 (the colour at fmod(age / life, 1))
    // DC-DEFAULT: CLI-1983 (proposed) the camera-frame half-width is turned back to world space and the corners drawn
    // in world space (the 2009 draw handed camera-frame positions to the engine, FMT_SPR_LTC_FX §6.4.5, UNPROVEN how
    // they were placed)
    // DC-DEFAULT: CLI-2012 (proposed) the camera frame is `view`'s (x right, y up): which edge takes V 0 follows from
    // it, the 2009 camera frame's handedness is not traced; the colour comes from crate::fx::colour_at: below the
    // first key the first key's colour holds (the 2009 lookup interpolated from keys 0 and 1, i.e. extrapolated), at or
    // past the last the last key's (2009: the previous section's values stayed), and over a span of 0 the later key's
    // (2009: the first output kept its previous value, §6.4.4 step 6.3.4)
    pub fn corners(&self, key: &TrailKey, colours: &[ColourKey], view: Mat4) -> Vec<Corner> {
        let n = self.points.len();
        if n < 2 {
            return Vec::new();
        }
        // SPEC: FMT_SPR_LTC_FX.md §6.4.4 update step 6.3.3 (the count before step 6.4's expiry)
        let half = key.style_width(if self.width_n > 0 { self.width_n } else { n as u32 });
        let inv = view.inverse();
        let vp: Vec<Vec3> = self
            .points
            .iter()
            .map(|p| view.transform_point3(p.pos))
            .collect();
        let side: Vec<Vec3> = (0..n)
            .map(|i| {
                let s = if key.facing == 0 {
                    let d = if i == 0 {
                        vp[1] - vp[0]
                    } else if i == n - 1 {
                        vp[i] - vp[i - 1]
                    } else {
                        (vp[i + 1] - vp[i - 1]) * 0.5
                    };
                    inv.transform_vector3(Vec3::new(d.y, -d.x, 0.0))
                } else {
                    self.points[i].axis
                };
                if s.length_squared() > 0.0 {
                    s.normalize() * half
                } else {
                    s
                }
            })
            .collect();
        let colour = |p: &Point| {
            let f = if key.point_life > 0.0 {
                (p.age / key.point_life).rem_euclid(1.0)
            } else {
                0.0
            };
            let (rgb, a) = colour_at(colours, f);
            (rgb.map(|c| (c / 255.0).clamp(0.0, 1.0)), a.clamp(0.0, 1.0))
        };
        let mut out = Vec::with_capacity((n - 1) * 6);
        for i in 0..n - 1 {
            let (a, b) = (&self.points[i], &self.points[i + 1]);
            let (ca, cb) = (colour(a), colour(b));
            let (ua, ub) = (a.u + self.scroll, b.u + self.scroll);
            let c = |pos: Vec3, u: f32, v: f32, col: ([f32; 3], f32)| Corner {
                pos,
                uv: [u, v],
                colour: [col.0[0], col.0[1], col.0[2], col.1],
            };
            out.push(c(a.pos + side[i], ua, 0.0, ca));
            out.push(c(b.pos + side[i + 1], ub, 0.0, cb));
            out.push(c(b.pos - side[i + 1], ub, 1.0, cb));
            out.push(c(a.pos + side[i], ua, 0.0, ca));
            out.push(c(b.pos - side[i + 1], ub, 1.0, cb));
            out.push(c(a.pos - side[i], ua, 1.0, ca));
        }
        out
    }
}

/// One corner of a trail triangle: position, texture coordinates, colour (0..1, straight alpha).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corner {
    pub pos: Vec3,
    pub uv: [f32; 2],
    pub colour: [f32; 4],
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn key() -> TrailKey {
        TrailKey {
            image: None,
            half_width: 10.0,
            taper: 0,
            point_cap: 50,
            point_life: 0.5,
            u_speed: 0.0,
            lay_period: 0.05,
            mix: 1,
            cutoff: 0,
            tint: 1,
            raster: 1,
            facing: 0,
        }
    }

    #[test]
    fn a_key_without_properties_takes_the_constructor_defaults() {
        let k = TrailKey::of(&[]).expect("defaults draw");
        assert_eq!(
            (
                k.half_width,
                k.point_cap,
                k.point_life,
                k.lay_period,
                k.raster
            ),
            (20.0, 50, 2.0, 0.1, 1)
        );
        assert_eq!(
            (k.taper, k.mix, k.facing, k.image.is_none()),
            (0, 0, 0, true)
        );
    }

    #[test]
    fn width_tapers_follow_the_live_point_count() {
        let mut k = key();
        k.point_cap = 10;
        assert_eq!(k.style_width(6), 10.0);
        k.taper = 1;
        assert_eq!(k.style_width(7), 5.0);
        k.taper = 3;
        assert_eq!(k.style_width(7), 5.0);
        assert_eq!(k.style_width(2), 10.0);
        k.taper = 2;
        assert_eq!(k.style_width(4), 2.0);
        assert_eq!(k.style_width(8), 4.0);
        k.taper = 9;
        assert_eq!(k.style_width(5), 0.0);
    }

    /// CLI-2014: a client that draws only every 0.25 s still gets a ribbon of the emitter's path: the steps between
    /// two frames take the places between the frames' places (before, all sat at one point and had expired by the next
    /// frame, the probe of the Cabin Fever end scene in a headless run with frames 15 steps apart).
    #[test]
    fn steps_between_sparse_frames_follow_the_path_between_them() {
        let mut k = key();
        k.point_life = 0.2;
        k.lay_period = 0.03;
        let path = |s: f32| Vec3::new(400.0 * s, 0.0, 0.0);
        let mut sparse = Trail::new(path(0.0));
        let mut dense = Trail::new(path(0.0));
        for f in 1..=60 {
            let s = f as f32 / TRAIL_HZ;
            dense.advance(&k, s, path(s), Quat::IDENTITY, false);
            if f % 15 == 0 {
                sparse.advance(&k, s, path(s), Quat::IDENTITY, false);
            }
        }
        let span = |t: &Trail| t.points.back().unwrap().pos.x - t.points.front().unwrap().pos.x;
        assert!(span(&sparse) > 40.0, "{:?}", sparse.points);
        assert!((span(&sparse) - span(&dense)).abs() < 1e-3, "{} {}", span(&sparse), span(&dense));
        assert_eq!(sparse.points.len(), dense.points.len());
    }

    /// CLI-2012: the widths of an update are those of the count before its expiry (FMT_SPR_LTC_FX §6.4.4 step 6.3
    /// before 6.4): in the step where a section expires the ribbon keeps the wider (taper 3) width of one more section.
    #[test]
    fn the_width_takes_the_count_before_expiry() {
        let mut k = key();
        k.taper = 3;
        k.point_cap = 10;
        k.point_life = 0.1;
        k.lay_period = 1.0;
        let p = |x: f32, age: f32| Point {
            pos: Vec3::new(x, 0.0, 0.0),
            axis: Vec3::ZERO,
            u: 0.0,
            age,
        };
        let mut t = Trail::default();
        t.points.extend([p(0.0, 0.095), p(10.0, 0.05), p(20.0, 0.0)]);
        t.step(&k, 1.0 / TRAIL_HZ, Vec3::new(21.0, 0.0, 0.0), Quat::IDENTITY, false);
        assert_eq!(t.points.len(), 2, "the oldest expired in this step");
        let c = t.corners(&k, &[], Mat4::IDENTITY);
        let w = (c[0].pos - c[5].pos).length() * 0.5;
        assert!((w - k.style_width(3)).abs() < 1e-4, "{w} vs {}", k.style_width(3));
        assert!(k.style_width(3) < k.style_width(2));
    }

    #[test]
    fn a_moving_emitter_lays_points_at_the_period_and_they_expire() {
        let k = key();
        let mut t = Trail::new(Vec3::ZERO);
        // 200 units per second along x for 0.4 s
        for i in 1..=24 {
            let s = i as f32 / TRAIL_HZ;
            t.advance(&k, s, Vec3::new(200.0 * s, 0.0, 0.0), Quat::IDENTITY, false);
        }
        let n = t.points.len();
        // the first update lays the second point, then one every 4 steps (more than 0.05 s)
        assert!((6..=9).contains(&n), "{n}");
        let tail = t.points.back().unwrap();
        assert!((tail.pos.x - 80.0).abs() < 1e-3);
        // a new point's U is the newest point's U plus its distance from it / half-width; the newest point rides with
        // the emitter, so that distance is one step's travel (200 / 60 units)
        let (p, q) = (t.points[n - 3], t.points[n - 2]);
        assert!(
            (q.u - p.u - 200.0 / 60.0 / 10.0).abs() < 1e-3,
            "{p:?} {q:?}"
        );
        // the key ends: the points expire and the trail ends within a point's life
        for i in 25..=60 {
            t.advance(
                &k,
                i as f32 / TRAIL_HZ,
                Vec3::new(80.0, 0.0, 0.0),
                Quat::IDENTITY,
                true,
            );
        }
        assert!(t.finished());
    }

    #[test]
    fn the_cap_holds_and_the_newest_point_rides_with_the_emitter() {
        let mut k = key();
        k.point_cap = 4;
        k.point_life = 100.0;
        let mut t = Trail::new(Vec3::ZERO);
        for i in 1..=120 {
            let s = i as f32 / TRAIL_HZ;
            t.advance(&k, s, Vec3::new(0.0, 0.0, 100.0 * s), Quat::IDENTITY, false);
        }
        assert_eq!(t.points.len(), 4);
        assert!((t.points.back().unwrap().pos.z - 200.0).abs() < 1e-3);
    }

    #[test]
    fn the_same_time_gives_the_same_trail_at_any_frame_rate() {
        let k = key();
        let path = |s: f32| Vec3::new(150.0 * s, 20.0 * s, 0.0);
        let run = |fps: u32| {
            let mut t = Trail::new(Vec3::ZERO);
            for f in 1..=fps / 2 {
                let s = f as f32 / fps as f32;
                t.advance(&k, s, path(s), Quat::IDENTITY, false);
            }
            t.points.iter().map(|p| p.age).collect::<Vec<_>>()
        };
        assert_eq!(run(60), run(240));
    }

    #[test]
    fn quads_face_the_camera_with_the_taper_width() {
        let k = key();
        let mut t = Trail::new(Vec3::ZERO);
        t.points.push_back(Point {
            pos: Vec3::new(100.0, 0.0, 0.0),
            axis: Vec3::ZERO,
            u: 10.0,
            age: 0.0,
        });
        // the camera looks along +z at the trail (view = identity): the half-width lies along y
        let c = t.corners(&k, &[], Mat4::IDENTITY);
        assert_eq!(c.len(), 6);
        assert!(
            (c[0].pos - Vec3::new(0.0, -10.0, 0.0)).length() < 1e-4,
            "{:?}",
            c[0].pos
        );
        assert!((c[5].pos - Vec3::new(0.0, 10.0, 0.0)).length() < 1e-4);
        assert_eq!(
            (c[0].uv, c[1].uv, c[2].uv),
            ([0.0, 0.0], [10.0, 0.0], [10.0, 1.0])
        );
        // seen from the side (the camera turned a quarter about y) the half-width still lies across the view
        let side = Mat4::from_quat(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        let c = t.corners(&k, &[], side);
        assert!((c[0].pos.length() - 10.0).abs() < 1e-3);
        assert!(c[0].pos.x.abs() < 1e-3, "{:?}", c[0].pos);
    }

    #[test]
    fn facing_axes_come_from_the_key_rotation() {
        let mut k = key();
        k.facing = 1;
        let mut t = Trail::new(Vec3::ZERO);
        t.advance(
            &k,
            1.0 / TRAIL_HZ,
            Vec3::new(50.0, 0.0, 0.0),
            Quat::IDENTITY,
            false,
        );
        let c = t.corners(&k, &[], Mat4::IDENTITY);
        // the newest point's half-width is the up axis x 10; the first point's is zero
        assert!(
            (c[1].pos - Vec3::new(50.0, 10.0, 0.0)).length() < 1e-4,
            "{:?}",
            c[1].pos
        );
        assert_eq!(c[0].pos, Vec3::ZERO);
    }

    #[test]
    fn the_colour_follows_the_keys_by_age() {
        let mut k = key();
        k.point_life = 1.0;
        let keys = [
            ColourKey {
                t: 0.0,
                rgb: [255.0, 255.0, 255.0],
                alpha: 1.0,
            },
            ColourKey {
                t: 1.0,
                rgb: [0.0, 0.0, 0.0],
                alpha: 1.0,
            },
        ];
        let mut t = Trail::new(Vec3::ZERO);
        t.points[0].age = 0.5;
        t.points.push_back(Point {
            pos: Vec3::X,
            axis: Vec3::ZERO,
            u: 0.0,
            age: 0.0,
        });
        let c = t.corners(&k, &keys, Mat4::IDENTITY);
        assert!((c[0].colour[0] - 0.5).abs() < 1e-3);
        assert_eq!(c[1].colour[0], 1.0);
        assert_eq!(blend_of(1), Blend::AddOne);
    }
}
