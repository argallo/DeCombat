//! Human-like aiming for the shooter (`--skill <0..100>`), sans-IO: a finite body turn rate, a fire tolerance,
//! a reaction delay after a target becomes visible, a per-shot aim error, bursts with pauses and the weapon's ROM
//! spread, so a person can fight the bot and its traffic looks like a player's. All numbers are DeCombat bot rules
//! (test traffic), scaled linearly by the skill; none of them is a 2009 rule.
// DC-DEFAULT: BOT-20..BOT-25 (proposed, staged in DC_DEFAULTS.md); BOT-123 (proposed) the sniper rule
// DC-DEFAULT: CLI-31 (proposed) the spread law of dc-client, applied to the bot's own shots

use std::f32::consts::{PI, TAU};

/// The skill used when `--skill` is not given.
// DC-DEFAULT: BOT-20 (proposed) skill 50
pub const STANDARD_LEVEL: u8 = 50;

/// Linear interpolation between the value at skill 0 and the value at skill 100.
fn lerp(at0: f32, at100: f32, t: f32) -> f32 {
    at0 + (at100 - at0) * t
}

/// BOT-170: the value at `level` of a curve given by its anchors `(level, value)` (levels rising), linear between
/// two anchors, flat outside them.
pub fn curve(anchors: &[(u8, f32)], level: u8) -> f32 {
    let l = level as f32;
    let Some(first) = anchors.first() else {
        return 0.0;
    };
    if l <= first.0 as f32 {
        return first.1;
    }
    for w in anchors.windows(2) {
        let ((l0, v0), (l1, v1)) = (w[0], w[1]);
        if l <= l1 as f32 {
            let span = (l1 as f32 - l0 as f32).max(1.0);
            return v0 + (v1 - v0) * (l - l0 as f32) / span;
        }
    }
    anchors[anchors.len() - 1].1
}

/// BOT-170: the skill curve's anchors, `(level, value)`. Three bands: 0..30 a beginner (slow, sloppy, stands while
/// it fires), 30..65 an average player (the values the evaluation programme tunes: each one exactly BOT-21..24 / BOT-90
/// / BOT-135's straight line there, so a level in that band plays as before), 65..100 a good player (quick, tight,
/// tracks a moving target, long bursts with the recoil held, moves while it fights). Before, every value was one
/// straight line from 0 to 100, so a level of 80 was only a little better than the average band (BOT-23's 1.7 widening
/// applied to it as well) and played the same way (strafing, lagging a moving target by 112 ms).
// DC-DEFAULT: BOT-170 (proposed) the anchors below
pub mod anchors {
    /// Body / aim turn rate, deg/s (BOT-21).
    pub const TURN_DEG_S: [(u8, f32); 5] = [(0, 90.0), (30, 225.0), (65, 382.5), (85, 560.0), (100, 720.0)];
    /// Fire tolerance, deg (BOT-21).
    pub const FIRE_TOLERANCE_DEG: [(u8, f32); 5] = [(0, 6.0), (30, 4.65), (65, 3.075), (85, 2.0), (100, 1.5)];
    /// First-sighting reaction delay, ms (BOT-22; the drawn delay's median is 1.06x, BOT-146).
    pub const REACTION_MS: [(u8, f32); 5] = [(0, 1200.0), (30, 760.0), (65, 480.0), (85, 300.0), (100, 220.0)];
    /// The re-acquire delay as a share of the reaction delay (BOT-22): a beginner loses track of a target that
    /// stepped out of sight for a moment.
    pub const REACQUIRE_SHARE: [(u8, f32); 3] = [(0, 0.8), (30, 0.5), (100, 0.5)];
    /// Per-shot aim error, deg, one axis (BOT-23; widened by `shooter::AIM_ERROR_SCALE` for rifles).
    pub const AIM_SIGMA_DEG: [(u8, f32); 5] = [(0, 5.0), (30, 2.92), (65, 1.66), (85, 0.94), (100, 0.4)];
    /// Shots per burst, least and most (BOT-24).
    pub const BURST_MIN: [(u8, f32); 5] = [(0, 2.0), (30, 3.2), (65, 4.6), (85, 7.0), (100, 8.0)];
    pub const BURST_MAX: [(u8, f32); 5] = [(0, 3.0), (30, 5.1), (65, 7.55), (85, 12.0), (100, 14.0)];
    /// Pause between bursts, ms (BOT-24).
    pub const BURST_PAUSE_MS: [(u8, f32); 5] = [(0, 1100.0), (30, 720.0), (65, 510.0), (85, 280.0), (100, 200.0)];
    /// The aim follows where a moving target was this long ago, ms (BOT-90): a good player tracks it.
    pub const LAG_MS: [(u8, f32); 5] = [(0, 320.0), (30, 217.0), (65, 143.5), (85, 30.0), (100, 0.0)];
    /// Slow aim wander, deg (BOT-90).
    pub const WANDER_DEG: [(u8, f32); 5] = [(0, 2.0), (30, 1.49), (65, 0.895), (85, 0.45), (100, 0.25)];
    /// Overshoot of a turn onto a new target, share, and its cap, deg (BOT-90).
    pub const OVERSHOOT: [(u8, f32); 5] = [(0, 0.30), (30, 0.225), (65, 0.1375), (85, 0.08), (100, 0.05)];
    pub const OVERSHOOT_CAP_DEG: [(u8, f32); 5] = [(0, 10.0), (30, 8.2), (65, 6.1), (85, 4.5), (100, 4.0)];
    /// Uncompensated recoil climb per shot, deg (BOT-90): a good player holds the burst down.
    pub const RECOIL_DEG: [(u8, f32); 5] = [(0, 0.9), (30, 0.705), (65, 0.4775), (85, 0.2), (100, 0.12)];
    /// Aim error factor while the bot moves (BOT-90).
    pub const MOVING_FACTOR: [(u8, f32); 5] = [(0, 1.9), (30, 1.705), (65, 1.4775), (85, 1.25), (100, 1.15)];
    /// Spray growth of the close-range floor per shot of a burst (BOT-135).
    pub const SPRAY_STEP: [(u8, f32); 5] = [(0, 0.08), (30, 0.065), (65, 0.0475), (85, 0.03), (100, 0.02)];
    /// The aim point above the box centre, share of the half height (BOT-12's centre up to 65; a good player aims
    /// higher, toward the head band).
    pub const AIM_LIFT: [(u8, f32); 4] = [(0, 0.0), (65, 0.0), (85, 0.3), (100, 0.45)];
    /// BOT-92: the share of the strafe periods of a fight the bot stands still in (a beginner stands while it fires;
    /// read by `evade::Evader`).
    pub const STAND_SHARE: [(u8, f32); 4] = [(0, 0.8), (20, 0.6), (30, 0.0), (100, 0.0)];
    /// BOT-92: the chance a strafe period beyond `evade::PUSH_DIST` also walks toward the target (a good player
    /// pushes a seen enemy; read by `evade::Evader`).
    pub const PUSH_CHANCE: [(u8, f32); 4] = [(0, 0.0), (65, 0.0), (85, 0.5), (100, 0.6)];
    /// BOT-92: the chance a strafe period is crouched (a good player's crouch-strafe; read by `evade::Evader`).
    pub const CROUCH_CHANCE: [(u8, f32); 4] = [(0, 0.0), (65, 0.0), (85, 0.25), (100, 0.35)];
    /// BOT-90: an enemy this bot hit within `shooter::WEAK_MS` is taken over a nearer one up to this multiple of the
    /// nearer one's distance (the weakened enemy first); 1 or less: no preference.
    pub const WEAK_RATIO: [(u8, f32); 4] = [(0, 1.0), (65, 1.0), (85, 1.6), (100, 2.0)];
    /// BOT-146 / BOT-12: at 0.5 or more the bot keeps its reaction through a sight blocked for less than
    /// `shooter::FLICKER_MS` and aims at the chest or head when the line to its aim point is blocked
    /// (`shooter::PEEK_FRACTIONS`): from level 70.
    pub const KEEP_SIGHT: [(u8, f32); 3] = [(0, 0.0), (65, 0.0), (75, 1.0)];
    /// BOT-217: the chance that a hit or a reload in the open sends a human-style bot to cover (`takecover`): never
    /// under level 35, half of the time at 40, four in five at 70, nearly always from 90.
    // DC-DEFAULT: BOT-217 (proposed) 0 to 34, 0.5 at 40, 0.8 at 70, 0.95 at 90, 1 at 100
    pub const COVER_CHANCE: [(u8, f32); 6] = [(0, 0.0), (34, 0.0), (40, 0.5), (70, 0.8), (90, 0.95), (100, 1.0)];
    /// BOT-218: at 0.5 or more a bot in cover peeks (steps out to fire a burst and back); below it waits and leaves.
    // DC-DEFAULT: BOT-218 (proposed) from level 40
    pub const PEEK: [(u8, f32); 3] = [(0, 0.0), (39, 0.0), (40, 1.0)];
    /// BOT-178: BOT-23's widening of the rifle aim error by level: the full `shooter::AIM_ERROR_SCALE` (1.7) up to 50
    /// (the average player hits about one shot in seven at 300..400 u), fading to 1.1 at 85 and to none at 100, so
    /// the error the good band shoots with (sigma x scale: 2.40 deg at 65, 1.33 at 80, 1.03 at 85) is clearly below
    /// the average band's (3.74 at 50) instead of 1.9 deg at 80 (what 57 had before). Applied in full only from
    /// `FULL_WIDEN_U`, none within `NO_WIDEN_U` ([`super::Skill::aim_error_scale`]).
    // DC-DEFAULT: BOT-178 (proposed) 1.7 to 50, 1.1 at 85, 1.0 at 100
    pub const AIM_SCALE: [(u8, f32); 4] = [
        (0, crate::shooter::AIM_ERROR_SCALE),
        (50, crate::shooter::AIM_ERROR_SCALE),
        (85, 1.1),
        (100, 1.0),
    ];
    /// BOT-178: within `CLOSE_BURST_RANGE` a burst is this many times longer (BOT-24's range scaled): the average
    /// band and below keep their taps, a good player holds the trigger (skill 80: 15..26 shots, about a clip).
    // DC-DEFAULT: BOT-178 (proposed) 1.0 to 50, 2.0 at 65, 2.5 at 85, 3.0 at 100
    pub const CLOSE_BURST_MULT: [(u8, f32); 5] = [(0, 1.0), (50, 1.0), (65, 2.0), (85, 2.5), (100, 3.0)];
    /// BOT-178: within `CLOSE_BURST_RANGE` the pause between bursts is this share of BOT-24's pause, never below
    /// `CLOSE_PAUSE_FLOOR_MS` (a finger lifted and pressed again): every level pauses less near the target.
    // DC-DEFAULT: BOT-178 (proposed) 0.75 at 0, 0.6 at 50, 0.4 at 65, 0.3 at 85, 0.25 at 100
    pub const CLOSE_PAUSE_SHARE: [(u8, f32); 5] = [(0, 0.75), (50, 0.6), (65, 0.4), (85, 0.3), (100, 0.25)];
}

/// BOT-178: within this distance to the target the rifle aim error is not widened (BOT-23) at any level; the
/// widening grows linearly to its full value at [`FULL_WIDEN_U`]. The close-range floor (BOT-135) still keeps a
/// near target from being a sure hit.
// DC-DEFAULT: BOT-178 (proposed) 150 units, full from 300 units
pub const NO_WIDEN_U: f32 = 150.0;
pub const FULL_WIDEN_U: f32 = 300.0;
/// BOT-178: a burst begun or ended nearer the target than this uses [`anchors::CLOSE_BURST_MULT`] and
/// [`anchors::CLOSE_PAUSE_SHARE`] (a person with a rifle holds the trigger at close range).
// DC-DEFAULT: BOT-178 (proposed) 300 units
pub const CLOSE_BURST_RANGE: f32 = 300.0;
/// BOT-178: the least pause between two close-range bursts, ms (before BOT-24's +-25 %).
// DC-DEFAULT: BOT-178 (proposed) 200 ms
pub const CLOSE_PAUSE_FLOOR_MS: u32 = 200;

/// The aiming parameters of one skill level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Skill {
    /// 0..=100.
    pub level: u8,
    /// Body / aim turn rate, degrees per second.
    // DC-DEFAULT: BOT-21 (proposed) 90 deg/s at skill 0 .. 540 deg/s at 100 (315 at 50)
    pub turn_deg_s: f32,
    /// The aim must be within this angle of the aim point before the bot fires, degrees.
    // DC-DEFAULT: BOT-21 (proposed) 6 deg at 0 .. 1.5 deg at 100 (3.75 at 50)
    pub fire_tolerance_deg: f32,
    /// Delay after a target first becomes visible (clear line) before the first shot, ms.
    // DC-DEFAULT: BOT-22 (proposed) 1000 ms at 0 .. 200 ms at 100 (600 at 50)
    pub reaction_ms: u32,
    /// Delay after the line to the same target was lost for a short while, ms.
    // DC-DEFAULT: BOT-22 (proposed) half the reaction delay; a loss longer than REACQUIRE_WINDOW_MS counts as new
    pub reacquire_ms: u32,
    /// Standard deviation of the per-shot aim error on each of two axes across the aim, degrees.
    // DC-DEFAULT: BOT-23 (proposed) 4.0 deg at 0 .. 0.4 deg at 100 (2.2 at 50)
    pub aim_sigma_deg: f32,
    /// Shots per burst, inclusive range.
    // DC-DEFAULT: BOT-24 (proposed) 2..3 at 0 .. 6..10 at 100 (4..7 at 50)
    pub burst_min: u32,
    pub burst_max: u32,
    /// Pause between two bursts, ms.
    // DC-DEFAULT: BOT-24 (proposed) 900 ms at 0 .. 300 ms at 100 (600 at 50), +-25 % random
    pub burst_pause_ms: u32,
    /// BOT-90: the aim follows where the target was this long ago (a moving target is led badly), ms.
    // DC-DEFAULT: BOT-90 (proposed) 280 ms at 0 .. 70 ms at 100 (175 at 50)
    pub lag_ms: u32,
    /// BOT-90: standard deviation of the slow aim wander (an Ornstein-Uhlenbeck drift of the aim point that the
    /// shots of a burst share), degrees.
    // DC-DEFAULT: BOT-90 (proposed) 2.0 deg at 0 .. 0.3 deg at 100 (1.15 at 50); time constant WANDER_TAU_MS
    pub wander_sigma_deg: f32,
    /// BOT-90: the fraction of a turn onto a new target that the aim overshoots before it settles.
    // DC-DEFAULT: BOT-90 (proposed) 0.30 at 0 .. 0.05 at 100 (0.175 at 50); settles with OVERSHOOT_TAU_MS
    pub overshoot: f32,
    /// BOT-90: the overshoot never exceeds this, degrees (a half turn still settles within a moment).
    // DC-DEFAULT: BOT-90 (proposed) 10 deg at 0 .. 4 deg at 100 (7 at 50)
    pub overshoot_cap_deg: f32,
    /// BOT-90: the aim climbs this much per shot of a burst (uncompensated recoil), degrees; it falls back with
    /// RECOIL_TAU_MS.
    // DC-DEFAULT: BOT-90 (proposed) 0.9 deg at 0 .. 0.25 deg at 100 (0.575 at 50)
    pub recoil_deg: f32,
    /// BOT-90: the per-shot aim error is this many times larger while the bot moves (walks, strafes, is airborne).
    // DC-DEFAULT: BOT-90 (proposed) 1.9 at 0 .. 1.25 at 100 (1.575 at 50)
    pub moving_factor: f32,
    /// BOT-90: a target already engaged is kept unless another one is nearer than this fraction of its distance.
    // DC-DEFAULT: BOT-90 (proposed) 0.55 at every skill
    pub stick_ratio: f32,
    /// BOT-123: with a scoped sniper rifle the per-shot aim error is this many times larger (on top of BOT-114's 0.4).
    // DC-DEFAULT: BOT-123 (proposed) 2.0 at 0 .. 1.2 at 100 (1.6 at 50)
    pub sniper_sigma_mult: f32,
    /// BOT-123: with a scoped sniper rifle the first shot of a sighting waits this much longer (the scope settling), ms.
    // DC-DEFAULT: BOT-123 (proposed) 400 ms at 0 .. 100 ms at 100 (250 at 50)
    pub sniper_settle_ms: u32,
    /// BOT-123: the chance that the first shot of a sighting beyond [`SNIPER_FAR_RANGE`] goes wide (a clean miss).
    // DC-DEFAULT: BOT-123 (proposed) 0.40 at 0 .. 0.20 at 100 (0.30 at 50)
    pub sniper_far_miss: f32,
    /// BOT-135: the close-range error floor: the per-shot aim error is never below this many units at the target
    /// (one standard deviation on each axis across the aim): the size of the skill's angular error (BOT-23) at
    /// [`FLOOR_RANGE`], so the floor rules exactly where the target is nearer than that, at every skill, units.
    // DC-DEFAULT: BOT-135 (proposed) 48.9 u at 0 .. 4.9 u at 100 (26.9 at 50, 35.7 at 30, 20.3 at 65)
    pub close_floor_u: f32,
    /// BOT-135: the close-range floor grows by this share for every shot already fired in the burst (spray).
    // DC-DEFAULT: BOT-135 (proposed) 0.08 at 0 .. 0.03 at 100 (0.055 at 50), capped at SPRAY_CAP
    pub spray_step: f32,
    /// BOT-170: the aim point above the box centre, share of the half height ([`anchors::AIM_LIFT`]).
    pub aim_lift: f32,
    /// BOT-170: keeps its reaction through a sight flicker and aims at what it sees ([`anchors::KEEP_SIGHT`]).
    pub keep_sight: bool,
    /// BOT-217: the chance a hit or a reload in the open sends it to cover ([`anchors::COVER_CHANCE`]).
    pub cover_chance: f32,
    /// BOT-218: peeks from its cover ([`anchors::PEEK`]).
    pub peeks: bool,
    /// BOT-170: how much farther a weakened enemy may be than the nearest and still be taken
    /// ([`anchors::WEAK_RATIO`]).
    pub weak_ratio: f32,
    /// BOT-178: BOT-23's rifle error widening at this level ([`anchors::AIM_SCALE`]); see [`Skill::aim_error_scale`].
    pub aim_scale: f32,
    /// BOT-178: the close-range burst factor ([`anchors::CLOSE_BURST_MULT`]).
    pub close_burst_mult: f32,
    /// BOT-178: the close-range pause share ([`anchors::CLOSE_PAUSE_SHARE`]).
    pub close_pause_share: f32,
}

/// BOT-135: the distance up to which the close-range floor holds (the skill's angular error there), units.
// DC-DEFAULT: BOT-135 (proposed) 700 units (seven body heights)
pub const FLOOR_RANGE: f32 = 700.0;
/// BOT-135: the floor is this many times larger while the bot itself moves (walks, strafes, is airborne).
// DC-DEFAULT: BOT-135 (proposed) 1.15
pub const FLOOR_MOVING: f32 = 1.15;
/// BOT-135: the floor grows by this share at a target crossing the line of sight at [`CROSSING_FULL`] (strafing).
// DC-DEFAULT: BOT-135 (proposed) 0.25 at 285 u/s (the run speed), linear below, capped there
pub const FLOOR_CROSSING: f32 = 0.25;
pub const CROSSING_FULL: f32 = 285.0;
/// BOT-135: the spray growth of the floor never exceeds this factor.
// DC-DEFAULT: BOT-135 (proposed) 1.4
pub const SPRAY_CAP: f32 = 1.4;

/// BOT-123: a scoped sniper rifle's first shot of a sighting may go wide beyond this distance to the target, units.
// DC-DEFAULT: BOT-123 (proposed) 1500 units (fifteen body heights)
pub const SNIPER_FAR_RANGE: f32 = 1500.0;

/// BOT-90: time constant of the aim wander, ms.
pub const WANDER_TAU_MS: u32 = 600;
/// BOT-90: time constant of the overshoot's settling, ms.
pub const OVERSHOOT_TAU_MS: u32 = 220;
/// BOT-90: time constant of the recoil climb's fall, ms.
pub const RECOIL_TAU_MS: u32 = 260;

/// A line loss longer than this makes the next sighting a new one (full reaction delay).
// DC-DEFAULT: BOT-22 (proposed) 2000 ms
pub const REACQUIRE_WINDOW_MS: u32 = 2000;

/// BOT-146: the spread of a first sighting's reaction delay, the sigma of a log-normal around the skill's delay
/// (p10 0.70x, median 1.06x, p90 1.60x of `reaction_ms`; right-skewed like a person's: mostly near the median,
/// some slow ones when surprised).
// DC-DEFAULT: BOT-146 (proposed) sigma 0.32, median factor 1.06
pub const REACTION_SIGMA: f32 = 0.32;
pub const REACTION_MEDIAN_FACTOR: f32 = 1.06;
/// BOT-146: the spread of a re-acquire delay (the enemy was expected), log-normal sigma around `reacquire_ms`.
// DC-DEFAULT: BOT-146 (proposed) sigma 0.18
pub const REACQUIRE_SIGMA: f32 = 0.18;
/// BOT-146: a first sighting never reacts faster than this (or the skill's own delay when that is shorter), ms.
// DC-DEFAULT: BOT-146 (proposed) 250 ms
pub const REACTION_FLOOR_MS: u32 = 250;
/// BOT-146: a re-acquire never reacts faster than this, ms (a human's least reaction to a cue).
// DC-DEFAULT: BOT-146 (proposed) 150 ms
pub const REACQUIRE_FLOOR_MS: u32 = 150;
/// BOT-146: no drawn delay is longer than this many times the skill's delay, nor than [`REACTION_CAP_MS`].
// DC-DEFAULT: BOT-146 (proposed) 2.5x, 2500 ms
pub const REACTION_CAP: f32 = 2.5;
pub const REACTION_CAP_MS: u32 = 2500;

impl Skill {
    /// The parameters of `level` (clamped to 100): BOT-170's per-band anchors ([`anchors`]), interpolated; the
    /// sniper rule (BOT-123) stays one line from 0 to 100.
    pub fn new(level: u8) -> Self {
        let level = level.min(100);
        let t = level as f32 / 100.0;
        let at = |a: &[(u8, f32)]| curve(a, level);
        let reaction = at(&anchors::REACTION_MS).round() as u32;
        let aim_sigma = at(&anchors::AIM_SIGMA_DEG);
        Skill {
            level,
            turn_deg_s: at(&anchors::TURN_DEG_S),
            fire_tolerance_deg: at(&anchors::FIRE_TOLERANCE_DEG),
            reaction_ms: reaction,
            reacquire_ms: (reaction as f32 * at(&anchors::REACQUIRE_SHARE)) as u32,
            aim_sigma_deg: aim_sigma,
            burst_min: at(&anchors::BURST_MIN).round() as u32,
            burst_max: at(&anchors::BURST_MAX).round() as u32,
            burst_pause_ms: at(&anchors::BURST_PAUSE_MS).round() as u32,
            lag_ms: at(&anchors::LAG_MS).round() as u32,
            wander_sigma_deg: at(&anchors::WANDER_DEG),
            overshoot: at(&anchors::OVERSHOOT),
            overshoot_cap_deg: at(&anchors::OVERSHOOT_CAP_DEG),
            recoil_deg: at(&anchors::RECOIL_DEG),
            moving_factor: at(&anchors::MOVING_FACTOR),
            stick_ratio: 0.55,
            sniper_sigma_mult: lerp(2.0, 1.2, t),
            sniper_settle_ms: lerp(400.0, 100.0, t).round() as u32,
            sniper_far_miss: lerp(0.40, 0.20, t),
            close_floor_u: aim_sigma.to_radians() * FLOOR_RANGE,
            spray_step: at(&anchors::SPRAY_STEP),
            aim_lift: at(&anchors::AIM_LIFT),
            keep_sight: at(&anchors::KEEP_SIGHT) >= 0.5,
            cover_chance: at(&anchors::COVER_CHANCE).clamp(0.0, 1.0),
            peeks: at(&anchors::PEEK) >= 0.5,
            weak_ratio: at(&anchors::WEAK_RATIO),
            aim_scale: at(&anchors::AIM_SCALE),
            close_burst_mult: at(&anchors::CLOSE_BURST_MULT),
            close_pause_share: at(&anchors::CLOSE_PAUSE_SHARE),
        }
    }

    /// BOT-178: the factor a rifle's per-shot error is widened by at a target `dist` units away: none within
    /// [`NO_WIDEN_U`], the level's [`Skill::aim_scale`] from [`FULL_WIDEN_U`], linear between.
    pub fn aim_error_scale(&self, dist: f32) -> f32 {
        let ramp = ((dist - NO_WIDEN_U) / (FULL_WIDEN_U - NO_WIDEN_U)).clamp(0.0, 1.0);
        1.0 + (self.aim_scale - 1.0) * ramp
    }

    /// BOT-24 / BOT-178: the shots of a burst begun at a target `dist` units away, least and most (at least 1):
    /// BOT-24's range, times [`Skill::close_burst_mult`] nearer than [`CLOSE_BURST_RANGE`].
    pub fn burst_at(&self, dist: f32) -> (u32, u32) {
        let m = if dist < CLOSE_BURST_RANGE {
            self.close_burst_mult
        } else {
            1.0
        };
        let lo = (self.burst_min as f32 * m).round().max(1.0) as u32;
        let hi = (self.burst_max as f32 * m).round().max(lo as f32) as u32;
        (lo, hi)
    }

    /// BOT-24 / BOT-178: the pause after a burst ended at a target `dist` units away, ms (before BOT-24's +-25 %):
    /// nearer than [`CLOSE_BURST_RANGE`] [`Skill::close_pause_share`] of it, at least [`CLOSE_PAUSE_FLOOR_MS`]
    /// (never more than the far pause).
    pub fn burst_pause_at(&self, dist: f32) -> u32 {
        if dist < CLOSE_BURST_RANGE {
            ((self.burst_pause_ms as f32 * self.close_pause_share).round() as u32)
                .max(CLOSE_PAUSE_FLOOR_MS)
                .min(self.burst_pause_ms)
        } else {
            self.burst_pause_ms
        }
    }

    /// BOT-146: one first sighting's reaction delay, drawn around `reaction_ms` (log-normal, [`REACTION_SIGMA`]),
    /// floored at [`REACTION_FLOOR_MS`] (or the skill's delay when shorter), capped at [`REACTION_CAP`], ms.
    pub fn draw_reaction_ms(&self, rng: &mut AimRng) -> u32 {
        let base = self.reaction_ms as f32;
        let d = base * REACTION_MEDIAN_FACTOR * (REACTION_SIGMA * rng.normal()).exp();
        let floor = REACTION_FLOOR_MS
            .min(self.reaction_ms)
            .max(REACQUIRE_FLOOR_MS) as f32;
        let cap = (base * REACTION_CAP).min(REACTION_CAP_MS as f32).max(floor);
        d.clamp(floor, cap).round() as u32
    }

    /// BOT-146: one re-acquire delay, drawn around `reacquire_ms` (log-normal, [`REACQUIRE_SIGMA`]), floored at
    /// [`REACQUIRE_FLOOR_MS`], never above the skill's full delay, ms.
    pub fn draw_reacquire_ms(&self, rng: &mut AimRng) -> u32 {
        let d = self.reacquire_ms as f32 * (REACQUIRE_SIGMA * rng.normal()).exp();
        let floor = REACQUIRE_FLOOR_MS as f32;
        d.clamp(floor, (self.reaction_ms as f32).max(floor)).round() as u32
    }

    /// BOT-135: the least per-shot aim error (degrees, one axis) at a target `dist` units away: the close-range
    /// floor in units, grown while the bot moves, while the target crosses the line at `crossing` u/s and with the
    /// `in_burst` shots already fired in the burst. The shot's error is the larger of this and the angular error
    /// (BOT-23 / BOT-90): the floor rules near the target (the hit chance no longer climbs to certainty as the
    /// target comes closer), the angular error from a few hundred units on, so far shots are as they were and the
    /// error in units never shrinks with the distance.
    pub fn close_floor_deg(&self, dist: f32, moving: bool, crossing: f32, in_burst: u32) -> f32 {
        let motion = if moving { FLOOR_MOVING } else { 1.0 }
            + FLOOR_CROSSING * (crossing.max(0.0) / CROSSING_FULL).min(1.0);
        let spray = (1.0 + self.spray_step * in_burst as f32).min(SPRAY_CAP);
        (self.close_floor_u * motion * spray / dist.max(1.0))
            .atan()
            .to_degrees()
    }

    /// BOT-91: the skill of `--skill <n>` or `--skill <lo>-<hi>`: a range gives every bot its own level, picked
    /// once from `seed` (the bot's name hashed by the caller), so a set of bots started alike differ and each
    /// bot stays the same across its restarts. `None` for `off` or a bad text.
    pub fn parse_level(text: &str, seed: u64) -> Option<u8> {
        let t = text.trim();
        if t.eq_ignore_ascii_case("off") || t.is_empty() {
            return None;
        }
        if let Some((lo, hi)) = t.split_once('-') {
            let lo: u8 = lo.trim().parse::<f32>().ok()?.clamp(0.0, 100.0) as u8;
            let hi: u8 = hi.trim().parse::<f32>().ok()?.clamp(0.0, 100.0) as u8;
            let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            let mut r = AimRng::new(seed ^ 0x5c11_1000);
            return Some(r.range(lo as u32, hi as u32) as u8);
        }
        Some(t.parse::<f32>().ok()?.clamp(0.0, 100.0) as u8)
    }

    pub fn turn_rad_s(&self) -> f32 {
        self.turn_deg_s.to_radians()
    }
}

impl Default for Skill {
    fn default() -> Self {
        Skill::new(STANDARD_LEVEL)
    }
}

/// `a - b` wrapped to (-π, π].
pub fn wrap_diff(a: f32, b: f32) -> f32 {
    let mut d = (a - b) % TAU;
    if d > PI {
        d -= TAU;
    } else if d <= -PI {
        d += TAU;
    }
    d
}

/// Turns `(yaw, pitch)` toward `want` by at most `max_step` radians (on the larger of the two axes, both axes
/// scaled together so the path is straight).
pub fn turn_toward(cur: (f32, f32), want: (f32, f32), max_step: f32) -> (f32, f32) {
    let dy = wrap_diff(want.0, cur.0);
    let dp = want.1 - cur.1;
    let m = dy.abs().max(dp.abs());
    if m <= max_step.max(0.0) {
        return want;
    }
    let k = max_step.max(0.0) / m;
    (wrap_diff(cur.0 + dy * k, 0.0), cur.1 + dp * k)
}

/// The angle between two (yaw, pitch) directions, radians.
pub fn angle_between(a: (f32, f32), b: (f32, f32)) -> f32 {
    let fa = crate::shooter::forward(a.0, a.1);
    let fb = crate::shooter::forward(b.0, b.1);
    let dot = (fa[0] * fb[0] + fa[1] * fb[1] + fa[2] * fb[2]).clamp(-1.0, 1.0);
    dot.acos()
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 0.0 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        v
    }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Two unit axes across the unit vector `f`.
fn across(f: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let up = if f[1].abs() < 0.99 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let a = norm(cross(up, f));
    (a, cross(f, a))
}

/// `f` tilted by the angles `ea`, `eb` (radians) along the two axes across it.
pub fn tilt(f: [f32; 3], ea: f32, eb: f32) -> [f32; 3] {
    let (a, b) = across(f);
    let (ta, tb) = (ea.tan(), eb.tan());
    norm([
        f[0] + ta * a[0] + tb * b[0],
        f[1] + ta * a[1] + tb * b[1],
        f[2] + ta * a[2] + tb * b[2],
    ])
}

/// Deterministic random numbers for the aim (xorshift64*; one stream per bot, separate from the seed byte).
#[derive(Debug, Clone)]
pub struct AimRng(u64);

impl AimRng {
    pub fn new(seed: u64) -> Self {
        AimRng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Standard normal (Box-Muller).
    pub fn normal(&mut self) -> f32 {
        let u1 = self.unit().max(1e-7);
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (TAU * u2).cos()
    }

    /// Uniform integer in `lo..=hi`.
    pub fn range(&mut self, lo: u32, hi: u32) -> u32 {
        if hi <= lo {
            return lo;
        }
        lo + (self.next_u64() % (hi - lo + 1) as u64) as u32
    }

    /// A direction uniform over the disk of the cone of half-angle `half` around `f`.
    pub fn in_cone(&mut self, f: [f32; 3], half: f32) -> [f32; 3] {
        if half.is_nan() || half <= 0.0 {
            return f;
        }
        let r = half * self.unit().sqrt();
        let phi = TAU * self.unit();
        let (s, c) = phi.sin_cos();
        tilt(f, (r * c).atan2(1.0), (r * s).atan2(1.0))
    }
}

/// The weapon spread fraction of CLI-31: grows by `PerturbIncSpeed x 0.036` per shot, falls by
/// `PerturbDecSpeed x 1.5` per second, cone half-angle `(MinPerturb + f (MaxPerturb - MinPerturb)) / 1000` rad.
// DC-DEFAULT: CLI-31 (proposed); OBSERVED: ROM table keys WEAPONS.TXT [Weapon<n>] MinPerturb, MaxPerturb,
// PerturbIncSpeed, PerturbDecSpeed (read at run time)
pub mod spread {
    pub const UP_PER_UNIT: f32 = 0.036;
    pub const DOWN_PER_UNIT: f32 = 1.5;
    pub const RADIANS_PER_UNIT: f32 = 0.001;
    pub const DEFAULT_MIN: f32 = 3.0;
    pub const DEFAULT_MAX: f32 = 100.0;
    pub const DEFAULT_UP: f32 = 1.3;
    pub const DEFAULT_DOWN: f32 = 0.3;
}

/// The spread parameters of one weapon (ROM row values or the CLI-31 fallbacks).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpreadParams {
    pub min: f32,
    pub max: f32,
    pub up: f32,
    pub down: f32,
}

impl Default for SpreadParams {
    fn default() -> Self {
        SpreadParams {
            min: spread::DEFAULT_MIN,
            max: spread::DEFAULT_MAX,
            up: spread::DEFAULT_UP,
            down: spread::DEFAULT_DOWN,
        }
    }
}

impl SpreadParams {
    /// The cone half-angle in radians at spread fraction `f`.
    pub fn half_angle(&self, f: f32) -> f32 {
        (self.min + f.clamp(0.0, 1.0) * (self.max - self.min)).max(0.0) * spread::RADIANS_PER_UNIT
    }

    /// The fraction after `ms` without a shot.
    pub fn decay(&self, f: f32, ms: u32) -> f32 {
        (f - self.down * spread::DOWN_PER_UNIT * ms as f32 / 1000.0).max(0.0)
    }

    /// The fraction after one shot.
    pub fn grow(&self, f: f32) -> f32 {
        (f + self.up * spread::UP_PER_UNIT).min(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_scales_monotonically_and_hits_the_stated_points() {
        let s = Skill::new(50);
        assert_eq!(s.reaction_ms, 600);
        assert_eq!(s.reacquire_ms, 300);
        assert!((s.turn_deg_s - 315.0).abs() < 1e-3);
        assert!((s.aim_sigma_deg - 2.2).abs() < 1e-3);
        assert_eq!((s.burst_min, s.burst_max, s.burst_pause_ms), (4, 7, 600));
        let (lo, hi) = (Skill::new(0), Skill::new(100));
        assert!(lo.turn_deg_s < s.turn_deg_s && s.turn_deg_s < hi.turn_deg_s);
        assert!(lo.reaction_ms > s.reaction_ms && s.reaction_ms > hi.reaction_ms);
        assert!(lo.aim_sigma_deg > s.aim_sigma_deg && s.aim_sigma_deg > hi.aim_sigma_deg);
        assert_eq!(Skill::new(250).level, 100);
    }

    // BOT-170: the band anchors: a beginner at 20, the average band at 50 (as before), a good player at 85; every
    // level of 30..65 keeps the straight lines of BOT-21..24 / BOT-90 / BOT-135
    #[test]
    fn the_skill_curve_has_three_bands_and_keeps_the_average_band() {
        let (s20, s50, s85) = (Skill::new(20), Skill::new(50), Skill::new(85));
        assert_eq!((s20.reaction_ms, s50.reaction_ms, s85.reaction_ms), (907, 600, 300));
        let sig = |s: &Skill| (s.aim_sigma_deg * 1000.0).round() as u32;
        assert_eq!((sig(&s20), sig(&s50), sig(&s85)), (3613, 2200, 940));
        assert_eq!((s20.lag_ms, s50.lag_ms, s85.lag_ms), (251, 175, 30));
        assert_eq!((s85.burst_min, s85.burst_max, s85.burst_pause_ms), (7, 12, 280));
        assert!(s85.aim_lift > 0.25 && s50.aim_lift == 0.0 && s85.weak_ratio > 1.5);
        // the median drawn reaction (1.06x): beginner about 1 s, good player 0.25..0.45 s
        assert!((900.0..1100.0).contains(&(s20.reaction_ms as f32 * REACTION_MEDIAN_FACTOR)));
        assert!((250.0..450.0).contains(&(s85.reaction_ms as f32 * REACTION_MEDIAN_FACTOR)));
        for level in 30..=65u8 {
            let (s, t) = (Skill::new(level), level as f32 / 100.0);
            let close = |a: f32, b: f32| (a - b).abs() < 1e-3 * b.abs().max(1.0);
            assert_eq!(s.reaction_ms, lerp(1000.0, 200.0, t).round() as u32, "{level}");
            assert_eq!(s.reacquire_ms, s.reaction_ms / 2, "{level}");
            assert!(close(s.aim_sigma_deg, lerp(4.0, 0.4, t)), "{level}");
            assert!(close(s.turn_deg_s, lerp(90.0, 540.0, t)), "{level}");
            assert!(close(s.fire_tolerance_deg, lerp(6.0, 1.5, t)), "{level}");
            assert!(close(s.wander_sigma_deg, lerp(2.0, 0.3, t)), "{level}");
            assert!(close(s.recoil_deg, lerp(0.9, 0.25, t)), "{level}");
            assert!(close(s.moving_factor, lerp(1.9, 1.25, t)), "{level}");
            assert!(close(s.spray_step, lerp(0.08, 0.03, t)), "{level}");
            assert!(close(s.close_floor_u, lerp(4.0, 0.4, t).to_radians() * FLOOR_RANGE));
            assert_eq!(s.lag_ms, lerp(280.0, 70.0, t).round() as u32, "{level}");
            assert_eq!(s.burst_min, lerp(2.0, 6.0, t).round() as u32, "{level}");
            assert_eq!(s.burst_max, lerp(3.0, 10.0, t).round() as u32, "{level}");
            assert_eq!(s.burst_pause_ms, lerp(900.0, 300.0, t).round() as u32, "{level}");
            assert_eq!((s.aim_lift, s.weak_ratio, s.keep_sight), (0.0, 1.0, false), "{level}");
            for a in [&anchors::STAND_SHARE[..], &anchors::PUSH_CHANCE, &anchors::CROUCH_CHANCE] {
                assert_eq!(curve(a, level), 0.0, "{level}");
            }
        }
        // the dashboard group's skill text (`--skill 80`) reaches the shooter as 80: no clamp, no rebalancing
        assert_eq!(Skill::parse_level("80", 1).map(Skill::new).map(|s| s.level), Some(80));
        assert_eq!(Skill::parse_level(" 80 ", 99), Some(80));
        assert!(Skill::new(80).lag_ms < Skill::new(65).lag_ms / 2 && Skill::new(80).keep_sight);
        // monotone over the whole range
        for l in 0..100u8 {
            let (a, b) = (Skill::new(l), Skill::new(l + 1));
            assert!(b.reaction_ms <= a.reaction_ms && b.aim_sigma_deg <= a.aim_sigma_deg, "{l}");
            assert!(b.lag_ms <= a.lag_ms && b.burst_pause_ms <= a.burst_pause_ms, "{l}");
        }
    }

    // BOT-146: the drawn reaction delays spread around the skill's delay (p10 ~0.7x, p90 ~1.6x), never under the
    // floors, the same for the same seed
    #[test]
    fn reaction_delays_vary_per_sighting_within_the_floors() {
        let q = |v: &mut Vec<u32>, p: f32| {
            v.sort_unstable();
            v[((v.len() - 1) as f32 * p) as usize] as f32
        };
        for level in [0u8, 30, 50, 65, 100] {
            let s = Skill::new(level);
            let mut r = AimRng::new(7);
            let mut full: Vec<u32> = (0..4000).map(|_| s.draw_reaction_ms(&mut r)).collect();
            let mut re: Vec<u32> = (0..4000).map(|_| s.draw_reacquire_ms(&mut r)).collect();
            let base = s.reaction_ms as f32;
            assert!(
                full.iter().all(|&d| (150..=REACTION_CAP_MS).contains(&d)),
                "{level}"
            );
            assert!(re
                .iter()
                .all(|&d| d >= REACQUIRE_FLOOR_MS && d <= s.reaction_ms.max(150)));
            if level <= 65 {
                assert!(full.iter().all(|&d| d >= REACTION_FLOOR_MS), "{level}");
                let (p10, p50, p90) = (q(&mut full, 0.1), q(&mut full, 0.5), q(&mut full, 0.9));
                assert!((0.64..0.76).contains(&(p10 / base)), "{level} p10 {p10}");
                assert!((1.0..1.12).contains(&(p50 / base)), "{level} p50 {p50}");
                assert!((1.5..1.7).contains(&(p90 / base)), "{level} p90 {p90}");
                let iqr = q(&mut full, 0.75) - q(&mut full, 0.25);
                assert!(iqr >= 100.0, "{level} iqr {iqr}");
                let (r10, r90) = (q(&mut re, 0.1), q(&mut re, 0.9));
                assert!(r90 / r10 < 1.9 && r90 > r10, "{level} {r10}..{r90}");
            }
        }
        let s = Skill::new(50);
        let (mut a, mut b) = (AimRng::new(99), AimRng::new(99));
        for _ in 0..50 {
            assert_eq!(s.draw_reaction_ms(&mut a), s.draw_reaction_ms(&mut b));
        }
    }

    // BOT-90 / BOT-91: the feel parameters scale with the skill; a range picks one level per seed, the same each time
    #[test]
    fn feel_parameters_scale_and_a_skill_range_picks_a_stable_level() {
        let (lo, mid, hi) = (Skill::new(0), Skill::new(50), Skill::new(100));
        assert_eq!((lo.lag_ms, mid.lag_ms, hi.lag_ms), (320, 175, 0));
        assert!(
            lo.wander_sigma_deg > mid.wander_sigma_deg
                && mid.wander_sigma_deg > hi.wander_sigma_deg
        );
        assert!(
            lo.overshoot > hi.overshoot
                && lo.recoil_deg > hi.recoil_deg
                && lo.moving_factor > hi.moving_factor
        );
        // BOT-123: the sniper rule at 0 / 50 / 100
        assert_eq!(
            (
                lo.sniper_settle_ms,
                mid.sniper_settle_ms,
                hi.sniper_settle_ms
            ),
            (400, 250, 100)
        );
        assert!(
            (mid.sniper_sigma_mult - 1.6).abs() < 1e-5 && (mid.sniper_far_miss - 0.3).abs() < 1e-5
        );
        assert!(
            lo.sniper_sigma_mult > hi.sniper_sigma_mult && lo.sniper_far_miss > hi.sniper_far_miss
        );
        assert_eq!(Skill::parse_level("40", 1), Some(40));
        assert_eq!(Skill::parse_level("off", 1), None);
        assert_eq!(Skill::parse_level("x", 1), None);
        let a = Skill::parse_level("30-65", 0x1234).unwrap();
        assert!((30..=65).contains(&a));
        assert_eq!(
            Skill::parse_level("30-65", 0x1234),
            Some(a),
            "stable per seed"
        );
        let levels: std::collections::BTreeSet<u8> = (0..40u64)
            .filter_map(|s| Skill::parse_level("30-65", s))
            .collect();
        assert!(levels.len() > 5, "{levels:?}");
        assert_eq!(
            Skill::parse_level("65-30", 7),
            Skill::parse_level("30-65", 7)
        );
    }

    // BOT-135: the close-range floor is the skill's angular error at FLOOR_RANGE, grown by motion and spray
    #[test]
    fn close_floor_scales_with_the_skill_and_the_distance() {
        let (s30, s50, s65) = (Skill::new(30), Skill::new(50), Skill::new(65));
        assert!(
            (s50.close_floor_u - 26.9).abs() < 0.1,
            "{}",
            s50.close_floor_u
        );
        assert!(s30.close_floor_u > s50.close_floor_u && s50.close_floor_u > s65.close_floor_u);
        // at FLOOR_RANGE the floor is the angular error itself; nearer it is larger, farther smaller
        let at = |sk: &Skill, d: f32| sk.close_floor_deg(d, false, 0.0, 0);
        assert!((at(&s50, FLOOR_RANGE) - s50.aim_sigma_deg).abs() < 0.01);
        assert!(at(&s50, 300.0) > at(&s50, 600.0) && at(&s50, 1500.0) < s50.aim_sigma_deg);
        let base = at(&s50, 300.0);
        assert!((s50.close_floor_deg(300.0, true, 0.0, 0) / base - FLOOR_MOVING).abs() < 0.02);
        let cross = s50.close_floor_deg(300.0, false, 2.0 * CROSSING_FULL, 0) / base;
        assert!((cross - (1.0 + FLOOR_CROSSING)).abs() < 0.02, "{cross}");
        let spray = s50.close_floor_deg(300.0, false, 0.0, 100) / base;
        assert!((spray - SPRAY_CAP).abs() < 0.02, "{spray}");
        assert!(s50.close_floor_deg(300.0, false, 0.0, 2) > base);
    }

    #[test]
    fn turning_is_rate_limited_and_takes_the_short_way() {
        let c = turn_toward((0.0, 0.0), (1.0, 0.0), 0.25);
        assert!((c.0 - 0.25).abs() < 1e-6 && c.1 == 0.0);
        // across the ±π seam: from 3.0 to -3.0 is 0.283 rad the short way
        let c = turn_toward((3.0, 0.0), (-3.0, 0.0), 0.1);
        assert!((wrap_diff(c.0, 3.0) - 0.1).abs() < 1e-5, "{c:?}");
        // within one step: exactly the goal
        assert_eq!(turn_toward((0.0, 0.0), (0.1, 0.05), 0.2), (0.1, 0.05));
        assert!((angle_between((0.0, 0.0), (0.5, 0.0)) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn spread_follows_the_cli31_law() {
        let p = SpreadParams::default();
        assert!((p.half_angle(0.0) - 0.003).abs() < 1e-7);
        let f = p.grow(0.0);
        assert!((f - 1.3 * 0.036).abs() < 1e-6);
        assert_eq!(p.decay(f, 1000), 0.0);
        let mut r = AimRng::new(7);
        let f0 = [0.0, 0.0, 1.0];
        for _ in 0..1000 {
            let d = r.in_cone(f0, 0.05);
            assert!(d[2].acos() <= 0.0501, "{d:?}");
        }
    }

    /// BOT-178: BOT-23's widening is the full 1.7 to level 50 (the average player), falls with the level above (1.1 at
    /// 85, none at 100), so the error a skill-80 bot shoots with is well below the average band's; near the target
    /// (within 150 u) no level is widened, and the widening grows to its full value at 300 u.
    #[test]
    fn the_aim_widening_fades_with_skill_and_near_the_target() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        for l in [0u8, 20, 30, 50] {
            assert!(close(Skill::new(l).aim_scale, 1.7), "{l}");
        }
        assert!(close(Skill::new(85).aim_scale, 1.1));
        assert!(close(Skill::new(100).aim_scale, 1.0));
        let mut prev = f32::MAX;
        for l in (50..=100u8).step_by(5) {
            let s = Skill::new(l);
            assert!(s.aim_scale <= prev && (1.0..=1.7).contains(&s.aim_scale), "{l}");
            prev = s.aim_scale;
        }
        // the effective far error (sigma x scale): 80 shoots well inside the average band's error
        let eff = |l: u8| Skill::new(l).aim_sigma_deg * Skill::new(l).aim_error_scale(1000.0);
        assert!(eff(80) < 1.45 && eff(80) < 0.4 * eff(50), "{} {}", eff(80), eff(50));
        assert!(eff(30) > eff(50) && eff(50) > eff(65) && eff(65) > eff(80) && eff(80) > eff(100));
        // near the target: none within 150 u, linear to the full scale at 300 u
        for l in [30u8, 50, 80] {
            let s = Skill::new(l);
            assert!(close(s.aim_error_scale(20.0), 1.0) && close(s.aim_error_scale(NO_WIDEN_U), 1.0));
            assert!(close(s.aim_error_scale(225.0), 1.0 + (s.aim_scale - 1.0) * 0.5), "{l}");
            assert!(close(s.aim_error_scale(FULL_WIDEN_U), s.aim_scale));
            assert!(close(s.aim_error_scale(900.0), s.aim_scale));
        }
    }

    /// BOT-178: within 300 u a good player (65 and up) holds the trigger (bursts two to three times as long, pauses
    /// near the 200 ms floor); the average band and below keep BOT-24's taps but pause less; beyond 300 u nothing
    /// changes.
    #[test]
    fn close_range_bursts_are_held_by_good_players_and_tapped_by_the_rest() {
        for l in [0u8, 30, 50, 65, 80, 100] {
            let s = Skill::new(l);
            assert_eq!(s.burst_at(CLOSE_BURST_RANGE), (s.burst_min, s.burst_max), "{l}");
            assert_eq!(s.burst_pause_at(600.0), s.burst_pause_ms, "{l}");
            let p = s.burst_pause_at(100.0);
            assert!(p >= CLOSE_PAUSE_FLOOR_MS && (p < s.burst_pause_ms || l == 100), "{l}: {p}");
        }
        for l in [0u8, 30, 50] {
            let s = Skill::new(l);
            assert_eq!(s.burst_at(100.0), (s.burst_min, s.burst_max), "{l}");
        }
        let s30 = Skill::new(30);
        assert!((400..=500).contains(&s30.burst_pause_at(100.0)), "{}", s30.burst_pause_at(100.0));
        let s80 = Skill::new(80);
        let (lo, hi) = s80.burst_at(100.0);
        assert!(lo >= 14 && hi >= 24, "{lo}..{hi}");
        assert_eq!(s80.burst_pause_at(100.0), CLOSE_PAUSE_FLOOR_MS);
        let s65 = Skill::new(65);
        assert_eq!(s65.burst_at(250.0), (2 * s65.burst_min, 2 * s65.burst_max));
    }
}
