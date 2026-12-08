//! BOT-215..218: a bot that takes a hit or reloads in the open goes to cover (`--style human`, BOT-203), sans-IO. The
//! cover is the nearest grid node a short walk away that the threat (the enemy it fights, where it saw him last)
//! cannot see; the bot stays there a few seconds, peeks from the cover's edge (a node beside it that sees the threat:
//! it steps out, fires its burst, steps back) and leaves when its time is up, the threat is gone or a shot reaches it
//! there. Objective duties come first (the session never asks for cover while one runs). Nothing here is a 2009 rule.
// Provenance: ORIGINAL (our own bot design; no 2009 behaviour)
// DC-DEFAULT: BOT-215 (proposed) the cover search; BOT-216 the stay and the leave; BOT-217 the triggers; BOT-218 the
// peek

use dc_net_engine::time::Millis;

fn since(now: Millis, then: Millis) -> u32 {
    now.wrapping_sub(then)
}

fn flat(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// BOT-215: the cover is a grid node within [`SEARCH_R`] (flat) of the bot, at least [`MIN_STEP`] from
/// it, whose standing eye and middle the threat's eye cannot see, reached by a grid way of at most [`WALK_MAX`]
/// units. The nodes are tried nearest first (a node toward the threat counts [`TOWARD_COST`] times its approach
/// extra), at most [`NODES_TESTED`] of them, the ways of at most [`WAYS_TRIED`] hidden ones. Its peek place is the
/// node nearest the cover, [`PEEK_NEAR`]..[`PEEK_FAR`] from it, from which the threat is seen (at most
/// [`PEEK_TESTED`] tested).
// DC-DEFAULT: BOT-215 (proposed) 480 units, 48, a way of 720, toward x1.5, 96 nodes, 8 straight ways, a peek place
// 40..220 from the cover, 24 tested
pub const SEARCH_R: f32 = 480.0;
pub const MIN_STEP: f32 = 48.0;
pub const WALK_MAX: f32 = 720.0;
pub const TOWARD_COST: f32 = 1.5;
pub const NODES_TESTED: usize = 96;
pub const WAYS_TRIED: usize = 8;
pub const PEEK_NEAR: f32 = 40.0;
pub const PEEK_FAR: f32 = 220.0;
pub const PEEK_TESTED: usize = 24;

/// BOT-216: a cover not reached within [`REACH_MS`] is given up; at the cover the bot stays
/// [`STAY_MIN_MS`]..+[`STAY_SPAN_MS`] (a bot that peeks: until its peeks are done, at most that long); it leaves
/// earlier when the threat was not seen for [`GONE_MS`] (after at least [`HIDE_MIN_MS`] hidden), and at once when a
/// shot reaches it there (the cover failed: it may look for another at once). One cover lasts at most
/// [`EPISODE_MAX_MS`]; after one the next waits [`COOLDOWN_MS`]. A reload in cover is finished before it leaves.
// DC-DEFAULT: BOT-216 (proposed) 4 s to reach, stay 2.5..5 s, gone after 2.5 s, 1 s hidden at
// least, 10 s at most, 5 s between two
pub const REACH_MS: u32 = 4000;
pub const STAY_MIN_MS: u32 = 2500;
pub const STAY_SPAN_MS: u32 = 2500;
pub const GONE_MS: u32 = 2500;
pub const HIDE_MIN_MS: u32 = 1000;
pub const EPISODE_MAX_MS: u32 = 10_000;
pub const COOLDOWN_MS: u32 = 5000;
/// BOT-216: the cover is reached within this (flat) of it.
pub const ARRIVE: f32 = 40.0;

/// BOT-218: a bot that peeks (`Skill::peeks`) waits [`PEEK_WAIT_MS`] hidden (and its reload's end), then
/// steps out to the peek place; it steps back when it has fired a burst out there or after [`PEEK_MS`], at most
/// [`PEEKS_MAX`] times a cover, [`PEEK_GAP_MS`] hidden between two. Its reaction is the shooter's own (a target that
/// comes into sight again is re-acquired with the level's delay, BOT-208): the peek gives no shot sooner.
// DC-DEFAULT: BOT-218 (proposed) 700 ms hidden, 1600 ms out at most, 2 peeks, 600 ms between
pub const PEEK_WAIT_MS: u32 = 700;
pub const PEEK_MS: u32 = 1600;
pub const PEEKS_MAX: u32 = 2;
pub const PEEK_GAP_MS: u32 = 600;

/// What sent the bot to cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Hurt,
    Reload,
}

impl Why {
    pub fn name(self) -> &'static str {
        match self {
            Why::Hurt => "hurt",
            Why::Reload => "reload",
        }
    }
}

/// Where the bot is in its cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Walking to the cover since the episode began.
    Going,
    /// At the cover (hidden) since then.
    Hidden(Millis),
    /// Out at the peek place since then.
    Peeking(Millis),
}

/// One cover: the place, its peek place, the threat, why, when it began, where it is and how many peeks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Episode {
    pub spot: [f32; 3],
    pub peek: Option<[f32; 3]>,
    pub threat: u8,
    pub why: Why,
    pub began: Millis,
    pub phase: Phase,
    pub stay_ms: u32,
    pub peeks: u32,
    /// The shooter's burst count when the peek began (a new burst fired out there ends it).
    pub bursts_at_peek: u32,
}

/// What the bot knows this tick.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Tick {
    pub pos: [f32; 3],
    /// A shot reached it this tick (a new hit).
    pub hurt: bool,
    /// Its magazine reload runs.
    pub reloading: bool,
    /// When the threat was last in its clear sight (`None`: not this life).
    pub seen_at: Option<Millis>,
    /// Its level peeks (`Skill::peeks`).
    pub peeks: bool,
    /// The shooter's bursts so far.
    pub bursts: u32,
    /// The shooter is in a burst (its next shot is part of it).
    pub in_burst: bool,
}

/// Why a cover ended.
pub type End = &'static str;

/// The counters of the run (the life line, the report).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub covers: u32,
    pub reached: u32,
    pub peeks: u32,
    pub searches: u32,
    pub found: u32,
    pub search_us: u64,
    /// BOT-217: the triggers (a hit answered, a reload begun) and why one took no cover: one under way or
    /// the cool-down, no threat known, the level's roll, the threat does not see the bot.
    pub tries: u32,
    pub busy: u32,
    pub no_threat: u32,
    pub rolled_out: u32,
    pub not_open: u32,
}

/// A bot's cover run: the episode under way and when the next may start.
#[derive(Debug, Clone, Default)]
pub struct Cover {
    pub ep: Option<Episode>,
    pub next_try: Option<Millis>,
    pub stats: Stats,
}

impl Cover {
    /// Whether a new cover may start at `now` (none runs, the cool-down passed).
    pub fn may_start(&self, now: Millis) -> bool {
        self.ep.is_none() && self.next_try.is_none_or(|t| since(now, t) < u32::MAX / 2)
    }

    /// Starts a cover at `spot` with `peek`, from `threat`, for `why`; `seed` draws the stay.
    pub fn start(&mut self, now: Millis, spot: [f32; 3], peek: Option<[f32; 3]>, threat: u8, why: Why, seed: u64) {
        self.stats.covers += 1;
        self.ep = Some(Episode {
            spot,
            peek,
            threat,
            why,
            began: now,
            phase: Phase::Going,
            stay_ms: STAY_MIN_MS + (crate::cover::mix(seed ^ u64::from(now)) % u64::from(STAY_SPAN_MS + 1)) as u32,
            peeks: 0,
            bursts_at_peek: 0,
        });
    }

    /// Ends the cover (a duty took over, the life ended): no cool-down when `fresh` (a failed cover: another may
    /// be looked for at once).
    pub fn stop(&mut self, now: Millis, fresh: bool) -> Option<Episode> {
        let ep = self.ep.take()?;
        self.next_try = Some(if fresh { now } else { now.wrapping_add(COOLDOWN_MS) });
        Some(ep)
    }

    /// One tick: the place to walk to (the cover or its peek place), or why the cover ended.
    pub fn tick(&mut self, now: Millis, t: &Tick) -> Result<[f32; 3], End> {
        let Some(mut ep) = self.ep else {
            return Err("none");
        };
        let end = |c: &mut Cover, why: End, fresh: bool| {
            c.stop(now, fresh);
            Err(why)
        };
        if since(now, ep.began) >= EPISODE_MAX_MS && !t.reloading {
            return end(self, "time", false);
        }
        let seen_ago = t.seen_at.map_or(u32::MAX, |s| since(now, s));
        match ep.phase {
            Phase::Going => {
                if flat(t.pos, ep.spot) <= ARRIVE {
                    ep.phase = Phase::Hidden(now);
                    self.stats.reached += 1;
                } else if since(now, ep.began) >= REACH_MS {
                    return end(self, "unreached", false);
                }
            }
            Phase::Hidden(at) => {
                let hidden = since(now, at);
                if t.hurt {
                    return end(self, "flanked", true);
                }
                let done_peeking = !t.peeks || ep.peek.is_none() || ep.peeks >= PEEKS_MAX;
                if !t.reloading {
                    if hidden >= HIDE_MIN_MS && seen_ago >= GONE_MS && (ep.peeks > 0 || !t.peeks || ep.peek.is_none()) {
                        return end(self, "gone", false);
                    }
                    if done_peeking && (hidden >= ep.stay_ms || ep.peeks >= PEEKS_MAX && hidden >= PEEK_GAP_MS) {
                        return end(self, if ep.peeks > 0 { "peeked" } else { "stayed" }, false);
                    }
                    let wait = if ep.peeks == 0 { PEEK_WAIT_MS } else { PEEK_GAP_MS };
                    if !done_peeking && hidden >= wait {
                        ep.phase = Phase::Peeking(now);
                        ep.bursts_at_peek = t.bursts;
                        ep.peeks += 1;
                        self.stats.peeks += 1;
                    }
                }
            }
            Phase::Peeking(at) => {
                let fired = t.bursts > ep.bursts_at_peek && !t.in_burst;
                if fired || since(now, at) >= PEEK_MS || t.reloading {
                    ep.phase = Phase::Hidden(now);
                }
            }
        }
        self.ep = Some(ep);
        Ok(match ep.phase {
            Phase::Peeking(_) => ep.peek.unwrap_or(ep.spot),
            _ => ep.spot,
        })
    }
}

/// BOT-215: the cover for a bot at `pos` against a threat at `threat` among the grid `nodes`: `hidden(n)` the
/// threat cannot see a body standing at node `n`, `sees(n)` it can (the peek place), `way(n)` the length of the grid
/// way to `n` (`None`: none). The cover and its peek place, or `None`.
pub fn find(
    pos: [f32; 3],
    threat: [f32; 3],
    nodes: &[[f32; 3]],
    mut hidden: impl FnMut([f32; 3]) -> bool,
    mut sees: impl FnMut([f32; 3]) -> bool,
    mut way: impl FnMut([f32; 3]) -> Option<f32>,
) -> Option<([f32; 3], Option<[f32; 3]>)> {
    let to_threat = flat(pos, threat);
    let cost = |n: [f32; 3]| {
        let d = flat(pos, n);
        let nearer = (to_threat - flat(n, threat)).max(0.0);
        d + TOWARD_COST * nearer
    };
    let mut cand: Vec<([f32; 3], f32)> = nodes
        .iter()
        .filter(|n| {
            let d = flat(pos, **n);
            (MIN_STEP..=SEARCH_R).contains(&d)
        })
        .map(|n| (*n, cost(*n)))
        .collect();
    cand.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0[0].total_cmp(&b.0[0])).then(a.0[2].total_cmp(&b.0[2])));
    let mut ways = 0;
    let mut spot = None;
    for (n, _) in cand.iter().take(NODES_TESTED) {
        if !hidden(*n) {
            continue;
        }
        ways += 1;
        if way(*n).is_some_and(|l| l <= WALK_MAX) {
            spot = Some(*n);
            break;
        }
        if ways >= WAYS_TRIED {
            break;
        }
    }
    let spot = spot?;
    let mut near: Vec<[f32; 3]> = nodes
        .iter()
        .copied()
        .filter(|n| (PEEK_NEAR..=PEEK_FAR).contains(&flat(*n, spot)) && (n[1] - spot[1]).abs() <= 48.0)
        .collect();
    near.sort_by(|a, b| flat(*a, spot).total_cmp(&flat(*b, spot)).then(a[0].total_cmp(&b[0])).then(a[2].total_cmp(&b[2])));
    let peek = near.into_iter().take(PEEK_TESTED).find(|n| sees(*n));
    Some((spot, peek))
}

/// BOT-215: the at most one full grid way a search plans: a cover the body walks to straight
/// (`NavGrid::clear_way`) is that far; any other is planned over the grid only while `plans` is left (a way to a node the
/// grid does not join searches the whole grid: on a grid of 8800 nodes that cost about 6 ms a search, 54 ms at
/// worst, in a release build).
// DC-DEFAULT: BOT-215 (proposed) straight first, one grid plan a search
pub const GRID_PLANS: u32 = 0;

/// BOT-215: the way length to `to` (see [`GRID_PLANS`]); `plans` counts down.
pub fn way_on(nav: &mut crate::nav::NavGrid, from: [f32; 3], to: [f32; 3], plans: &mut u32) -> Option<f32> {
    if nav.clear_way(from, to) {
        return Some(flat(from, to));
    }
    if *plans == 0 {
        return None;
    }
    *plans -= 1;
    nav.path(from, to).map(|w| way_len(from, &w))
}

/// The length of a way of points from `from` (flat, summed).
pub fn way_len(from: [f32; 3], pts: &[[f32; 3]]) -> f32 {
    let mut at = from;
    let mut l = 0.0;
    for p in pts {
        l += flat(at, *p);
        at = *p;
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wall along x = 100 for z in -60..60: a threat at x = 400 cannot see a node behind it (x < 100, |z| < 60).
    fn behind_wall(n: [f32; 3]) -> bool {
        n[0] < 100.0 && n[2].abs() < 60.0
    }

    fn grid() -> Vec<[f32; 3]> {
        let mut v = Vec::new();
        for i in -10..=10 {
            for k in -10..=10 {
                v.push([i as f32 * 32.0, 0.0, k as f32 * 32.0]);
            }
        }
        v
    }

    /// The nearest hidden node a short way off is the cover; its peek place is the nearest node beside it that the
    /// threat sees; a node toward the threat costs more.
    #[test]
    fn the_cover_is_the_nearest_hidden_node_and_its_peek_the_nearest_seen_beside_it() {
        let pos = [64.0, 0.0, 160.0];
        let threat = [400.0, 0.0, 0.0];
        let nodes = grid();
        let (spot, peek) = find(pos, threat, &nodes, behind_wall, |n| !behind_wall(n), |n| Some(flat(pos, n))).unwrap();
        assert!(behind_wall(spot), "{spot:?}");
        assert!(flat(pos, spot) <= 160.0, "near: {spot:?}");
        let pk = peek.unwrap();
        assert!(!behind_wall(pk), "{pk:?}");
        assert!((PEEK_NEAR..=PEEK_FAR).contains(&flat(pk, spot)), "{pk:?} {spot:?}");
        // no way: no cover; too long a way: no cover
        assert!(find(pos, threat, &nodes, behind_wall, |_| true, |_| None).is_none());
        assert!(find(pos, threat, &nodes, behind_wall, |_| true, |_| Some(WALK_MAX + 1.0)).is_none());
        // nothing hidden: none
        assert!(find(pos, threat, &nodes, |_| false, |_| true, |_| Some(1.0)).is_none());
    }

    /// The search tests at most NODES_TESTED nodes and WAYS_TRIED ways (its cost is bounded).
    #[test]
    fn the_search_is_bounded() {
        let pos = [0.0, 0.0, 0.0];
        let nodes = grid();
        let (mut h, mut w) = (0, 0);
        let r = find(pos, [400.0, 0.0, 0.0], &nodes, |_| { h += 1; true }, |_| true, |_| { w += 1; None });
        assert!(r.is_none());
        assert_eq!(w, WAYS_TRIED);
        assert!(h <= NODES_TESTED);
        let mut h = 0;
        let _ = find(pos, [400.0, 0.0, 0.0], &nodes, |_| { h += 1; false }, |_| true, |_| Some(1.0));
        assert_eq!(h, NODES_TESTED);
    }

    fn tick(pos: [f32; 3], seen_at: Option<Millis>) -> Tick {
        Tick { pos, seen_at, peeks: true, ..Tick::default() }
    }

    /// Going, hidden, a peek out that ends with the burst, back, a second peek, then it leaves: it never freezes.
    #[test]
    fn a_cover_is_reached_peeked_from_twice_and_left() {
        let mut c = Cover::default();
        let spot = [0.0, 0.0, 0.0];
        let peek = [80.0, 0.0, 0.0];
        c.start(1000, spot, Some(peek), 3, Why::Hurt, 7);
        assert_eq!(c.tick(1016, &tick([200.0, 0.0, 0.0], Some(1000))), Ok(spot));
        assert_eq!(c.tick(1500, &tick(spot, Some(1000))), Ok(spot));
        assert!(matches!(c.ep.unwrap().phase, Phase::Hidden(1500)));
        // hidden for less than the wait: stays
        assert_eq!(c.tick(1500 + PEEK_WAIT_MS - 1, &tick(spot, Some(1000))), Ok(spot));
        // the peek: out to the peek place
        let t0 = 1500 + PEEK_WAIT_MS;
        assert_eq!(c.tick(t0, &tick(spot, Some(1000))), Ok(peek));
        // a burst fired out there (and over): back
        let mut t = tick(peek, Some(t0 + 300));
        t.bursts = 1;
        assert_eq!(c.tick(t0 + 400, &t), Ok(spot));
        // the second peek after the gap; it times out with no shot
        let t1 = t0 + 400 + PEEK_GAP_MS;
        let mut t = tick(spot, Some(t0 + 300));
        t.bursts = 1;
        assert_eq!(c.tick(t1, &t), Ok(peek));
        assert_eq!(c.tick(t1 + PEEK_MS, &t), Ok(spot));
        // done peeking: it leaves after the gap
        let r = c.tick(t1 + PEEK_MS + PEEK_GAP_MS, &t);
        assert!(r == Err("peeked") || r == Err("gone"), "{r:?}");
        assert!(c.ep.is_none());
        assert!(!c.may_start(t1 + PEEK_MS + PEEK_GAP_MS + 10), "cool-down");
        assert!(c.may_start(t1 + PEEK_MS + PEEK_GAP_MS + COOLDOWN_MS));
        assert_eq!(c.stats.peeks, 2);
    }

    /// A bot that does not peek stays its time and leaves; one hit in cover leaves at once and may look again;
    /// an unreached cover is given up; a reload in cover is finished first; no cover lasts beyond its cap.
    #[test]
    fn a_cover_ends_by_its_rules() {
        let spot = [0.0, 0.0, 0.0];
        let mut c = Cover::default();
        c.start(0, spot, None, 3, Why::Reload, 1);
        let stay = c.ep.unwrap().stay_ms;
        assert!((STAY_MIN_MS..=STAY_MIN_MS + STAY_SPAN_MS).contains(&stay));
        let mut t = tick(spot, Some(0));
        t.peeks = false;
        assert_eq!(c.tick(10, &t), Ok(spot));
        // seen lately: it stays its time
        t.seen_at = Some(9 + stay - 100);
        assert_eq!(c.tick(10 + stay - 1, &t), Ok(spot));
        assert_eq!(c.tick(10 + stay, &t), Err("stayed"));
        // a hit in cover: out at once, no cool-down
        let mut c = Cover::default();
        c.start(0, spot, None, 3, Why::Hurt, 1);
        let _ = c.tick(10, &tick(spot, Some(0)));
        let mut t = tick(spot, Some(0));
        t.hurt = true;
        assert_eq!(c.tick(20, &t), Err("flanked"));
        assert!(c.may_start(20));
        // unreached
        let mut c = Cover::default();
        c.start(0, spot, None, 3, Why::Hurt, 1);
        assert_eq!(c.tick(REACH_MS, &tick([500.0, 0.0, 0.0], None)), Err("unreached"));
        // a reload: the threat gone, but the reload runs: it stays until the reload ends
        let mut c = Cover::default();
        c.start(0, spot, None, 3, Why::Reload, 1);
        let _ = c.tick(10, &tick(spot, None));
        let mut t = tick(spot, None);
        t.reloading = true;
        assert_eq!(c.tick(5000, &t), Ok(spot));
        t.reloading = false;
        assert_eq!(c.tick(5016, &t), Err("gone"));
        // the cap
        let mut c = Cover::default();
        c.start(0, spot, Some([80.0, 0.0, 0.0]), 3, Why::Hurt, 1);
        assert_eq!(c.tick(EPISODE_MAX_MS, &tick([300.0, 0.0, 0.0], Some(EPISODE_MAX_MS))), Err("time"));
    }

    #[test]
    fn a_way_is_measured_flat_from_the_start() {
        assert_eq!(way_len([0.0; 3], &[[3.0, 9.0, 4.0], [3.0, 0.0, 10.0]]), 11.0);
    }
}
