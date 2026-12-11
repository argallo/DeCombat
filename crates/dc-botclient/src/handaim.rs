//! BOT-207..209: aim as a hand (`--style human`, BOT-203), sans-IO: the crosshair is a point that moves, and a miss
//! comes from where it is when the trigger breaks, not from a dice roll per shot. Small rules a watcher can read, each
//! with its own switch ([`Switches`]):
//!
//! 1. FOLLOW (BOT-207): the crosshair is a second-order follower (a spring with damping) toward the aim point, its
//!    speed capped by the level's turn rate. It leads a moving target by the target's angular speed as the bot
//!    perceived it a reaction ago, so it lags a strafe, swings past at a reversal and settles; a fast flick overshoots
//!    and settles. The aim point drifts slowly (the hand's wander, never under a few units at the target), and each
//!    shot adds only a small hand tremor. Recoil climbs the view and falls back as before (BOT-90).
//! 2. FIRST SHOT (BOT-208): from the first clear line the hand waits the level's perception delay, then moves; the
//!    shot breaks once the crosshair is within the fire tolerance, so a target that appears off-centre takes longer.
//!    A line blocked for less than the level's keep time keeps the reaction; behind cover longer, a short
//!    re-acquisition. While the line is blocked the hand aims at the last place the target was seen (led by its last
//!    seen motion for a moment that decays), never at where it is behind the wall.
//! 3. BURSTS (BOT-209): trigger discipline by range and weapon kind: taps far, short bursts in the middle, the
//!    trigger held close; a fast-firing gun (an SMG) holds longer, a shotgun or a scoped rifle is not touched.
//!
//! The classic style keeps the old aim (BOT-21..24 / BOT-90 / BOT-135: a turn at a capped rate plus a Gaussian error
//! per shot). Every number is a function of the skill level and lives in [`table`]. A DeCombat bot rule (our own bot
//! design), none of it a 2009 rule.
// Provenance: ORIGINAL (our own bot design; no 2009 behaviour)
// DC-DEFAULT: BOT-207..209 (proposed)

use std::collections::VecDeque;

use crate::skill::{curve, wrap_diff, AimRng};

type Millis = u32;

fn since(now: Millis, then: Millis) -> u32 {
    now.wrapping_sub(then)
}

fn later(a: Millis, b: Millis) -> bool {
    a != b && a.wrapping_sub(b) < 0x8000_0000
}

/// BOT-207..209: the one tunable table, `(level, value)` anchors read with [`crate::skill::curve`]. The stand-in
/// targets (no recordings of people yet): first clear line to first shot a median 250..450 ms by level; the aim error
/// at the shot grows with the target's angular speed; after a flick the crosshair settles within about 130..320 ms
/// of crossing the target (to half a degree).
// DC-DEFAULT: BOT-207..209 (proposed) the anchors below
pub mod table {
    /// BOT-207: the spring's natural frequency, rad/s (a good hand is quicker).
    pub const OMEGA: [(u8, f32); 3] = [(0, 17.0), (50, 19.0), (100, 23.0)];
    /// BOT-207: its damping ratio (under 1: it swings past and settles; a beginner swings more).
    pub const ZETA: [(u8, f32); 3] = [(0, 0.5), (50, 0.5), (100, 0.55)];
    /// BOT-207: the reaction to a change of the target's motion, ms (the lead follows the motion seen this
    /// long ago).
    pub const MOTION_REACT_MS: [(u8, f32); 3] = [(0, 350.0), (50, 250.0), (100, 150.0)];
    /// BOT-207: the share of the perceived angular speed the hand leads by (the rest is lag).
    pub const LEAD: [(u8, f32); 3] = [(0, 0.5), (50, 0.7), (100, 0.9)];
    /// BOT-207: the slow drift of the aim point, deg (one axis; time constant [`super::WANDER_TAU_MS`]). BOT-219: the
    /// drift and its floor calibrated by level so a level means about the same strength in both styles (rooms of
    /// bots, the match recorder: the human style hit far more often than classic at 50 and 70).
    // DC-DEFAULT: BOT-219 (proposed) amends BOT-207 (was 4.6 / 2.5 / 0.6 deg, 45 / 28 / 6 units, x1.4 / 1.25 / 1.1 moving)
    // DC-DEFAULT: BOT-232 (proposed) amends BOT-219 at 50 and 70 (was 2.8 / 1.65 deg, 50 / 28 units): mixed rooms
    pub const WANDER_DEG: [(u8, f32); 6] = [(0, 4.6), (30, 3.3), (50, 2.1), (70, 1.25), (90, 0.5), (100, 0.4)];
    /// BOT-207: the drift never falls under this at the target, units (a near target is no sure hit).
    pub const WANDER_FLOOR_U: [(u8, f32); 6] = [(0, 54.0), (30, 50.0), (50, 38.0), (70, 21.0), (90, 7.0), (100, 5.0)];
    /// BOT-207: the drift grows by this many degrees per degree a second of the target's perceived angular
    /// speed (a hand that follows a fast target is less steady: the error grows with the target's motion).
    pub const SPEED_NOISE: [(u8, f32); 3] = [(0, 0.035), (50, 0.028), (100, 0.018)];
    /// BOT-207: the drift is this many times larger while the bot itself moves (BOT-219).
    pub const MOVING_K: [(u8, f32); 3] = [(0, 1.2), (50, 1.15), (100, 1.1)];
    /// BOT-207: the hand tremor of each shot, deg (one axis): what is left of the per-shot error.
    pub const TREMOR_DEG: [(u8, f32); 3] = [(0, 0.4), (50, 0.25), (100, 0.1)];
    /// BOT-208: the trigger breaks once the crosshair is this near the aim point, deg.
    pub const FIRE_TOL_DEG: [(u8, f32); 3] = [(0, 4.5), (50, 3.2), (100, 1.6)];
    /// BOT-208: and never looser than this at the target, units (a far tap waits for the crosshair on the body).
    pub const FIRE_TOL_U: [(u8, f32); 3] = [(0, 60.0), (50, 45.0), (100, 30.0)];
    /// BOT-208: from the first clear line to the hand moving, ms (log-normal around it).
    pub const PERCEIVE_MS: [(u8, f32); 3] = [(0, 300.0), (50, 220.0), (100, 160.0)];
    /// BOT-208: the same after the target came back from behind cover (it was expected), ms.
    pub const REACQUIRE_MS: [(u8, f32); 3] = [(0, 220.0), (50, 160.0), (100, 120.0)];
    /// BOT-208: a line blocked for less than this keeps the reaction (a post, a corner), ms.
    pub const KEEP_MS: [(u8, f32); 3] = [(0, 250.0), (50, 400.0), (100, 600.0)];
    /// BOT-209: the share of the level's burst (BOT-24) fired in the middle range and far.
    /// BOT-266: longer (amends BOT-209's 0.8 / 0.75 / 0.7 and 0.45 / 0.35 / 0.3): the recorded people fired a median 5
    /// shots a burst within 900 units and 3 beyond, the human-style bots 3 and 2 (FFA rooms 2026-12-08).
    // DC-DEFAULT: BOT-266 (proposed)
    pub const MID_BURST: [(u8, f32); 3] = [(0, 1.3), (50, 1.2), (100, 1.1)];
    pub const FAR_BURST: [(u8, f32); 3] = [(0, 0.75), (50, 0.6), (100, 0.5)];
    /// BOT-209: the close range's burst factor (BOT-178's, never under this); BOT-266: amends 1.5 / 1.6 / 3.0.
    pub const CLOSE_BURST: [(u8, f32); 3] = [(0, 2.2), (50, 2.4), (100, 4.0)];
}

/// BOT-207: the wander's time constant, ms (the shots of a burst share it).
// DC-DEFAULT: BOT-207 (proposed) 600 ms
pub const WANDER_TAU_MS: u32 = 600;
/// BOT-207: the drift the target's angular speed adds never passes this, deg (a bot's own strafe swings a
/// near target's angle fast: uncapped, the term made the hand a third worse close by).
// DC-DEFAULT: BOT-207 (proposed) 1.5 deg
pub const SPEED_NOISE_CAP_DEG: f32 = 1.5;
/// BOT-288: a bot standing (not moving) on a target whose angular speed is under this holds its hand: the aim point's
/// drift keeps its offset (it is not drawn on) and the follower is damped to [`CALM_ZETA`] (no swing past and back).
/// The people (FFA recordings) standing with a foe within 15 degrees of the crosshair turned the view not at all
/// (yaw rate median 0 and p75 0 deg/s, foe still under 5 or slow 5-30 deg/s, firing or not; pitch moved with the
/// recoil), and a flick of theirs swung back a median 0.4 degrees within 400 ms (the human-style bots 5.9 at 50).
// DC-DEFAULT: BOT-288 (proposed) 30 deg/s, damping 1
pub const CALM_RATE_DEG: f32 = 30.0;
pub const CALM_ZETA: f32 = 1.0;
/// BOT-290: a turn to a goal more than this far off the hand, begun by a jump of the goal (a new target or aim point,
/// the goal moved this far since the last poll) or from a hand at rest where the view is, is a flick (a lag behind a
/// target the hand follows is not): the follower is damped to [`CALM_ZETA`] until the hand is within [`FLICK_DONE_DEG`] of the goal and turning no faster than the goal's own motion plus
/// [`FLICK_DONE_RATE_DEG`] (one move, no swing past and back). The people (FFA recordings, 800 flicks: a sample
/// over 90 deg/s after one under 30) swung back a median 0.4 degrees within 400 ms (moving 0.3, standing 0.9); the
/// human-style bots at 50 5.4 (the follower's damping 0.5 overshooting a 30-degree turn by about a sixth).
// DC-DEFAULT: BOT-290 (proposed) 3 deg; done within 0.5 deg and 10 deg/s
pub const FLICK_DEG: f32 = 3.0;
pub const FLICK_DONE_DEG: f32 = 0.5;
pub const FLICK_DONE_RATE_DEG: f32 = 10.0;
/// BOT-207: the follower is integrated in steps no longer than this, ms (arithmetic only).
pub const SUBSTEP_MS: f32 = 4.0;
/// BOT-207: the perceived angular speed is smoothed with this time constant, ms.
pub const RATE_TAU_MS: f32 = 40.0;
/// BOT-207: a view turned away from the hand's output by more than this (the walk turned the body far), or a
/// hand not stepped for longer than [`RESYNC_IDLE_MS`], puts the hand where the view is, at rest, rad.
// DC-DEFAULT: BOT-207 (proposed) 0.6 rad (34 deg), 150 ms
pub const RESYNC_RAD: f32 = 0.6;
pub const RESYNC_IDLE_MS: u32 = 150;
/// BOT-208: while the line is blocked the hand leads the last seen motion for at most this long, ms, then
/// holds; after [`LAST_SEEN_MS`] it lets go (the walk's own look takes over).
// DC-DEFAULT: BOT-208 (proposed) 400 ms lead, 2000 ms kept
pub const LAST_SEEN_LEAD_MS: u32 = 400;
pub const LAST_SEEN_MS: u32 = 2000;
/// BOT-208: the perception delay's log-normal sigma, and its floor, ms.
// DC-DEFAULT: BOT-208 (proposed) 0.25, 170 ms
pub const PERCEIVE_SIGMA: f32 = 0.25;
pub const PERCEIVE_FLOOR_MS: u32 = 170;
/// BOT-208: a burst under way holds the trigger while the crosshair is within this many fire tolerances.
// DC-DEFAULT: BOT-208 (proposed) 6 (at 4 the hand let go of the trigger at every strafe and hit a quarter less)
pub const HELD_TOL: f32 = 6.0;
/// BOT-209: the range bands of the trigger discipline, units. The far band begins inside the rifle's engage range
/// (BOT-126's 1200 units), where BOT-92 already counts an enemy as far (its crouch range).
// DC-DEFAULT: BOT-209 (proposed) close under 300 units (BOT-178's), far from 900 units
pub const CLOSE_U: f32 = 300.0;
pub const FAR_U: f32 = 900.0;
/// BOT-209: a gun firing at least this fast (least gap, ms) is an SMG: its bursts are this many times longer.
// DC-DEFAULT: BOT-209 (proposed) 75 ms, 1.4
pub const SMG_GAP_MS: u32 = 75;
pub const SMG_BURST: f32 = 1.4;

/// Each rule's switch (all on; a test turns rules off to see one alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switches {
    /// BOT-207: lead by the perceived motion (off: a plain spring, it lags every moving target).
    pub lead: bool,
    /// BOT-207: the motion is perceived a reaction late (off: at once).
    pub motion_react: bool,
    /// BOT-207: the wander of the aim point.
    pub wander: bool,
    /// BOT-209: the trigger discipline by range and kind (off: BOT-24 / BOT-178 as before).
    pub bursts: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Switches {
            lead: true,
            motion_react: true,
            wander: true,
            bursts: true,
        }
    }
}

/// The weapon kinds the trigger discipline knows (BOT-209).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Rifle,
    Smg,
    /// A shotgun or a scoped rifle: left as it is.
    Other,
}

/// The parameters of one level, read from [`table`] once per poll.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub omega: f32,
    pub zeta: f32,
    pub motion_react_ms: u32,
    pub lead: f32,
    pub wander_rad: f32,
    pub wander_floor_u: f32,
    pub speed_noise: f32,
    pub moving_k: f32,
    pub tremor_rad: f32,
    pub fire_tol_rad: f32,
    pub fire_tol_u: f32,
    pub perceive_ms: u32,
    pub reacquire_ms: u32,
    pub keep_ms: u32,
}

impl Params {
    pub fn of(level: u8) -> Self {
        let at = |a: &[(u8, f32)]| curve(a, level);
        Params {
            omega: at(&table::OMEGA),
            zeta: at(&table::ZETA),
            motion_react_ms: at(&table::MOTION_REACT_MS).round() as u32,
            lead: at(&table::LEAD),
            wander_rad: at(&table::WANDER_DEG).to_radians(),
            wander_floor_u: at(&table::WANDER_FLOOR_U),
            speed_noise: at(&table::SPEED_NOISE),
            moving_k: at(&table::MOVING_K),
            tremor_rad: at(&table::TREMOR_DEG).to_radians(),
            fire_tol_rad: at(&table::FIRE_TOL_DEG).to_radians(),
            fire_tol_u: at(&table::FIRE_TOL_U),
            perceive_ms: at(&table::PERCEIVE_MS).round() as u32,
            reacquire_ms: at(&table::REACQUIRE_MS).round() as u32,
            keep_ms: at(&table::KEEP_MS).round() as u32,
        }
    }
}

impl Params {
    /// BOT-208: the fire tolerance at a target `dist` units away, rad: the level's angle, never more than its
    /// units at the target.
    pub fn fire_tol(&self, dist: f32) -> f32 {
        self.fire_tol_rad.min((self.fire_tol_u / dist.max(1.0)).atan())
    }
}

/// BOT-209: the shots of a burst begun `dist` units away with a gun of `kind`, from the level's BOT-24 /
/// BOT-178 range `(lo, hi)` and its far range `(far_lo, far_hi)` (BOT-24's own, without BOT-178's close factor).
pub fn burst_at(level: u8, kind: Kind, dist: f32, close: (u32, u32), base: (u32, u32)) -> (u32, u32) {
    if kind == Kind::Other {
        return if dist < CLOSE_U { close } else { base };
    }
    let k = if kind == Kind::Smg { SMG_BURST } else { 1.0 };
    let scale = |(lo, hi): (u32, u32), m: f32| {
        let lo = ((lo as f32 * m).round() as u32).max(1);
        (lo, ((hi as f32 * m).round() as u32).max(lo))
    };
    if dist < CLOSE_U {
        let m = curve(&table::CLOSE_BURST, level) * k;
        let (lo, hi) = scale(base, m);
        // BOT-178's own close bursts when they are longer
        (lo.max(close.0), hi.max(close.1))
    } else if dist < FAR_U {
        scale(base, curve(&table::MID_BURST, level) * k)
    } else {
        scale(base, curve(&table::FAR_BURST, level) * k)
    }
}

/// The hand of one bot: the crosshair's place and speed, the perceived motion of its target, the wander.
#[derive(Debug, Clone)]
pub struct Hand {
    pub switches: Switches,
    rng: AimRng,
    /// The crosshair (yaw, pitch) and its speed (rad/s), without the recoil climb.
    pos: Option<(f32, f32)>,
    vel: (f32, f32),
    /// The last output (with the recoil climb), to see a body the walk turned.
    out: Option<(f32, f32)>,
    /// The target's angle at the last step, its smoothed angular speed, and the speeds of the last moments (for the
    /// late perception), oldest first.
    goal_prev: Option<(f32, f32)>,
    rate: (f32, f32),
    rates: VecDeque<(Millis, (f32, f32))>,
    /// The wander offsets (yaw, pitch), radians.
    wander: (f32, f32),
    /// BOT-288: the wander has been drawn (a held hand keeps it).
    drawn: bool,
    /// BOT-290: a flick is under way (the follower damped until it ends), and the goal at the last poll.
    flick: bool,
    flick_goal: Option<(f32, f32)>,
    /// The hand holds still until then (the perception delay of a new sighting).
    hold_until: Option<Millis>,
    /// The last step.
    stepped: Option<Millis>,
}

/// What the hand is given each poll.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Input {
    /// The bot's real view now (the walk may have turned it).
    pub view: (f32, f32),
    /// The aim point's angles (where the bot sees, or last saw, the target).
    pub goal: (f32, f32),
    /// The distance to the aim point, units.
    pub dist: f32,
    /// The capped turn speed, rad/s.
    pub max_rate: f32,
    /// The recoil climb to add to the output, rad (up).
    pub recoil: f32,
    pub moving: bool,
    /// The aim point was seen this poll (false: the last seen place; no new motion is perceived).
    pub seen: bool,
    /// BOT-207: the level's widening of the aim error at this range (BOT-23 / BOT-178's, 1 = none): the drift of the
    /// aim point is this many times the table's.
    pub widen: f32,
    /// BOT-249: the human style's drift between bursts against the drift in one (1 = none).
    pub loose: f32,
}

impl Hand {
    pub fn new(seed: u64) -> Self {
        Hand {
            switches: Switches::default(),
            rng: AimRng::new(seed ^ 0x2843_4a4d),
            pos: None,
            vel: (0.0, 0.0),
            out: None,
            goal_prev: None,
            rate: (0.0, 0.0),
            rates: VecDeque::new(),
            wander: (0.0, 0.0),
            drawn: false,
            flick: false,
            flick_goal: None,
            hold_until: None,
            stepped: None,
        }
    }

    /// A new target: its motion is not known yet.
    pub fn new_target(&mut self) {
        self.goal_prev = None;
        self.rate = (0.0, 0.0);
        self.rates.clear();
    }

    /// BOT-208: the hand holds still until `until` (a new sighting's perception delay).
    pub fn hold(&mut self, until: Millis) {
        self.hold_until = Some(until);
    }

    /// BOT-208: one perception delay of a new sighting (`again`: a re-acquisition), ms.
    pub fn draw_delay(&mut self, p: &Params, again: bool) -> u32 {
        let base = if again { p.reacquire_ms } else { p.perceive_ms } as f32;
        let d = base * (PERCEIVE_SIGMA * self.rng.normal()).exp();
        d.clamp(PERCEIVE_FLOOR_MS as f32, 2.5 * base).round() as u32
    }

    /// The target's angular speed as the hand perceives it now (`motion_react_ms` late), rad/s.
    pub fn perceived_rate(&self, now: Millis, p: &Params) -> (f32, f32) {
        if !self.switches.motion_react {
            return self.rate;
        }
        self.rates
            .iter()
            .rev()
            .find(|(t, _)| since(now, *t) >= p.motion_react_ms)
            .map_or((0.0, 0.0), |(_, r)| *r)
    }

    /// BOT-249: the wander scaled by `k` (a burst begins: the drift between bursts shrinks to an in-burst one).
    pub fn steady(&mut self, k: f32) {
        self.wander = (self.wander.0 * k, self.wander.1 * k);
    }

    /// The wander now, radians (yaw, pitch).
    pub fn wander(&self) -> (f32, f32) {
        self.wander
    }

    /// One poll `dt` ms after the last: the crosshair's new direction (with the recoil climb).
    pub fn step(&mut self, now: Millis, dt: u32, p: &Params, i: &Input) -> (f32, f32) {
        let dtf = dt as f32 / 1000.0;
        // the first poll, a hand left alone for a while, or a body the walk turned far away: the hand is where the
        // view is, at rest. A small turn by the walk (it steers the body while the line is blocked or the bot closes
        // in) does not move the hand: the shot leaves along the hand, as the classic aim's leaves along its own turn
        // (resyncing at every small turn threw the hand onto the walk's heading each poll: its far shots went along
        // the walk)
        let synced = (i.view.0, i.view.1 - i.recoil);
        let off = self.out.map_or(f32::MAX, |o| {
            wrap_diff(o.0, i.view.0).abs().max((o.1 - i.view.1).abs())
        });
        let idle = self.stepped.is_none_or(|t| since(now, t) > RESYNC_IDLE_MS);
        self.stepped = Some(now);
        let resynced = self.pos.is_none() || idle || off > RESYNC_RAD;
        if resynced {
            self.pos = Some(synced);
            self.vel = (0.0, 0.0);
        }
        // BOT-290: the goal jumped (a new target or aim point) or the hand starts at rest
        let jumped = resynced
            || self.flick_goal.is_none_or(|g| {
                wrap_diff(i.goal.0, g.0).abs().max((i.goal.1 - g.1).abs()) > FLICK_DEG.to_radians()
            });
        self.flick_goal = Some(i.goal);
        // the target's angular speed, smoothed, kept for the late perception
        if i.seen && dt > 0 {
            if let Some(g0) = self.goal_prev {
                let r = (wrap_diff(i.goal.0, g0.0) / dtf, (i.goal.1 - g0.1) / dtf);
                let k = 1.0 - (-(dt as f32) / RATE_TAU_MS).exp();
                self.rate = (self.rate.0 + (r.0 - self.rate.0) * k, self.rate.1 + (r.1 - self.rate.1) * k);
            }
            self.goal_prev = Some(i.goal);
        } else if !i.seen {
            // nothing new is seen: the last seen motion fades from the perception
            self.goal_prev = None;
            self.rate = (0.0, 0.0);
        }
        self.rates.push_back((now, self.rate));
        while self.rates.len() > 2 && self.rates.get(1).is_some_and(|(t, _)| since(now, *t) >= p.motion_react_ms) {
            self.rates.pop_front();
        }
        // the wander (Ornstein-Uhlenbeck), never under the floor in units at the target; BOT-288: held while the bot
        // stands on a calm target (a hand that has drifted nowhere yet takes its drift's spread at once)
        let speed = self.rate.0.abs().max(self.rate.1.abs());
        let calm = !i.moving && speed < CALM_RATE_DEG.to_radians();
        if self.switches.wander && dt > 0 {
            let floor = (p.wander_floor_u / i.dist.max(1.0)).atan();
            let extra = (p.speed_noise * speed).min(SPEED_NOISE_CAP_DEG.to_radians());
            let sigma = (p.wander_rad * i.widen.max(1.0)).max(floor)
                * if i.moving { p.moving_k } else { 1.0 }
                * i.loose.max(1.0)
                + extra;
            if !calm {
                let k = (-(dt as f32) / WANDER_TAU_MS as f32).exp();
                let kick = sigma * (1.0 - k * k).max(0.0).sqrt();
                self.wander = (self.wander.0 * k + kick * self.rng.normal(), self.wander.1 * k + kick * self.rng.normal());
                self.drawn = true;
            } else if !self.drawn {
                self.wander = (sigma * self.rng.normal(), sigma * self.rng.normal());
                self.drawn = true;
            }
        } else if !self.switches.wander {
            self.wander = (0.0, 0.0);
        }
        let held = self.hold_until.is_some_and(|h| later(h, now));
        if !held {
            self.hold_until = None;
        }
        let goal = (i.goal.0 + self.wander.0, i.goal.1 + self.wander.1);
        let lead = if self.switches.lead { p.lead } else { 0.0 };
        let r = self.perceived_rate(now, p);
        let ff = (r.0 * lead, r.1 * lead);
        let mut x = self.pos.unwrap_or(synced);
        let mut v = self.vel;
        // BOT-290: a flick runs damped until the hand is on the goal and turning with it
        let off = wrap_diff(goal.0, x.0).abs().max((goal.1 - x.1).abs());
        let slip = (v.0 - ff.0).abs().max((v.1 - ff.1).abs());
        if jumped && off > FLICK_DEG.to_radians() {
            self.flick = true;
        } else if off < FLICK_DONE_DEG.to_radians() && slip < FLICK_DONE_RATE_DEG.to_radians() {
            self.flick = false;
        }
        let (w, z) = (p.omega, if calm || self.flick { p.zeta.max(CALM_ZETA) } else { p.zeta });
        let mut left = dt as f32;
        while left > 0.0 {
            let h = left.min(SUBSTEP_MS);
            left -= h;
            let hs = h / 1000.0;
            let (ay, ap) = if held {
                // the perception delay: the hand brakes and waits
                (-2.0 * z * w * v.0, -2.0 * z * w * v.1)
            } else {
                (
                    w * w * wrap_diff(goal.0, x.0) + 2.0 * z * w * (ff.0 - v.0),
                    w * w * (goal.1 - x.1) + 2.0 * z * w * (ff.1 - v.1),
                )
            };
            v = (v.0 + ay * hs, v.1 + ap * hs);
            let m = v.0.abs().max(v.1.abs());
            if m > i.max_rate && m > 0.0 {
                let k = i.max_rate / m;
                v = (v.0 * k, v.1 * k);
            }
            x = (wrap_diff(x.0 + v.0 * hs, 0.0), x.1 + v.1 * hs);
        }
        self.pos = Some(x);
        self.vel = v;
        let out = (x.0, x.1 + i.recoil);
        self.out = Some(out);
        out
    }

    /// BOT-207: the tremor of one shot (two axes, radians).
    pub fn tremor(&mut self, p: &Params, moving: bool) -> (f32, f32) {
        let s = p.tremor_rad * if moving { p.moving_k } else { 1.0 };
        (self.rng.normal() * s, self.rng.normal() * s)
    }
}

/// BOT-208: the place the hand aims at while the line is blocked: the last seen place, led along the last
/// seen motion for at most [`LAST_SEEN_LEAD_MS`]; `None` after [`LAST_SEEN_MS`].
pub fn last_seen_point(seen: ([f32; 3], [f32; 3], Millis), now: Millis) -> Option<[f32; 3]> {
    let (pos, vel, at) = seen;
    let age = since(now, at);
    if age > LAST_SEEN_MS {
        return None;
    }
    let t = age.min(LAST_SEEN_LEAD_MS) as f32 / 1000.0;
    Some([pos[0] + vel[0] * t, pos[1] + vel[1] * t, pos[2] + vel[2] * t])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(goal: (f32, f32)) -> Input {
        Input {
            view: (0.0, 0.0),
            goal,
            dist: 800.0,
            max_rate: 400f32.to_radians(),
            recoil: 0.0,
            moving: false,
            seen: true,
            widen: 1.0,
            loose: 1.0,
        }
    }

    /// Runs the hand toward `goal(t)` from facing 0 for `ms`; the error (rad) to the goal at each step.
    fn track(level: u8, ms: u32, sw: Switches, goal: impl Fn(u32) -> (f32, f32)) -> Vec<(u32, f32, (f32, f32))> {
        track_as(level, ms, sw, false, goal)
    }

    /// [`track`] with the bot moving (`moving`) or standing.
    fn track_as(
        level: u8,
        ms: u32,
        sw: Switches,
        moving: bool,
        goal: impl Fn(u32) -> (f32, f32),
    ) -> Vec<(u32, f32, (f32, f32))> {
        let p = Params::of(level);
        let mut h = Hand::new(1);
        h.switches = sw;
        let mut out = Vec::new();
        let mut view = (0.0, 0.0);
        for t in (0..=ms).step_by(16) {
            let g = goal(t);
            let a = h.step(t, if t == 0 { 0 } else { 16 }, &p, &Input { view, moving, ..input(g) });
            view = a;
            out.push((t, crate::skill::angle_between(a, g), a));
        }
        out
    }

    fn still() -> Switches {
        Switches {
            wander: false,
            ..Switches::default()
        }
    }

    /// BOT-207: a flick of 30 degrees reaches the goal and settles within half a degree for good. BOT-288 / BOT-290:
    /// standing or moving it does not swing past (as the people's: one move), within 3 degrees by 350 ms; a higher
    /// level settles sooner.
    #[test]
    fn a_flick_settles_without_swinging_past() {
        let mut settle = Vec::new();
        for level in [0u8, 50, 100] {
            let goal = (30f32.to_radians(), 0.0);
            for moving in [false, true] {
                let run = track_as(level, 1500, still(), moving, |_| goal);
                let peak = run.iter().map(|(_, _, a)| a.0).fold(f32::MIN, f32::max);
                // (moving: the drift's damping ends with the flick, a tenth of a degree may be left past the goal)
                let past = if moving { 0.25f32 } else { 0.05 };
                assert!(peak <= goal.0 + past.to_radians(), "{level} {moving}: overshoot {}", (peak - goal.0).to_degrees());
                let reach = run.iter().find(|(_, e, _)| *e <= 3f32.to_radians()).map(|r| r.0).expect("reaches");
                assert!(reach <= 350, "{level} {moving}: within 3 degrees after {reach} ms");
                let last_out = run.iter().rev().find(|(_, e, _)| *e > 0.5f32.to_radians()).map(|r| r.0).unwrap();
                eprintln!("level {level} moving {moving}: within 3 deg {reach} ms, within 0.5 for good {last_out} ms");
                assert!(last_out <= 600, "{level} {moving}: settles at {last_out} ms");
                if moving {
                    settle.push(last_out);
                }
            }
        }
        assert!(settle[0] > settle[2], "{settle:?}");
    }

    /// BOT-288: standing on a still target the hand does not drift (its offset is kept); moving it drifts.
    #[test]
    fn bot288_standing_on_a_still_target_the_hand_holds() {
        let goal = (0.0, 0.0);
        let drift = |moving: bool| {
            let run = track_as(50, 4000, Switches::default(), moving, |_| goal);
            let tail: Vec<(f32, f32)> = run.iter().filter(|r| r.0 > 2000).map(|r| r.2).collect();
            tail.windows(2).map(|w| wrap_diff(w[1].0, w[0].0).abs() + (w[1].1 - w[0].1).abs()).sum::<f32>()
        };
        let (standing, moving) = (drift(false), drift(true));
        assert!(standing < 0.05f32.to_radians(), "standing {}", standing.to_degrees());
        assert!(moving > 1.0f32.to_radians(), "moving {}", moving.to_degrees());
    }

    /// BOT-207: the error at a strafing target grows with its angular speed (a dice roll per shot does not
    /// know the target moves); with the lead switched off it lags far more.
    #[test]
    fn the_error_grows_with_the_targets_angular_speed() {
        let err_at = |deg_s: f32, sw: Switches| {
            // a strafe at deg_s, reversing every 700 ms
            let run = track(50, 6000, sw, |t| {
                let leg = 700;
                let k = (t / leg) as i32;
                let into = (t % leg) as f32 / 1000.0;
                let base = if k % 2 == 0 { into } else { 0.7 - into };
                ((deg_s * base).to_radians(), 0.0)
            });
            let tail: Vec<f32> = run.iter().filter(|r| r.0 > 1000).map(|r| r.1).collect();
            tail.iter().sum::<f32>() / tail.len() as f32
        };
        let (slow, mid, fast) = (err_at(5.0, still()), err_at(20.0, still()), err_at(60.0, still()));
        assert!(slow < mid && mid < fast, "{slow} {mid} {fast}");
        assert!(fast.to_degrees() > 1.0 && slow.to_degrees() < 0.5, "{} {}", slow.to_degrees(), fast.to_degrees());
        let no_lead = err_at(60.0, Switches { lead: false, ..still() });
        assert!(no_lead > fast, "{no_lead} {fast}");
        // the motion seen at once (no reaction to the reversal) tracks better
        let instant = err_at(60.0, Switches { motion_react: false, ..still() });
        assert!(instant < fast, "{instant} {fast}");
    }

    /// BOT-208: the hand holds still through the perception delay, then moves; a target off-centre takes
    /// longer to reach the fire tolerance.
    #[test]
    fn the_hand_waits_its_perception_then_acquires() {
        let p = Params::of(50);
        let reach = |off_deg: f32| {
            let mut h = Hand::new(3);
            h.switches = still();
            h.hold(240);
            let goal = (off_deg.to_radians(), 0.0);
            let mut view = (0.0, 0.0);
            for t in (0..2000u32).step_by(16) {
                view = h.step(t, if t == 0 { 0 } else { 16 }, &p, &Input { view, ..input(goal) });
                if t < 240 {
                    assert!(view.0.abs() < 1e-4, "{t}: moved during the perception delay");
                }
                if crate::skill::angle_between(view, goal) <= p.fire_tol_rad {
                    return t;
                }
            }
            u32::MAX
        };
        let (near, far) = (reach(8.0), reach(60.0));
        assert!(near >= 240 && near < far, "{near} {far}");
        let mut h = Hand::new(9);
        let mut d: Vec<u32> = (0..400).map(|_| h.draw_delay(&p, false)).collect();
        d.sort_unstable();
        assert!((210..=270).contains(&d[200]), "{}", d[200]);
        assert!(d[0] >= PERCEIVE_FLOOR_MS);
        let re: u32 = (0..400).map(|_| h.draw_delay(&p, true)).sum::<u32>() / 400;
        assert!(re < d[200], "{re}");
    }

    /// BOT-207: a body the walk turned far (or a hand left alone) puts the hand where the view is, at rest; a
    /// small turn by the walk does not move the hand off its target (resyncing at every small turn
    /// sent the far shots along the walk's heading).
    #[test]
    fn a_turned_view_resyncs_the_hand() {
        let p = Params::of(50);
        let mut h = Hand::new(5);
        h.switches = still();
        let a = h.step(0, 0, &p, &input((0.5, 0.0)));
        assert_eq!(a, (0.0, 0.0));
        let b = h.step(16, 16, &p, &Input { view: (1.0, 0.0), ..input((1.0, 0.0)) });
        assert!((b.0 - 1.0).abs() < 1e-3, "{b:?}");
        // settled on a goal at 1.0 while the walk keeps turning the view 0.08 rad away every poll
        let goal = (1.0, 0.0);
        let mut t = 16;
        let mut last = b;
        while t < 1500 {
            t += 16;
            last = h.step(t, 16, &p, &Input { view: (0.92, 0.0), ..input(goal) });
        }
        assert!(crate::skill::angle_between(last, goal) < 0.3f32.to_radians(), "{last:?}");
        // left alone longer than RESYNC_IDLE_MS: back where the view is
        let c = h.step(t + 400, 16, &p, &Input { view: (0.2, 0.0), ..input(goal) });
        assert!((c.0 - 0.2).abs() < 0.06, "{c:?}");
    }

    /// BOT-208: far out the fire tolerance is capped in units at the target.
    #[test]
    fn the_fire_tolerance_is_capped_in_units_far_out() {
        let p = Params::of(50);
        assert_eq!(p.fire_tol(300.0), p.fire_tol_rad);
        let far = p.fire_tol(2000.0);
        assert!(far < p.fire_tol_rad && (far * 2000.0 - p.fire_tol_u).abs() < 1.0, "{far}");
    }

    /// BOT-208: the blocked line's aim point: led for a moment, then held, then let go.
    #[test]
    fn the_last_seen_point_leads_then_holds_then_lets_go() {
        let s = ([0.0; 3], [100.0, 0.0, 0.0], 1000);
        assert_eq!(last_seen_point(s, 1000), Some([0.0; 3]));
        assert!((last_seen_point(s, 1200).unwrap()[0] - 20.0).abs() < 1e-3);
        assert!((last_seen_point(s, 1900).unwrap()[0] - 40.0).abs() < 1e-3);
        assert_eq!(last_seen_point(s, 1000 + LAST_SEEN_MS + 1), None);
    }

    /// BOT-209: taps far, short bursts in the middle, the trigger held close; an SMG longer; a shotgun as
    /// before.
    #[test]
    fn bursts_follow_the_range_and_the_kind() {
        let base = (4, 7);
        let close = (4, 7);
        let mid = burst_at(50, Kind::Rifle, 800.0, close, base);
        let far = burst_at(50, Kind::Rifle, 2000.0, close, base);
        let near = burst_at(50, Kind::Rifle, 150.0, close, base);
        assert!(far.1 < mid.1 && mid.1 < near.1, "{far:?} {mid:?} {near:?}");
        assert!(far.0 <= 2, "{far:?}");
        let smg = burst_at(50, Kind::Smg, 800.0, close, base);
        assert!(smg.1 > mid.1);
        assert_eq!(burst_at(50, Kind::Other, 2000.0, close, base), base);
        assert_eq!(burst_at(80, Kind::Rifle, 150.0, (14, 24), base).0, 14);
    }
}
