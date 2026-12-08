//! BOT-236..239, BOT-248 / BOT-249: how a human-style bot (`--style human`) moves between and in its fights, sans-IO:
//!
//! 1. HOPS (BOT-236): running jumps on a straight stretch of its way (a player's hop while running; the 2009 jump
//!    keeps the run's flat speed, MOVEMENT_2009 6.7), never while it walks quietly, never one the jump test refuses.
//! 2. FIGHT (BOT-237): a fight move's change of direction sometimes carries a jump, and a fight period is sometimes
//!    crouched (read by `fightmove`).
//! 3. REST (BOT-238): the view rests while the bot walks and turns at once when the way's look has moved far from it
//!    or after a short rest (in place of a view that follows every small change of the way); and a bot that stands
//!    with nothing to do takes a short side step after a short rest (short stops in place of long ones).
//! 4. SETTLE (BOT-239): the first shot at a fresh sighting waits a settle after the perception delay while the hand
//!    keeps aiming (a later, steadier first shot in place of a quick one; read by `shooter`).
//! 5. THREAT (BOT-248): a settle ends early when the bot notices its target aiming at it or is hit from the front (a
//!    person takes his time on a foe who has not seen him and fires at once at one who has).
//! 6. LOOSE (BOT-249): between bursts the hand drifts more than in one; a burst starts only with the crosshair back on
//!    the target (BOT-243), so the shots stay as accurate.
//!
//! Every number is a function of the skill level ([`table`], read with [`crate::skill::curve`]) or a constant here,
//! fitted to the recorded play of 2026-12-08, n = 1 player (a strong one): refit them when more play is recorded. A
//! DeCombat bot rule (our own bot design), none of it a 2009 rule.
// Provenance: ORIGINAL (our own bot design; no 2009 behaviour)
// DC-DEFAULT: BOT-236..239, BOT-248, BOT-249 (proposed)

use crate::people;
use crate::skill::{curve, AimRng};

type Millis = u32;

fn since(now: Millis, then: Millis) -> u32 {
    now.wrapping_sub(then)
}

fn due(now: Millis, at: Millis) -> bool {
    since(now, at) < 0x8000_0000
}

/// The tunable anchors, `(level, value)`. Level 50 is the recorded people's median ([`crate::people`], BOT-240: fitted
/// to the recorded play of 2026-12-08, n = 1 player, a strong one; refit with the command in that module); the
/// default range 30..65 spreads round it by movement skill ([`table::SPREAD`]) and by the first shot's settle, never
/// by a reaction quicker than the people's lower quartile.
pub mod table {
    /// BOT-236..238: the movement skill against the people's median (1 at 50): the jumps, the fight crouch and the
    /// stand's rest scale with it.
    pub const SPREAD: [(u8, f32); 5] = [(0, 0.25), (30, 0.6), (50, 1.0), (65, 1.2), (100, 1.4)];
    /// BOT-238: the view's rest while walking, drawn uniform between these, ms (calibrated toward the people's
    /// share of the travelling time the view is held still, `people::VIEW_HELD`).
    pub const REST_MIN_MS: [(u8, f32); 2] = [(0, 700.0), (100, 500.0)];
    pub const REST_MAX_MS: [(u8, f32); 2] = [(0, 2000.0), (100, 1500.0)];
    /// BOT-239: the first shot after a fresh sighting against the people's median (1 at 50); the top is the people's
    /// lower quartile over their median (see [`super::first_settle_ms`]).
    pub const SLOWER: [(u8, f32); 4] = [(0, 1.5), (30, 1.25), (50, 1.0), (65, 0.92)];
    /// BOT-243: a fresh burst starts with the crosshair within this many times the fire tolerance of the target itself
    /// (a weaker player pulls the trigger before the crosshair is on).
    pub const ON_TOL: [(u8, f32); 5] = [(0, 2.5), (30, 1.8), (50, 1.25), (70, 1.0), (100, 1.0)];
    /// BOT-250: the settle added above 65, ms (on top of 65's): rooms of 2026-12-08 (FFA, 4 a level) gave a median
    /// first shot after a near contact of 1441 / 1284 / 1111 / 948 ms at 70 / 80 / 90 / 100 with 65's settle alone,
    /// under the people's lower quartile (1514); 310 / 470 / 640 ms then gave 1700 / 1400 / 1486 at 70 / 80 / 90 and
    /// 1240 at 100. Level 100 is let go under it (none added there).
    pub const ABOVE: [(u8, f32); 5] = [(65, 0.0), (70, 310.0), (80, 620.0), (90, 720.0), (100, 0.0)];
    /// BOT-248: the chance the bot notices, during its settle, that its target's aim has come onto it (rolled once a
    /// settle; a hit taken from the front is always noticed) ...
    pub const NOTICE: [(u8, f32); 5] = [(0, 0.0), (30, 0.2), (50, 0.4), (65, 0.6), (100, 0.9)];
    /// ... and how soon after it fires then, ms (the rest of the settle is dropped).
    pub const THREAT_MS: [(u8, f32); 3] = [(0, 450.0), (50, 300.0), (100, 180.0)];
    /// BOT-249: the hand's drift between bursts against the drift in one (1 = the same): a person's view is loose
    /// between shots and on the foe when he fires (fitted toward `people::HOLD_ERR_DEG` at 50: 2.5 gave 11 degrees
    /// against his 13.75 in FFA rooms of 2026-12-08, hits per shot 0.32).
    pub const LOOSE: [(u8, f32); 3] = [(0, 3.5), (50, 3.5), (100, 2.5)];
}

/// The movement skill at `level` (1 = the people's median).
pub fn spread(level: u8) -> f32 {
    curve(&table::SPREAD, level)
}

/// BOT-236: running jumps a minute on a straight stretch of the way.
pub fn hops_per_min(level: u8) -> f32 {
    people::JUMPS_TRAVEL_PER_MIN * spread(level)
}

/// BOT-237: a human-style fight changes direction about this often a minute (BOT-210's commitments at 50).
pub const FIGHT_TURNS_PER_MIN: f32 = 45.0;

/// BOT-237: the chance a fight move's change of direction carries a jump (the people's fight jumps a minute over
/// [`FIGHT_TURNS_PER_MIN`], by the movement skill), at most 0.6.
pub fn fight_hop(level: u8) -> f32 {
    (people::JUMPS_FIGHT_PER_MIN / FIGHT_TURNS_PER_MIN * spread(level)).min(0.6)
}

/// BOT-237: the chance a fight period is crouched (the people's share of shots fired crouched, by the movement
/// skill), at most 0.5.
pub fn fight_crouch(level: u8) -> f32 {
    (people::SHOTS_CROUCHED * spread(level)).min(0.5)
}

/// BOT-238: the mean stand before a side step, ms: the people's stop length over the movement skill.
pub fn stand_ms(level: u8) -> f32 {
    people::STOP_MS / spread(level).max(0.1)
}

/// BOT-239: the human style's own first shot after a near contact without the settle, level 50, ms (measured in
/// rooms with the settle off: refit it with the room recordings' `compare` when the hand aim changes).
// rooms of 2026-12-08: 1125 ms with the settle off; with the settle on the first shot came 150 ms later than the sum
// (the hand aims on through it): 1310; with BOT-242..244's trigger (a burst starts on the target) the rooms gave 1888
// at 50 (35 ms over the people's 1853): 1350
pub const BOT_FIRST_SHOT_MS: f32 = 1350.0;

/// BOT-239: the settle of the first shot at a fresh sighting, ms: what brings the bot's first shot to the people's
/// median at 50, slower below, faster above but never under the people's lower quartile.
pub fn first_settle_ms(level: u8) -> u32 {
    let q1 = people::FIRST_SHOT_NEAR_Q1_MS / people::FIRST_SHOT_NEAR_MS;
    let mut a = table::SLOWER.to_vec();
    a.push((100, q1.min(0.92)));
    let k = curve(&a, level).max(q1);
    let settle = (people::FIRST_SHOT_NEAR_MS * k - BOT_FIRST_SHOT_MS).max(0.0);
    // BOT-250: above 65 the bot's own first shot gets quicker by itself (a quicker perception, turn and trigger, and
    // a quicker room): the settle of 65 plus [`table::ABOVE`] keeps it over the people's lower quartile up to 90
    if level > 65 {
        let top = (people::FIRST_SHOT_NEAR_MS * curve(&table::SLOWER, 65) - BOT_FIRST_SHOT_MS).max(0.0);
        return (top + curve(&table::ABOVE, level)).round() as u32;
    }
    settle.round() as u32
}

/// BOT-245: the human style sprints on a walk to a goal farther than this (flat), units.
// DC-DEFAULT: BOT-245 (proposed) 400 units
pub const SPRINT_TRAVEL_U: f32 = 400.0;
/// BOT-245: the walks that are no travel (a stand, a post, a step to cover or away): no sprint.
pub const NO_SPRINT_KINDS: [&str; 8] = ["cover", "keep_away", "hold", "post", "post_stand", "spy_lurk", "stop", "fall_back"];

/// BOT-246: the human style walks quietly only while an enemy it heard (not seen) is within this (flat), units ...
// DC-DEFAULT: BOT-246 (proposed) 600 units, 1500 ms (amends BOT-235's 900 units, 3 s: the bots walked a quarter of
// their moving time, the recorded people 8 %)
pub const QUIET_U: f32 = 600.0;
/// ... and heard at most this long ago, ms.
pub const QUIET_MS: u32 = 1_500;

/// BOT-249: the hand is loose between bursts for this long after a shot, ms (the reader's view between shots is taken
/// 150..1000 ms after one).
// DC-DEFAULT: BOT-249 (proposed) 2000 ms
pub const LOOSE_MS: u32 = 2_000;

/// BOT-242: the human style's shot gap in a burst is the gun's own cycle, never under this, ms.
// DC-DEFAULT: BOT-242 (proposed) 60 ms
pub const TRIGGER_FLOOR_MS: u32 = 60;

/// BOT-236: no hop sooner than this after the last (the 2009 hop penalty recovers in about 0.6 s, 6.7), ms.
pub const HOP_GAP_MS: u32 = 1500;
/// BOT-236: a hop only at a run: the body's flat speed at least this, u/s.
pub const HOP_MIN_SPEED: f32 = 200.0;
/// BOT-236: a hop only with no bend of the way within this many units ahead (the flight is about 160 units).
pub const HOP_CLEAR_U: f32 = 320.0;
/// BOT-238: the way's look this far from the resting view turns it at once, degrees.
pub const FLICK_DEG: f32 = 40.0;
/// BOT-238: a turn ends (the view rests again) within this of the look, degrees.
pub const SETTLE_DEG: f32 = 4.0;
/// BOT-238: the side step of a bot standing with nothing to do, ms.
pub const STEP_MS: u32 = 350;

/// What [`Hops::due`] needs to know of the body and its way.
#[derive(Debug, Clone, Copy)]
pub struct HopSense {
    pub level: u8,
    /// The body's flat speed, u/s.
    pub speed: f32,
    /// The body may jump now (on its feet, not on a ladder, standing tall).
    pub can_jump: bool,
    /// No bend of the way within [`HOP_CLEAR_U`] ahead.
    pub straight: bool,
    /// The body walks quietly (BOT-233 / BOT-235): no hop, a jump is heard.
    pub quiet: bool,
}

/// BOT-236: the running jumps' clock.
#[derive(Debug, Clone)]
pub struct Hops {
    rng: AimRng,
    next: Option<Millis>,
}

impl Hops {
    pub fn new(seed: u64) -> Self {
        Hops {
            rng: AimRng::new(seed ^ 0x6a17_0236),
            next: None,
        }
    }

    /// The wait to the next hop: exponential at the level's rate, never under [`HOP_GAP_MS`], ms.
    fn draw(&mut self, level: u8) -> u32 {
        let rate = hops_per_min(level);
        if rate <= 0.0 {
            return u32::MAX / 4;
        }
        let mean = 60_000.0 / rate;
        let u = self.rng.unit().clamp(1e-6, 1.0);
        ((-u.ln() * mean) as u32).max(HOP_GAP_MS)
    }

    /// Whether the body hops now: the drawn time has come and the stretch allows one. A hop not allowed when due is
    /// taken at the next tick that allows it.
    pub fn due(&mut self, now: Millis, s: &HopSense) -> bool {
        let next = match self.next {
            Some(n) => n,
            None => {
                let n = now.wrapping_add(self.draw(s.level));
                self.next = Some(n);
                n
            }
        };
        let ok = s.can_jump && s.straight && !s.quiet && s.speed >= HOP_MIN_SPEED;
        if ok && due(now, next) {
            self.next = None;
            return true;
        }
        false
    }

    /// The hop was refused (the jump test): the next is drawn afresh.
    pub fn refused(&mut self) {
        self.next = None;
    }
}

fn wrap(a: f32) -> f32 {
    let t = std::f32::consts::TAU;
    let r = (a + std::f32::consts::PI).rem_euclid(t) - std::f32::consts::PI;
    if r < -std::f32::consts::PI {
        r + t
    } else {
        r
    }
}

/// BOT-238: the walking view that rests and then turns.
#[derive(Debug, Clone)]
pub struct ViewRest {
    rng: AimRng,
    held: Option<(f32, f32)>,
    until: Millis,
    turning: bool,
}

impl ViewRest {
    pub fn new(seed: u64) -> Self {
        ViewRest {
            rng: AimRng::new(seed ^ 0x51e3_0238),
            held: None,
            until: 0,
            turning: false,
        }
    }

    fn rest(&mut self, now: Millis, level: u8, at: (f32, f32)) {
        let lo = curve(&table::REST_MIN_MS, level);
        let hi = curve(&table::REST_MAX_MS, level);
        self.held = Some(at);
        self.until = now.wrapping_add((lo + (hi - lo) * self.rng.unit()) as u32);
        self.turning = false;
    }

    /// The look to turn toward: the resting view while the way's look `want` (yaw, pitch) stays near it and the rest
    /// lasts, else `want` (the turn at the skill's rate follows) until the view `view` is within [`SETTLE_DEG`].
    pub fn look(&mut self, now: Millis, level: u8, want: (f32, f32), view: (f32, f32)) -> (f32, f32) {
        let Some(held) = self.held else {
            self.rest(now, level, view);
            return self.look(now, level, want, view);
        };
        if self.turning {
            if wrap(want.0 - view.0).abs() <= SETTLE_DEG.to_radians() {
                self.rest(now, level, want);
            }
            return want;
        }
        if wrap(want.0 - held.0).abs() > FLICK_DEG.to_radians() || due(now, self.until) {
            self.turning = true;
            return want;
        }
        held
    }

    /// The walk ended (a fight, a stand, a look of its own): the next walk rests from where the view is then.
    pub fn reset(&mut self) {
        self.held = None;
        self.turning = false;
    }
}

/// BOT-238: the side step of a bot that stands with nothing to do.
#[derive(Debug, Clone)]
pub struct Fidget {
    rng: AimRng,
    since: Option<Millis>,
    wait: u32,
    step: Option<(Millis, i8)>,
    side: i8,
}

impl Fidget {
    pub fn new(seed: u64) -> Self {
        Fidget {
            rng: AimRng::new(seed ^ 0xf1d6_0238),
            since: None,
            wait: 0,
            step: None,
            side: 1,
        }
    }

    /// The bot does something else (walks, fights, holds an objective): the stand starts again when it stops.
    pub fn idle(&mut self) {
        self.since = None;
        self.step = None;
    }

    /// One tick of a stand: the side to step to now (-1 left, 1 right), none while it rests.
    pub fn tick(&mut self, now: Millis, level: u8) -> Option<i8> {
        if let Some((end, side)) = self.step {
            if !due(now, end) {
                return Some(side);
            }
            self.step = None;
            self.since = None;
        }
        let Some(from) = self.since else {
            // uniform round the mean stand, half of it either side
            self.since = Some(now);
            self.wait = (stand_ms(level) * (0.5 + self.rng.unit())) as u32;
            return None;
        };
        if since(now, from) < self.wait {
            return None;
        }
        // mostly back the way it stepped last (it stays near its place), now and then the same way again
        self.side = if self.rng.unit() < 0.75 { -self.side } else { self.side };
        self.step = Some((now.wrapping_add(STEP_MS), self.side));
        Some(self.side)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_50_is_the_people_and_30_to_65_spread_round_it() {
        assert_eq!(hops_per_min(50), people::JUMPS_TRAVEL_PER_MIN);
        assert!(hops_per_min(30) < hops_per_min(50) && hops_per_min(50) < hops_per_min(65));
        assert!(fight_hop(30) < fight_hop(65) && fight_crouch(30) < fight_crouch(65));
        assert!(stand_ms(30) > stand_ms(65));
        // the first shot: the people's median at 50, later at 30, never under their lower quartile
        let first = |l: u8| BOT_FIRST_SHOT_MS + first_settle_ms(l) as f32;
        assert!((first(50) - people::FIRST_SHOT_NEAR_MS).abs() <= 1.0);
        assert!(first(30) > first(50) && first(65) < first(50));
        for l in 0..=100u8 {
            assert!(first(l) >= people::FIRST_SHOT_NEAR_Q1_MS.min(BOT_FIRST_SHOT_MS) - 1.0, "{l}");
        }
        // BOT-250: above 65 the settle grows up to 90 (the bot's own shot gets quicker there); 100 has 65's
        assert!(first_settle_ms(70) > first_settle_ms(65) && first_settle_ms(90) > first_settle_ms(80));
        assert_eq!(first_settle_ms(100), first_settle_ms(66) - curve(&table::ABOVE, 66).round() as u32);
    }

    fn sense(level: u8) -> HopSense {
        HopSense {
            level,
            speed: 285.0,
            can_jump: true,
            straight: true,
            quiet: false,
        }
    }

    #[test]
    fn hops_come_at_the_levels_rate_and_only_on_a_straight_run() {
        let p = people::JUMPS_TRAVEL_PER_MIN;
        for (level, lo, hi) in [(30u8, 0.5 * p, 0.7 * p), (50, 0.85 * p, 1.1 * p), (100, 1.05 * p, 1.5 * p)] {
            let mut h = Hops::new(7);
            let mut n = 0;
            // ten minutes of 50 ms ticks
            for t in (0..600_000u32).step_by(50) {
                n += h.due(t, &sense(level)) as u32;
            }
            let per_min = n as f32 / 10.0;
            assert!((lo..=hi).contains(&per_min), "level {level}: {per_min}");
        }
        let mut h = Hops::new(7);
        for (i, s) in [
            HopSense { speed: 100.0, ..sense(100) },
            HopSense { straight: false, ..sense(100) },
            HopSense { quiet: true, ..sense(100) },
            HopSense { can_jump: false, ..sense(100) },
        ]
        .iter()
        .enumerate()
        {
            for t in (0..120_000u32).step_by(50) {
                assert!(!h.due(t, s), "case {i}");
            }
        }
        // a hop held back is taken as soon as the run allows it
        assert!(h.due(120_000, &sense(100)));
        let mut last = None;
        for t in (0..600_000u32).step_by(50) {
            if h.due(t, &sense(100)) {
                if let Some(l) = last {
                    assert!(t - l >= HOP_GAP_MS);
                }
                last = Some(t);
            }
        }
    }

    #[test]
    fn the_view_rests_then_turns_at_once() {
        let mut v = ViewRest::new(1);
        let d = |x: f32| x.to_radians();
        // a way that bends a little at a time: the view stays where it was
        let first = v.look(0, 50, (d(10.0), 0.0), (0.0, 0.0));
        assert_eq!(first, (0.0, 0.0));
        assert_eq!(v.look(100, 50, (d(20.0), 0.0), (0.0, 0.0)), (0.0, 0.0));
        // far off: it turns to the look and rests there once the view is on it
        assert_eq!(v.look(200, 50, (d(60.0), 0.0), (0.0, 0.0)), (d(60.0), 0.0));
        assert_eq!(v.look(250, 50, (d(65.0), 0.0), (d(30.0), 0.0)), (d(65.0), 0.0));
        assert_eq!(v.look(300, 50, (d(65.0), 0.0), (d(63.0), 0.0)), (d(65.0), 0.0));
        assert_eq!(v.look(350, 50, (d(80.0), 0.0), (d(65.0), 0.0)), (d(65.0), 0.0));
        // the rest runs out: it turns to the look though it is near
        let mut t = 350;
        while v.look(t, 50, (d(80.0), 0.0), (d(65.0), 0.0)) == (d(65.0), 0.0) {
            t += 50;
            assert!(t < 350 + 2100, "the rest ends");
        }
        assert!(t - 300 >= 600, "{t}");
    }

    #[test]
    fn a_stand_ends_in_a_short_side_step_after_a_short_rest() {
        let mut f = Fidget::new(3);
        let mut steps = Vec::new();
        let mut began = None;
        for t in (0..20_000u32).step_by(50) {
            match (f.tick(t, 50), began) {
                (Some(s), None) => began = Some((t, s)),
                (None, Some((b, s))) => {
                    steps.push((b, t - b, s));
                    began = None;
                }
                _ => {}
            }
        }
        assert!(steps.len() >= 5, "{steps:?}");
        for (_, len, _) in &steps {
            assert!((STEP_MS..=STEP_MS + 50).contains(len), "{steps:?}");
        }
        for w in steps.windows(2) {
            let rest = (w[1].0 - (w[0].0 + w[0].1)) as f32;
            let mean = stand_ms(50);
            assert!((0.45 * mean..=1.55 * mean + 50.0).contains(&rest), "{steps:?}");
        }
        f.idle();
        assert_eq!(f.tick(30_000, 50), None, "a new stand rests first");
    }
}
