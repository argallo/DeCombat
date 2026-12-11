//! BOT-210..214: fight movement with intent (`--style human`, BOT-203), sans-IO: the move of a bot that engages a
//! target it can see, made of small rules a watcher can read, each with its own switch ([`Switches`]):
//!
//! 1. COMMIT (BOT-210): a strafe direction is held for a commitment drawn per decision and changed for a reason: its
//!    end, a wall (the body makes no way along it, or the danger gate refuses that side), the enemy's aim settling on
//!    the bot (the enemy's streamed body yaw), a reload (toward the cover side).
//! 2. HIT (BOT-211): a hit is answered after a reaction delay: most often the bot keeps its move, sometimes it breaks
//!    toward the cover side, low on health a good player backs off; never a reversal or a jump at the moment of the
//!    hit.
//! 3. COVER (BOT-212): the side whose step hides the bot from its target (the session's timed probe) is where a
//!    reload or a hit reaction goes; the bot does not strafe out of cover into the open while it reloads.
//! 4. STILL (BOT-213): at long range a period may stand (or crouch) while the bot fires its burst.
//! 5. MATE (BOT-214): no strafe toward a team mate beside the bot.
//!
//! The classic style keeps the random flip (BOT-92 / BOT-170, `evade::Evader`). Every number is a function of the
//! skill level and lives in [`table`]. A DeCombat bot rule (our own bot design), none of it a 2009 rule.
// Provenance: ORIGINAL (our own bot design; no 2009 behaviour)
// DC-DEFAULT: BOT-210..214 (proposed)

use crate::evade::{Move, BACK_CHANCE, BACK_DIST, BACK_MS, CROUCH_CALM_MS, CROUCH_DIST, PUSH_DIST, PUSH_STOP_DIST};
use crate::skill::{anchors, curve, AimRng};

type Millis = u32;

fn since(now: Millis, then: Millis) -> u32 {
    now.wrapping_sub(then)
}

fn due(now: Millis, at: Millis) -> bool {
    since(now, at) < 0x8000_0000
}

/// BOT-210..213: the one tunable table, `(level, value)` anchors read with [`crate::skill::curve`].
// DC-DEFAULT: BOT-210..213 (proposed) the anchors below; the stand-in targets they were tuned
// toward (no recordings of people yet): a median 0.9..1.6 s between direction changes in a fight, under 10 % of the
// changes within 300 ms after a hit
pub mod table {
    /// BOT-210: a strafe commitment is drawn uniform between these, ms (a good player changes sooner).
    pub const COMMIT_MIN_MS: [(u8, f32); 3] = [(0, 900.0), (50, 750.0), (100, 600.0)];
    pub const COMMIT_MAX_MS: [(u8, f32); 3] = [(0, 2200.0), (50, 1800.0), (100, 1400.0)];
    /// BOT-210: the chance the bot notices the enemy's aim settling on it (rolled once per settle).
    pub const AIM_NOTICE: [(u8, f32); 4] = [(0, 0.0), (30, 0.2), (65, 0.6), (100, 0.9)];
    /// BOT-211: the reaction delay to a hit, ms.
    pub const HIT_REACT_MS: [(u8, f32); 3] = [(0, 350.0), (50, 265.0), (100, 180.0)];
    /// BOT-211: of the hit reactions with a cover side known, the share that breaks toward it.
    pub const HIT_COVER_SHARE: [(u8, f32); 3] = [(0, 0.15), (50, 0.3), (100, 0.4)];
    /// BOT-211: the chance a bot at or under [`super::DISENGAGE_HEALTH`] backs off from a hit.
    pub const DISENGAGE_CHANCE: [(u8, f32); 4] = [(0, 0.0), (40, 0.0), (65, 0.35), (100, 0.6)];
    /// BOT-213: the chance a period begun beyond [`super::STILL_DIST`] stands while the bot fires.
    /// (at 0.5 / 0.6 / 0.75 a group that stood this often out-shot one that kept moving by a quarter)
    pub const STILL_CHANCE: [(u8, f32); 3] = [(0, 0.3), (50, 0.35), (100, 0.5)];
    /// BOT-213: of those, the share that crouches.
    pub const STILL_CROUCH: [(u8, f32); 3] = [(0, 0.0), (50, 0.3), (100, 0.6)];
}

/// BOT-237: no jump this soon after a hit (BOT-211: never one at the hit), ms.
// DC-DEFAULT: BOT-237 (proposed) 300 ms
pub const HOP_AFTER_HIT_MS: u32 = 300;

/// BOT-210: no reason but a wall changes a direction sooner than this after it was picked, ms.
// DC-DEFAULT: BOT-210 (proposed) 350 ms
pub const MIN_HOLD_MS: u32 = 350;
/// BOT-210: a body slower than this (flat, units/s) for [`WALL_MS`] while it strafes has met a wall (a
/// crouched, aimed strafe still makes more than this).
// DC-DEFAULT: BOT-210 (proposed) 10 u/s, 250 ms
pub const WALL_SPEED: f32 = 10.0;
pub const WALL_MS: u32 = 250;
/// BOT-210: a second wall within this long of the first (both sides blocked: a corner, a doorway) stands the
/// bot still for the rest of its commitment instead of turning again.
// DC-DEFAULT: BOT-210 (proposed) 1500 ms
pub const CORNER_MS: u32 = 1500;
/// BOT-210: the enemy's aim counts as settled on the bot within this angle for this long.
// DC-DEFAULT: BOT-210 (proposed) 6 deg, 300 ms
pub const AIM_ON_DEG: f32 = 6.0;
pub const AIM_SETTLE_MS: u32 = 300;
/// BOT-210: a fight that resumes within this long after its target left sight keeps its direction.
// DC-DEFAULT: BOT-210 (proposed) 1500 ms
pub const RESUME_MS: u32 = 1500;
/// BOT-211: the health at or under which a hit may make a good player back off, and for how long.
// DC-DEFAULT: BOT-211 (proposed) 35, 1200 ms
pub const DISENGAGE_HEALTH: f32 = 35.0;
pub const DISENGAGE_MS: u32 = 1200;
/// BOT-213: the range beyond which a period may stand to shoot, units (BOT-92's far range, where a calm bot may
/// crouch; the hand's far band, BOT-209).
// DC-DEFAULT: BOT-213 (proposed) 900 units
pub const STILL_DIST: f32 = 900.0;

/// Each rule's switch (all on; a test turns rules off to see one alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switches {
    pub commit: bool,
    pub hit: bool,
    pub cover: bool,
    pub still: bool,
    /// BOT-214: no strafe toward a team mate beside the bot.
    pub mate: bool,
    /// BOT-237: the human style's jumps and crouches in a fight (`gait`).
    pub gait: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Switches {
            commit: true,
            hit: true,
            cover: true,
            still: true,
            mate: true,
            gait: true,
        }
    }
}

/// What the bot senses this tick.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sense {
    /// The look yaw the strafe is relative to (radians).
    pub yaw: f32,
    /// The distance to the target, units.
    pub dist: f32,
    pub level: u8,
    pub health: Option<f32>,
    pub reloading: bool,
    /// A burst is under way (the trigger is held).
    pub firing: bool,
    /// The angle between the enemy's facing and its line to the bot (radians); `None` when unknown.
    pub aim_off: Option<f32>,
    /// The body's flat speed, units/s.
    pub speed: f32,
    /// The side (-1 left, 1 right) the danger gate refuses (BOT-116 / BOT-134), if any.
    pub refused: Option<i8>,
    /// BOT-212: the side whose step hides the bot from its target (the session's timed probe).
    pub cover_side: Option<i8>,
    /// BOT-214: the side (-1 left, 1 right) of the nearest team mate within [`MATE_NEAR`], if any.
    pub mate_side: Option<i8>,
}

/// BOT-214: a team mate this near (flat, units), at least [`MATE_ACROSS`] to one side of the look and at most
/// [`MATE_ALONG`] ahead of or behind the bot (beside it: in a strafe's path) is in the strafe's way: a new direction
/// does not go toward it, and a strafe toward it changes (after the least hold). Mates beside it on both sides leave
/// no free side: no side is given (the strafe goes on as without mates).
// DC-DEFAULT: BOT-214 (proposed) 200 units, 24 across, 64 along, 96 in height; both sides: none
pub const MATE_NEAR: f32 = 200.0;
pub const MATE_ACROSS: f32 = 24.0;
pub const MATE_ALONG: f32 = 64.0;
pub const MATE_RISE: f32 = 96.0;

/// BOT-214: the side of the look `yaw` (walk convention) the team mates beside the bot within [`MATE_NEAR`]
/// of `own` stand on, from the mates' places (`None`: none beside it, or mates on both sides).
pub fn mate_side(own: [f32; 3], yaw: f32, mates: &[[f32; 3]]) -> Option<i8> {
    let (s, c) = yaw.sin_cos();
    let mut side = None;
    for m in mates {
        let (dx, dz) = (m[0] - own[0], m[2] - own[2]);
        if dx.hypot(dz) >= MATE_NEAR || (m[1] - own[1]).abs() > MATE_RISE {
            continue;
        }
        // the look's right: x = cos, z = -sin (as `spread::step_side`); its forward: x = sin, z = cos
        let (across, along) = (dx * c - dz * s, dx * s + dz * c);
        if along.abs() > MATE_ALONG || across.abs() < MATE_ACROSS {
            continue;
        }
        let this = if across > 0.0 { 1 } else { -1 };
        match side {
            Some(o) if o != this => return None,
            _ => side = Some(this),
        }
    }
    side
}

/// The fight movement state of one bot.
#[derive(Debug, Clone)]
pub struct Mover {
    rng: AimRng,
    pub switches: Switches,
    strafe: i8,
    /// The current decision: when it was made and when its commitment ends (`None`: not fighting).
    decided: Option<(Millis, Millis)>,
    left_at: Option<Millis>,
    hit_due: Option<Millis>,
    hit_at: Option<Millis>,
    slow_since: Option<Millis>,
    aim_since: Option<Millis>,
    aim_rolled: bool,
    back_until: Option<Millis>,
    disengage_until: Option<Millis>,
    stand: bool,
    push: bool,
    crouch: bool,
    still: bool,
    still_crouch: bool,
    /// The last wall turn, and whether this decision stands cornered.
    wall_at: Option<Millis>,
    cornered: bool,
    pub changes: u32,
}

impl Mover {
    pub fn new(seed: u64) -> Self {
        Mover {
            rng: AimRng::new(seed ^ 0x2831_f16e),
            switches: Switches::default(),
            strafe: 1,
            decided: None,
            left_at: None,
            hit_due: None,
            hit_at: None,
            slow_since: None,
            aim_since: None,
            aim_rolled: false,
            back_until: None,
            disengage_until: None,
            stand: false,
            push: false,
            crouch: false,
            still: false,
            still_crouch: false,
            wall_at: None,
            cornered: false,
            changes: 0,
        }
    }

    /// BOT-211: the hit reaction delay at `level`, ms.
    pub fn hit_react_ms(level: u8) -> u32 {
        curve(&table::HIT_REACT_MS, level).round() as u32
    }

    /// The bot took damage now: its reaction is due after [`Mover::hit_react_ms`].
    pub fn on_damage(&mut self, now: Millis, level: u8) {
        self.hit_at = Some(now);
        if self.hit_due.is_none() {
            self.hit_due = Some(now.wrapping_add(Self::hit_react_ms(level)));
        }
    }

    /// Not engaging: the state rests; a fight that resumes within [`RESUME_MS`] keeps its direction.
    pub fn idle(&mut self, now: Millis) {
        if self.decided.take().is_some() {
            self.left_at = Some(now);
        }
        self.back_until = None;
        self.slow_since = None;
        self.aim_since = None;
        self.aim_rolled = false;
    }

    fn roll(&mut self, p: f32) -> bool {
        p > 0.0 && self.rng.unit() < p
    }

    /// A new decision: the commitment, the manner of the period (BOT-170's stand / push / crouch shares, as the
    /// classic evader draws them), the long-range stand to shoot and the step back when close.
    fn decide(&mut self, now: Millis, s: &Sense) {
        let l = s.level;
        let lo = curve(&table::COMMIT_MIN_MS, l);
        let hi = curve(&table::COMMIT_MAX_MS, l);
        let commit = if self.switches.commit {
            (lo + (hi - lo) * self.rng.unit()) as u32
        } else {
            lo as u32
        };
        self.decided = Some((now, now.wrapping_add(commit)));
        self.cornered = false;
        let stand = self.roll(curve(&anchors::STAND_SHARE, l));
        let push = !stand && s.dist > PUSH_DIST && self.roll(curve(&anchors::PUSH_CHANCE, l));
        // BOT-237: the human style crouches a period at least at its own share; BOT-261: at its own share only (the
        // recorded people fired 5.6 % of their shots crouched, the bots 16 %)
        let crouch_p = if self.switches.gait {
            crate::gait::fight_crouch(l)
        } else {
            curve(&anchors::CROUCH_CHANCE, l)
        };
        let crouch = !stand && !push && self.roll(crouch_p);
        (self.stand, self.push, self.crouch) = (stand, push, crouch);
        self.still = self.switches.still && s.dist > STILL_DIST && self.roll(curve(&table::STILL_CHANCE, l));
        self.still_crouch = self.still && !self.switches.gait && self.roll(curve(&table::STILL_CROUCH, l));
        if s.dist < BACK_DIST && self.rng.unit() < BACK_CHANCE {
            self.back_until = Some(now.wrapping_add(BACK_MS));
        }
    }

    fn turn(&mut self, now: Millis, s: &Sense, to: i8) {
        if to != self.strafe {
            self.strafe = to;
            self.changes += 1;
        }
        self.slow_since = None;
        self.decide(now, s);
    }

    /// The move of this tick while engaging (see the module text for the rules).
    pub fn tick(&mut self, now: Millis, s: &Sense) -> Move {
        let mut note = None;
        let cover = if self.switches.cover { s.cover_side } else { None };
        let s = &Sense {
            mate_side: s.mate_side.filter(|_| self.switches.mate),
            ..*s
        };
        if self.decided.is_none() {
            let resumed = self.left_at.is_some_and(|t| since(now, t) <= RESUME_MS);
            if !resumed {
                self.strafe = cover.unwrap_or(if self.rng.unit() < 0.5 { -1 } else { 1 });
                // BOT-214: not toward a team mate beside it (unless that side is the cover)
                if s.mate_side == Some(self.strafe) && cover != Some(self.strafe) {
                    self.strafe = -self.strafe;
                }
            }
            self.decide(now, s);
        }
        let (at, until) = self.decided.unwrap_or((now, now));
        let held = since(now, at);
        // the wall: no way made along the strafe (or the gate refuses that side)
        let moving_side = !(self.stand || self.cornered || self.still && s.firing);
        if moving_side && s.speed < WALL_SPEED {
            self.slow_since.get_or_insert(now);
        } else {
            self.slow_since = None;
        }
        let walled = s.refused == Some(self.strafe)
            || (moving_side && self.slow_since.is_some_and(|t| since(now, t) >= WALL_MS));
        // the enemy's aim settling on the bot
        let aimed = s.aim_off.is_some_and(|a| a <= AIM_ON_DEG.to_radians());
        // one reaction per settle: the roll is taken again only after the enemy's aim left the bot (it keeps
        // tracking a strafe, so a turn does not end the settle; rolling per decision flipped every 350 ms)
        if aimed {
            self.aim_since.get_or_insert(now);
        } else {
            self.aim_since = None;
            self.aim_rolled = false;
        }
        let settled = self.aim_since.is_some_and(|t| since(now, t) >= AIM_SETTLE_MS);
        // BOT-211: the hit's reaction, once its delay ran
        let mut reacted = false;
        if self.hit_due.is_some_and(|d| due(now, d)) {
            self.hit_due = None;
            if self.switches.hit {
                reacted = true;
                let low = s.health.is_some_and(|h| h <= DISENGAGE_HEALTH);
                if low && self.roll(curve(&table::DISENGAGE_CHANCE, s.level)) {
                    self.disengage_until = Some(now.wrapping_add(DISENGAGE_MS));
                    note = Some("hit_disengage");
                } else if let Some(c) = cover.filter(|_| self.rng.unit() < curve(&table::HIT_COVER_SHARE, s.level)) {
                    self.turn(now, s, c);
                    note = Some("hit_cover");
                } else {
                    note = Some("hit_continue");
                }
            }
        }
        if !reacted {
            if walled && !self.cornered && held >= WALL_MS.min(MIN_HOLD_MS) {
                let again = self.wall_at.is_some_and(|w| since(now, w) <= CORNER_MS);
                if again {
                    // both ways blocked: stand for the rest of this commitment (the gate's refused side included)
                    self.cornered = true;
                    self.wall_at = None;
                    note = Some("cornered");
                } else {
                    self.wall_at = Some(now);
                    self.turn(now, s, -self.strafe);
                    note = Some("wall");
                }
            } else if s.mate_side == Some(self.strafe) && cover != Some(self.strafe) && held >= MIN_HOLD_MS {
                // BOT-214: a team mate in the strafe's way
                self.turn(now, s, -self.strafe);
                note = Some("mate");
            } else if s.reloading && cover.is_some_and(|c| c != self.strafe) && held >= MIN_HOLD_MS {
                // BOT-212: no strafe out of cover into the open while reloading
                self.turn(now, s, cover.unwrap_or(self.strafe));
                note = Some("reload_cover");
            } else if settled && !self.aim_rolled && held >= MIN_HOLD_MS {
                self.aim_rolled = true;
                if self.roll(curve(&table::AIM_NOTICE, s.level)) {
                    self.turn(now, s, -self.strafe);
                    note = Some("aimed_at");
                }
            } else if due(now, until) {
                // the commitment's end: the other way (toward the cover side while reloading)
                let to = match cover {
                    Some(c) if s.reloading => c,
                    // BOT-214: not toward a team mate beside it
                    _ if s.mate_side == Some(-self.strafe) => self.strafe,
                    _ => -self.strafe,
                };
                self.turn(now, s, to);
                note = Some("commit_end");
            }
        }
        let back = self.back_until.is_some_and(|u| !due(now, u));
        let disengage = self.disengage_until.is_some_and(|u| !due(now, u));
        if !disengage {
            self.disengage_until = None;
        }
        // BOT-237: a change of direction (its commitment's end, the enemy's aim settling) now and then with a jump;
        // never at a hit (BOT-211)
        let hop = self.switches.gait
            && matches!(note, Some("commit_end" | "aimed_at"))
            && self.hit_at.is_none_or(|h| since(now, h) >= HOP_AFTER_HIT_MS)
            && self.roll(crate::gait::fight_hop(s.level));
        let calm = self.hit_at.is_none_or(|h| since(now, h) >= CROUCH_CALM_MS);
        let standing = self.stand || self.cornered || (self.still && s.firing);
        let push = self.push && s.dist > PUSH_STOP_DIST && !disengage;
        Move {
            yaw: s.yaw,
            strafe: if standing && !disengage { 0 } else { self.strafe },
            back: (back || disengage) && !self.stand && !push,
            jump: hop && !disengage,
            // BOT-261: no crouch far off by itself for the human style (its periods' share only)
            crouch: !disengage
                && ((s.dist > CROUCH_DIST && calm && !self.switches.gait)
                    || self.crouch
                    || (self.still_crouch && s.firing)),
            push,
            note,
        }
    }
}

/// BOT-217: the hits the cover run (`takecover`) has not answered yet. EACH hit's cover decision comes the hit
/// reaction delay ([`Mover::hit_react_ms`]) after that hit, one try per hit (a stream of hits neither puts the answer
/// off nor merges into one try: a try that finds no cover is followed by the next hit's). At most [`HIT_QUEUE`] hits
/// wait (the oldest are dropped).
// DC-DEFAULT: BOT-217 (proposed) one try per hit, at most 8 waiting
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HitAnswer {
    due: std::collections::VecDeque<Millis>,
}

/// BOT-217: the most hits that wait for their answer.
pub const HIT_QUEUE: usize = 8;

impl HitAnswer {
    /// The bot took damage at `now`.
    pub fn on_hit(&mut self, now: Millis) {
        if self.due.len() >= HIT_QUEUE {
            self.due.pop_front();
        }
        self.due.push_back(now);
    }

    /// Whether the oldest waiting hit is answered at `now` (`react` ms after it); one hit per call.
    pub fn take(&mut self, now: Millis, react: u32) -> bool {
        match self.due.front() {
            Some(t) if since(now, *t) >= react => {
                self.due.pop_front();
                true
            }
            _ => false,
        }
    }

    /// The life ended: nothing is left to answer.
    pub fn clear(&mut self) {
        self.due.clear();
    }
}

/// BOT-210: the angle between a facing `enemy_yaw` (radians, the walk's convention: x = sin, z = cos) at
/// `enemy` and its line to `me` (flat).
pub fn aim_off(enemy: [f32; 3], enemy_yaw: f32, me: [f32; 3]) -> f32 {
    let to = (me[0] - enemy[0]).atan2(me[2] - enemy[2]);
    let d = (to - enemy_yaw).rem_euclid(std::f32::consts::TAU);
    d.min(std::f32::consts::TAU - d)
}

/// BOT-212: how far beside the bot the cover probe looks, units (about two body widths), and how often.
// DC-DEFAULT: BOT-212 (proposed) 64 units, every 400 ms (two sight rays a probe)
pub const COVER_STEP: f32 = 64.0;
pub const COVER_PROBE_MS: u32 = 400;

/// BOT-212: the cover side from the two probes: `left_hidden` / `right_hidden` = the place [`COVER_STEP`] to
/// that side (across `yaw`) is hidden from the target's eye. A side hides when it alone does.
pub fn cover_side(left_hidden: bool, right_hidden: bool) -> Option<i8> {
    match (left_hidden, right_hidden) {
        (true, false) => Some(-1),
        (false, true) => Some(1),
        _ => None,
    }
}

/// BOT-212: the place [`COVER_STEP`] beside `pos` to `side` of a body looking along `yaw` (the strafe's
/// sides: right is `yaw` + 90 degrees in the walk's convention, as `motion::Body` strafes).
pub fn side_place(pos: [f32; 3], yaw: f32, side: i8) -> [f32; 3] {
    let a = yaw + side as f32 * std::f32::consts::FRAC_PI_2;
    [pos[0] + a.sin() * COVER_STEP, pos[1], pos[2] + a.cos() * COVER_STEP]
}

#[cfg(test)]
mod tests {
    /// BOT-261: far off and calm the human style crouches only in its own periods (the people's share); the classic
    /// arrangement crouches there all the time.
    #[test]
    fn bot261_the_human_style_does_not_crouch_far_off_by_itself() {
        let share = |gait: bool| {
            let mut m = Mover::new(5);
            m.switches.gait = gait;
            let s = sense(3000.0, 50);
            let (mut c, mut n) = (0, 0);
            let mut t = 0;
            while t < 120_000 {
                c += m.tick(t, &s).crouch as u32;
                n += 1;
                t += 20;
            }
            c as f32 / n as f32
        };
        let (human, other) = (share(true), share(false));
        assert!(human < 0.3, "{human}");
        assert!(other > 0.9, "{other}");
    }

    use super::*;

    fn sense(dist: f32, level: u8) -> Sense {
        Sense {
            dist,
            level,
            speed: 250.0,
            ..Default::default()
        }
    }

    /// Runs `ms` of ticks every `step` and returns the gaps between direction changes.
    fn gaps(m: &mut Mover, s: Sense, ms: u32, step: u32) -> Vec<u32> {
        let mut last = None;
        let mut at = 0;
        let mut out = Vec::new();
        let mut t = 0;
        while t <= ms {
            let mv = m.tick(t, &s);
            if mv.strafe != 0 {
                if last.is_some_and(|l| l != mv.strafe) {
                    out.push(t - at);
                    at = t;
                }
                last = Some(mv.strafe);
            }
            t += step;
        }
        out
    }

    fn median(mut v: Vec<u32>) -> u32 {
        v.sort();
        v[v.len() / 2]
    }

    /// BOT-210: a direction is held for its commitment: the median gap between changes lies in the stand-in
    /// human band (0.9..1.6 s) at every level, and no gap is shorter than the level's least commitment.
    #[test]
    fn a_direction_is_held_for_a_human_commitment() {
        for level in [30u8, 50, 90] {
            let mut m = Mover::new(7);
            let g = gaps(&mut m, sense(600.0, level), 120_000, 20);
            assert!(g.len() > 40, "{level}: {}", g.len());
            let med = median(g.clone());
            assert!((900..=1600).contains(&med), "{level}: median {med}");
            let lo = curve(&table::COMMIT_MIN_MS, level) as u32;
            assert!(g.iter().all(|x| *x + 20 >= lo), "{level}: {g:?}");
        }
        // the classic evader flips far sooner
        let mut e = crate::evade::Evader::new(7);
        let mut last = 0i8;
        let (mut at, mut lg) = (0u32, Vec::new());
        for t in (0..120_000).step_by(20) {
            let mv = e.tick(t, 0.0, 600.0, 50);
            if last != 0 && mv.strafe != last {
                lg.push(t - at);
                at = t;
            }
            last = mv.strafe;
        }
        assert!(median(lg) < 900);
    }

    /// BOT-237: the human style jumps now and then at a change of direction of its own, never at a hit, more often
    /// at a higher level; and crouches some periods.
    #[test]
    fn bot237_a_change_of_direction_sometimes_jumps() {
        let count = |level: u8| {
            let mut m = Mover::new(5);
            let s = sense(500.0, level);
            let (mut jumps, mut turns, mut crouched, mut n) = (0, 0, 0, 0);
            for t in (0..600_000u32).step_by(20) {
                if t % 3000 == 0 {
                    m.on_damage(t, 80);
                    assert!(!m.tick(t, &s).jump, "never at a hit");
                }
                let mv = m.tick(t, &s);
                if matches!(mv.note, Some("commit_end" | "aimed_at")) {
                    turns += 1;
                }
                if mv.jump {
                    assert!(matches!(mv.note, Some("commit_end" | "aimed_at")), "{mv:?}");
                    jumps += 1;
                }
                crouched += mv.crouch as u32;
                n += 1;
            }
            (jumps as f32 / turns as f32, crouched as f32 / n as f32)
        };
        let (j50, c50) = count(50);
        let (j100, _) = count(100);
        let (j0, _) = count(0);
        // about the chance (the hits' quiet time takes a few)
        let p50 = crate::gait::fight_hop(50);
        assert!(j0 < j50 && (0.6 * p50..=1.05 * p50).contains(&j50) && j100 > j50, "{j0} {j50} {j100}");
        assert!((0.02..0.25).contains(&c50), "{c50}");
    }

    /// BOT-211: a hit changes nothing at once and never jumps; the reaction comes after the level's delay and
    /// is most often to keep going: with a hit every 2 s the hit reactions make few of the direction changes (the
    /// classic evader reversed at every hit).
    #[test]
    fn a_hit_is_answered_after_a_reaction_and_mostly_continued() {
        let mut m = Mover::new(3);
        // the hits alone (BOT-237's jumps at a change of direction are their own test)
        m.switches.gait = false;
        let s = Sense {
            cover_side: Some(1),
            ..sense(500.0, 50)
        };
        let mut t = 0;
        let mut changes_after_hit = 0;
        let mut changes = 0;
        let mut last_hit = None::<u32>;
        let mut last = m.tick(0, &s).strafe;
        let mut notes = std::collections::BTreeMap::new();
        while t < 300_000 {
            t += 20;
            if t % 2000 == 0 {
                let before = m.tick(t, &s);
                m.on_damage(t, 50);
                last_hit = Some(t);
                let now = m.tick(t, &s);
                assert_eq!(now.strafe, before.strafe, "no change at the hit");
                assert!(!now.jump);
            }
            let mv = m.tick(t, &s);
            assert!(!mv.jump);
            if let Some(n) = mv.note {
                *notes.entry(n).or_insert(0) += 1;
                if n.starts_with("hit_") {
                    let h = last_hit.unwrap();
                    assert!(t - h >= Mover::hit_react_ms(50) - 20, "{n} {} ms after", t - h);
                }
            }
            if mv.strafe != last {
                changes += 1;
                if mv.note.is_some_and(|n| n.starts_with("hit_")) {
                    changes_after_hit += 1;
                }
            }
            last = mv.strafe;
        }
        let cont = notes.get("hit_continue").copied().unwrap_or(0);
        let cov = notes.get("hit_cover").copied().unwrap_or(0);
        assert!(cont > cov && cov > 0, "{notes:?}");
        assert!((changes_after_hit as f32) < 0.15 * changes as f32, "{changes_after_hit} of {changes}");
        // the classic evader: every hit a reversal at once
        let mut e = crate::evade::Evader::new(3);
        let mut flips = 0;
        for k in 1..=50u32 {
            let t = k * 2000;
            let before = e.tick(t - 20, 0.0, 500.0, 50).strafe;
            e.on_damage(t);
            flips += usize::from(e.tick(t, 0.0, 500.0, 50).strafe != before);
        }
        assert_eq!(flips, 50);
    }

    /// BOT-211: low on health a good player backs off from a hit; a beginner does not.
    #[test]
    fn a_hurt_good_player_backs_off() {
        let mut backs = 0;
        for seed in 0..40 {
            let mut m = Mover::new(seed);
            let s = Sense {
                health: Some(20.0),
                ..sense(500.0, 100)
            };
            m.tick(0, &s);
            m.on_damage(10, 100);
            let mv = m.tick(10 + Mover::hit_react_ms(100), &s);
            if mv.note == Some("hit_disengage") {
                backs += 1;
                assert!(mv.back && mv.strafe != 0);
            }
        }
        assert!((10..=36).contains(&backs), "{backs}");
        let mut m = Mover::new(1);
        let s = Sense {
            health: Some(20.0),
            ..sense(500.0, 20)
        };
        m.tick(0, &s);
        for k in 0..30 {
            let t = 1000 * k + 10;
            m.on_damage(t, 20);
            assert_ne!(m.tick(t + 400, &s).note, Some("hit_disengage"));
        }
    }

    /// BOT-210: a wall (no way made along the strafe) turns the strafe after WALL_MS; the gate's refused
    /// side at once (after the least hold).
    #[test]
    fn a_wall_turns_the_strafe() {
        let mut m = Mover::new(5);
        m.switches.still = false;
        let s = sense(500.0, 50);
        let first = m.tick(0, &s).strafe;
        let stuck = Sense { speed: 5.0, ..s };
        let mut t = 20;
        while t < WALL_MS {
            assert_eq!(m.tick(t, &stuck).strafe, first, "{t}");
            t += 20;
        }
        let mv = m.tick(WALL_MS + 20, &stuck);
        assert_eq!((mv.strafe, mv.note), (-first, Some("wall")));
        // the gate refuses the side it turned to as well: a corner, it stands (no ping-pong every 250 ms)
        let refused = Sense {
            refused: Some(-first),
            ..s
        };
        let mv = m.tick(WALL_MS + 20 + MIN_HOLD_MS, &refused);
        assert_eq!((mv.strafe, mv.note), (0, Some("cornered")));
        let mut t = WALL_MS + 40 + MIN_HOLD_MS;
        let mut flips = 0;
        while t < 1200 {
            flips += usize::from(m.tick(t, &stuck).note.is_some());
            t += 20;
        }
        assert_eq!(flips, 0, "stands for the rest of the commitment");
        // a later wall (beyond CORNER_MS) turns again
        let mut m = Mover::new(5);
        m.switches.still = false;
        let first = m.tick(0, &s).strafe;
        assert_eq!(m.tick(WALL_MS + 40, &Sense { refused: Some(first), ..s }).note, Some("wall"));
        let mv = m.tick(WALL_MS + 80 + CORNER_MS, &Sense { refused: Some(-first), ..s });
        assert_eq!((mv.strafe, mv.note), (first, Some("wall")));
    }

    /// BOT-210: a crouched, aimed strafe (slow but moving) is no wall.
    #[test]
    fn a_slow_crouched_strafe_is_no_wall() {
        let mut m = Mover::new(5);
        m.switches.still = false;
        let s = Sense { speed: 30.0, ..sense(1500.0, 50) };
        for t in (0..700).step_by(20) {
            assert_ne!(m.tick(t, &s).note, Some("wall"), "{t}");
        }
    }

    /// BOT-210: the enemy's aim settled on the bot makes a good player change sooner; a beginner rarely.
    #[test]
    fn the_enemy_aim_settling_turns_a_good_player() {
        let count = |level: u8| {
            let mut n = 0;
            for seed in 0..50 {
                let mut m = Mover::new(seed);
                let s = Sense {
                    aim_off: Some(0.02),
                    ..sense(500.0, level)
                };
                for t in (0..=MIN_HOLD_MS + 40).step_by(20) {
                    if m.tick(t, &s).note == Some("aimed_at") {
                        n += 1;
                    }
                }
            }
            n
        };
        assert!(count(95) >= 35, "{}", count(95));
        assert!(count(10) <= 10, "{}", count(10));
        // an aim that stays on the bot (the enemy tracks the strafe) is answered once, not every 350 ms; once it leaves and settles again it may be answered again
        for seed in 0..20 {
            let mut m = Mover::new(seed);
            let on = Sense { aim_off: Some(0.02), ..sense(500.0, 100) };
            let n = (0..5000u32).step_by(20).filter(|t| m.tick(*t, &on).note == Some("aimed_at")).count();
            assert!(n <= 1, "{seed}: {n}");
            m.tick(5020, &Sense { aim_off: Some(1.0), ..on });
            let again = (5040..6000u32).step_by(20).filter(|t| m.tick(*t, &on).note == Some("aimed_at")).count();
            assert!(again <= 1, "{seed}: {again}");
        }
        let me = [0.0, 0.0, 100.0];
        assert!(aim_off([0.0; 3], 0.0, me) < 1e-4);
        assert!((aim_off([0.0; 3], std::f32::consts::PI, me) - std::f32::consts::PI).abs() < 1e-4);
    }

    /// BOT-212: while reloading the strafe goes toward the cover side and stays there; without the switch the
    /// cover side is ignored. The probe's side: the one place hidden.
    #[test]
    fn a_reload_strafes_into_cover_not_out_of_it() {
        let mut m = Mover::new(9);
        let s = Sense {
            cover_side: Some(-1),
            reloading: true,
            ..sense(500.0, 50)
        };
        for t in (0..20_000).step_by(20) {
            let mv = m.tick(t, &s);
            if t > 2 * MIN_HOLD_MS {
                assert_eq!(mv.strafe, -1, "{t}");
            }
        }
        assert_eq!(cover_side(true, false), Some(-1));
        assert_eq!(cover_side(false, true), Some(1));
        assert_eq!(cover_side(true, true), None);
        assert_eq!(cover_side(false, false), None);
        let p = side_place([0.0; 3], 0.0, 1);
        assert!((p[0] - COVER_STEP).abs() < 1e-3 && p[2].abs() < 1e-3);
        let mut m = Mover::new(9);
        m.switches.cover = false;
        let g = gaps(&mut m, s, 30_000, 20);
        assert!(g.len() > 10, "without the cover rule it strafes both ways");
    }

    /// BOT-213: far away some periods stand (or crouch) while the burst runs and move between bursts; near,
    /// none stands; without the switch none.
    #[test]
    fn far_away_the_bot_stands_to_shoot() {
        let share = |dist: f32, sw: bool| {
            let mut m = Mover::new(13);
            m.switches.still = sw;
            let mut still = 0;
            let mut n = 0;
            for t in (0..120_000u32).step_by(20) {
                let firing = (t / 500) % 2 == 0;
                let mv = m.tick(t, &Sense { firing, ..sense(dist, 50) });
                if firing {
                    n += 1;
                    still += usize::from(mv.strafe == 0);
                }
            }
            still as f32 / n as f32
        };
        let far = share(1600.0, true);
        assert!((0.2..0.6).contains(&far), "{far}");
        assert_eq!(share(600.0, true), 0.0);
        assert_eq!(share(1600.0, false), 0.0);
    }

    /// BOT-217: a stream of hits (a burst, 100 ms apart) is answered hit by hit, each the reaction delay after
    /// itself, not once after the stream's last hit, so the cover chance is tried per hit.
    #[test]
    fn a_stream_of_hits_is_answered_from_its_first_hit_with_every_hits_roll() {
        let react = Mover::hit_react_ms(50);
        let mut a = HitAnswer::default();
        assert!(!a.take(0, react));
        let hits = [1000u32, 1100, 1200];
        for t in hits {
            a.on_hit(t);
            assert!(!a.take(t, react), "{t}");
        }
        assert!(!a.take(1000 + react - 1, react));
        // every hit is answered, each its reaction delay after itself (not after the stream's last hit)
        for t in hits {
            assert!(a.take(t + react, react), "the hit at {t}");
            assert!(!a.take(t + react, react), "once");
        }
        // a death clears what waits; at most HIT_QUEUE wait
        a.on_hit(2000);
        a.clear();
        assert!(!a.take(2000 + react, react));
        for t in 0..20u32 {
            a.on_hit(3000 + t);
        }
        let n = (0..30).filter(|_| a.take(9000, react)).count();
        assert_eq!(n, HIT_QUEUE);
    }

    /// BOT-214: a team mate beside the bot: no strafe goes toward it for long (two team mates ran into each
    /// other at one spot); without the switch the strafe keeps going there for its commitments.
    #[test]
    fn no_strafe_runs_into_a_team_mate_beside_it() {
        // the mate's side from places: the right of a look along +z (yaw 0) is +x in the walk's convention
        assert_eq!(mate_side([0.0; 3], 0.0, &[[100.0, 0.0, 0.0]]), Some(1));
        assert_eq!(mate_side([0.0; 3], 0.0, &[[-100.0, 0.0, 10.0]]), Some(-1));
        assert_eq!(mate_side([0.0; 3], 0.0, &[[0.0, 0.0, 100.0]]), None, "straight ahead");
        assert_eq!(mate_side([0.0; 3], 0.0, &[[300.0, 0.0, 0.0]]), None, "far");
        // a mate ahead or behind in a lane (not in the strafe's path) is not beside the bot; mates on both sides
        // leave no free side
        assert_eq!(mate_side([0.0; 3], 0.0, &[[40.0, 0.0, 150.0]]), None, "ahead in the lane");
        assert_eq!(mate_side([0.0; 3], 0.0, &[[-40.0, 0.0, -120.0]]), None, "behind in the lane");
        assert_eq!(mate_side([0.0; 3], 0.0, &[[80.0, 0.0, 60.0]]), Some(1), "beside, a little ahead");
        assert_eq!(mate_side([0.0; 3], 0.0, &[[80.0, 0.0, 0.0], [-90.0, 0.0, 20.0]]), None, "both sides");
        assert_eq!(mate_side([0.0; 3], 0.0, &[[80.0, 0.0, 0.0], [-60.0, 0.0, 150.0]]), Some(1), "one beside");
        // the same along a turned look (yaw 90 degrees: forward +x, right -z)
        let q = std::f32::consts::FRAC_PI_2;
        assert_eq!(mate_side([0.0; 3], q, &[[0.0, 0.0, -100.0]]), Some(1));
        assert_eq!(mate_side([0.0; 3], q, &[[150.0, 0.0, -40.0]]), None, "ahead along the turned look");
        assert!(side_place([0.0; 3], 0.0, 1)[0] > 0.0, "strafe 1 goes to that side");
        let toward = |sw: bool| {
            let mut n = 0;
            let mut all = 0;
            for seed in 0..20 {
                let mut m = Mover::new(seed);
                m.switches.mate = sw;
                m.switches.still = false;
                let s = Sense { mate_side: Some(1), ..sense(500.0, 50) };
                for t in (0..10_000u32).step_by(20) {
                    let mv = m.tick(t, &s);
                    all += 1;
                    n += usize::from(mv.strafe == 1);
                }
            }
            n as f32 / all as f32
        };
        let on = toward(true);
        let off = toward(false);
        assert!(on < 0.1, "with the rule {on}");
        assert!(off > 0.3, "without it {off}");
    }
}
