//! Quarantine for a human bot (mode class 11, team 1): the humans keep to one stand per round (BOT-160), hold and
//! fire there, and fall back only from an infected close by (their claws reach about 120 units; a human shoots from
//! afar). The infected (team 2) rush the humans with the plain hunt or a chase. A DeCombat bot behaviour, not a 2009
//! rule.
// DC-DEFAULT: BOT-128 (proposed)

/// The class of the mode and the two teams (dc-dserver `infect`: every player joins as a human, team 1; an infected
/// player is team 2).
pub const QRT_CLASS: u8 = 11;
pub const HUMANS: u8 = 1;
pub const INFECTED: u8 = 2;

/// BOT-128: within this flat distance of an infected a human with no other human near falls back (BOT-160).
// DC-DEFAULT: BOT-128 (proposed)
pub const NO_HUNT: f32 = 650.0;
/// The places a human falls back to: grid nodes between these flat distances from it, at most this much higher or
/// lower.
pub const RETREAT_MIN: f32 = 160.0;
pub const RETREAT_MAX: f32 = 900.0;
pub const RETREAT_HEIGHT: f32 = 160.0;
/// How long a picked place stands before the bot picks again, and the most places whose sight line is tested.
pub const RETREAT_MS: u32 = 1000;
pub const RETREAT_RAYS: usize = 48;
/// With no grid place the bot walks this far straight away from the infected.
pub const RETREAT_STRAIGHT: f32 = 500.0;
/// With no stand (BOT-160) a human walks back to the other humans' middle until within this flat distance.
pub const REGROUP_NEAR: f32 = 250.0;

/// BOT-143: the Quarantine shell (0xd3) and its sub for the own override row (`[3][row:i8]`, dc-dserver
/// `infect::override_message`; -1 = a human again).
// SPEC: GAME_MESSAGES_2009_S2C.md §3.5 row 0xd3
pub const QRT_SHELL: u8 = 0xd3;
pub const QRT_SUB_OVERRIDE: u8 = 3;
/// BOT-160: sub 0 (a player's team, with the infector when infected; [`NO_INFECTOR`]: the outbreak's host) and sub
/// 1 (a round's countdown).
pub const QRT_SUB_TEAM: u8 = 0;
pub const QRT_SUB_COUNTDOWN: u8 = 1;
pub const NO_INFECTOR: u32 = u32::MAX;
/// BOT-143: a damaging hit on an infected body slows it this long by this factor, as the client's mover does
/// (CLI-1760); a fall (damage kind 0) does not.
// DC-DEFAULT: BOT-143 (proposed) mirrors CLI-1760: 400 ms, x 0.5
pub const SHOT_SLOW_MS: u32 = 400;
pub const SHOT_SLOW_FACTOR: f32 = 0.5;
pub const FALL_DAMAGE_KIND: u8 = 0;
/// BOT-143: the damage type a hazard volume hurts with (dc-dserver `killvol::DAMAGE_TYPE_POISON`, the 0x74 `zone`).
pub const HAZARD_DAMAGE_TYPE: u8 = 9;
/// BOT-177: damage per second from which a poison hazard volume is deadly water, not gas, for the infected too (the
/// game server's rule, DSV-607 amend).
// DC-DEFAULT: BOT-177 (proposed)
pub const INFECTED_LETHAL_HAZARD_RATE: f32 = 1000.0;
/// BOT-143: after a hazard hit the bot walks to a safe grid place for this long.
// DC-DEFAULT: BOT-143 (proposed) 4 s, a safe place within 900 units
pub const HAZARD_LEAVE_MS: u32 = 4000;
pub const HAZARD_LEAVE_RANGE: f32 = 900.0;
/// BOT-143: an infected bot holds the sprint key while it walks to a human within this flat distance; with a spent
/// gauge it lets go until the gauge is back to this fraction.
// DC-DEFAULT: BOT-143 (proposed) 400 units, 0.5
pub const SPRINT_RANGE: f32 = 400.0;
pub const SPRINT_RESUME: f32 = 0.5;
/// BOT-143: the regroup place is the safe grid node nearest the humans' middle within this flat distance (else the
/// living human nearest the middle).
// DC-DEFAULT: BOT-143 (proposed) 400 units
pub const REGROUP_SNAP: f32 = 400.0;

/// BOT-143: whether the infected bot holds the sprint key: it chases (`chasing`), and its gauge (`gauge` = value and
/// full, `None`: no gauge rule) is not resting; a spent or empty gauge rests (`rest`) until it is back to
/// [`SPRINT_RESUME`] of full.
pub fn sprint_key(
    chasing: bool,
    gauge: Option<(f32, i32)>,
    mode: dc_sim::GaugeMode,
    rest: &mut bool,
) -> bool {
    if let Some((v, full)) = gauge {
        if mode == dc_sim::GaugeMode::Spent || v < 1.0 {
            *rest = true;
        } else if *rest && v >= SPRINT_RESUME * full as f32 {
            *rest = false;
        }
    }
    chasing && !*rest
}

/// BOT-143: the regroup place for the humans' middle `mid`: the safe grid place `snap` found for it, else the human
/// of `mates` nearest to it (a place a player stands), else none.
pub fn regroup_place(
    mid: Option<[f32; 3]>,
    mates: &[[f32; 3]],
    snap: impl Fn([f32; 3]) -> Option<[f32; 3]>,
) -> Option<[f32; 3]> {
    let m = mid?;
    snap(m).or_else(|| nearest(m, mates).map(|n| n.0))
}

/// BOT-150: how far ahead (seconds) a Quarantine walk is run on a copy for the danger test.
// DC-DEFAULT: BOT-150 (proposed) 0.5 s, 5 samples, every 250 ms
pub const WALK_GUARD_SECS: f32 = 0.5;

/// BOT-150: the infected the humans fire at first: the one nearest the humans' middle `mid` (the bot's own place
/// among them), so the group's fire meets on one body.
// DC-DEFAULT: BOT-150 (proposed)
pub fn focus(mid: [f32; 3], infected: &[(u8, [f32; 3])]) -> Option<u8> {
    infected
        .iter()
        .min_by(|a, b| {
            flat(a.1, mid)
                .total_cmp(&flat(b.1, mid))
                .then(a.0.cmp(&b.0))
        })
        .map(|i| i.0)
}

fn flat(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// BOT-160: the stand: of the world's spawn places (alike for every bot of the room) a corner with a long view is
/// best. [`SPOT_RAYS`] level rays of [`SPOT_RAY_LEN`] from eye height (`free`: the share of a ray that runs free,
/// 0..1): a ray that meets a wall within [`SPOT_WALL`] is a wall at its back (one point each: few ways in), a ray
/// free for [`SPOT_VIEW`] is a view to shoot down (half a point each, at most three; a place needs one). It must be
/// safe (`safe`). The best places, at least [`SPOT_APART`] apart, best first.
// DC-DEFAULT: BOT-160 (proposed) 16 rays of 800 units, a wall within 250, a view of 0.75, 600 units apart
pub const SPOT_RAYS: usize = 16;
pub const SPOT_RAY_LEN: f32 = 800.0;
pub const SPOT_WALL: f32 = 250.0;
pub const SPOT_VIEW: f32 = 0.75;
pub const SPOT_APART: f32 = 600.0;
/// BOT-160: the rounds take turns over this many of the best places.
pub const SPOT_TURNS: usize = 3;

pub fn rank_spots(
    points: &[[f32; 3]],
    free: impl Fn([f32; 3], [f32; 3]) -> f32,
    safe: impl Fn([f32; 3]) -> bool,
) -> Vec<[f32; 3]> {
    // BOT-173: the rays are the shared cover scorer's (crate::cover), the same 16 at the same angles
    const { assert!(SPOT_RAYS == crate::cover::RAYS) };
    let scored: Vec<(f32, usize, [f32; 3])> = points
        .iter()
        .enumerate()
        .filter(|(_, p)| safe(**p))
        .filter_map(|(i, p)| {
            let shares = crate::cover::ray_shares(*p, SPOT_RAY_LEN, &free);
            let walls = shares.iter().filter(|f| **f * SPOT_RAY_LEN < SPOT_WALL).count() as f32;
            let views = shares.iter().filter(|f| **f >= SPOT_VIEW).count() as f32;
            (views > 0.0).then_some((walls + 0.5 * views.min(3.0), i, *p))
        })
        .collect();
    crate::cover::best_apart(scored, SPOT_APART, usize::MAX, |p| *p)
}

/// BOT-160: [`rank_spots`] over a world: rays through its collision from eye height, no place in danger (`kill`:
/// the kill and hazard volumes).
pub fn world_spots(
    coll: &dc_sim::CollisionWorld,
    kill: &[dc_sim::ConvexVolume],
    spawns: &[[f32; 3]],
) -> Vec<[f32; 3]> {
    use dc_sim::{Collider, Cylinder, V3};
    let dims = crate::motion::BOT_STAND_DIMS;
    let eye = 0.5 * dims[1];
    let shape = Cylinder::from_dims(V3::from_array(crate::hunt::RAY_DIMS));
    let body = Cylinder::from_dims(V3::from_array(dims));
    // a spawn place stands above the floor: the place a body comes to rest below it
    let landed: Vec<[f32; 3]> = spawns
        .iter()
        .map(|p| {
            let a = V3::from_array(*p);
            let b = V3::new(p[0], p[1] - 400.0, p[2]);
            coll.sweep(&body, a, b).map_or(*p, |h| {
                let l = a + (b - a) * h.t;
                [l.x, l.y, l.z]
            })
        })
        .collect();
    let free = |from: [f32; 3], to: [f32; 3]| {
        let a = V3::new(from[0], from[1] + eye, from[2]);
        let b = V3::new(to[0], to[1] + eye, to[2]);
        coll.sweep(&shape, a, b).map_or(1.0, |h| h.t)
    };
    rank_spots(&landed, free, |p| !crate::nav::in_danger(coll, kill, dims, p))
}

/// BOT-160: the stand of round `round` (1 = the first) among the ranked places.
pub fn spot_for_round(ranked: &[[f32; 3]], round: u8) -> Option<[f32; 3]> {
    let n = ranked.len().min(SPOT_TURNS);
    (n > 0).then(|| ranked[usize::from(round.max(1) - 1) % n])
}

/// BOT-160: before the outbreak a human waits at a place [`PRE_POST_MIN`]..[`PRE_POST_MAX`] from the stand (spread:
/// the host is one of them); after it, within [`POST_RADIUS`] of it. Reached at [`POST_REACHED`].
// DC-DEFAULT: BOT-160 (proposed) 300..700 units before, 48 units; BOT-183 (proposed) 250 units after
pub const PRE_POST_MIN: f32 = 300.0;
pub const PRE_POST_MAX: f32 = 700.0;
pub const POST_RADIUS: f32 = 250.0;
/// BOT-160: whether the humans gather within [`POST_RADIUS`] of the stand after the outbreak (else they keep their
/// spread places round it). BOT-183: on again at 250 units (2026-11-09 runs: post-outbreak phases no shorter than
/// without it, Junk Flea humans within 400 units of each other 12 % -> 43 %).
// DC-DEFAULT: BOT-183 (proposed)
pub const GATHER: bool = true;
pub const POST_REACHED: f32 = 48.0;

/// BOT-160: before the outbreak a place this near another human counts against it (the host is one of them: it
/// should find nobody within a sprint), and a human whose place has another human this near picks again.
// DC-DEFAULT: BOT-160 (proposed) 450 units, 250 units, at most every 3 s
pub const PRE_SPREAD: f32 = 450.0;
pub const PRE_CROWD: f32 = 250.0;
pub const PRE_REPICK_MS: u32 = 3000;

/// BOT-160: the own place near the stand `spot` among grid places `nodes` (`min`..`max` flat from it, on about its
/// level): the one whose bearing from the stand is nearest the bot's own bearing (`slot` of 8, from its player id),
/// so the humans spread round it, and (before the outbreak) away from the other humans `mates` (a unit nearer than
/// [`PRE_SPREAD`] costs as much as 1/150 radian off the bearing). `None` without such a place.
pub fn post(
    spot: [f32; 3],
    nodes: &[[f32; 3]],
    min: f32,
    max: f32,
    slot: u8,
    mates: &[[f32; 3]],
) -> Option<[f32; 3]> {
    posts(spot, nodes, min, max, slot, mates).first().copied()
}

/// BOT-160: every place [`post`] could pick, best first.
pub fn posts(
    spot: [f32; 3],
    nodes: &[[f32; 3]],
    min: f32,
    max: f32,
    slot: u8,
    mates: &[[f32; 3]],
) -> Vec<[f32; 3]> {
    let want = f32::from(slot % 8) * std::f32::consts::TAU / 8.0;
    let mid = 0.5 * (min + max);
    let mut v: Vec<(f32, [f32; 3])> = nodes
        .iter()
        .copied()
        .filter(|n| {
            let d = flat(*n, spot);
            (min..=max).contains(&d) && (n[1] - spot[1]).abs() <= RETREAT_HEIGHT
        })
        .map(|n| {
            let a = (n[0] - spot[0]).atan2(n[2] - spot[2]).rem_euclid(std::f32::consts::TAU);
            let mut off = (a - want).abs();
            off = off.min(std::f32::consts::TAU - off);
            let crowd = nearest(n, mates).map_or(0.0, |m| (PRE_SPREAD - m.1).max(0.0));
            (off + crowd / 150.0 + (flat(n, spot) - mid).abs() / 1000.0, n)
        })
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v.into_iter().map(|x| x.1).collect()
}

/// BOT-161: a place is taken only when the bot's grid has a way to it no longer than [`POST_WALK`] (about 15 s of a
/// rifle human's walk) ending within [`POST_REACHED`] of it; at most [`POST_TRIES`] places are tested, else the
/// grid's reachable place nearest the stand. A place not reached within [`POST_GIVE_UP_MS`] is given up for the
/// round and another picked.
// DC-DEFAULT: BOT-161 (proposed) 3300 units, 6 places, 15 s
pub const POST_WALK: f32 = 3300.0;
pub const POST_TRIES: usize = 6;
pub const POST_GIVE_UP_MS: u32 = 15_000;

/// BOT-161: whether the post picked `elapsed` ms ago (by BOT-194, or last left for a fall-back or a hold) and now
/// `d` units (flat) away is given up for the round.
pub fn post_given_up(elapsed: u32, d: f32) -> bool {
    elapsed >= POST_GIVE_UP_MS && d > POST_REACHED
}

/// BOT-194 (amends BOT-161): the give-up clock of a human's post runs only while the post plan walks the bot to it.
/// A fall-back or a hold pulls the bot off its post; each of their ticks starts the clock again, so the walk back
/// gets its whole [`POST_GIVE_UP_MS`]. Before, a post the bot had stood at was given up the moment it came back
/// from a fall-back longer than that, and with the stand itself given up the bot stood where it was for the rest of
/// the round (Warhead, skill 70..90: 100 s still with no goal).
// DC-DEFAULT: BOT-194 (proposed)
pub fn post_clock_restart<T>(guard: &mut Option<([f32; 3], bool, T)>, now: T) {
    if let Some(g) = guard.as_mut() {
        g.2 = now;
    }
}

/// BOT-161: whether a way `path` from `at` (as `NavGrid::path` gives it) reaches `goal` within [`POST_WALK`].
pub fn way_reaches(at: [f32; 3], path: &[[f32; 3]], goal: [f32; 3]) -> bool {
    let Some(end) = path.last() else {
        return false;
    };
    let mut len = 0.0;
    let mut prev = at;
    for p in path {
        len += flat(prev, *p);
        prev = *p;
    }
    flat(*end, goal) <= POST_REACHED && (end[1] - goal[1]).abs() <= RETREAT_HEIGHT && len <= POST_WALK
}

/// BOT-160: an infected inside this flat distance makes a human fall back; a human with no other human within
/// [`ALONE`] falls back from one inside [`NO_HUNT`]; inside [`HOLD_FIRE`] (a body it knows of, or a place one was
/// seen at within [`SEEN_THREAT_MS`]) the human stands and fires; else it takes its place at the stand.
// DC-DEFAULT: BOT-160 (proposed) 350 / 450 / 500 units, 3 s
pub const FALL_BACK: f32 = 350.0;
pub const ALONE: f32 = 450.0;
pub const HOLD_FIRE: f32 = 500.0;
pub const SEEN_THREAT_MS: u32 = 3000;
/// BOT-160: a place an infected was seen at is kept this long as a place to fall back away from.
pub const SEEN_KEEP_MS: u32 = 10_000;

/// BOT-160: what a Quarantine human does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Plan {
    /// Walk to (or stand at) its own place at the stand.
    Post,
    /// Stand and fire.
    Hold,
    /// Fall back (BOT-128's keep-away place, pulled toward the stand).
    FallBack,
}

/// BOT-160: the human's plan from the outbreak state, the nearest infected's distance and whether another human is
/// near. Never a hunt.
pub fn human_plan(outbreak: bool, threat: Option<f32>, alone: bool) -> Plan {
    match threat.filter(|_| outbreak) {
        Some(d) if d <= FALL_BACK || (alone && d <= NO_HUNT) => Plan::FallBack,
        Some(d) if d <= HOLD_FIRE => Plan::Hold,
        _ => Plan::Post,
    }
}

/// BOT-160: an infected's chase gives up a human it gains less than [`CHASE_GAIN`] on in [`CHASE_STALL_MS`] and
/// leaves him alone for [`CHASE_DROP_MS`].
// DC-DEFAULT: BOT-160 (proposed) 64 units / 10 s, 30 s
pub const CHASE_GAIN: f32 = 64.0;
pub const CHASE_STALL_MS: u32 = 10_000;
pub const CHASE_DROP_MS: u32 = 30_000;

/// BOT-160: the Quarantine state of a round as the bot knows it from the server's messages (not from the bodies it
/// sees): the round, who is infected (0xd3 sub 0), the stand, places infected were seen at, the chase.
#[derive(Debug, Default, Clone)]
pub struct Round {
    pub round: u8,
    pub infected: std::collections::BTreeSet<u8>,
    pub spot: Option<[f32; 3]>,
    pub seen: Vec<([f32; 3], u32)>,
    /// The chased human: pid, since when, the least distance so far.
    pub chase: Option<(u8, u32, f32)>,
    pub dropped: Vec<(u8, u32)>,
    /// BOT-161: places given up this round (not reached in time).
    pub bad: Vec<[f32; 3]>,
    /// BOT-183: the last place each human was seen at this round (pid, place, when).
    pub humans_seen: Vec<(u8, [f32; 3], u32)>,
    /// BOT-183: the grid cells ([`SEARCH_CELL`]) walked as an infected this round.
    pub visited: std::collections::BTreeSet<(i32, i32)>,
    /// BOT-183: the search places done this round (reached or given up), and the one walked to (since when).
    pub searched: Vec<[f32; 3]>,
    pub search: Option<([f32; 3], u32)>,
}

impl Round {
    /// 0xd3 sub 1, the countdown of round `round`: a new round starts with humans only.
    pub fn on_countdown(&mut self, round: u8) {
        if round != self.round {
            self.spot = None;
        }
        self.round = round;
        self.infected.clear();
        self.seen.clear();
        self.chase = None;
        self.dropped.clear();
        self.bad.clear();
        self.humans_seen.clear();
        self.visited.clear();
        self.searched.clear();
        self.search = None;
    }

    /// BOT-183: notes where the humans `humans` (pid, place) are seen now (an infected pid is skipped).
    pub fn note_humans(&mut self, now: u32, humans: &[(u8, [f32; 3])]) {
        for (pid, p) in humans {
            if self.infected.contains(pid) {
                continue;
            }
            if let Some(h) = self.humans_seen.iter_mut().find(|h| h.0 == *pid) {
                *h = (*pid, *p, now);
            } else {
                self.humans_seen.push((*pid, *p, now));
            }
        }
    }

    /// BOT-183: the places humans were last seen at within [`HUMAN_SEEN_KEEP_MS`], newest first.
    pub fn humans_seen_places(&self, now: u32) -> Vec<[f32; 3]> {
        let mut v: Vec<&(u8, [f32; 3], u32)> = self
            .humans_seen
            .iter()
            .filter(|h| now.wrapping_sub(h.2) < HUMAN_SEEN_KEEP_MS)
            .collect();
        v.sort_by(|a, b| now.wrapping_sub(a.2).cmp(&now.wrapping_sub(b.2)).then(a.0.cmp(&b.0)));
        v.into_iter().map(|h| h.1).collect()
    }

    /// BOT-183: an infected at `at` walked its cell.
    pub fn note_walk(&mut self, at: [f32; 3]) {
        self.visited.insert(cell(at));
    }

    /// BOT-183: the search place walked to, kept until it is reached ([`SEARCH_REACHED`]) or [`SEARCH_GIVE_UP_MS`]
    /// passed; then it is done and `None` asks for the next.
    pub fn search_keep(&mut self, now: u32, at: [f32; 3]) -> Option<[f32; 3]> {
        let (g, since) = self.search?;
        if reached(at, g) || now.wrapping_sub(since) >= SEARCH_GIVE_UP_MS {
            self.searched.push(g);
            self.search = None;
            return None;
        }
        Some(g)
    }

    /// 0xd3 sub 0: `pid` is now of `team`.
    pub fn on_team(&mut self, pid: u8, team: u8) {
        if team == INFECTED {
            self.humans_seen.retain(|h| h.0 != pid);
            self.infected.insert(pid);
        } else {
            self.infected.remove(&pid);
        }
    }

    /// Whether the outbreak happened: an infection was announced or a roster row is infected (`roster_infected`).
    pub fn outbreak(&self, roster_infected: bool) -> bool {
        roster_infected || !self.infected.is_empty()
    }

    /// Notes the places infected are seen at now; drops the ones older than [`SEEN_KEEP_MS`].
    pub fn note_seen(&mut self, now: u32, places: &[[f32; 3]]) {
        self.seen
            .retain(|s| now.wrapping_sub(s.1) < SEEN_KEEP_MS && now.wrapping_sub(s.1) < u32::MAX / 2);
        for p in places {
            if let Some(s) = self.seen.iter_mut().find(|s| flat(s.0, *p) < 64.0) {
                *s = (*p, now);
            } else if self.seen.len() < 32 {
                self.seen.push((*p, now));
            }
        }
    }

    /// The places infected were seen at within `ms`.
    pub fn seen_within(&self, now: u32, ms: u32) -> Vec<[f32; 3]> {
        self.seen
            .iter()
            .filter(|s| now.wrapping_sub(s.1) < ms)
            .map(|s| s.0)
            .collect()
    }

    /// The human an infected chases (of `humans`, pid and place): the one it chases while it gains on him, else
    /// the nearest one not given up. Returns the pick and a human given up just now.
    pub fn chase_pick(
        &mut self,
        now: u32,
        at: [f32; 3],
        humans: &[(u8, [f32; 3])],
    ) -> (Option<(u8, [f32; 3])>, Option<u8>) {
        self.dropped.retain(|d| now.wrapping_sub(d.1) < CHASE_DROP_MS);
        let mut gave_up = None;
        if let Some((pid, since, best)) = self.chase {
            if let Some(h) = humans.iter().find(|h| h.0 == pid) {
                let d = flat(h.1, at);
                if d < best - CHASE_GAIN {
                    self.chase = Some((pid, now, d));
                    return (Some(*h), None);
                }
                if now.wrapping_sub(since) < CHASE_STALL_MS {
                    return (Some(*h), None);
                }
                self.dropped.push((pid, now));
                gave_up = Some(pid);
            }
            self.chase = None;
        }
        let pick = humans
            .iter()
            .filter(|h| !self.dropped.iter().any(|d| d.0 == h.0))
            .min_by(|a, b| flat(a.1, at).total_cmp(&flat(b.1, at)).then(a.0.cmp(&b.0)))
            .copied();
        self.chase = pick.map(|h| (h.0, now, flat(h.1, at)));
        (pick, gave_up)
    }
}

/// BOT-258: infected in a group go in from different sides. Two or three infected (this one among them) within
/// [`GROUP_NEAR`] of the human this one goes for take sides by their player ids: the k-th of the group comes at the
/// human on the bearing [`FLANK_DEG`] times (0, 1, -1, 2, -2, ...) off its own line, to a point [`FLANK_R`] from him,
/// and goes straight in from [`FLANK_DIRECT`]; alone it goes straight in. A person in a pack of infected does not
/// queue behind the first one through the door.
// DC-DEFAULT: BOT-258 (proposed) 800 units, 60 degrees, 260 units, 320 units
pub const GROUP_NEAR: f32 = 800.0;
pub const FLANK_DEG: f32 = 60.0;
pub const FLANK_R: f32 = 260.0;
pub const FLANK_DIRECT: f32 = 320.0;

/// BOT-258: the side point of infected `own` (player id, place) toward the human at `human`, with the other infected
/// BOT-268: a post for a lock box's room lies within this height of the box (its floor, not the floor below).
// DC-DEFAULT: BOT-268 (proposed) 80 units
pub const LOCK_LEVEL_DY: f32 = 80.0;

/// `others` (player id, place); `None` when it goes straight in (alone, near, or the first of the group).
pub fn flank_point(own: (u8, [f32; 3]), human: [f32; 3], others: &[(u8, [f32; 3])]) -> Option<[f32; 3]> {
    let d = flat(own.1, human);
    if d <= FLANK_DIRECT {
        return None;
    }
    let mut group: Vec<u8> = others
        .iter()
        .filter(|o| o.0 != own.0 && flat(o.1, human) <= GROUP_NEAR)
        .map(|o| o.0)
        .collect();
    if group.is_empty() {
        return None;
    }
    group.push(own.0);
    group.sort_unstable();
    group.truncate(3.max(group.iter().position(|p| *p == own.0).unwrap_or(0) + 1));
    let k = group.iter().position(|p| *p == own.0)? as i32;
    if k == 0 {
        return None;
    }
    let turn = if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) };
    let a = (FLANK_DEG * turn as f32).to_radians();
    let (dx, dz) = ((own.1[0] - human[0]) / d, (own.1[2] - human[2]) / d);
    let (s, c) = a.sin_cos();
    let (rx, rz) = (dx * c - dz * s, dx * s + dz * c);
    Some([human[0] + rx * FLANK_R, human[1], human[2] + rz * FLANK_R])
}

/// BOT-183: an infected that knows of no living human searches: first the places humans were last seen at (newest
/// first, kept [`HUMAN_SEEN_KEEP_MS`]), then the round's stand, the places round it at [`SEARCH_RING`] (the humans'
/// posts lie 300..700 from it) and the other ranked stands; the infected share these places out by their rank among
/// the infected (the k-th of n takes places k, k+n, k+2n, ...). With its share done it sweeps: the grid node, at
/// least [`SEARCH_MIN`] away, in a [`SEARCH_CELL`] cell it has not walked this round, nearest first with its bearing
/// held to its own sector (1 radian off costs 1000 units). A place counts as searched when reached within
/// [`SEARCH_REACHED`] flat ([`SEARCH_HEIGHT`] up or down) or after [`SEARCH_GIVE_UP_MS`]. Before, it roamed to a
/// random far node of its own grid, so it searched only where it had walked (Warhead: a survivor 1240 units from
/// the nearest of 7 infected for 140 s).
// DC-DEFAULT: BOT-183 (proposed) 160 / 320 units, 30 s, 400-unit cells, 500 units, ring of 8 at 500, 90 s
pub const SEARCH_REACHED: f32 = 160.0;
pub const SEARCH_HEIGHT: f32 = 320.0;
pub const SEARCH_GIVE_UP_MS: u32 = 30_000;
pub const SEARCH_CELL: f32 = 400.0;
pub const SEARCH_MIN: f32 = 500.0;
pub const SEARCH_RING: f32 = 500.0;
pub const SEARCH_RING_N: usize = 8;
pub const HUMAN_SEEN_KEEP_MS: u32 = 90_000;

/// BOT-183: the [`SEARCH_CELL`] cell of a place.
pub fn cell(p: [f32; 3]) -> (i32, i32) {
    (
        (p[0] / SEARCH_CELL).floor() as i32,
        (p[2] / SEARCH_CELL).floor() as i32,
    )
}

fn reached(at: [f32; 3], g: [f32; 3]) -> bool {
    flat(at, g) <= SEARCH_REACHED && (at[1] - g[1]).abs() <= SEARCH_HEIGHT
}

/// BOT-183: the places round the stand `spot` the search looks at ([`SEARCH_RING_N`] bearings at [`SEARCH_RING`];
/// the caller moves each onto a safe grid place near it or drops it).
pub fn ring(spot: [f32; 3]) -> Vec<[f32; 3]> {
    (0..SEARCH_RING_N)
        .map(|i| {
            let a = i as f32 * std::f32::consts::TAU / SEARCH_RING_N as f32;
            [
                spot[0] + SEARCH_RING * a.sin(),
                spot[1],
                spot[2] + SEARCH_RING * a.cos(),
            ]
        })
        .collect()
}

/// BOT-183: the search's fixed places in order (see [`SEARCH_REACHED`]'s rule): last seen, the stand, its ring, the
/// other stands; a place within [`SEARCH_REACHED`] of an earlier one drops out.
pub fn search_places(
    seen: &[[f32; 3]],
    stand: Option<[f32; 3]>,
    ring: &[[f32; 3]],
    stands: &[[f32; 3]],
) -> Vec<[f32; 3]> {
    let mut out: Vec<[f32; 3]> = Vec::new();
    for p in seen
        .iter()
        .chain(stand.iter())
        .chain(ring.iter())
        .chain(stands.iter())
    {
        if out.iter().all(|o| !reached(*o, *p)) {
            out.push(*p);
        }
    }
    out
}

/// BOT-183: the next search place of the infected ranked `slot` of `n` at `at`: its share of `fixed` not yet
/// `searched`, else the sweep over the grid places `nodes` not in a `visited` cell. `None` when nothing is left.
pub fn search_pick(
    at: [f32; 3],
    slot: usize,
    n: usize,
    fixed: &[[f32; 3]],
    nodes: &[[f32; 3]],
    visited: &std::collections::BTreeSet<(i32, i32)>,
    searched: &[[f32; 3]],
) -> Option<[f32; 3]> {
    let n = n.max(1);
    let slot = slot % n;
    let done = |p: [f32; 3]| searched.iter().any(|s| reached(*s, p));
    if let Some(p) = fixed.iter().skip(slot).step_by(n).copied().find(|p| !done(*p)) {
        return Some(p);
    }
    let want = slot as f32 * std::f32::consts::TAU / n as f32;
    nodes
        .iter()
        .copied()
        .filter(|p| flat(*p, at) >= SEARCH_MIN && !visited.contains(&cell(*p)) && !done(*p))
        .map(|p| {
            let off = if n > 1 {
                let a = (p[0] - at[0]).atan2(p[2] - at[2]).rem_euclid(std::f32::consts::TAU);
                let o = (a - want).abs();
                o.min(std::f32::consts::TAU - o)
            } else {
                0.0
            };
            (flat(p, at) + 1000.0 * off, p)
        })
        .min_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then(a.1[0].total_cmp(&b.1[0]))
                .then(a.1[2].total_cmp(&b.1[2]))
        })
        .map(|x| x.1)
}

/// BOT-183: the bot's rank among the infected (`infected` and itself, `own`) and their number.
pub fn infected_slot(own: Option<u8>, infected: &std::collections::BTreeSet<u8>) -> (usize, usize) {
    let mut all: Vec<u8> = infected.iter().copied().collect();
    if let Some(o) = own {
        if !all.contains(&o) {
            all.push(o);
            all.sort_unstable();
        }
    }
    let slot = own.and_then(|o| all.iter().position(|p| *p == o)).unwrap_or(0);
    (slot, all.len().max(1))
}

/// BOT-183: a human's post more than [`POST_REACHED`] beyond `max` from the stand `spot` (the young grid's frontier
/// on the way, BOT-161's fallback) is short of the stand: every [`POST_FAR_REPICK_MS`] the grid grows between the
/// bot and the stand and the post is picked again ([`post_repick`]); with no better one, a bot standing at the short
/// post walks on toward the stand itself (its way grows the grid) and takes a post in the band once one is known.
/// Before, a post once reached was kept for the round (Junk Flea: posts up to 1675 units from the stand).
// DC-DEFAULT: BOT-183 (proposed) every 3 s
pub const POST_FAR_REPICK_MS: u32 = 3000;

pub fn post_short(post: [f32; 3], spot: [f32; 3], max: f32) -> bool {
    flat(post, spot) > max + POST_REACHED
}

/// BOT-183: the place a picked-again post `new` replaces the current one `cur` with: while walking to the stand
/// itself (`cur` is `spot`) a post that is not short; else one nearer the stand by more than [`POST_REACHED`].
pub fn post_repick(cur: [f32; 3], new: Option<[f32; 3]>, spot: [f32; 3], max: f32) -> Option<[f32; 3]> {
    let n = new?;
    let take = if cur == spot {
        !post_short(n, spot, max)
    } else {
        flat(n, spot) + POST_REACHED < flat(cur, spot)
    };
    take.then_some(n)
}

/// The nearest of `points` to `at` (flat) and its distance.
pub fn nearest(at: [f32; 3], points: &[[f32; 3]]) -> Option<([f32; 3], f32)> {
    points
        .iter()
        .map(|p| (*p, flat(*p, at)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// The middle of `points`.
pub fn centroid(points: &[[f32; 3]]) -> Option<[f32; 3]> {
    if points.is_empty() {
        return None;
    }
    let n = points.len() as f32;
    let s = points
        .iter()
        .fold([0.0f32; 3], |s, p| [s[0] + p[0], s[1] + p[1], s[2] + p[2]]);
    Some([s[0] / n, s[1] / n, s[2] / n])
}

/// BOT-128: where a human at `at` falls back to from the nearest infected `threat` (the others are `infected`):
/// of the grid places `nodes`, one [`RETREAT_MIN`]..[`RETREAT_MAX`] away on about its level that leaves the threat
/// farther behind than the bot is now and does not lie past it; the best is the farthest from every infected (up
/// to 1200 units), with a sight line to the threat (`sees`, place to threat) worth 300 units and the humans' middle
/// `mates` pulling it in (0.3 per unit). Without such a place: straight away from the threat.
pub fn retreat(
    at: [f32; 3],
    threat: [f32; 3],
    infected: &[[f32; 3]],
    mates: Option<[f32; 3]>,
    nodes: &[[f32; 3]],
    sees: impl Fn([f32; 3], [f32; 3]) -> bool,
) -> [f32; 3] {
    let now_d = flat(at, threat);
    let away = [at[0] - threat[0], at[2] - threat[2]];
    let mut cand: Vec<[f32; 3]> = nodes
        .iter()
        .copied()
        .filter(|n| {
            let d = flat(*n, at);
            (RETREAT_MIN..=RETREAT_MAX).contains(&d)
                && (n[1] - at[1]).abs() <= RETREAT_HEIGHT
                && flat(*n, threat) >= now_d + RETREAT_MIN * 0.5
                && (n[0] - at[0]) * away[0] + (n[2] - at[2]) * away[1] >= 0.0
        })
        .collect();
    if cand.len() > RETREAT_RAYS {
        let step = cand.len() as f32 / RETREAT_RAYS as f32;
        cand = (0..RETREAT_RAYS)
            .map(|i| cand[(i as f32 * step) as usize])
            .collect();
    }
    let score = |n: [f32; 3]| {
        let room = infected
            .iter()
            .map(|p| flat(n, *p))
            .fold(f32::INFINITY, f32::min)
            .min(1200.0);
        let sight = if sees(n, threat) { 300.0 } else { 0.0 };
        let pull = mates.map_or(0.0, |m| 0.3 * flat(n, m));
        room + sight - pull
    };
    let best = cand
        .into_iter()
        .map(|n| (score(n), n))
        .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1[0].total_cmp(&a.1[0])));
    if let Some((_, n)) = best {
        return n;
    }
    let len = away[0].hypot(away[1]).max(1.0);
    [
        at[0] + away[0] / len * RETREAT_STRAIGHT,
        at[1],
        at[2] + away[1] / len * RETREAT_STRAIGHT,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BOT-128: the fall-back place lies away from the infected (never past it), prefers a sight line to it and the
    /// other humans; with no place on the grid the bot walks straight away.
    #[test]
    fn the_fall_back_place_is_away_from_the_infected_with_a_sight_line() {
        let at = [0.0, 0.0, 0.0];
        let threat = [300.0, 0.0, 0.0];
        let nodes = [
            [600.0, 0.0, 0.0],    // past the infected
            [-500.0, 0.0, 0.0],   // away, no sight line
            [-450.0, 0.0, 200.0], // away, in sight
            [-500.0, 400.0, 0.0], // another floor
            [-50.0, 0.0, 0.0],    // too near
        ];
        let sees = |n: [f32; 3], _t: [f32; 3]| n[2] > 100.0;
        assert_eq!(
            retreat(at, threat, &[threat], None, &nodes, sees),
            [-450.0, 0.0, 200.0]
        );
        // the humans' middle pulls toward them
        let nodes = [[-500.0, 0.0, 600.0], [-500.0, 0.0, -600.0]];
        let mates = Some([-300.0, 0.0, -700.0]);
        assert_eq!(
            retreat(at, threat, &[threat], mates, &nodes, |_, _| true),
            [-500.0, 0.0, -600.0]
        );
        // nothing on the grid: straight away
        let g = retreat(at, threat, &[threat], None, &[], |_, _| true);
        assert!(
            (g[0] + RETREAT_STRAIGHT).abs() < 1e-3 && g[2].abs() < 1e-3,
            "{g:?}"
        );
    }

    /// BOT-143: the sprint key holds while chasing until the gauge is spent, then rests until half full.
    #[test]
    fn the_sprint_rests_a_spent_gauge_until_half_full() {
        use dc_sim::GaugeMode::*;
        let mut rest = false;
        assert!(sprint_key(true, Some((80.0, 100)), Sprint, &mut rest));
        assert!(!sprint_key(false, Some((80.0, 100)), Rest, &mut rest));
        assert!(!sprint_key(true, Some((0.0, 100)), Spent, &mut rest) && rest);
        assert!(!sprint_key(true, Some((30.0, 100)), Rest, &mut rest));
        assert!(sprint_key(true, Some((50.0, 100)), Rest, &mut rest) && !rest);
        assert!(sprint_key(true, None, Sprint, &mut rest), "no gauge rule");
    }

    /// BOT-143: the regroup place is the snapped safe place, else the human nearest the middle; an infected with no
    /// hunt goal chases the nearest human.
    #[test]
    fn the_regroup_place_is_a_safe_place_and_the_infected_chase_the_nearest_human() {
        let mates = [[0.0, 0.0, 0.0], [1000.0, 0.0, 0.0], [600.0, 0.0, 0.0]];
        let mid = centroid(&mates);
        assert_eq!(
            regroup_place(mid, &mates, |_| Some([500.0, 10.0, 0.0])),
            Some([500.0, 10.0, 0.0])
        );
        assert_eq!(
            regroup_place(mid, &mates, |_| None),
            Some([600.0, 0.0, 0.0])
        );
        assert_eq!(regroup_place(None, &mates, |_| None), None);
        // (the chase of the nearest human: `a_chase_without_headway_is_given_up_for_the_next_human`)
    }

    /// ROM-gated (skipped without CA_ROM): with the ROM speed rows every infected override row that moves faster
    /// (MovePenalty below -0.01) gives a lower penalty than a human with a rifle, and a hit's slow makes it slower.
    #[test]
    fn rom_the_infected_override_rows_are_faster_than_a_human() {
        let rom = dc_rez::dc_rom::rom_or_skip!();
        let rows = dc_bute::speed::from_vfs(&dc_rez::RezVfs::new(&rom)).expect("speed rows");
        let human = crate::motion::loadout_mods(&rows, Some(145), (None, None, None), None, false);
        let n = rows.bodies.len() - rows.override_base;
        let mut faster = 0;
        for slot in 0..n as u32 {
            let o = rows.bodies[rows.override_base + slot as usize];
            if o.penalty >= -0.01 {
                continue;
            }
            let m = crate::motion::loadout_mods(&rows, None, (None, None, None), Some(slot), false);
            eprintln!(
                "override {slot}: penalty {} sprint add {} mul {:?} stamina {:?} (human {} / {:?})",
                m.penalty, m.sprint_add, m.sprint_mul, m.stamina, human.penalty, human.stamina
            );
            assert!(
                m.penalty < human.penalty - 0.1,
                "{slot}: {m:?} vs {human:?}"
            );
            eprintln!("claws 191: {:?}", rows.weapons.get(&191));
            assert!(
                crate::motion::loadout_mods(&rows, None, (None, None, None), Some(slot), true)
                    .penalty
                    > m.penalty
            );
            faster += 1;
        }
        assert!(faster >= 2, "the infected and host rows");
    }

    /// BOT-150: the humans fire first at the infected nearest their middle (ties: the lower pid).
    #[test]
    fn the_humans_focus_the_infected_nearest_their_middle() {
        let mid = [0.0, 0.0, 0.0];
        let inf = [
            (5, [300.0, 0.0, 0.0]),
            (2, [-200.0, 0.0, 0.0]),
            (7, [0.0, 0.0, 200.0]),
        ];
        assert_eq!(focus(mid, &inf), Some(2));
        assert_eq!(focus(mid, &inf[..1]), Some(5));
        assert_eq!(focus(mid, &[]), None);
    }

    /// BOT-160: the stand is a walled-in spawn place with a view; places closer than 600 units to a better one
    /// drop out; the rounds take turns over the best three.
    #[test]
    fn the_stand_is_a_walled_place_with_a_view_and_rounds_take_turns() {
        // a wall 100 units off on every side but +x (free); an open place; a closed box; a place near the first
        let walled = [0.0, 0.0, 0.0];
        let open = [3000.0, 0.0, 0.0];
        let boxed = [0.0, 0.0, 3000.0];
        let near = [300.0, 0.0, 0.0];
        let free = |from: [f32; 3], to: [f32; 3]| {
            if from == open {
                1.0
            } else if from == boxed {
                0.1
            } else if to[0] - from[0] > 700.0 {
                1.0
            } else {
                0.125
            }
        };
        let r = rank_spots(&[open, near, walled, boxed], free, |_| true);
        assert_eq!(r, vec![near, open], "boxed has no view; walled is too near");
        let r = rank_spots(&[open, walled], free, |p| p != walled);
        assert_eq!(r, vec![open], "an unsafe place is none");
        let ranked = [[1.0; 3], [2.0; 3], [3.0; 3], [4.0; 3]];
        assert_eq!(spot_for_round(&ranked, 1), Some([1.0; 3]));
        assert_eq!(spot_for_round(&ranked, 3), Some([3.0; 3]));
        assert_eq!(spot_for_round(&ranked, 4), Some([1.0; 3]));
        assert_eq!(spot_for_round(&ranked[..1], 2), Some([1.0; 3]));
        assert_eq!(spot_for_round(&[], 1), None);
    }

    /// ROM-gated (skipped without CA_ROM): every Quarantine world has stands, safe and with a view.
    #[test]
    fn rom_every_quarantine_world_has_a_stand() {
        let Some(r) = crate::romworld::RomWorlds::from_env() else {
            return;
        };
        for name in ["JUNK_FLEA", "TWOTOWERS", "WARHEAD", "WAREHOUSE_QRT", "OVERDOSE"] {
            let listed = r
                .resolve(format!("WORLDS/{name}.DAT").as_bytes())
                .expect("the world");
            let w = r.load(&listed).expect("loads");
            let mut kill: Vec<_> = w.kill_volumes.iter().map(|k| k.1.clone()).collect();
            kill.extend(w.hazard_volumes.iter().cloned());
            let ranked = world_spots(&w.collision, &kill, &w.spawn_points);
            eprintln!(
                "{name}: {} spawns, stands {:?}",
                w.spawn_points.len(),
                &ranked[..ranked.len().min(SPOT_TURNS)]
            );
            assert!(!ranked.is_empty(), "{name}");
        }
    }

    /// BOT-161: a place counts as reachable only when the way ends at it and is short enough.
    #[test]
    fn a_place_is_reachable_by_a_short_way_that_ends_at_it() {
        let at = [0.0; 3];
        let goal = [1000.0, 0.0, 0.0];
        assert!(way_reaches(at, &[[500.0, 0.0, 0.0], [1000.0, 0.0, 20.0]], goal));
        assert!(!way_reaches(at, &[[500.0, 0.0, 0.0], [800.0, 0.0, 0.0]], goal), "ends short");
        assert!(!way_reaches(at, &[[1000.0, 300.0, 0.0]], goal), "another floor");
        let long = [[0.0, 0.0, 2000.0], [1000.0, 0.0, 2000.0], [1000.0, 0.0, 0.0]];
        assert!(!way_reaches(at, &long, goal), "5000 units of way");
        assert!(!way_reaches(at, &[], goal));
    }

    /// BOT-160: each human's place lies at its own bearing round the stand, within the ring.
    #[test]
    fn the_humans_spread_round_the_stand() {
        let spot = [0.0; 3];
        let nodes = [
            [0.0, 0.0, 350.0],   // bearing 0
            [350.0, 0.0, 0.0],   // bearing 90
            [0.0, 0.0, -350.0],  // bearing 180
            [0.0, 0.0, 100.0],   // too near
            [-350.0, 500.0, 0.0], // another floor
        ];
        assert_eq!(post(spot, &nodes, 250.0, 450.0, 0, &[]), Some([0.0, 0.0, 350.0]));
        assert_eq!(post(spot, &nodes, 250.0, 450.0, 2, &[]), Some([350.0, 0.0, 0.0]));
        assert_eq!(post(spot, &nodes, 250.0, 450.0, 4, &[]), Some([0.0, 0.0, -350.0]));
        assert_eq!(post(spot, &nodes, 0.0, 160.0, 4, &[]), Some([0.0, 0.0, 100.0]));
        assert_eq!(post(spot, &nodes[..3], 0.0, 160.0, 4, &[]), None);
        // another human at the own bearing's place: the next place round the stand, away from him
        let mates = [[0.0, 0.0, 330.0]];
        assert_eq!(post(spot, &nodes, 250.0, 450.0, 0, &mates), Some([350.0, 0.0, 0.0]));
    }

    /// BOT-160: before the outbreak a human takes its place whatever it sees; after it, it falls back from a near
    /// infected (or one in reach while alone), stands and fires at a nearer one, else takes its place. Never a hunt.
    #[test]
    fn a_human_holds_and_fires_and_falls_back_only_when_close_or_alone() {
        assert_eq!(human_plan(false, Some(100.0), true), Plan::Post);
        assert_eq!(human_plan(true, Some(150.0), false), Plan::FallBack);
        assert_eq!(human_plan(true, Some(300.0), false), Plan::FallBack);
        assert_eq!(human_plan(true, Some(450.0), false), Plan::Hold);
        assert_eq!(human_plan(true, Some(300.0), true), Plan::FallBack);
        assert_eq!(human_plan(true, Some(700.0), true), Plan::Post);
        assert_eq!(human_plan(true, None, false), Plan::Post);
    }

    /// BOT-160: the outbreak comes from the server's messages, not from bodies in view; a new round's countdown
    /// clears it; places infected were seen at are kept for a while.
    #[test]
    fn the_outbreak_is_known_without_an_infected_in_view() {
        let mut r = Round::default();
        r.on_countdown(1);
        assert!(!r.outbreak(false));
        r.on_team(5, INFECTED);
        assert!(r.outbreak(false), "announced, none in view");
        r.on_team(5, HUMANS);
        assert!(!r.outbreak(false) && r.outbreak(true));
        r.on_team(3, INFECTED);
        r.spot = Some([1.0; 3]);
        r.on_countdown(1);
        assert!(!r.outbreak(false) && r.spot.is_some(), "the countdown sent again keeps the stand");
        r.on_countdown(2);
        assert!(r.spot.is_none());
        r.note_seen(1000, &[[0.0; 3]]);
        r.note_seen(2000, &[[10.0, 0.0, 0.0], [500.0, 0.0, 0.0]]);
        assert_eq!(r.seen.len(), 2, "a place seen again is one place");
        assert_eq!(r.seen_within(4500, SEEN_THREAT_MS).len(), 2);
        assert_eq!(r.seen_within(5500, SEEN_THREAT_MS).len(), 0);
        r.note_seen(13_000, &[]);
        assert!(r.seen.is_empty());
    }

    /// BOT-160: an infected gives up a human it does not gain on for 10 s, takes the next one and leaves the first
    /// alone for 30 s.
    #[test]
    fn a_chase_without_headway_is_given_up_for_the_next_human() {
        let mut r = Round::default();
        let at = [0.0; 3];
        let humans = [(2, [200.0, 0.0, 0.0]), (6, [900.0, 0.0, 0.0])];
        assert_eq!(r.chase_pick(0, at, &humans), (Some(humans[0]), None));
        assert_eq!(r.chase_pick(9_000, at, &humans).0, Some(humans[0]));
        assert_eq!(r.chase_pick(10_500, at, &humans), (Some(humans[1]), Some(2)));
        assert_eq!(r.chase_pick(20_000, at, &humans).0, Some(humans[1]));
        // headway keeps the chase going
        let nearer = [(6, [700.0, 0.0, 0.0])];
        assert_eq!(r.chase_pick(25_000, at, &nearer).0, Some(nearer[0]));
        assert_eq!(r.chase_pick(34_000, at, &nearer).0, Some(nearer[0]));
        // the first is back after 30 s
        let both = [(2, [200.0, 0.0, 0.0]), (6, [700.0, 0.0, 0.0])];
        assert_eq!(r.chase_pick(41_000, at, &both), (Some(both[0]), Some(6)));
        assert_eq!(r.chase_pick(41_100, at, &[]), (None, None));
    }

    /// BOT-183: with no human known an infected searches the last-seen places, then the stand, its ring and the other
    /// stands, shared out among the infected; with its share done it sweeps cells it has not walked, in its own
    /// sector; a place is done when reached or after 30 s.
    #[test]
    fn an_infected_with_no_human_in_view_searches_seen_places_then_stands_then_new_ground() {
        let mut r = Round::default();
        r.on_countdown(1);
        r.note_humans(1000, &[(3, [100.0, 0.0, 0.0]), (5, [3000.0, 0.0, 0.0])]);
        r.note_humans(2000, &[(5, [3200.0, 0.0, 0.0])]);
        assert_eq!(
            r.humans_seen_places(2500),
            vec![[3200.0, 0.0, 0.0], [100.0, 0.0, 0.0]],
            "newest first, one place per human"
        );
        r.on_team(3, INFECTED);
        assert_eq!(r.humans_seen_places(2500), vec![[3200.0, 0.0, 0.0]], "an infected is no human to find");
        assert!(r.humans_seen_places(2000 + HUMAN_SEEN_KEEP_MS).is_empty(), "old places expire");
        r.note_humans(1000, &[(3, [0.0; 3])]);
        assert!(r.humans_seen.iter().all(|h| h.0 != 3), "an infected pid is not noted");

        let stand = [0.0, 0.0, 2000.0];
        let rg = ring(stand);
        assert_eq!(rg.len(), SEARCH_RING_N);
        assert!(rg.iter().all(|p| (flat(*p, stand) - SEARCH_RING).abs() < 1.0));
        let others = [[0.0, 0.0, 2050.0], [-2000.0, 0.0, 0.0]];
        let fixed = search_places(&[[3200.0, 0.0, 0.0]], Some(stand), &rg[..2], &others);
        assert_eq!(
            fixed,
            vec![[3200.0, 0.0, 0.0], stand, rg[0], rg[1], [-2000.0, 0.0, 0.0]],
            "seen, stand, ring, other stands (one at the stand drops out)"
        );

        // shared out: of 3 infected, slot 0 takes places 0 and 3, slot 1 places 1 and 4, slot 2 place 2
        let none = std::collections::BTreeSet::new();
        let at = [0.0; 3];
        let pick = |slot, searched: &[[f32; 3]]| search_pick(at, slot, 3, &fixed, &[], &none, searched);
        assert_eq!(pick(0, &[]), Some(fixed[0]));
        assert_eq!(pick(1, &[]), Some(fixed[1]));
        assert_eq!(pick(2, &[]), Some(fixed[2]));
        assert_eq!(pick(0, &[fixed[0]]), Some(fixed[3]));
        assert_eq!(pick(2, &[fixed[2]]), None, "share done, no grid: nothing left");

        // the sweep: unwalked cells at least 500 away, nearest in the own sector
        let nodes = [
            [200.0, 0.0, 0.0],   // too near
            [0.0, 0.0, 900.0],   // bearing 0 (slot 0 of 2)
            [0.0, 0.0, -700.0],  // bearing pi (slot 1 of 2)
            [0.0, 0.0, -1500.0], // bearing pi, farther
        ];
        let mut walked = std::collections::BTreeSet::new();
        assert_eq!(search_pick(at, 0, 2, &[], &nodes, &walked, &[]), Some(nodes[1]));
        assert_eq!(search_pick(at, 1, 2, &[], &nodes, &walked, &[]), Some(nodes[2]));
        walked.insert(cell(nodes[2]));
        assert_eq!(
            search_pick(at, 1, 2, &[], &nodes, &walked, &[]),
            Some(nodes[3]),
            "a walked cell is not searched again"
        );
        assert_eq!(search_pick(at, 1, 2, &[], &nodes, &walked, &[nodes[3]]), Some(nodes[1]));

        // the walk: kept until reached or 30 s, then done
        r.search = Some(([1000.0, 0.0, 0.0], 0));
        assert_eq!(r.search_keep(1000, at), Some([1000.0, 0.0, 0.0]));
        assert_eq!(r.search_keep(2000, [900.0, 0.0, 0.0]), None, "reached");
        assert_eq!(r.searched, vec![[1000.0, 0.0, 0.0]]);
        r.search = Some(([5000.0, 0.0, 0.0], 0));
        assert_eq!(r.search_keep(SEARCH_GIVE_UP_MS, at), None, "given up");
        assert_eq!(r.searched.len(), 2);
        r.search = Some(([0.0, 600.0, 0.0], 0));
        assert!(r.search_keep(10, at).is_some(), "another floor is not reached");
        r.note_walk([450.0, 0.0, -10.0]);
        assert!(r.visited.contains(&(1, -1)));
        r.on_countdown(2);
        assert!(r.visited.is_empty() && r.searched.is_empty() && r.search.is_none() && r.humans_seen.is_empty());

        // the rank among the infected
        let inf: std::collections::BTreeSet<u8> = [2, 6].into_iter().collect();
        assert_eq!(infected_slot(Some(4), &inf), (1, 3));
        assert_eq!(infected_slot(Some(6), &inf), (1, 2));
        assert_eq!(infected_slot(None, &inf), (0, 2));
    }

    /// BOT-183: a post far beyond the post band from the stand (the young grid's frontier) is short of the stand and
    /// a new pick replaces it only when that lies nearer the stand.
    #[test]
    fn a_post_short_of_the_stand_is_picked_again_when_a_nearer_one_is_known() {
        let spot = [0.0; 3];
        assert!(!post_short([600.0, 0.0, 0.0], spot, PRE_POST_MAX));
        assert!(!post_short([740.0, 0.0, 0.0], spot, PRE_POST_MAX), "within the reach margin");
        assert!(post_short([1675.0, 0.0, 0.0], spot, PRE_POST_MAX));
        assert!(post_short([400.0, 0.0, 0.0], spot, POST_RADIUS));
        let far = [1675.0, 0.0, 0.0];
        let m = PRE_POST_MAX;
        assert_eq!(post_repick(far, Some([500.0, 0.0, 0.0]), spot, m), Some([500.0, 0.0, 0.0]));
        assert_eq!(
            post_repick(far, Some([1500.0, 0.0, 0.0]), spot, m),
            Some([1500.0, 0.0, 0.0]),
            "nearer: the grid grew toward it"
        );
        assert_eq!(post_repick(far, Some([1650.0, 0.0, 0.0]), spot, m), None, "the same frontier");
        assert_eq!(post_repick(far, Some([1800.0, 0.0, 0.0]), spot, m), None);
        assert_eq!(post_repick(far, None, spot, m), None);
        // walking to the stand itself: only a post in the band ends the walk
        assert_eq!(post_repick(spot, Some([1500.0, 0.0, 0.0]), spot, m), None);
        assert_eq!(post_repick(spot, Some([600.0, 0.0, 0.0]), spot, m), Some([600.0, 0.0, 0.0]));
    }

    /// BOT-194: a post the bot left for a fall-back keeps its whole give-up time for the walk back.
    #[test]
    fn a_fall_back_restarts_the_post_clock() {
        let post = [200.0, 0.0, 0.0];
        // picked at 0 and reached; pulled off by a fall-back from 3 s to 18 s
        let mut guard = Some((post, false, 0u32));
        for now in (3_000..=18_000).step_by(500) {
            post_clock_restart(&mut guard, now);
        }
        let g = guard.unwrap();
        assert_eq!(g.0, post, "the post is kept");
        // back to the post plan at 18.5 s, 300 units off: not given up
        assert!(!post_given_up(18_500 - g.2, 300.0));
        assert!(!post_given_up(32_000 - g.2, 300.0));
        // still not back 15 s after the fall-back ended: given up
        assert!(post_given_up(33_000 - g.2, 300.0));
        // at the post: never given up
        assert!(!post_given_up(60_000 - g.2, 40.0));
        // without the restart (the old clock) the return was a give-up at once
        assert!(post_given_up(18_500, 300.0));
        let mut none: Option<([f32; 3], bool, u32)> = None;
        post_clock_restart(&mut none, 5);
        assert!(none.is_none());
    }
    #[test]
    fn bot258_a_group_of_infected_takes_sides() {
        let h = [0.0, 0.0, 0.0];
        // alone, or near: straight in
        assert_eq!(flank_point((5, [1000.0, 0.0, 0.0]), h, &[]), None);
        assert_eq!(flank_point((5, [200.0, 0.0, 0.0]), h, &[(3, [300.0, 0.0, 0.0])]), None);
        // the first of the group goes straight in, the second comes 60 degrees off its line, the third -60
        assert_eq!(flank_point((3, [600.0, 0.0, 0.0]), h, &[(5, [600.0, 0.0, 50.0])]), None);
        let p = flank_point((5, [600.0, 0.0, 0.0]), h, &[(3, [600.0, 0.0, 50.0])]).unwrap();
        assert!((p[0] - FLANK_R * 0.5).abs() < 1.0 && (p[2] - FLANK_R * 0.866).abs() < 1.0, "{p:?}");
        let q = flank_point((7, [600.0, 0.0, 0.0]), h, &[(3, [600.0, 0.0, 50.0]), (5, [500.0, 0.0, 0.0])]).unwrap();
        assert!((q[2] + FLANK_R * 0.866).abs() < 1.0, "{q:?}");
        // an infected far from the human is no part of the group
        assert_eq!(flank_point((5, [600.0, 0.0, 0.0]), h, &[(3, [2000.0, 0.0, 0.0])]), None);
    }

}
